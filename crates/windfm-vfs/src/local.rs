//! 本地文件系统 provider。

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use windfm_core::{Attrs, Entry, EntryKind};

use crate::{Meta, Vfs};

pub struct LocalFs;

/// 从 `std::fs::Metadata` 取平台属性位。
fn attrs_of(md: &fs::Metadata, name: &str) -> Attrs {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // 名字只在 Unix 侧参与判定（点文件）；Windows 用属性位。
        let _ = name;
        let a = md.file_attributes();
        Attrs {
            hidden: a & 0x2 != 0,
            system: a & 0x4 != 0,
            readonly: a & 0x1 != 0,
        }
    }
    #[cfg(not(windows))]
    {
        Attrs {
            hidden: name.starts_with('.'),
            system: false,
            readonly: md.permissions().readonly(),
        }
    }
}

/// 由不跟随链接的元数据（`symlink_metadata` / `DirEntry::metadata`）组一条 [`Entry`]。
/// `name` 由调用方定：普通目录里是文件名，搜索结果里是完整路径。
pub(crate) fn entry_of(path: &Path, name: String, md: &fs::Metadata) -> Option<Entry> {
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let attrs = attrs_of(md, &base);
    let ft = md.file_type();
    let kind = if ft.is_symlink() {
        let to_dir = fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
        EntryKind::Symlink { to_dir }
    } else if ft.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let size = match kind {
        EntryKind::File | EntryKind::Symlink { to_dir: false } => Some(md.len()),
        _ => None,
    };
    Some(Entry {
        name,
        kind,
        size,
        modified: md.modified().ok(),
        created: md.created().ok(),
        attrs,
    })
}

impl Vfs for LocalFs {
    fn list(&self, dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
        let rd = fs::read_dir(dir)?;
        let mut out = Vec::new();
        for de in rd {
            // 单个条目读不出来（权限、竞态删除）不该让整个目录列不出来。
            let Ok(de) = de else { continue };
            let name = de.file_name().to_string_lossy().into_owned();
            if name == "." || name == ".." {
                continue;
            }
            // DirEntry::metadata 不跟随符号链接：Windows 直接用目录枚举带回的数据，零额外
            // 系统调用；Unix 是 lstat。
            let Ok(md) = de.metadata() else { continue };
            let Some(e) = entry_of(&de.path(), name, &md) else {
                continue;
            };
            if !show_hidden && (e.attrs.hidden || e.attrs.system) {
                continue;
            }
            out.push(e);
        }
        Ok(out)
    }

    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        let md = fs::symlink_metadata(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Meta {
            is_dir: md.is_dir(),
            is_symlink: md.file_type().is_symlink(),
            size: md.len(),
            modified: md.modified().ok(),
            attrs: attrs_of(&md, &name),
        })
    }

    fn mkdir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        // 只读文件直接删会被拒；用户已经确认过删除，替他把只读位去掉。
        if let Err(e) = fs::remove_file(path) {
            if e.kind() == io::ErrorKind::PermissionDenied {
                if let Ok(md) = fs::metadata(path) {
                    let mut p = md.permissions();
                    if p.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        p.set_readonly(false);
                        let _ = fs::set_permissions(path, p);
                        return fs::remove_file(path);
                    }
                }
            }
            return Err(e);
        }
        Ok(())
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(fs::File::open(path)?))
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        Ok(Box::new(fs::File::create(path)?))
    }

    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        let mut o = fs::OpenOptions::new();
        o.write(true);
        // Windows 上目录句柄要带 FILE_FLAG_BACKUP_SEMANTICS 才开得出来，否则复制目录
        // 之后补它的修改时间会以"拒绝访问"静默失败；访问权只要 FILE_WRITE_ATTRIBUTES，
        // 不要 GENERIC_WRITE——SMB 共享与收紧的 ACL 下后者会被拒。
        #[cfg(windows)]
        if path.is_dir() {
            use std::os::windows::fs::OpenOptionsExt;
            o.access_mode(0x0100); // FILE_WRITE_ATTRIBUTES
            o.custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS
        }
        let f = o.open(path)?;
        f.set_modified(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-vfs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 列目录带类型与大小() {
        let d = temp("list");
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(d.join("a.txt"), b"hello").unwrap();
        let v = LocalFs.list(&d, true).unwrap();
        let a = v.iter().find(|e| e.name == "a.txt").unwrap();
        assert_eq!(a.kind, EntryKind::File);
        assert_eq!(a.size, Some(5));
        assert!(a.modified.is_some());
        let s = v.iter().find(|e| e.name == "sub").unwrap();
        assert_eq!(s.kind, EntryKind::Dir);
        assert_eq!(s.size, None);
        assert!(v.iter().all(|e| e.name != ".."), "列目录不含 ..");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 只读文件也能删() {
        let d = temp("ro");
        let f = d.join("ro.txt");
        fs::write(&f, b"x").unwrap();
        let mut p = fs::metadata(&f).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&f, p).unwrap();
        LocalFs.remove_file(&f).unwrap();
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&d);
    }
}
