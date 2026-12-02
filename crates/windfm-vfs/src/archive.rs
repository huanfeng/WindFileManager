//! 压缩包当目录：`C:\a.zip\src\main.rs` 这样的路径由本模块解释。
//!
//! 支持的格式：
//! - **zip 家族**（zip / jar / apk / epub …）：可读可写。追加条目直接续写（`new_append`）；
//!   删除、重命名、覆盖这些"改旧条目"的操作靠**整包重写**——原样搬运压缩数据、跳过或改名
//!   要动的条目、写到临时文件再替换。每次重写都是 O(包大小)，大包里逐个删文件会慢，
//!   这是 zip 格式的限制，不是 bug。
//! - **tar 家族**（tar / tar.gz / tar.bz2 / tar.xz / tar.zst 及 tgz / tbz2 / txz / tzst）：
//!   只读。tar 没有中央目录，索引一次要顺序扫完整个流，读一个条目也得从头解压到它为止——
//!   够面板浏览、预览与复制出来。各压缩变体只是换一层解压流，tar 那一层是同一份代码。
//! - **7z**：只读。用纯 Rust 的 `sevenz-rust2`，编译期只开实际会遇到的解码器。
//!   写入要重排块与重压，先不做。
//! - **rar**：只读，且在 `rar` feature 之后（默认开）。关掉它 `.rar` 就不再当目录看待，
//!   退回普通文件。
//!
//!   **许可证**：rar 走上游 unrar 源码，其许可证明确禁止"用这些代码反推 rar 压缩算法"，
//!   因此本模块永远不会提供创建 / 写入 rar 的能力，只解不压。
//!
//! 索引按文件的 (修改时间, 大小) 缓存，包一变就重读。读取条目整体解压进内存。

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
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
    TarBz2,
    TarXz,
    TarZst,
    SevenZ,
    /// 只在 `rar` feature 开启时会被 [`archive_format`] 认出来。
    Rar,
}

impl Format {
    /// 能否往里写（追加 / 删除 / 重命名）。只有 zip。
    pub fn writable(self) -> bool {
        matches!(self, Format::Zip)
    }

    /// 是不是"外面套一层压缩的 tar"——这些格式共用同一条索引与读取路径。
    fn is_tar(self) -> bool {
        matches!(
            self,
            Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::TarZst => "tar.zst",
            Format::SevenZ => "7z",
            Format::Rar => "rar",
        }
    }
}

/// 用户配置的压缩包扩展名（`Config::archive_exts`）。`None` = 出厂表。
///
/// 做成进程级状态而不是参数：`archive_format` / `is_archive_name` 被面板、预览、
/// 复制链路十几处直接调用，逐个穿参数的代价远大于一份启动时设置、重载配置时更新的清单。
static EXTS: std::sync::RwLock<Option<Vec<String>>> = std::sync::RwLock::new(None);
// 只有主动探测出的例外才登记。拆 VFS 路径时仍只查名字和这张表，不读文件内容。
static DETECTED: std::sync::LazyLock<std::sync::RwLock<HashMap<PathBuf, Format>>> =
    std::sync::LazyLock::new(Default::default);

pub fn set_archive_extensions(exts: Vec<String>) {
    let norm = exts
        .iter()
        .map(|e| {
            e.trim()
                .trim_start_matches("*.")
                .trim_start_matches('.')
                .to_ascii_lowercase()
        })
        .filter(|e| !e.is_empty())
        .collect();
    if let Ok(mut g) = EXTS.write() {
        *g = Some(norm);
    }
}

/// 扩展名对应的格式。表里没有特殊含义的名字一律按 zip 读（改了后缀的 zip 很常见）。
fn ext_format(ext: &str) -> Option<Format> {
    Some(match ext {
        "tar" => Format::Tar,
        "tar.gz" | "tgz" => Format::TarGz,
        "tar.bz2" | "tbz2" | "tbz" => Format::TarBz2,
        "tar.xz" | "txz" => Format::TarXz,
        "tar.zst" | "tzst" => Format::TarZst,
        "7z" => Format::SevenZ,
        // 关掉 rar feature 时 `.rar` 不认，面板里就是个普通文件，而不是"进得去但一进就报错"。
        "rar" => return cfg!(feature = "rar").then_some(Format::Rar),
        _ => Format::Zip,
    })
}

