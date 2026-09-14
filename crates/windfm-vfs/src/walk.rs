//! 目录遍历：容量统计与操作前的扫描共用。
//!
//! 这是设计里的 `FastWalk` 底座（全平台兜底）；MFT 索引与 Everything IPC 作为更快的
//! 策略后续加在它之上。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Vfs;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirStats {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
}

/// 递归统计。`cancel` 置位后尽快返回 `Interrupted`。读不到的子目录跳过（计入 `dirs`
/// 但不深入），与资源管理器"部分目录无权限"时的表现一致。符号链接不跟随。
pub fn dir_stats(vfs: &dyn Vfs, path: &Path, cancel: &AtomicBool) -> io::Result<DirStats> {
    let mut st = DirStats::default();
    let mut stack: Vec<PathBuf> = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let Ok(entries) = vfs.list(&dir, true) else {
            continue;
        };
        for e in entries {
            match e.kind {
                windfm_core::EntryKind::Dir => {
                    st.dirs += 1;
                    stack.push(dir.join(&e.name));
                }
                _ => {
                    st.files += 1;
                    st.bytes += e.size.unwrap_or(0);
                }
            }
        }
    }
    Ok(st)
}

/// 扫描结果里的一项：复制/删除前把整棵树摊平，进度与冲突检查都按它来。
#[derive(Clone, Debug)]
pub struct WalkItem {
    /// 相对于扫描根的**父**目录的路径（根条目本身是 `name`）。
    pub rel: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

/// 把 `root`（文件或目录）展开成先序列表：目录在其内容之前。删除时倒序即自底向上。
pub fn walk(vfs: &dyn Vfs, root: &Path, cancel: &AtomicBool) -> io::Result<Vec<WalkItem>> {
    let name = PathBuf::from(root.file_name().unwrap_or(root.as_os_str()));
    let md = vfs.metadata(root)?;
    let mut out = vec![WalkItem {
        rel: name.clone(),
        is_dir: md.is_dir && !md.is_symlink,
        size: if md.is_dir { 0 } else { md.size },
        modified: md.modified,
    }];
    if !(md.is_dir && !md.is_symlink) {
        return Ok(out);
    }
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(root.to_path_buf(), name)];
    while let Some((abs, rel)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let entries = vfs.list(&abs, true)?;
        // 子目录压栈会倒序弹出；为让结果稳定可读，按名字反着压。
        let mut dirs = Vec::new();
        for e in entries {
            let r = rel.join(&e.name);
            let is_dir = e.kind == windfm_core::EntryKind::Dir;
            out.push(WalkItem {
                rel: r.clone(),
                is_dir,
                size: e.size.unwrap_or(0),
                modified: e.modified,
            });
            if is_dir {
                dirs.push((abs.join(&e.name), r));
            }
        }
        dirs.reverse();
        stack.extend(dirs);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn 统计与展开() {
        let d = std::env::temp_dir().join(format!("windfm-walk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::write(d.join("a/1.txt"), b"12345").unwrap();
        fs::write(d.join("a/b/2.txt"), b"123").unwrap();
        let vfs = crate::local();
        let cancel = AtomicBool::new(false);
        let st = dir_stats(vfs.as_ref(), &d.join("a"), &cancel).unwrap();
        assert_eq!(
            st,
            DirStats {
                bytes: 8,
                files: 2,
                dirs: 1
            }
        );
        let items = walk(vfs.as_ref(), &d.join("a"), &cancel).unwrap();
        let rels: Vec<String> = items
            .iter()
            .map(|i| i.rel.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(rels[0], "a");
        assert!(rels.contains(&"a/b".to_string()));
        assert!(rels.contains(&"a/b/2.txt".to_string()));
        // 目录在其内容之前
        let ib = rels.iter().position(|r| r == "a/b").unwrap();
        let i2 = rels.iter().position(|r| r == "a/b/2.txt").unwrap();
        assert!(ib < i2);
        cancel.store(true, Ordering::Relaxed);
        assert!(dir_stats(vfs.as_ref(), &d, &cancel).is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
