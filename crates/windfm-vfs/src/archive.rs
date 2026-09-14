//! 压缩包当目录：`C:\a.zip\src\main.rs` 这样的路径由本模块解释。
//!
//! 第一版只读 zip 家族（zip / jar / apk / epub …）。中央目录只解析一次并按文件的
//! (修改时间, 大小) 缓存；读取条目时整体解压进内存——面板预览与"复制出来"够用，
//! 超大条目的流式解压留给后续。写入（往包里复制、包内删除）暂不支持，返回
//! `Unsupported`，操作引擎会把它当普通错误报给用户。

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use windfm_core::{Attrs, Entry, EntryKind};

use crate::{Meta, Vfs};

/// 按扩展名判断"这是个可进入的压缩包"。
pub fn is_archive_name(name: &str) -> bool {
    let ext = windfm_core::entry::split_ext(name).1.to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "zip" | "jar" | "war" | "ear" | "apk" | "ipa" | "nupkg" | "epub" | "xpi" | "whl" | "vsix"
    )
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

#[derive(Clone, Debug)]
struct ZipEntry {
    /// 包内路径，`/` 分隔，目录不带尾 `/`。
    path: String,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

struct ZipIndex {
    entries: Vec<ZipEntry>,
    /// 缓存键：文件改了就重读。
    stamp: (Option<SystemTime>, u64),
}

#[derive(Default)]
pub struct ArchiveFs {
    cache: Mutex<HashMap<PathBuf, Arc<ZipIndex>>>,
}

fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "压缩包内暂不支持写入")
}

fn zip_err(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

fn to_system_time(dt: zip::DateTime) -> Option<SystemTime> {
    use chrono::{Local, NaiveDate, TimeZone};
    let naive = NaiveDate::from_ymd_opt(dt.year() as i32, dt.month() as u32, dt.day() as u32)?
        .and_hms_opt(dt.hour() as u32, dt.minute() as u32, dt.second() as u32)?;
    // zip 里的时间是本地时间（DOS 时间戳）
    Local
        .from_local_datetime(&naive)
        .single()
        .map(SystemTime::from)
}

impl ArchiveFs {
    fn index(&self, archive: &Path) -> io::Result<Arc<ZipIndex>> {
        let md = std::fs::metadata(archive)?;
        let stamp = (md.modified().ok(), md.len());
        if let Some(idx) = self.cache.lock().unwrap().get(archive) {
            if idx.stamp == stamp {
                return Ok(idx.clone());
            }
        }
        let f = std::fs::File::open(archive)?;
        let mut za = zip::ZipArchive::new(io::BufReader::new(f)).map_err(zip_err)?;
        let mut entries = Vec::with_capacity(za.len());
        let mut seen_dirs = std::collections::HashSet::new();
        for i in 0..za.len() {
            let Ok(file) = za.by_index_raw(i) else {
                continue;
            };
            let raw = file.name().replace('\\', "/");
            let is_dir = file.is_dir() || raw.ends_with('/');
            let path = raw.trim_end_matches('/').to_string();
            if path.is_empty() {
                continue;
            }
            // 有些打包器不写目录项：把每个文件的各级父目录都补出来
            let mut parent = path.as_str();
            while let Some(i) = parent.rfind('/') {
                parent = &parent[..i];
                if !seen_dirs.insert(parent.to_string()) {
                    break;
                }
                entries.push(ZipEntry {
                    path: parent.to_string(),
                    is_dir: true,
                    size: 0,
                    modified: None,
                });
            }
            if is_dir && !seen_dirs.insert(path.clone()) {
                continue;
            }
            entries.push(ZipEntry {
                path,
                is_dir,
                size: file.size(),
                modified: file.last_modified().and_then(to_system_time),
            });
        }
        let idx = Arc::new(ZipIndex { entries, stamp });
        self.cache
            .lock()
            .unwrap()
            .insert(archive.to_path_buf(), idx.clone());
        Ok(idx)
    }

    fn find<'a>(idx: &'a ZipIndex, rel: &str) -> Option<&'a ZipEntry> {
        idx.entries.iter().find(|e| e.path == rel)
    }
}