/// 按文件名判断压缩包格式；不是可进入的压缩包返回 `None`。
pub fn archive_format(name: &str) -> Option<Format> {
    let lower = name.to_ascii_lowercase();
    // 取最长的匹配：`.tar.gz` 比 `.gz` 长，必须先于单扩展名命中
    let hit = |exts: &mut dyn Iterator<Item = &str>| {
        exts.filter(|e| !e.is_empty() && lower.len() > e.len() + 1)
            .filter(|e| lower.ends_with(&format!(".{e}")))
            .max_by_key(|e| e.len())
            .map(str::to_owned)
    };
    let ext = match EXTS.read() {
        Ok(g) => match g.as_ref() {
            Some(list) => hit(&mut list.iter().map(String::as_str)),
            None => hit(&mut windfm_core::config::DEFAULT_ARCHIVE_EXTS.iter().copied()),
        },
        Err(_) => None,
    }?;
    ext_format(&ext)
}

/// 按扩展名判断"这是个可进入的压缩包"。
pub fn is_archive_name(name: &str) -> bool {
    archive_format(name).is_some()
}

/// 已知格式，包括主动探测所得的格式。不读取文件内容。
pub fn known_archive_format(path: &Path) -> Option<Format> {
    DETECTED
        .read()
        .ok()
        .and_then(|map| map.get(path).copied())
        .or_else(|| {
            path.file_name()
                .and_then(|name| archive_format(name.to_str()?))
        })
}

/// 按内容探测真实文件，并登记格式供复合 VFS 路由。只在主动打开或恢复会话时使用。
pub fn probe_archive(path: &Path) -> io::Result<Option<Format>> {
    if !std::fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    let mut file = BufReader::new(File::open(path)?);
    let signature = file.fill_buf()?;
    let format = if signature.starts_with(b"PK\x03\x04") || signature.starts_with(b"PK\x05\x06") {
        Some(Format::Zip)
    } else if signature.starts_with(b"7z\xbc\xaf\x27\x1c") {
        Some(Format::SevenZ)
    } else if signature.starts_with(b"Rar!\x1a\x07\x00")
        || signature.starts_with(b"Rar!\x1a\x07\x01\x00")
    {
        cfg!(feature = "rar").then_some(Format::Rar)
    } else {
        let stream = if signature.starts_with(b"\x1f\x8b") {
            Format::TarGz
        } else if signature.starts_with(b"BZh") {
            Format::TarBz2
        } else if signature.starts_with(b"\xfd7zXZ\x00") {
            Format::TarXz
        } else if signature.starts_with(b"\x28\xb5\x2f\xfd") {
            Format::TarZst
        } else {
            Format::Tar
        };
        // 压缩流本身不代表 tar。限制探测读取的压缩数据，只验证 tar 头。
        let input = file.take(1024 * 1024);
        let is_tar = if stream == Format::TarXz {
            probe_xz_tar(BufReader::new(input)).unwrap_or(false)
        } else {
            tar_stream(input, stream).is_ok_and(is_tar_stream)
        };
        is_tar.then_some(stream)
    };
    let by_name = path
        .file_name()
        .and_then(|name| archive_format(name.to_str()?));
    if let Ok(mut map) = DETECTED.write() {
        match format {
            Some(format) if Some(format) != by_name => {
                map.insert(path.to_path_buf(), format);
            }
            _ => {
                map.remove(path);
            }
        }
    }
    Ok(format)
}

fn is_tar_stream(mut reader: impl Read) -> bool {
    let mut block = [0; 512];
    if reader.read_exact(&mut block).is_err() {
        return false;
    }
    if block == [0; 512] {
        return reader.read_exact(&mut block).is_ok() && block == [0; 512];
    }
    valid_tar_header(&block)
}

