//! 会话：上次退出时的面板路径、分栏比例、列宽等，存 `state/session.toml`。
//! 与配置分开——这里是程序自己写的运行状态，不是用户编辑的意图。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sort::SortSpec;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneSession {
    pub path: PathBuf,
    pub sort: SortSpec,
    /// 各列宽度（逻辑 px），按列 id 存，缺省用列定义的默认值。
    pub column_widths: Vec<(String, i32)>,
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            sort: SortSpec::default(),
            column_widths: Vec::new(),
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
            window_w: 1100,
            window_h: 700,
        }
    }
}

impl Session {
    /// 空路径或已不存在的目录回退到用户主目录（再不行就当前目录）。
    pub fn resolved_path(&self, pane: usize) -> PathBuf {
        let p = &self.panes[pane].path;
        if !p.as_os_str().is_empty() && p.is_dir() {
            return p.clone();
        }
        dirs::home_dir()
            .filter(|h| h.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }
}