impl Vfs for ArchiveFs {
    fn list(&self, dir: &Path, _show_hidden: bool) -> io::Result<Vec<Entry>> {
        let (archive, rel) = split_archive_path(dir)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))?;
        let idx = self.index(&archive)?;
        if !rel.is_empty() && !Self::find(&idx, &rel).is_some_and(|e| e.is_dir) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "包内没有该目录"));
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
        let (archive, rel) = split_archive_path(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))?;
        let idx = self.index(&archive)?;
        if rel.is_empty() {
            return Ok(Meta {
                is_dir: true,
                is_symlink: false,
                size: 0,
                modified: idx.stamp.0,
                attrs: Attrs::default(),
            });
        }
        let e = Self::find(&idx, &rel)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "包内没有该条目"))?;
        Ok(Meta {
            is_dir: e.is_dir,
            is_symlink: false,
            size: e.size,
            modified: e.modified,
            attrs: Attrs::default(),
        })
    }

    fn mkdir(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }
    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(unsupported())
    }
    fn remove_file(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }
    fn remove_dir(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        let (archive, rel) = split_archive_path(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "不是压缩包路径"))?;
        let f = std::fs::File::open(&archive)?;
        let mut za = zip::ZipArchive::new(io::BufReader::new(f)).map_err(zip_err)?;
        // 条目名可能带 `\`（Windows 打的包），按规范化后的名字找下标
        let idx = (0..za.len())
            .find(|&i| {
                za.by_index_raw(i)
                    .map(|f| f.name().replace('\\', "/").trim_end_matches('/') == rel)
                    .unwrap_or(false)
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "包内没有该条目"))?;
        let mut file = za.by_index(idx).map_err(zip_err)?;
        let mut buf = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut buf)?;
        Ok(Box::new(io::Cursor::new(buf)))
    }

    fn create(&self, _path: &Path) -> io::Result<Box<dyn Write + Send>> {
        Err(unsupported())
    }
    fn set_modified(&self, _path: &Path, _time: SystemTime) -> io::Result<()> {
        Ok(())
    }
}

/// 本地 + 压缩包的组合：路径经过压缩包就交给 [`ArchiveFs`]，否则本地。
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
        if split_archive_path(path).is_some() {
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
        self.pick(dir).list(dir, show_hidden)
    }
    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        self.pick(path).metadata(path)
    }
    fn mkdir(&self, path: &Path) -> io::Result<()> {
        self.pick(path).mkdir(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if split_archive_path(from).is_some() || split_archive_path(to).is_some() {
            return Err(unsupported());
        }
        self.local.rename(from, to)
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
    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        self.pick(path).set_modified(path, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_zip(dir: &Path) -> PathBuf {
        let p = dir.join("t.zip");
        let f = std::fs::File::create(&p).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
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

    #[test]
    fn 拆分路径与列目录() {
        let d = std::env::temp_dir().join(format!("windfm-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let z = make_zip(&d);
        assert_eq!(split_archive_path(&d), None);
        let (a, rel) = split_archive_path(&z.join("src").join("main.rs")).unwrap();
        assert_eq!(a, z);
        assert_eq!(rel, "src/main.rs");
        assert_eq!(split_archive_path(&z).unwrap().1, "");

        let fs = CompositeFs::new();
        let root = fs.list(&z, true).unwrap();
        let mut names: Vec<&str> = root.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["readme.txt", "src"]);
        assert!(root.iter().find(|e| e.name == "src").unwrap().is_dir_like());
        let src = fs.list(&z.join("src"), true).unwrap();
        let mut n2: Vec<&str> = src.iter().map(|e| e.name.as_str()).collect();
        n2.sort();
        assert_eq!(n2, vec!["main.rs", "sub"]);
        assert!(fs.metadata(&z.join("src").join("sub")).unwrap().is_dir);
        assert!(fs.list(&z.join("nope"), true).is_err());

        let mut r = fs.open_read(&z.join("readme.txt")).unwrap();
        let mut s = String::new();
        r.read_to_string(&mut s).unwrap();
        assert_eq!(s, "hello zip");
        assert!(fs.create(&z.join("new.txt")).is_err(), "包内写入应报不支持");
        // 本地路径照常走本地
        assert!(fs.list(&d, true).unwrap().iter().any(|e| e.name == "t.zip"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 压缩包扩展名判定() {
        assert!(is_archive_name("a.ZIP"));
        assert!(is_archive_name("lib.jar"));
        assert!(!is_archive_name("a.txt"));
        assert!(!is_archive_name("zip"));
    }
}