fn valid_tar_header(block: &[u8; 512]) -> bool {
    let sum = block[..148]
        .iter()
        .chain(&block[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * u32::from(b' ');
    tar::Header::from_byte_slice(block)
        .cksum()
        .is_ok_and(|expected| expected == sum)
}

fn probe_xz_tar(mut input: impl BufRead) -> io::Result<bool> {
    use lzma_rust2::{Action, XzStream};

    // 用带字典内存上限的解码器，避免普通文件的探测被超大 XZ 字典拖垮。
    let mut decoder = XzStream::new_mem_limit(true, 128 * 1024);
    let mut output = [0; 1024];
    let mut written = 0;
    while written < output.len() {
        let available = input.fill_buf()?;
        let action = if available.is_empty() {
            Action::Finish
        } else {
            Action::Run
        };
        let result = decoder.process(available, &mut output[written..], action)?;
        if result.bytes_consumed == 0 && result.bytes_produced == 0 {
            break;
        }
        input.consume(result.bytes_consumed);
        written += result.bytes_produced;
        if written >= 512 && output[..512] != [0; 512] {
            break;
        }
    }
    Ok(is_tar_stream(&output[..written]))
}

/// 把路径拆成 (压缩包文件, 包内相对路径)。包内路径统一用 `/`，根为空串。
/// 路径不经过任何压缩包时返回 `None`。判定要碰磁盘：最短的那个"是文件且格式已知"
/// 的祖先就是包。
pub fn split_archive_path(path: &Path) -> Option<(PathBuf, String)> {
    locate(path).ok().map(|(archive, rel, _)| (archive, rel))
}

/// 拆路径并附带格式。
fn locate(path: &Path) -> io::Result<(PathBuf, String, Format)> {
    // 从根往下找第一个是文件的祖先——它下面的都不可能是真实目录
    let ancestors: Vec<&Path> = path.ancestors().collect();
    for anc in ancestors.iter().rev() {
        let Some(format) = known_archive_format(anc) else {
            continue;
        };
        if !anc.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(anc)
            .expect("ancestor is a path prefix")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        return Ok((anc.to_path_buf(), rel, format));
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))
}

/// 往 zip 里写条目时的压缩级别。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZipLevel {
    /// 不压缩，只存储：最快，适合本就压过的图片、视频。
    Store,
    Fast,
    /// deflate 的默认级别（6）。
    #[default]
    Normal,
    Best,
}

impl ZipLevel {
    fn options(self, o: SimpleFileOptions) -> SimpleFileOptions {
        match self {
            ZipLevel::Store => o.compression_method(zip::CompressionMethod::Stored),
            ZipLevel::Fast => o.compression_level(Some(1)),
            ZipLevel::Normal => o,
            ZipLevel::Best => o.compression_level(Some(9)),
        }
    }
}

/// 各个包的压缩级别（键是规范化后的包路径）。
///
/// 做成进程级登记而不是 `Vfs::create` 的参数：条目是复制引擎经通用的 `create_with`
/// 一个个写进去的，引擎不知道（也不该知道）目标是 zip。压缩对话框提交任务前登记一次，
/// 之后往这个包里写的条目都按它来；没登记的包按默认级别。
static ZIP_LEVELS: Mutex<Option<HashMap<String, ZipLevel>>> = Mutex::new(None);

fn level_key(archive: &Path) -> String {
    archive.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 登记往 `archive` 里写条目时用的压缩级别。
pub fn set_zip_level(archive: &Path, level: ZipLevel) {
    if let Ok(mut g) = ZIP_LEVELS.lock() {
        g.get_or_insert_with(HashMap::new)
            .insert(level_key(archive), level);
    }
}

fn zip_level(archive: &Path) -> ZipLevel {
    ZIP_LEVELS
        .lock()
        .ok()
        .and_then(|g| g.as_ref()?.get(&level_key(archive)).copied())
        .unwrap_or_default()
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
        // 名字来自不可信的包：带 `..` 段或盘符（`C:`、`x:stream`）的条目，拼到解压目标
        // 上会跑出目标目录（Zip Slip）。直接不收进索引，后面的复制、解压、预览都看不见它。
        if path
            .split('/')
            .any(|seg| seg == ".." || seg == "." || seg.contains(':'))
        {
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

/// zstd 的 `.zst` 允许把多个帧首尾相接，`tar | zstd` 分批写就会这样。ruzstd 的
/// `StreamingDecoder` 解完一帧就报 EOF，直接用会把后半个 tar 当成"文件到此为止"，
/// 表现是列表少一半条目而**不报错**——所以这里在帧边界上自己续下一帧。
struct ZstdFrames<R: Read> {
    /// 解完一帧后先取回底层 reader，再试着开下一帧；开不出来（真 EOF）就置空。
    inner: Option<ruzstd::decoding::StreamingDecoder<R, ruzstd::decoding::FrameDecoder>>,
}

impl<R: Read> ZstdFrames<R> {
    fn new(source: R) -> io::Result<Self> {
        let inner = ruzstd::decoding::StreamingDecoder::new(source).map_err(io::Error::other)?;
        Ok(Self { inner: Some(inner) })
    }
}

impl<R: Read> Read for ZstdFrames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(dec) = self.inner.as_mut() else {
                return Ok(0);
            };
            let n = dec.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            // 本帧读完：拿回底层流试下一帧，开不出来就是整个文件到头了。
            let source = self.inner.take().expect("上面刚判过非空").into_inner();
            self.inner = ruzstd::decoding::StreamingDecoder::new(source).ok();
            if self.inner.is_none() {
                return Ok(0);
            }
        }
    }
}

