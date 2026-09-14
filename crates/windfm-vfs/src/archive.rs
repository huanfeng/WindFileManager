//! 压缩包当目录：`C:\a.zip\src\main.rs` 这样的路径由本模块解释。
//!
//! 支持的格式：
//! - **zip 家族**（zip / jar / apk / epub …）：可读可写。追加条目直接续写（`new_append`）；
//!   删除、重命名、覆盖这些"改旧条目"的操作靠**整包重写**——原样搬运压缩数据、跳过或改名
//!   要动的条目、写到临时文件再替换。每次重写都是 O(包大小)，大包里逐个删文件会慢，
//!   这是 zip 格式的限制，不是 bug。
//! - **tar / tar.gz / tgz**：只读。tar 没有中央目录，索引一次要顺序扫完整个流，读一个条目
//!   也得从头解压到它为止——够面板浏览、预览与复制出来。
//!
//! 索引按文件的 (修改时间, 大小) 缓存，包一变就重读。读取条目整体解压进内存。

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windfm_core::{Attrs, Entry, EntryKind};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::{Meta, Vfs};

/// 压缩包格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
}

impl Format {
    /// 能否往里写（追加 / 删除 / 重命名）。
    pub fn writable(self) -> bool {
        matches!(self, Format::Zip)
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
        }
    }
}

/// 按文件名判断压缩包格式；不是可进入的压缩包返回 `None`。
pub fn archive_format(name: &str) -> Option<Format> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return Some(Format::TarGz);
    }
    if lower.ends_with(".tar") {
        return Some(Format::Tar);
    }
    let ext = windfm_core::entry::split_ext(name).1.to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "zip" | "jar" | "war" | "ear" | "apk" | "ipa" | "nupkg" | "epub" | "xpi" | "whl" | "vsix"
    )
    .then_some(Format::Zip)
}

/// 按扩展名判断"这是个可进入的压缩包"。
pub fn is_archive_name(name: &str) -> bool {
    archive_format(name).is_some()
}

/// 把路径拆成 (压缩包文件, 包内相对路径)。包内路径统一用 `/`，根为空串。
/// 路径不经过任何压缩包时返回 `None`。判定要碰磁盘：最短的那个"是文件且名字像压缩包"
/// 的祖先就是包。
pub fn split_archive_path(path: &Path) -> Option<(PathBuf, String)> {
    // 从根往下找第一个是文件的祖先——它下面的都不可能是真实目录
    let ancestors: Vec<&Path> = path.ancestors().collect();
    for anc in ancestors.iter().rev() {
        let Some(name) = anc.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_archive_name(name) {
            continue;
        }
        if !anc.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(anc)
            .ok()?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        return Some((anc.to_path_buf(), rel));
    }
    None
}

/// 拆路径并附带格式。
fn locate(path: &Path) -> io::Result<(PathBuf, String, Format)> {
    let (archive, rel) = split_archive_path(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))?;
    let fmt = archive
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(archive_format)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))?;
    Ok((archive, rel, fmt))
}

/// 新建一个空 zip（只有结尾记录）。已存在则报错。
pub fn create_empty_zip(path: &Path) -> io::Result<()> {
    let f = OpenOptions::new().write(true).create_new(true).open(path)?;
    let w = ZipWriter::new(f);
    w.finish().map_err(zip_err)?.flush()
}

#[derive(Clone, Debug)]
struct ArcEntry {
    /// 包内路径，`/` 分隔，目录不带尾 `/`。
    path: String,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

struct Index {
    entries: Vec<ArcEntry>,
    /// 缓存键：文件改了就重读。
    stamp: (Option<SystemTime>, u64),
}

impl Index {
    fn find(&self, rel: &str) -> Option<&ArcEntry> {
        self.entries.iter().find(|e| e.path == rel)
    }

