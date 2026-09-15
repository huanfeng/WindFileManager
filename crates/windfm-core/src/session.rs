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
