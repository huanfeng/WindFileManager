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
    pub sort: SortSpec,
    /// 各列宽度（逻辑 px），按列 id 存，缺省用列定义的默认值。
    pub column_widths: Vec<(String, i32)>,
    /// 显示哪些列（列 id，按顺序）。空 = 全部。
    pub columns: Vec<String>,
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            tabs: Vec::new(),
            tab: 0,
            sort: SortSpec::default(),
            column_widths: Vec::new(),
            columns: Vec::new(),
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

    /// 某栏的全部标签（至少一个，均为存在的目录）与当前标签下标。
    pub fn resolved_tabs(&self, pane: usize) -> (Vec<PathBuf>, usize) {
        let ps = &self.panes[pane];
        let mut tabs: Vec<PathBuf> = ps
            .tabs
            .iter()
            .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
            .cloned()
            .collect();
        if tabs.is_empty() {
            tabs.push(self.resolved_path(pane));
        }
        let cur = ps.tab.min(tabs.len() - 1);
        (tabs, cur)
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