    fn has_children(&self, rel: &str) -> bool {
        let prefix = format!("{rel}/");
        self.entries.iter().any(|e| e.path.starts_with(&prefix))
    }
}

/// 收集条目并补出打包器没写的父目录项。
#[derive(Default)]
struct Collector {
    entries: Vec<ArcEntry>,
    seen_dirs: HashSet<String>,
}

/// 规范化包内名：`\` → `/`，去掉开头的 `./` 与 `/`、结尾的 `/`。
fn norm_name(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    let mut s = s.as_str();
    loop {
        if let Some(r) = s.strip_prefix("./") {
            s = r;
        } else if let Some(r) = s.strip_prefix('/') {
            s = r;
        } else {
            break;
        }
    }
    s.trim_end_matches('/').to_string()
}

impl Collector {
    fn push(&mut self, raw: &str, is_dir: bool, size: u64, modified: Option<SystemTime>) {
        let path = norm_name(raw);
        if path.is_empty() {
            return;
        }
        let mut parent = path.as_str();
        while let Some(i) = parent.rfind('/') {
            parent = &parent[..i];
            if !self.seen_dirs.insert(parent.to_string()) {
                break;
            }
            self.entries.push(ArcEntry {
                path: parent.to_string(),
                is_dir: true,
                size: 0,
                modified: None,
            });
        }
        if is_dir && !self.seen_dirs.insert(path.clone()) {
            return;
        }
        self.entries.push(ArcEntry {
            path,
            is_dir,
            size,
            modified,
        });
    }
}

#[derive(Default)]
pub struct ArchiveFs {
    cache: Mutex<HashMap<PathBuf, Arc<Index>>>,
}

fn unsupported(fmt: Format) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{} 包只读，不支持写入", fmt.label()),
    )
}

fn not_found(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, what.to_string())
}

fn zip_err(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

fn zip_time_to_system(dt: zip::DateTime) -> Option<SystemTime> {
    use chrono::{Local, NaiveDate, TimeZone};
    let naive = NaiveDate::from_ymd_opt(dt.year() as i32, dt.month() as u32, dt.day() as u32)?
        .and_hms_opt(dt.hour() as u32, dt.minute() as u32, dt.second() as u32)?;
    // zip 里的时间是本地时间（DOS 时间戳）
    Local
        .from_local_datetime(&naive)
        .single()
        .map(SystemTime::from)
}

fn system_to_zip_time(t: SystemTime) -> Option<zip::DateTime> {
    use chrono::{Datelike, Local, Timelike};
    let dt: chrono::DateTime<Local> = t.into();
    zip::DateTime::from_date_and_time(
        u16::try_from(dt.year()).ok()?,
        dt.month() as u8,
        dt.day() as u8,
        dt.hour() as u8,
        dt.minute() as u8,
        dt.second() as u8,
    )
    .ok()
}

fn zip_options(modified: Option<SystemTime>, size_hint: Option<u64>) -> SimpleFileOptions {
    let mut o = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        // 不知道大小时按大文件处理（zip64），代价只是每条多几十字节的扩展头。
        .large_file(size_hint.is_none_or(|s| s >= u32::MAX as u64));
    if let Some(t) = modified.and_then(system_to_zip_time) {
        o = o.last_modified_time(t);
    }
    o
}

// ---------- 读取 ----------

fn tar_reader(archive: &Path, fmt: Format) -> io::Result<Box<dyn Read>> {
    let f = BufReader::new(File::open(archive)?);
    Ok(match fmt {
        Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(f)),
        _ => Box::new(f),
    })
}

fn index_zip(archive: &Path, c: &mut Collector) -> io::Result<()> {
    let mut za = ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(zip_err)?;
    for i in 0..za.len() {
        let Ok(file) = za.by_index_raw(i) else {
            continue;
        };
        let is_dir = file.is_dir() || file.name().ends_with('/');
        let modified = file.last_modified().and_then(zip_time_to_system);
        c.push(file.name(), is_dir, file.size(), modified);
    }
    Ok(())
}

fn index_tar(archive: &Path, fmt: Format, c: &mut Collector) -> io::Result<()> {
    let mut ar = tar::Archive::new(tar_reader(archive, fmt)?);
    for entry in ar.entries()? {
        let entry = entry?;
        let header = entry.header();
        let et = header.entry_type();
        let is_dir = et.is_dir();
        if !is_dir && !et.is_file() {
            continue;
        }
        let path = entry.path()?.to_string_lossy().into_owned();
        let modified = header
            .mtime()
            .ok()
            .filter(|&s| s > 0)
            .map(|s| UNIX_EPOCH + Duration::from_secs(s));
        c.push(&path, is_dir, header.size().unwrap_or(0), modified);
    }
    Ok(())
}

