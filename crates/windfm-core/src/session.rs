//! 会话：最近保存的面板路径、分栏比例、列宽等，存 `state/session.toml`。
//! 与配置分开——这里是程序自己写的运行状态，不是用户编辑的意图。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sort::SortSpec;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneSession {
    pub path: PathBuf,
    /// 全部标签页的路径（含当前）。空则只有 `path` 一个标签。
    pub tabs: Vec<PathBuf>,
    /// 当前标签下标。
    pub tab: usize,
    /// 与 `tabs` 对齐的锁定标志（锁定的标签进子目录时开新标签）。缺省全 false。
    pub locked: Vec<bool>,
    /// 与 `tabs` 对齐：锁定的标签是否**允许切换目录**（TC 的 "Locked, but directory
    /// changes allowed"）。只在 `locked` 为 true 时有意义；缺省 false = 普通锁定。
    ///
    /// 单独一列而不是把 `locked` 改成枚举：老会话里的 `locked = [true]` 原样读进来，
    /// 意思不变。
    pub roam: Vec<bool>,
    /// 与 `tabs` 对齐的自定义标签名。空串 = 跟着目录名走。
    pub names: Vec<String>,
    pub sort: SortSpec,
    /// 各列宽度（逻辑 px），按列 id 存，缺省用列定义的默认值。
    pub column_widths: Vec<(String, i32)>,
    /// 显示哪些列（列 id，按顺序）。空 = 全部。
    pub columns: Vec<String>,
    /// 这一栏的视图模式（`details` / `list` / `icons`）。空 = 用配置里的默认值。
    ///
    /// 现在它只是 `views` 的**兜底**：升级上来的会话里没有 `views`，
    /// 全部标签就都从这一个值起步。新会话写出来时它等于当前标签的视图。
    pub view: String,
    /// 与 `tabs` 对齐的视图模式（比 `tabs` 短就用 `view` 补齐）。
    ///
    /// 按标签存而不是按栏：一个标签在翻图片、另一个在核版本号，是同一栏里也会
    /// 同时发生的事。视图本就是"我在这个目录里想怎么看"，它属于标签。
    pub views: Vec<String>,
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            tabs: Vec::new(),
            tab: 0,
            locked: Vec::new(),
            roam: Vec::new(),
            names: Vec::new(),
            sort: SortSpec::default(),
            column_widths: Vec::new(),
            columns: Vec::new(),
            view: String::new(),
            views: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub panes: [PaneSession; 2],
    pub active: usize,
    pub ratio: f32,
    pub show_hidden: bool,
    /// 快速预览（Ctrl+Q）开着没有。开着退出、下次启动还开着——它是个工作模式，
    /// 不是一次性动作。
    pub quick_view: bool,
    /// 目录树侧栏是否显示、占宽比例。
    pub tree_show: bool,
    pub tree_ratio: f32,
    pub window_w: i32,
    pub window_h: i32,
    /// 搜索文件窗口里搜过的词，新的在前。
    pub search_history: Vec<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            panes: [PaneSession::default(), PaneSession::default()],
            active: 0,
            ratio: 0.5,
            show_hidden: false,
            quick_view: false,
            tree_show: false,
            tree_ratio: 0.2,
            window_w: 1100,
            window_h: 700,
            search_history: Vec::new(),
        }
    }
}

impl Session {
    /// 空路径或已不存在的目录回退到用户主目录（再不行就当前目录）。
    pub fn resolved_path(&self, pane: usize) -> PathBuf {
        resolve_dir(&self.panes[pane].path)
    }

    /// 某栏的全部标签（至少一个，均为存在的目录）、各自的锁定标志、视图与名字、
    /// 以及当前标签下标。不存在的目录连同它那一格的其余各列一起剔除，
    /// 各向量始终等长且按下标对齐。
    ///
    /// 之所以是结构体而不是元组：三个向量里有两个长得一样（`Vec<bool>` 与
    /// `Vec<String>` 还好，`paths` 与将来可能添的任何一列就不好说了），
    /// 按位置取值早晚会接错一次，而那种错只在"某个标签锁着"时才现形。
    pub fn resolved_tabs(&self, pane: usize) -> ResolvedTabs {
        self.resolved_tabs_with(pane, |path| path.is_dir())
    }

    pub fn resolved_tabs_with(
        &self,
        pane: usize,
        is_directory: impl Fn(&std::path::Path) -> bool,
    ) -> ResolvedTabs {
        let ps = &self.panes[pane];
        let mut out = ResolvedTabs::default();
        for (k, p) in ps.tabs.iter().enumerate() {
            if !p.as_os_str().is_empty() && is_directory(p) {
                out.paths.push(p.clone());
                let locked = ps.locked.get(k).copied().unwrap_or(false);
                out.locked.push(locked);
                out.roam
                    .push(locked && ps.roam.get(k).copied().unwrap_or(false));
                out.names.push(ps.names.get(k).cloned().unwrap_or_default());
                // 老会话没有 views，退回整栏那一个 `view`
                out.views.push(
                    ps.views
                        .get(k)
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&ps.view)
                        .clone(),
                );
            }
        }
        if out.paths.is_empty() {
            let path = if !ps.path.as_os_str().is_empty() && is_directory(&ps.path) {
                ps.path.clone()
            } else {
                self.resolved_path(pane)
            };
            out.paths.push(path);
            out.locked.push(false);
            out.roam.push(false);
            out.names.push(String::new());
            out.views.push(ps.view.clone());
        }
        out.cur = ps.tab.min(out.paths.len() - 1);
        out
    }
}

