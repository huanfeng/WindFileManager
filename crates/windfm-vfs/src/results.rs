//! 搜索结果当作一个虚拟目录（TC 的「送到面板」）。
//!
//! 一组结果登记后得到一条形如 `\\?\WindFM-Results\3` 的路径，面板照常导航过去、经
//! [`crate::Vfs::list`] 列出。列出的每一项**名字就是它的完整路径**：面板到处用
//! `目录.join(名字)` 拼操作对象，而 `join` 一个绝对路径的结果就是那个绝对路径，于是
//! 复制、移动、删除、打开、进入子目录都直接落到真实文件上，不用逐处改造。
//!
//! 这条路径不对应任何磁盘位置（`\\?\` 前缀之后的名字不是盘也不是共享），误交给本地
//! 文件系统也只会报"找不到"，不会碰到真实文件。登记表只在本次运行里有效，重启后
//! 会话里的这条路径会回退到主目录。

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use windfm_core::Entry;

const ROOT: &str = r"\\?\WindFM-Results\";
/// 最多留几组：每组只是一串路径，留多了也无妨，但没必要无限长。
const KEEP: usize = 32;

struct Set {
    label: String,
    paths: Vec<PathBuf>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static SETS: Mutex<Option<HashMap<u64, Set>>> = Mutex::new(None);

/// 登记一组结果，返回它的虚拟目录路径。`label` 是地址栏 / 标签上给人看的名字。
pub fn register(label: impl Into<String>, paths: Vec<PathBuf>) -> PathBuf {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut g = SETS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.insert(
        id,
        Set {
            label: label.into(),
            paths,
        },
    );
    if map.len() > KEEP {
        let oldest = id.saturating_sub(KEEP as u64);
        map.retain(|k, _| *k > oldest);
    }
    PathBuf::from(format!("{ROOT}{id}"))
}

fn id_of(p: &Path) -> Option<u64> {
    p.to_str()?
        .strip_prefix(ROOT)?
        .trim_end_matches('\\')
        .parse()
        .ok()
}

/// 是不是一条结果虚拟目录的路径（不论是否还登记着）。
pub fn is_results(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.starts_with(ROOT))
}

/// 给人看的名字；没登记（重启后、被挤掉了）返回 `None`。
pub fn label(p: &Path) -> Option<String> {
    let id = id_of(p)?;
    let g = SETS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()?.get(&id).map(|s| s.label.clone())
}

/// 在面板里改了名：把登记的路径换成新的，否则重列时这一项就因"已经不在"而消失了。
/// 改的是目录时，登记在它下面的路径一并换前缀。
pub fn rename(dir: &Path, from: &Path, to: &Path) {
    let Some(id) = id_of(dir) else {
        return;
    };
    let mut g = SETS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(set) = g.as_mut().and_then(|m| m.get_mut(&id)) else {
        return;
    };
    for p in &mut set.paths {
        if let Ok(rest) = p.strip_prefix(from) {
            // `join("")` 会在末尾多一个分隔符（`c.txt\`），文件就读不到了
            *p = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
        }
    }
}

/// 列出：逐个重新读元数据，已经不在的（删掉了、挪走了）不列。顺序保持登记时的顺序，
/// 面板再按自己的排序排。
///
/// 不按面板的「显示隐藏」再筛：要不要隐藏项，搜索时已经按搜索窗的条件定过了，
/// 送到面板后再丢掉一部分只会让人对不上数。
pub(crate) fn list(dir: &Path, _show_hidden: bool) -> io::Result<Vec<Entry>> {
    let paths = {
        let g = SETS.lock().unwrap_or_else(|e| e.into_inner());
        id_of(dir)
            .and_then(|id| g.as_ref()?.get(&id).map(|s| s.paths.clone()))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "这组搜索结果已失效，请重新搜索")
            })?
    };
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let name = p.to_string_lossy().into_owned();
        if let Some(e) = crate::local::entry_of(&p, name, &md) {
            out.push(e);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 登记_列出_名字是完整路径() {
        let d = std::env::temp_dir().join(format!("windfm-results-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), b"xy").unwrap();
        let gone = d.join("gone.txt");
        let v = register("*.txt", vec![d.join("a.txt"), d.join("sub"), gone]);
        assert!(is_results(&v));
        assert!(!is_results(&d));
        assert_eq!(label(&v).as_deref(), Some("*.txt"));
        let es = list(&v, true).unwrap();
        assert_eq!(es.len(), 2, "不在了的不列");
        assert_eq!(es[0].name, d.join("a.txt").to_string_lossy());
        assert_eq!(es[0].size, Some(2));
        assert!(es[1].is_dir_like());
        assert_eq!(
            v.join(&es[0].name),
            d.join("a.txt"),
            "join 完整路径即得真实路径"
        );
        assert!(list(Path::new(r"\\?\WindFM-Results\999999"), true).is_err());

        // 改名：登记的路径跟着换，目录改名连带其下的项
        std::fs::rename(d.join("sub"), d.join("sub2")).unwrap();
        rename(&v, &d.join("sub"), &d.join("sub2"));
        let es = list(&v, true).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(es[1].name, d.join("sub2").to_string_lossy());
        std::fs::rename(d.join("a.txt"), d.join("b.txt")).unwrap();
        rename(&v, &d.join("a.txt"), &d.join("b.txt"));
        let es = list(&v, true).unwrap();
        assert_eq!(es[0].name, d.join("b.txt").to_string_lossy(), "文件改名");
        let _ = std::fs::remove_dir_all(&d);
    }
}