fn read_zip_entry(archive: &Path, rel: &str) -> io::Result<Vec<u8>> {
    let mut za = ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(zip_err)?;
    // 条目名可能带 `\`（Windows 打的包），按规范化后的名字找下标
    let idx = (0..za.len())
        .find(|&i| za.name_for_index(i).is_some_and(|n| norm_name(n) == rel))
        .ok_or_else(|| not_found("包内没有该条目"))?;
    let mut file = za.by_index(idx).map_err(zip_err)?;
    let mut buf = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_tar_entry(archive: &Path, fmt: Format, rel: &str) -> io::Result<Vec<u8>> {
    let mut ar = tar::Archive::new(tar_reader(archive, fmt)?);
    for entry in ar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.to_string_lossy().into_owned();
        if norm_name(&path) == rel {
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf)?;
            return Ok(buf);
        }
    }
    Err(not_found("包内没有该条目"))
}

// ---------- zip 写入 ----------

/// 往包尾追加：打开现有包续写，闭包里 `start_file` / `add_directory`。
fn zip_append(
    archive: &Path,
    f: impl FnOnce(&mut ZipWriter<File>) -> zip::result::ZipResult<()>,
) -> io::Result<()> {
    let file = OpenOptions::new().read(true).write(true).open(archive)?;
    let mut w = ZipWriter::new_append(file).map_err(zip_err)?;
    f(&mut w).map_err(zip_err)?;
    w.finish().map_err(zip_err)?.flush()
}

/// 整包重写：`map` 对每个（规范化的）条目名返回新名，`None` 表示丢弃。压缩数据原样搬运，
/// 不解压。写到同目录的临时文件再替换，中途失败原包不动。
fn zip_rewrite(archive: &Path, mut map: impl FnMut(&str) -> Option<String>) -> io::Result<()> {
    let tmp = archive.with_file_name(format!(
        "{}.windfm-tmp",
        archive.file_name().unwrap_or_default().to_string_lossy()
    ));
    let result: io::Result<()> = (|| {
        let mut za = ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(zip_err)?;
        let mut w = ZipWriter::new(BufWriter::new(File::create(&tmp)?));
        for i in 0..za.len() {
            let file = za.by_index_raw(i).map_err(zip_err)?;
            let raw = file.name().to_string();
            let name = norm_name(&raw);
            match map(&name) {
                None => {}
                Some(new) if new == name => w.raw_copy_file(file).map_err(zip_err)?,
                Some(new) => {
                    // 目录项保留结尾的 `/`
                    let new = if raw.ends_with('/') {
                        format!("{new}/")
                    } else {
                        new
                    };
                    w.raw_copy_file_rename(file, new).map_err(zip_err)?
                }
            }
        }
        w.finish().map_err(zip_err)?.flush()
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, archive)
}

/// 往 zip 里写一个条目：流式写进包尾，`flush` 收尾；没 flush 就 drop 则撤销这个条目。
struct ZipEntryWriter {
    w: Option<ZipWriter<File>>,
    done: bool,
}

impl ZipEntryWriter {
    fn commit(&mut self) -> io::Result<()> {
        if self.done {
            return Ok(());
        }
        self.done = true;
        match self.w.take() {
            Some(w) => w.finish().map_err(zip_err)?.flush(),
            None => Ok(()),
        }
    }
}

impl Write for ZipEntryWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.w.as_mut() {
            Some(w) => w.write(buf),
            None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "条目已收尾")),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.commit()
    }
}

impl Drop for ZipEntryWriter {
    fn drop(&mut self) {
        if !self.done {
            if let Some(mut w) = self.w.take() {
                let _ = w.abort_file();
                let _ = w.finish();
            }
        }
    }
}

impl ArchiveFs {
    fn index(&self, archive: &Path, fmt: Format) -> io::Result<Arc<Index>> {
        let md = std::fs::metadata(archive)?;
        let stamp = (md.modified().ok(), md.len());
        if let Some(idx) = self.cache.lock().unwrap().get(archive) {
            if idx.stamp == stamp {
                return Ok(idx.clone());
            }
        }
        let mut c = Collector::default();
        match fmt {
            Format::Zip => index_zip(archive, &mut c)?,
            Format::Tar | Format::TarGz => index_tar(archive, fmt, &mut c)?,
        }
        let idx = Arc::new(Index {
            entries: c.entries,
            stamp,
        });
        self.cache
            .lock()
            .unwrap()
            .insert(archive.to_path_buf(), idx.clone());
        Ok(idx)
    }

