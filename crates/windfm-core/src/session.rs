//! 会话：上次退出时的面板路径、分栏比例、列宽等，存 `state/session.toml`。
//! 与配置分开——这里是程序自己写的运行状态，不是用户编辑的意图。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sort::SortSpec;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneSession {
    pub path: PathBuf,
    /// 全部标签页的路径（含当前）。空则只有 `path` 一个标签。
    pub tabs: Vec<PathBuf>,
    /// 当前标签下标。
    pub tab: usize,
    /// 与 `tabs` 对齐的锁定标志（锁定的标签进子目录时开新标签）。缺省全 false。
    pub locked: Vec<bool>,
    pub sort: SortSpec,
    /// 各列宽度（逻辑 px），按列 id 存，缺省用列定义的默认值。
    pub column_widths: Vec<(String, i32)>,
    /// 显示哪些列（列 id，按顺序）。空 = 全部。
    pub columns: Vec<String>,
    /// 这一栏的视图模式（`details` / `list` / `icons`）。空 = 用配置里的默认值。
    ///
    /// 按栏存而不是全局一个：两栏常常在做不同的事——一边翻图片要大图标，另一边挑
    /// 版本号要看修改时间。TC 也是按栏（甚至按标签）记的。
    pub view: String,
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            tabs: Vec::new(),
            tab: 0,
            locked: Vec::new(),
            sort: SortSpec::default(),
            column_widths: Vec::new(),
            columns: Vec::new(),
            view: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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
        }
    }
}

impl Session {
    /// 空路径或已不存在的目录回退到用户主目录（再不行就当前目录）。
    pub fn resolved_path(&self, pane: usize) -> PathBuf {
        resolve_dir(&self.panes[pane].path)
    }

    /// 某栏的全部标签（至少一个，均为存在的目录）、各自的锁定标志与当前标签下标。
    /// 不存在的目录连同它的锁定标志一起剔除，两个向量始终对齐。
    pub fn resolved_tabs(&self, pane: usize) -> (Vec<PathBuf>, Vec<bool>, usize) {
        let ps = &self.panes[pane];
        let mut tabs: Vec<PathBuf> = Vec::new();
        let mut locked: Vec<bool> = Vec::new();
        for (k, p) in ps.tabs.iter().enumerate() {
            if !p.as_os_str().is_empty() && p.is_dir() {
                tabs.push(p.clone());
                locked.push(ps.locked.get(k).copied().unwrap_or(false));
            }
        }
        if tabs.is_empty() {
            tabs.push(self.resolved_path(pane));
            locked.push(false);
        }
        let cur = ps.tab.min(tabs.len() - 1);
        (tabs, locked, cur)
    }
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
        s.panes[0].locked = vec![false, true, true]; // 比 tabs 短一位：缺省 false
        s.panes[0].tab = 3; // 指向已被剔除的空路径
        let (tabs, locked, cur) = s.resolved_tabs(0);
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
        let (tabs, locked, cur) = s.resolved_tabs(1);
        assert_eq!((tabs, locked, cur), (vec![d.clone()], vec![false], 0));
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
        s.panes[0].tab = 1;
        s.ratio = 0.35;
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back.panes[0].tabs, s.panes[0].tabs);
        assert_eq!(back.panes[0].locked, vec![true, false]);
        assert_eq!(back.panes[0].tab, 1);
        assert!((back.ratio - 0.35).abs() < 1e-6);
        // 旧版本没有 locked 字段的文件也能读（serde default）
        let old: Session =
            toml::from_str("[[panes]]\npath = 'C:/'\n[[panes]]\npath = 'D:/'\n").unwrap();
        assert!(old.panes[0].locked.is_empty());
    }
}