fn tar_reader(archive: &Path, fmt: Format) -> io::Result<Box<dyn Read>> {
    tar_stream(BufReader::new(File::open(archive)?), fmt)
}

fn tar_stream(f: impl Read + 'static, fmt: Format) -> io::Result<Box<dyn Read>> {
    Ok(match fmt {
        Format::Tar => Box::new(f),
        // Multi* 变体认"多个压缩流首尾相接"，`cat a.gz b.gz` 与 pigz 分块都会产生这种流。
        Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(f)),
        Format::TarBz2 => Box::new(bzip2::read::MultiBzDecoder::new(f)),
        // 第二个参数就是"允许多个 xz 流"。
        Format::TarXz => Box::new(lzma_rust2::XzReader::new(f, true)),
        Format::TarZst => Box::new(ZstdFrames::new(f)?),
        other => return Err(io::Error::other(format!("{} 不是 tar 家族", other.label()))),
    })
}

fn sevenz_err(e: sevenz_rust2::Error) -> io::Error {
    match e {
        sevenz_rust2::Error::Io(e, _) => e,
        other => io::Error::other(other.to_string()),
    }
}

fn index_7z(archive: &Path, c: &mut Collector) -> io::Result<()> {
    let reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(sevenz_err)?;
    for e in &reader.archive().files {
        // 没有 has_stream 的空条目在 7z 里既可能是空文件也可能是目录，看 is_directory 就够。
        let modified = e
            .has_last_modified_date
            .then(|| SystemTime::from(e.last_modified_date));
        c.push(&e.name, e.is_directory, e.size, modified);
    }
    Ok(())
}

fn read_7z_entry(archive: &Path, rel: &str) -> io::Result<Vec<u8>> {
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(sevenz_err)?;
    // 条目名照 7z 原样存（Windows 下常带 `\`），得按规范化后的名字回查原名。
    let raw = reader
        .archive()
        .files
        .iter()
        .find(|e| !e.is_directory && norm_name(&e.name) == rel)
        .map(|e| e.name.clone())
        .ok_or_else(|| not_found("包内没有该条目"))?;
    reader.read_file(&raw).map_err(sevenz_err)
}

// ---------- rar（只读；许可证不允许拿它做压缩器） ----------

/// DOS 时间戳（rar 与 zip 共用的那个 32 位格式）转本地时间。
#[cfg(feature = "rar")]
fn dos_time_to_system(dos: u32) -> Option<SystemTime> {
    use chrono::{Local, NaiveDate, TimeZone};
    let naive = NaiveDate::from_ymd_opt(
        1980 + ((dos >> 25) & 0x7f) as i32,
        (dos >> 21) & 0x0f,
        (dos >> 16) & 0x1f,
    )?
    .and_hms_opt((dos >> 11) & 0x1f, (dos >> 5) & 0x3f, (dos & 0x1f) * 2)?;
    Local
        .from_local_datetime(&naive)
        .single()
        .map(SystemTime::from)
}

#[cfg(feature = "rar")]
fn rar_err(e: unrar::error::UnrarError) -> io::Error {
    io::Error::other(e.to_string())
}

#[cfg(feature = "rar")]
fn index_rar(archive: &Path, c: &mut Collector) -> io::Result<()> {
    let list = unrar::Archive::new(&archive)
        .open_for_listing()
        .map_err(rar_err)?;
    for header in list {
        let header = header.map_err(rar_err)?;
        let is_dir = header.is_directory();
        let name = header.filename.to_string_lossy().into_owned();
        c.push(
            &name,
            is_dir,
            if is_dir { 0 } else { header.unpacked_size },
            dos_time_to_system(header.file_time),
        );
    }
    Ok(())
}

#[cfg(feature = "rar")]
fn read_rar_entry(archive: &Path, rel: &str) -> io::Result<Vec<u8>> {
    let mut cursor = unrar::Archive::new(&archive)
        .open_for_processing()
        .map_err(rar_err)?;
    // rar 是流式的：只能从头一个个头部走过去，要么 read 要么 skip，没有随机访问。
    while let Some(at_file) = cursor.read_header().map_err(rar_err)? {
        let entry = at_file.entry();
        let hit = !entry.is_directory() && norm_name(&entry.filename.to_string_lossy()) == rel;
        if hit {
            return at_file.read().map(|(data, _)| data).map_err(rar_err);
        }
        cursor = at_file.skip().map_err(rar_err)?;
    }
    Err(not_found("包内没有该条目"))
}