    /// 写之前的公共检查：格式可写、不是包根。
    fn writable(&self, path: &Path) -> io::Result<(PathBuf, String, Arc<Index>)> {
        let (archive, rel, fmt) = locate(path)?;
        if !fmt.writable() {
            return Err(unsupported(fmt));
        }
        if rel.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "压缩包本身不能当条目操作",
            ));
        }
        let idx = self.index(&archive, fmt)?;
        Ok((archive, rel, idx))
    }
}

impl Vfs for ArchiveFs {
    fn list(&self, dir: &Path, _show_hidden: bool) -> io::Result<Vec<Entry>> {
        let (archive, rel, fmt) = locate(dir)?;
        let idx = self.index(&archive, fmt)?;
        if !rel.is_empty() && !idx.find(&rel).is_some_and(|e| e.is_dir) {
            return Err(not_found("包内没有该目录"));
        }
        let prefix = if rel.is_empty() {
            String::new()
        } else {
            format!("{rel}/")
        };
        let mut out = Vec::new();
        for e in &idx.entries {
            let Some(rest) = e.path.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() || rest.contains('/') {
                continue;
            }
            out.push(Entry {
                name: rest.to_string(),
                kind: if e.is_dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                size: (!e.is_dir).then_some(e.size),
                modified: e.modified,
                created: None,
                attrs: Attrs::default(),
            });
        }
        Ok(out)
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        let (archive, rel, fmt) = locate(path)?;
        let idx = self.index(&archive, fmt)?;
        if rel.is_empty() {
            return Ok(Meta {
                is_dir: true,
                is_symlink: false,
                size: 0,
                modified: idx.stamp.0,
                attrs: Attrs::default(),
            });
        }
        let e = idx.find(&rel).ok_or_else(|| not_found("包内没有该条目"))?;
        Ok(Meta {
            is_dir: e.is_dir,
            is_symlink: false,
            size: e.size,
            modified: e.modified,
            attrs: Attrs::default(),
        })
    }

    fn mkdir(&self, path: &Path) -> io::Result<()> {
        let (archive, rel, idx) = self.writable(path)?;
        if let Some(e) = idx.find(&rel) {
            return if e.is_dir {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "同名文件已存在",
                ))
            };
        }
        zip_append(&archive, |w| {
            w.add_directory(rel, zip_options(Some(SystemTime::now()), Some(0)))
        })
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (archive, rel_from, idx) = self.writable(from)?;
        let (archive_to, rel_to, _) = locate(to)?;
        if archive_to != archive {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "不能跨压缩包重命名",
            ));
        }
        if rel_to.is_empty() || rel_to == rel_from {
            return Ok(());
        }
        if idx.find(&rel_from).is_none() {
            return Err(not_found("包内没有该条目"));
        }
        if idx.find(&rel_to).is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "目标已存在"));
        }
        let prefix = format!("{rel_from}/");
        zip_rewrite(&archive, |name| {
            if name == rel_from {
                Some(rel_to.clone())
            } else if let Some(rest) = name.strip_prefix(&prefix) {
                Some(format!("{rel_to}/{rest}"))
            } else {
                Some(name.to_string())
            }
        })
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let (archive, rel, idx) = self.writable(path)?;
        if idx.find(&rel).is_none() {
            return Err(not_found("包内没有该条目"));
        }
        zip_rewrite(&archive, |name| (name != rel).then(|| name.to_string()))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        let (archive, rel, idx) = self.writable(path)?;
        if idx.has_children(&rel) {
            return Err(io::Error::new(io::ErrorKind::DirectoryNotEmpty, "目录非空"));
        }
        // 补出来的隐式目录在包里没有条目，没东西可删
        if idx.find(&rel).is_none() {
            return Ok(());
        }
        zip_rewrite(&archive, |name| (name != rel).then(|| name.to_string()))
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        let (archive, rel, fmt) = locate(path)?;
        let buf = match fmt {
            Format::Zip => read_zip_entry(&archive, &rel)?,
            Format::Tar | Format::TarGz => read_tar_entry(&archive, fmt, &rel)?,
        };
        Ok(Box::new(io::Cursor::new(buf)))
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        self.create_with(path, None, None)
    }

    fn create_with(
        &self,
        path: &Path,
        modified: Option<SystemTime>,
        size_hint: Option<u64>,
    ) -> io::Result<Box<dyn Write + Send>> {
        let (archive, rel, idx) = self.writable(path)?;
        // 覆盖：zip 不允许重名条目，先把旧的重写掉
        if let Some(e) = idx.find(&rel) {
            if e.is_dir {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "同名目录已存在",
                ));
            }
            zip_rewrite(&archive, |name| (name != rel).then(|| name.to_string()))?;
        }
        let file = OpenOptions::new().read(true).write(true).open(&archive)?;
        let mut w = ZipWriter::new_append(file).map_err(zip_err)?;
        w.start_file(rel, zip_options(modified, size_hint))
            .map_err(zip_err)?;
        Ok(Box::new(ZipEntryWriter {
            w: Some(w),
            done: false,
        }))
    }

    fn set_modified(&self, _path: &Path, _time: SystemTime) -> io::Result<()> {
        // 时间在 create_with 时已经写进条目头；事后改要整包重写，不值得。
        Ok(())
    }
}