/// [`Session::resolved_tabs`] 的结果：若干等长向量 + 当前标签下标。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedTabs {
    pub paths: Vec<PathBuf>,
    pub locked: Vec<bool>,
    /// 锁定且允许切换目录。`locked` 为 false 的格子这里恒为 false。
    pub roam: Vec<bool>,
    /// 自定义标签名；空串 = 用目录名。
    pub names: Vec<String>,
    /// 视图模式 id；空串 = 由调用方用配置里的默认值补。
    pub views: Vec<String>,
    pub cur: usize,
}

fn resolve_dir(p: &std::path::Path) -> PathBuf {
    if !p.as_os_str().is_empty() && p.is_dir() {
        return p.to_path_buf();
    }
    dirs::home_dir()
        .filter(|h| h.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 失效标签剔除且锁定标志对齐_当前下标钳位() {
        let d = temp("tabs");
        std::fs::create_dir(d.join("a")).unwrap();
        std::fs::create_dir(d.join("c")).unwrap();
        let mut s = Session::default();
        s.panes[0].tabs = vec![d.join("a"), d.join("gone"), d.join("c"), PathBuf::new()];
        // locked 比 tabs 短一位：缺省 false
        s.panes[0].locked = vec![false, true, true];
        // 第三个标签锁定且可切换目录；roam 只在 locked 时才算数
        s.panes[0].roam = vec![true, false, true];
        s.panes[0].names = vec!["甲".into(), "乙".into(), "丙".into()];
        s.panes[0].tab = 3; // 指向已被剔除的空路径
        let r = s.resolved_tabs(0);
        assert_eq!(
            r.views.len(),
            r.paths.len(),
            "视图要跟着失效路径一起剔除，否则整排标签的视图会错位一格"
        );
        assert_eq!(r.names, vec!["甲", "丙"], "名字跟着各自的标签走");
        assert_eq!(
            r.roam,
            vec![false, true],
            "未锁定的标签不算可切换锁定，哪怕 roam 那格写着 true"
        );
        let (tabs, locked, cur) = (r.paths, r.locked, r.cur);
        assert_eq!(tabs, vec![d.join("a"), d.join("c")]);
        assert_eq!(
            locked,
            vec![false, true],
            "锁定标志跟着各自的标签走，不是按位置截断"
        );
        assert_eq!(cur, 1, "下标钳到最后一个");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 没有任何有效标签时退回主路径_主路径也无效时退回存在的目录() {
        let d = temp("fallback");
        let mut s = Session::default();
        s.panes[1].tabs = vec![d.join("nope")];
        s.panes[1].path = d.clone();
        let r = s.resolved_tabs(1);
        assert_eq!(
            (r.paths, r.locked, r.cur),
            (vec![d.clone()], vec![false], 0)
        );
        s.panes[1].path = d.join("also-nope");
        let p = s.resolved_path(1);
        assert!(p.is_dir(), "回退到的目录必须存在: {}", p.display());
        assert_ne!(p, d.join("also-nope"));
        assert!(
            Session::default().resolved_path(0).is_dir(),
            "空路径也要回退"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 会话_toml_往返() {
        let mut s = Session::default();
        s.panes[0].tabs = vec![PathBuf::from("C:/x"), PathBuf::from("C:/y")];
        s.panes[0].locked = vec![true, false];
        s.panes[0].views = vec!["icons".into(), "list".into()];
        s.panes[0].roam = vec![true, false];
        s.panes[0].names = vec!["工作".into(), String::new()];
        s.panes[0].tab = 1;
        s.ratio = 0.35;
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back.panes[0].tabs, s.panes[0].tabs);
        assert_eq!(back.panes[0].locked, vec![true, false]);
        assert_eq!(back.panes[0].tab, 1);
        assert_eq!(back.panes[0].views, vec!["icons", "list"]);
        assert_eq!(back.panes[0].roam, vec![true, false]);
        assert_eq!(back.panes[0].names, vec!["工作", ""]);
        assert!((back.ratio - 0.35).abs() < 1e-6);
        // 旧版本没有 locked 字段的文件也能读（serde default）
        let old: Session =
            toml::from_str("[[panes]]\npath = 'C:/'\n[[panes]]\npath = 'D:/'\n").unwrap();
        assert!(old.panes[0].locked.is_empty());
        assert!(old.panes[0].views.is_empty());
        assert!(old.panes[0].roam.is_empty() && old.panes[0].names.is_empty());
        // 升级路径：没有 views 时，整栏那一个 `view` 给每个标签兜底——
        // 老用户的视图设置不该在升级后凭空丢掉
        let mut up = Session::default();
        up.panes[0].path = std::env::temp_dir();
        up.panes[0].view = "icons".into();
        assert_eq!(up.resolved_tabs(0).views, vec!["icons".to_string()]);
    }
}