/// 关掉 `rar` feature 时的占位：正常路径进不来（[`archive_format`] 根本不认 `.rar`），
/// 留着是为了让 `match` 不必到处加 cfg。
#[cfg(not(feature = "rar"))]
fn rar_disabled<T>() -> io::Result<T> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "本次构建未启用 rar 支持",
    ))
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
    debug_assert!(fmt.is_tar());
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
            Format::SevenZ => index_7z(archive, &mut c)?,
            #[cfg(feature = "rar")]
            Format::Rar => index_rar(archive, &mut c)?,
            #[cfg(not(feature = "rar"))]
            Format::Rar => rar_disabled()?,
            _ => index_tar(archive, fmt, &mut c)?,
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
            Format::SevenZ => read_7z_entry(&archive, &rel)?,
            #[cfg(feature = "rar")]
            Format::Rar => read_rar_entry(&archive, &rel)?,
            #[cfg(not(feature = "rar"))]
            Format::Rar => rar_disabled()?,
            _ => read_tar_entry(&archive, fmt, &rel)?,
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
        let opts = zip_level(&archive).options(zip_options(modified, size_hint));
        w.start_file(rel, opts).map_err(zip_err)?;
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
        if crate::results::is_results(dir) {
            return crate::results::list(dir, show_hidden);
        }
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
    fn 内容探测后可浏览无后缀与错后缀的压缩包() {
        let dir = temp("archive-probe");
        let vfs = CompositeFs::new();
        let zip = dir.join("payload");
        std::fs::rename(make_zip(&dir), &zip).unwrap();
        assert_eq!(split_archive_path(&zip), None);
        assert_eq!(probe_archive(&zip).unwrap(), Some(Format::Zip));
        assert_eq!(names(&vfs, &zip), ["readme.txt", "src"]);
        assert_eq!(read_all(&vfs, &zip.join("src/main.rs")), "fn main() {}");

        for format in [
            Format::Tar,
            Format::TarGz,
            Format::TarBz2,
            Format::TarXz,
            Format::TarZst,
            Format::SevenZ,
        ] {
            let original = if format == Format::SevenZ {
                make_7z(&dir)
            } else {
                make_tar(&dir, format)
            };
            let disguised = dir.join(format!("{}.zip", format.label()));
            std::fs::rename(original, &disguised).unwrap();
            assert_eq!(probe_archive(&disguised).unwrap(), Some(format));
            assert_eq!(known_archive_format(&disguised), Some(format));
            assert_eq!(read_all(&vfs, &disguised.join("readme.txt")), "hello");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn 普通文件和单文件压缩流不当作压缩包() {
        let dir = temp("non-archive-probe");
        let path = dir.join("looks-like.zip");
        std::fs::write(&path, b"plain text").unwrap();
        assert_eq!(probe_archive(&path).unwrap(), None);

        let path = dir.join("compressed-text");
        let mut gzip = flate2::write::GzEncoder::new(
            File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        gzip.write_all(&[b'x'; 2048]).unwrap();
        drop(gzip.finish().unwrap());
        assert_eq!(probe_archive(&path).unwrap(), None);
        std::fs::remove_dir_all(dir).unwrap();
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
    fn zip_按登记的级别压缩() {
        let d = temp("ziplevel");
        let fs = CompositeFs::new();
        let data = vec![b'a'; 64 * 1024];
        let mut sizes = Vec::new();
        for (name, level) in [("store.zip", ZipLevel::Store), ("best.zip", ZipLevel::Best)] {
            let z = d.join(name);
            create_empty_zip(&z).unwrap();
            set_zip_level(&z, level);
            let mut w = fs.create(&z.join("a.txt")).unwrap();
            w.write_all(&data).unwrap();
            w.flush().unwrap();
            drop(w);
            assert_eq!(read_all(&fs, &z.join("a.txt")).len(), data.len());
            sizes.push(std::fs::metadata(&z).unwrap().len());
        }
        assert!(sizes[0] > data.len() as u64, "存储不压缩：{sizes:?}");
        assert!(sizes[1] < 4096, "最高级别把重复字节压得很小：{sizes:?}");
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

    /// tar 家族的样本：tar 那一层永远一样，只换外面那层压缩流。
    fn make_tar(dir: &Path, fmt: Format) -> PathBuf {
        let p = dir.join(format!("t.{}", fmt.label()));
        let f = File::create(&p).unwrap();
        let sink: Box<dyn Write> = match fmt {
            Format::Tar => Box::new(f),
            Format::TarGz => Box::new(flate2::write::GzEncoder::new(
                f,
                flate2::Compression::fast(),
            )),
            Format::TarBz2 => Box::new(bzip2::write::BzEncoder::new(f, bzip2::Compression::fast())),
            Format::TarXz => Box::new(
                lzma_rust2::XzWriter::new(f, lzma_rust2::XzOptions::with_preset(1)).unwrap(),
            ),
            // ruzstd 只有"整块压进 Vec"的编码入口，样本才几百字节，先攒后写就够。
            Format::TarZst => Box::new(ZstdSink {
                raw: Vec::new(),
                out: Some(f),
            }),
            other => panic!("{other:?} 不是 tar 家族"),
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
        drop(sink);
        p
    }

    /// 攒够再一次压完写盘。`flush` 就是收尾，因为 `tar::Builder` 结束时只会 flush。
    struct ZstdSink {
        raw: Vec<u8>,
        out: Option<File>,
    }

    impl Write for ZstdSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.raw.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let Some(mut f) = self.out.take() else {
                return Ok(());
            };
            let packed = ruzstd::encoding::compress_to_vec(
                &self.raw[..],
                ruzstd::encoding::CompressionLevel::Fastest,
            );
            f.write_all(&packed)?;
            f.flush()
        }
    }

    /// 只读格式的写入必须是"明确拒绝"：Unsupported + 带格式名的中文说明，
    /// 不能默默成功、也不能 panic。
    fn assert_read_only(fs: &dyn Vfs, archive: &Path, label: &str) {
        let err = fs
            .create(&archive.join("n.txt"))
            .err()
            .expect("只读格式必须拒绝写入");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{label}");
        let msg = err.to_string();
        assert!(
            msg.contains(label) && msg.contains("只读"),
            "{label}: {msg}"
        );
        for e in [
            fs.remove_file(&archive.join("readme.txt")).unwrap_err(),
            fs.remove_dir(&archive.join("src")).unwrap_err(),
            fs.mkdir(&archive.join("d")).unwrap_err(),
            fs.rename(&archive.join("readme.txt"), &archive.join("r2.txt"))
                .unwrap_err(),
        ] {
            assert_eq!(e.kind(), io::ErrorKind::Unsupported, "{label}: {e}");
        }
    }

    #[test]
    fn tar_家族只读() {
        let d = temp("tar");
        let fs = CompositeFs::new();
        for fmt in [
            Format::Tar,
            Format::TarGz,
            Format::TarBz2,
            Format::TarXz,
            Format::TarZst,
        ] {
            let t = make_tar(&d, fmt);
            let label = fmt.label();
            assert_eq!(names(&fs, &t), vec!["readme.txt", "src"], "{label}");
            assert_eq!(names(&fs, &t.join("src/sub")), vec!["x.rs"], "{label}");
            assert_eq!(read_all(&fs, &t.join("readme.txt")), "hello", "{label}");
            assert_eq!(read_all(&fs, &t.join("src/sub/x.rs")), "x", "{label}");
            let md = fs.metadata(&t.join("readme.txt")).unwrap();
            assert_eq!(md.size, 5, "{label}");
            assert_eq!(
                md.modified
                    .unwrap()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                1_600_000_000,
                "{label}"
            );
            assert_read_only(&fs, &t, label);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    fn make_7z(dir: &Path) -> PathBuf {
        let p = dir.join("t.7z");
        let mut w = sevenz_rust2::ArchiveWriter::create(&p).unwrap();
        let mut e = sevenz_rust2::ArchiveEntry::new_file("readme.txt");
        e.has_last_modified_date = true;
        e.last_modified_date = (UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .try_into()
            .unwrap();
        w.push_archive_entry(e, Some(&b"hello"[..])).unwrap();
        // 不写 src / src/sub 的目录项，靠 Collector 补出来
        w.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("src/sub/x.rs"),
            Some(&b"x"[..]),
        )
        .unwrap();
        w.finish().unwrap();
        p
    }

    #[test]
    fn sevenz_只读() {
        let d = temp("7z");
        let z = make_7z(&d);
        let fs = CompositeFs::new();
        assert_eq!(names(&fs, &z), vec!["readme.txt", "src"]);
        assert_eq!(names(&fs, &z.join("src")), vec!["sub"]);
        assert_eq!(read_all(&fs, &z.join("readme.txt")), "hello");
        assert_eq!(read_all(&fs, &z.join("src/sub/x.rs")), "x");
        let md = fs.metadata(&z.join("readme.txt")).unwrap();
        assert_eq!(md.size, 5);
        assert_eq!(
            md.modified
                .unwrap()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            1_600_000_000
        );
        assert!(fs.metadata(&z.join("src/sub")).unwrap().is_dir);
        assert!(fs.open_read(&z.join("nope.txt")).is_err());
        assert_read_only(&fs, &z, "7z");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ---------- rar 样本：现搭一个最小 RAR5 ----------
    //
    // 没有任何自由软件能"创建" rar（unrar 的许可证禁止反推压缩算法），所以这里不去调压缩器，
    // 而是按 RAR5 规范手工拼一个只用 store（不压缩）的包：签名 + 主头 + 文件头 + 结束头。
    // 这样测试既不用往仓库塞二进制样本，也不碰许可证红线。

    /// RAR5 的变长整数：小端 7 位一组，最高位为 1 表示还有后续字节。
    #[cfg(feature = "rar")]
    fn rar_vint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    /// 一个块 = CRC32 + 头长度(vint) + 头内容。CRC 覆盖"头长度字段起、到头结束"。
    #[cfg(feature = "rar")]
    fn rar_block(body: &[u8], out: &mut Vec<u8>) {
        let mut hdr = Vec::new();
        rar_vint(body.len() as u64, &mut hdr);
        hdr.extend_from_slice(body);
        let mut crc = flate2::Crc::new();
        crc.update(&hdr);
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&hdr);
    }

    #[cfg(feature = "rar")]
    fn rar_file_block(name: &str, data: &[u8], is_dir: bool, out: &mut Vec<u8>) {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let mut body = vec![0x02]; // 头类型 2 = 文件头
        rar_vint(0x0002, &mut body); // 头标志：后面跟着数据区
        rar_vint(data.len() as u64, &mut body); // 数据区长度（store，等于原始长度）
                                                // 文件标志：bit0 目录、bit1 带 mtime、bit2 带 CRC32
        rar_vint(if is_dir { 0x0001 } else { 0x0002 | 0x0004 }, &mut body);
        rar_vint(data.len() as u64, &mut body); // 解压后大小
        rar_vint(if is_dir { 0x10 } else { 0x20 }, &mut body); // Windows 文件属性
        if !is_dir {
            // mtime：DOS 时间戳。2020-01-01 00:00:00 → 年差 40。
            let dos: u32 = (40 << 25) | (1 << 21) | (1 << 16);
            body.extend_from_slice(&dos.to_le_bytes());
            body.extend_from_slice(&crc.sum().to_le_bytes());
        }
        rar_vint(0, &mut body); // 压缩信息：版本 0 + 方法 0（store）
        rar_vint(0, &mut body); // 来源系统：0 = Windows
        rar_vint(name.len() as u64, &mut body);
        body.extend_from_slice(name.as_bytes());
        rar_block(&body, out);
        out.extend_from_slice(data);
    }

    #[cfg(feature = "rar")]
    fn make_rar(dir: &Path) -> PathBuf {
        let mut buf = b"Rar!\x1a\x07\x01\x00".to_vec(); // RAR5 签名
        rar_block(&[0x01, 0x00, 0x00], &mut buf); // 主头：类型 1，无标志，无归档标志
        rar_file_block("readme.txt", b"hello", false, &mut buf);
        rar_file_block("src", b"", true, &mut buf);
        rar_file_block("src/sub/x.rs", b"x", false, &mut buf);
        rar_block(&[0x05, 0x04, 0x00], &mut buf); // 结束头：类型 5
        let p = dir.join("t.rar");
        std::fs::write(&p, &buf).unwrap();
        p
    }

    #[cfg(feature = "rar")]
    #[test]
    fn rar_只读() {
        let d = temp("rar");
        let r = make_rar(&d);
        let fs = CompositeFs::new();
        assert_eq!(names(&fs, &r), vec!["readme.txt", "src"]);
        assert!(fs.metadata(&r.join("src")).unwrap().is_dir);
        // src/sub 包里没有显式条目，靠 Collector 补
        assert_eq!(names(&fs, &r.join("src")), vec!["sub"]);
        assert_eq!(read_all(&fs, &r.join("readme.txt")), "hello");
        assert_eq!(read_all(&fs, &r.join("src/sub/x.rs")), "x");
        assert_eq!(fs.metadata(&r.join("readme.txt")).unwrap().size, 5);
        assert!(fs.open_read(&r.join("nope.txt")).is_err());
        assert_read_only(&fs, &r, "rar");
        let without_extension = d.join("payload");
        std::fs::rename(r, &without_extension).unwrap();
        assert_eq!(
            probe_archive(&without_extension).unwrap(),
            Some(Format::Rar)
        );
        assert_eq!(read_all(&fs, &without_extension.join("src/sub/x.rs")), "x");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 多帧 `.tar.zst`：`zstd --rsyncable`、`cat a.zst b.zst`、分块写出的包都是这种。
    ///
    /// 没有续帧处理时错在哪：`ruzstd` 的 `StreamingDecoder` 解完**第一帧**就报 EOF，
    /// tar 那层于是以为包到头了——列表只剩前半截，而且**不报任何错**。
    /// 这里把两个独立压缩的 zstd 流首尾相接，断言两半的条目都能列出来、内容都读得到。
    #[test]
    fn 多帧_tar_zst_不被截断() {
        use std::io::Write;
        let d = temp("zst-multi");
        // 先造一个正常的单帧包，把它的 tar 字节切成两半、各自压一帧再接起来
        let src = make_tar(&d, Format::TarZst);
        let packed = std::fs::read(&src).unwrap();
        let mut raw = Vec::new();
        ZstdFrames::new(&packed[..])
            .unwrap()
            .read_to_end(&mut raw)
            .unwrap();
        assert!(raw.len() > 2048, "tar 应有多个块，才切得开");
        // 按 512 字节的 tar 块边界切，两半各自是合法的 tar 片段拼接
        let cut = raw.len() / 512 / 2 * 512;
        let mut out = Vec::new();
        for part in [&raw[..cut], &raw[cut..]] {
            out.extend_from_slice(&ruzstd::encoding::compress_to_vec(
                part,
                ruzstd::encoding::CompressionLevel::Fastest,
            ));
        }
        let multi = d.join("multi.tar.zst");
        File::create(&multi).unwrap().write_all(&out).unwrap();

        // 两帧拼起来的内容必须与原始 tar 逐字节一致
        let mut back = Vec::new();
        ZstdFrames::new(&out[..])
            .unwrap()
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, raw, "多帧解出来应当与单帧一致，不能在帧边界截断");

        // 走完整的 vfs 路径：条目与内容都在
        let fs = CompositeFs::new();
        assert_eq!(names(&fs, &multi), vec!["readme.txt", "src"]);
        assert_eq!(read_all(&fs, &multi.join("readme.txt")), "hello");
        assert_eq!(read_all(&fs, &multi.join("src/sub/x.rs")), "x");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 压缩包扩展名判定() {
        assert_eq!(archive_format("a.ZIP"), Some(Format::Zip));
        assert_eq!(archive_format("lib.jar"), Some(Format::Zip));
        assert_eq!(archive_format("x.tar"), Some(Format::Tar));
        assert_eq!(archive_format("x.tar.gz"), Some(Format::TarGz));
        assert_eq!(archive_format("x.TGZ"), Some(Format::TarGz));
        assert_eq!(archive_format("x.tar.bz2"), Some(Format::TarBz2));
        assert_eq!(archive_format("x.TBZ2"), Some(Format::TarBz2));
        assert_eq!(archive_format("x.tar.xz"), Some(Format::TarXz));
        assert_eq!(archive_format("x.txz"), Some(Format::TarXz));
        assert_eq!(archive_format("x.tar.zst"), Some(Format::TarZst));
        assert_eq!(archive_format("x.tzst"), Some(Format::TarZst));
        assert_eq!(archive_format("x.7Z"), Some(Format::SevenZ));
        // 单独的 .bz2 / .xz / .zst 是单文件压缩，不是包，进不去
        assert_eq!(archive_format("a.bz2"), None);
        assert_eq!(archive_format("a.xz"), None);
        assert_eq!(archive_format("a.zst"), None);
        assert_eq!(
            archive_format("x.RAR"),
            cfg!(feature = "rar").then_some(Format::Rar)
        );
        assert_eq!(archive_format("a.txt"), None);
        assert_eq!(archive_format("zip"), None);
        assert_eq!(archive_format("a.gz"), None);
        assert!(!is_archive_name("tar"));
        assert_eq!(norm_name("./a\\b/"), "a/b");
        assert_eq!(norm_name("/x"), "x");
    }

    #[test]
    fn 跑出目录的条目名不进索引() {
        let mut c = Collector::default();
        for raw in [
            "ok/a.txt",
            "../evil.txt",
            "ok/../../evil2",
            "C:/x",
            "a/./b",
            "s:ads",
        ] {
            c.push(raw, false, 1, None);
        }
        let names: Vec<_> = c.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, vec!["ok", "ok/a.txt"]);
    }
}