/// 路径是否落在某个压缩包**之内**。包文件本身不算：`x.zip` 对外面的世界就是个普通
/// 文件，复制 / 移动 / 删除 / 读取都按文件走，只有"列它"（[`Vfs::list`]）才是进入包内。
/// 若把包根也交给 [`ArchiveFs`]，它的 `metadata` 会报"目录"，遍历器就钻进去逐条搬——
/// 拖一个 zip 过去会得到一个同名**目录**。
pub fn inside_archive(path: &Path) -> bool {
    split_archive_path(path).is_some_and(|(_, rel)| !rel.is_empty())
}

/// 本地 + 压缩包的组合：路径在压缩包之内就交给 [`ArchiveFs`]，否则本地。
pub struct CompositeFs {
    local: crate::local::LocalFs,
    archive: ArchiveFs,
}

impl CompositeFs {
    pub fn new() -> Self {
        Self {
            local: crate::local::LocalFs,
            archive: ArchiveFs::default(),
        }
    }

    fn pick(&self, path: &Path) -> &dyn Vfs {
        if inside_archive(path) {
            &self.archive
        } else {
            &self.local
        }
    }
}

impl Default for CompositeFs {
    fn default() -> Self {
        Self::new()
    }
}

impl Vfs for CompositeFs {
    fn list(&self, dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
        // 列包根 = 进入压缩包，这是包文件本身唯一走 ArchiveFs 的操作
        if split_archive_path(dir).is_some() {
            self.archive.list(dir, show_hidden)
        } else {
            self.local.list(dir, show_hidden)
        }
    }
    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        self.pick(path).metadata(path)
    }
    fn mkdir(&self, path: &Path) -> io::Result<()> {
        self.pick(path).mkdir(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        match (inside_archive(from), inside_archive(to)) {
            (false, false) => self.local.rename(from, to),
            (true, true) => self.archive.rename(from, to),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "不能在压缩包与本地之间直接改名，请用复制 / 移动",
            )),
        }
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.pick(path).remove_file(path)
    }
    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.pick(path).remove_dir(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.pick(path).open_read(path)
    }
    fn create(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        self.pick(path).create(path)
    }
    fn create_with(
        &self,
        path: &Path,
        modified: Option<SystemTime>,
        size_hint: Option<u64>,
    ) -> io::Result<Box<dyn Write + Send>> {
        self.pick(path).create_with(path, modified, size_hint)
    }
    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        self.pick(path).set_modified(path, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_zip(dir: &Path) -> PathBuf {
        let p = dir.join("t.zip");
        let f = File::create(&p).unwrap();
        let mut w = ZipWriter::new(f);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        w.start_file("readme.txt", opts).unwrap();
        w.write_all(b"hello zip").unwrap();
        // 不写目录项，靠补全
        w.start_file("src/main.rs", opts).unwrap();
        w.write_all(b"fn main() {}").unwrap();
        w.start_file("src/sub/x.rs", opts).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        p
    }

    fn names(fs: &dyn Vfs, dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs
            .list(dir, true)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        v.sort();
        v
    }

    fn read_all(fs: &dyn Vfs, p: &Path) -> String {
        let mut s = String::new();
        fs.open_read(p).unwrap().read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn 拆分路径与列目录() {
        let d = temp("zip");
        let z = make_zip(&d);
        assert_eq!(split_archive_path(&d), None);
        let (a, rel) = split_archive_path(&z.join("src").join("main.rs")).unwrap();
        assert_eq!(a, z);
        assert_eq!(rel, "src/main.rs");
        assert_eq!(split_archive_path(&z).unwrap().1, "");

        let fs = CompositeFs::new();
        assert_eq!(names(&fs, &z), vec!["readme.txt", "src"]);
        assert!(fs
            .list(&z, true)
            .unwrap()
            .iter()
            .find(|e| e.name == "src")
            .unwrap()
            .is_dir_like());
        assert_eq!(names(&fs, &z.join("src")), vec!["main.rs", "sub"]);
        assert!(fs.metadata(&z.join("src").join("sub")).unwrap().is_dir);
        assert!(fs.list(&z.join("nope"), true).is_err());
        assert_eq!(read_all(&fs, &z.join("readme.txt")), "hello zip");
        // 本地路径照常走本地
        assert!(fs.list(&d, true).unwrap().iter().any(|e| e.name == "t.zip"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 包文件本身对外是普通文件：元数据报文件、读到的是原始字节、改名走本地。
    /// 只有列它才进包内。
    #[test]
    fn 压缩包本身按文件对待() {
        let d = temp("ziproot");
        let z = make_zip(&d);
        let raw = std::fs::read(&z).unwrap();
        let fs = CompositeFs::new();
        assert!(!inside_archive(&z));
        assert!(inside_archive(&z.join("readme.txt")));

        let md = fs.metadata(&z).unwrap();
        assert!(!md.is_dir, "包文件本身不是目录");
        assert_eq!(md.size, raw.len() as u64);
        let mut got = Vec::new();
        fs.open_read(&z).unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, raw, "读包文件本身得到原始字节，不是包内条目");
        // 列它 = 进入包内
        assert_eq!(names(&fs, &z), vec!["readme.txt", "src"]);
        // 本地改名照常
        let z2 = d.join("renamed.zip");
        fs.rename(&z, &z2).unwrap();
        assert!(z2.is_file() && !z.exists());
        assert_eq!(names(&fs, &z2), vec!["readme.txt", "src"]);
        // 删除是删文件，不是清空包
        fs.remove_file(&z2).unwrap();
        assert!(!z2.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn zip_写入_覆盖_改名_删除() {
        let d = temp("zipw");
        let z = make_zip(&d);
        let fs = CompositeFs::new();

        // 新增文件：带修改时间与大小提示
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        {
            let mut w = fs
                .create_with(&z.join("new.txt"), Some(t), Some(5))
                .unwrap();
            w.write_all(b"fresh").unwrap();
            w.flush().unwrap();
        }
        assert_eq!(read_all(&fs, &z.join("new.txt")), "fresh");
        let md = fs.metadata(&z.join("new.txt")).unwrap();
        assert_eq!(md.size, 5);
        // DOS 时间精度 2 秒
        let got = md
            .modified
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(got.abs_diff(1_700_000_000) <= 2, "{got}");

        // 没 flush 就 drop：条目不落盘，包也不坏
        {
            let mut w = fs.create(&z.join("ghost.txt")).unwrap();
            w.write_all(b"never").unwrap();
        }
        assert!(!fs.exists(&z.join("ghost.txt")));
        assert_eq!(read_all(&fs, &z.join("new.txt")), "fresh");

        // 覆盖已有条目
        {
            let mut w = fs.create(&z.join("readme.txt")).unwrap();
            w.write_all(b"replaced").unwrap();
            w.flush().unwrap();
        }
        assert_eq!(read_all(&fs, &z.join("readme.txt")), "replaced");
        assert_eq!(names(&fs, &z), vec!["new.txt", "readme.txt", "src"]);

        // 新建目录 + 目录改名（子项跟着走）
        fs.mkdir(&z.join("docs")).unwrap();
        fs.mkdir(&z.join("docs")).unwrap();
        assert!(fs.metadata(&z.join("docs")).unwrap().is_dir);
        fs.rename(&z.join("src"), &z.join("source")).unwrap();
        assert_eq!(
            names(&fs, &z),
            vec!["docs", "new.txt", "readme.txt", "source"]
        );
        assert_eq!(read_all(&fs, &z.join("source/sub/x.rs")), "x");
        assert!(
            fs.rename(&z.join("docs"), &z.join("source")).is_err(),
            "目标已存在"
        );

        // 删除：非空目录拒绝，自底向上可以
        assert!(fs.remove_dir(&z.join("source")).is_err());
        fs.remove_file(&z.join("source/sub/x.rs")).unwrap();
        fs.remove_dir(&z.join("source/sub")).unwrap();
        fs.remove_file(&z.join("source/main.rs")).unwrap();
        fs.remove_dir(&z.join("source")).unwrap();
        fs.remove_dir(&z.join("docs")).unwrap();
        assert_eq!(names(&fs, &z), vec!["new.txt", "readme.txt"]);
        assert!(!d.join("t.zip.windfm-tmp").exists(), "临时文件应已替换掉");

        // 标准库能原样读回，说明包结构合法
        let mut za = ZipArchive::new(File::open(&z).unwrap()).unwrap();
        assert_eq!(za.len(), 2);
        let mut s = String::new();
        za.by_name("readme.txt")
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "replaced");

        // 空包
        let e = d.join("empty.zip");
        create_empty_zip(&e).unwrap();
        assert!(create_empty_zip(&e).is_err());
        assert!(names(&fs, &e).is_empty());
        {
            let mut w = fs.create(&e.join("a/b.txt")).unwrap();
            w.write_all(b"ab").unwrap();
            w.flush().unwrap();
        }
        assert_eq!(names(&fs, &e), vec!["a"]);
        assert_eq!(read_all(&fs, &e.join("a/b.txt")), "ab");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn make_tar(dir: &Path, gz: bool) -> PathBuf {
        let p = dir.join(if gz { "t.tar.gz" } else { "t.tar" });
        let f = File::create(&p).unwrap();
        let sink: Box<dyn Write> = if gz {
            Box::new(flate2::write::GzEncoder::new(
                f,
                flate2::Compression::fast(),
            ))
        } else {
            Box::new(f)
        };
        let mut b = tar::Builder::new(sink);
        let mut h = tar::Header::new_gnu();
        h.set_size(5);
        h.set_mode(0o644);
        h.set_mtime(1_600_000_000);
        h.set_cksum();
        b.append_data(&mut h, "./readme.txt", &b"hello"[..])
            .unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_size(1);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "src/sub/x.rs", &b"x"[..]).unwrap();
        let mut sink = b.into_inner().unwrap();
        sink.flush().unwrap();
        p
    }

    #[test]
    fn tar_与_tar_gz_只读() {
        let d = temp("tar");
        let fs = CompositeFs::new();
        for gz in [false, true] {
            let t = make_tar(&d, gz);
            assert_eq!(names(&fs, &t), vec!["readme.txt", "src"], "gz={gz}");
            assert_eq!(names(&fs, &t.join("src/sub")), vec!["x.rs"]);
            assert_eq!(read_all(&fs, &t.join("readme.txt")), "hello");
            assert_eq!(read_all(&fs, &t.join("src/sub/x.rs")), "x");
            let md = fs.metadata(&t.join("readme.txt")).unwrap();
            assert_eq!(md.size, 5);
            assert_eq!(
                md.modified
                    .unwrap()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                1_600_000_000
            );
            let kind = fs.create(&t.join("n.txt")).err().map(|e| e.kind());
            assert_eq!(kind, Some(io::ErrorKind::Unsupported));
            assert!(fs.remove_file(&t.join("readme.txt")).is_err());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 压缩包扩展名判定() {
        assert_eq!(archive_format("a.ZIP"), Some(Format::Zip));
        assert_eq!(archive_format("lib.jar"), Some(Format::Zip));
        assert_eq!(archive_format("x.tar"), Some(Format::Tar));
        assert_eq!(archive_format("x.tar.gz"), Some(Format::TarGz));
        assert_eq!(archive_format("x.TGZ"), Some(Format::TarGz));
        assert_eq!(archive_format("a.txt"), None);
        assert_eq!(archive_format("zip"), None);
        assert_eq!(archive_format("a.gz"), None);
        assert!(!is_archive_name("tar"));
        assert_eq!(norm_name("./a\\b/"), "a/b");
        assert_eq!(norm_name("/x"), "x");
    }
}
