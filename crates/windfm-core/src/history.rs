//! 每个标签页的前进 / 后退栈。
//!
//! 每一站除了目录还记着**离开时光标停在哪个名字上**：后退 / 前进回到那个目录时把
//! 光标放回去，和进子目录再 Backspace 回来光标落在那个子目录上是同一种体验。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 历史里的一站：目录 + 离开时的光标名（列表为空或还没读完时为 `None`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub path: PathBuf,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    back: Vec<Stop>,
    forward: Vec<Stop>,
}

const MAX: usize = 100;

impl History {
    /// 正常导航到新目录：把离开的目录（与光标）压进后退栈，清空前进栈。
    pub fn visit(&mut self, leaving: PathBuf, cursor: Option<String>) {
        match self.back.last_mut() {
            // 同一目录连着记两次没有意义，只更新光标
            Some(top) if top.path == leaving => top.cursor = cursor,
            _ => {
                self.back.push(Stop {
                    path: leaving,
                    cursor,
                });
                if self.back.len() > MAX {
                    self.back.remove(0);
                }
            }
        }
        self.forward.clear();
    }

    /// 后退：返回要去的那一站，并把当前目录（与光标）压进前进栈。
    pub fn go_back(&mut self, current: PathBuf, cursor: Option<String>) -> Option<Stop> {
        let target = self.back.pop()?;
        self.forward.push(Stop {
            path: current,
            cursor,
        });
        Some(target)
    }

    pub fn go_forward(&mut self, current: PathBuf, cursor: Option<String>) -> Option<Stop> {
        let target = self.forward.pop()?;
        self.back.push(Stop {
            path: current,
            cursor,
        });
        Some(target)
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// 最近去过的目录（新的在前），供历史菜单。
    pub fn recent(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.back.iter().rev().map(|s| s.path.clone()).collect();
        for s in self.forward.iter().rev() {
            if !v.contains(&s.path) {
                v.push(s.path.clone());
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(p: &str, c: Option<&str>) -> Stop {
        Stop {
            path: PathBuf::from(p),
            cursor: c.map(String::from),
        }
    }

    #[test]
    fn 后退前进往返() {
        let mut h = History::default();
        let a = PathBuf::from("a");
        let b = PathBuf::from("b");
        let c = PathBuf::from("c");
        h.visit(a.clone(), Some("b".into())); // a -> b（光标在 b 上）
        h.visit(b.clone(), None); // b -> c
        assert_eq!(
            h.go_back(c.clone(), Some("x".into())),
            Some(stop("b", None))
        );
        assert_eq!(h.go_back(b.clone(), None), Some(stop("a", Some("b"))));
        assert_eq!(h.go_back(a.clone(), None), None);
        // 前进回 b 时带回离开 b 时的光标
        assert_eq!(h.go_forward(a.clone(), None), Some(stop("b", None)));
        assert_eq!(h.go_forward(b.clone(), None), Some(stop("c", Some("x"))));
        // 中途导航清空前进栈
        h.visit(b.clone(), None);
        assert!(!h.can_forward());
        assert_eq!(h.recent(), vec![b.clone(), a.clone()]);
    }

    #[test]
    fn 同目录重复访问只更新光标() {
        let mut h = History::default();
        h.visit(PathBuf::from("a"), Some("1".into()));
        h.visit(PathBuf::from("a"), Some("2".into()));
        assert_eq!(
            h.go_back(PathBuf::from("b"), None),
            Some(stop("a", Some("2")))
        );
        assert!(!h.can_back());
    }
}

/// 全局「最近去过的目录」：两栏、所有标签共用一份，最近的在前，同一目录只留最新一次。
///
/// 与上面按标签的 [`History`] 是两回事：那份是后退 / 前进栈，跟着标签走、关标签就没了；
/// 这份回答的是"我刚才在哪儿干过活"，不管当时在哪一栏哪个标签，存盘跨重启保留。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentDirs {
    pub dirs: Vec<PathBuf>,
}

/// 全局历史最多记多少个目录。
pub const RECENT_DIRS_MAX: usize = 200;

impl RecentDirs {
    /// 进了某个目录：挪到（或插到）最前；已有的同一目录（大小写、末尾分隔符不同也算）去掉。
    pub fn touch(&mut self, path: &Path) {
        self.dirs.retain(|d| !same_dir(d, path));
        self.dirs.insert(0, path.to_path_buf());
        self.dirs.truncate(RECENT_DIRS_MAX);
    }
}

/// 同一个目录：分隔符统一、去掉末尾分隔符，Windows 下不分大小写。
fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.trim_end_matches('\\').to_string();
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn 最近的在前且去重() {
        let mut r = RecentDirs::default();
        r.touch(Path::new(r"C:\a"));
        r.touch(Path::new(r"C:\b"));
        r.touch(Path::new(r"C:\A\"));
        let got: Vec<_> = r
            .dirs
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if cfg!(windows) {
            assert_eq!(
                got,
                vec![r"C:\A\", r"C:\b"],
                "再进一次挪到最前，旧的那条去掉"
            );
        }
    }

    #[test]
    fn 有上限() {
        let mut r = RecentDirs::default();
        for i in 0..RECENT_DIRS_MAX + 10 {
            r.touch(&PathBuf::from(format!("/d{i}")));
        }
        assert_eq!(r.dirs.len(), RECENT_DIRS_MAX);
        assert_eq!(
            r.dirs[0],
            PathBuf::from(format!("/d{}", RECENT_DIRS_MAX + 9))
        );
    }
}
