//! 键位表：规范化的和弦字符串 → 命令。
//!
//! 和弦写法 `Ctrl+Shift+F5`，大小写与修饰键顺序无关，内部规范成
//! `ctrl+alt+shift+meta+<key>`（修饰键按固定顺序、只保留按下的）。GUI 层把平台按键事件
//! 翻译成同样的字符串来查表，于是本 crate 不需要认识任何 GUI 的键类型。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::command::Command;

/// 内置键位档。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// TC 功能键 + F2 重命名 + Ctrl+C/X/V 标准剪贴板（默认，已与用户确认）。
    #[default]
    Hybrid,
    /// 原汁原味 TC。
    Tc,
    /// 资源管理器习惯。
    Explorer,
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    map: HashMap<String, Command>,
    /// 绑到外部工具的和弦：值是 `config.toml` 里工具的 id（键位表写 `tool:<id>`）。
    tools: HashMap<String, String>,
}

/// 把用户写法规范成查表键。`None` 表示写法无法识别（空键名）。
pub fn normalize_chord(s: &str) -> Option<String> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key: Option<String> = None;
    let lower = s.trim().to_ascii_lowercase();
    // 键名本身带 `+` 的两种写法先剥掉，免得被下面的 split 拆碎：
    // `numpad+`（小键盘加号）与 `ctrl++` / `+`（主键盘加号）。
    let mods_part: &str = if let Some(rest) = ["numpad+", "num+", "kp+", "numpadadd"]
        .iter()
        .find_map(|suf| lower.strip_suffix(suf))
    {
        key = Some("numpad+".to_string());
        rest
    } else if lower == "+" {
        key = Some("+".to_string());
        ""
    } else if let Some(rest) = lower.strip_suffix("++") {
        key = Some("+".to_string());
        rest
    } else {
        &lower
    };
    for raw in mods_part.split('+') {
        let p = raw.trim();
        match p {
            "ctrl" | "control" | "^" => ctrl = true,
            "alt" | "option" | "opt" => alt = true,
            "shift" => shift = true,
            "meta" | "win" | "cmd" | "command" | "super" => meta = true,
            "" => {}
            _ => key = Some(key_alias(p)),
        }
    }
    let key = key?;
    let mut out = String::new();
    if ctrl {
        out.push_str("ctrl+");
    }
    if alt {
        out.push_str("alt+");
    }
    if shift {
        out.push_str("shift+");
    }
    if meta {
        out.push_str("meta+");
    }
    out.push_str(&key);
    Some(out)
}

/// 键名别名归一：`esc`→`escape`、`return`→`enter`、`pgup`→`pageup`、`del`→`delete`、
/// `ins`→`insert`、`num+`→`numpad+`。
fn key_alias(k: &str) -> String {
    match k {
        "esc" => "escape",
        "return" => "enter",
        "pgup" => "pageup",
        "pgdn" | "pgdown" => "pagedown",
        "del" => "delete",
        "ins" => "insert",
        "bksp" | "back" => "backspace",
        "num+" | "kp+" | "numpadadd" => "numpad+",
        "num-" | "kp-" | "numpadsubtract" => "numpad-",
        "num*" | "kp*" | "numpadmultiply" => "numpad*",
        "num/" | "kp/" | "numpaddivide" => "numpad/",
        "apps" | "contextmenu" => "menu",
        other => other,
    }
    .to_string()
}

impl Keymap {
    pub fn empty() -> Self {
        Self::default()
    }

    /// 内置档位的默认绑定。
    pub fn profile(p: Profile) -> Self {
        let mut km = Keymap::empty();
        let common: &[(&str, Command)] = &[
            ("Enter", Command::Enter),
            ("Backspace", Command::Up),
            ("Alt+Left", Command::Back),
            ("Alt+Right", Command::Forward),
            ("Alt+Up", Command::Up),
            ("Ctrl+R", Command::Refresh),
            ("Ctrl+U", Command::SwapPanes),
            ("Ctrl+Left", Command::OpenInOtherPane),
            ("Ctrl+Right", Command::OpenInOtherPane),
            ("Tab", Command::SwitchPane),
            ("Alt+F1", Command::DriveMenuLeft),
            ("Alt+F2", Command::DriveMenuRight),
            ("Ctrl+D", Command::HotDirs),
            ("Ctrl+L", Command::GoTo),
            ("Alt+Down", Command::HistoryMenu),
            ("Ctrl+T", Command::TabNew),
            ("Ctrl+W", Command::TabClose),
            ("Ctrl+Tab", Command::TabNext),
            ("Ctrl+Shift+Tab", Command::TabPrev),
            ("Ctrl+Shift+Q", Command::QueueWindow),
            ("Ctrl+Shift+P", Command::CommandPalette),
            ("Ctrl+Shift+T", Command::TabReopen),
            ("Alt+8", Command::SplitEven),
            ("Ctrl+0", Command::TargetEqualSource),
            ("Shift+Left", Command::DrivePrev),
            ("Shift+Right", Command::DriveNext),
            ("F12", Command::Settings),
            ("Ctrl+Shift+D", Command::CopyDirPath),
            ("Alt+1", Command::ToggleToolbar),
            ("Alt+2", Command::ToggleDriveBar),
            ("Alt+3", Command::ToggleTabBar),
            ("Alt+4", Command::ToggleVbar),
            ("Alt+5", Command::ToggleFkeyBar),
            ("Insert", Command::MarkNext),
            ("Space", Command::MarkAndCalcSize),
            ("Ctrl+A", Command::MarkAll),
            ("Numpad+", Command::MarkAll),
            ("Numpad-", Command::UnmarkAll),
            ("Numpad*", Command::InvertMark),
            ("Alt+Shift+Enter", Command::CalcAllSizes),
            ("F3", Command::View),
            ("F4", Command::Edit),
            ("F5", Command::Copy),
            ("F6", Command::Move),
            ("Alt+F5", Command::Pack),
            ("Alt+F9", Command::Unpack),
            ("F7", Command::MkDir),
            ("F8", Command::Delete),
            ("Shift+F8", Command::DeletePermanent),
            ("Shift+F4", Command::NewFile),
            ("Ctrl+Q", Command::QuickView),
            ("Alt+Enter", Command::Properties),
            ("F9", Command::OpenTerminal),
            ("Ctrl+H", Command::ToggleHidden),
            ("Menu", Command::ContextMenu),
            ("Shift+F10", Command::ContextMenu),
            ("Ctrl+F3", Command::SortByName),
            ("Ctrl+F4", Command::SortByExt),
            ("Ctrl+F6", Command::SortBySize),
            ("Ctrl+F5", Command::SortByDate),
            ("Ctrl+S", Command::QuickFilter),
            ("Alt+F7", Command::SearchFiles),
            ("F10", Command::CompareContent),
            ("Ctrl+F", Command::SearchFiles),
            ("Alt+F4", Command::Quit),
            ("F1", Command::Help),
            ("Ctrl+Shift+C", Command::CopyFullPaths),
            ("Alt+Shift+F4", Command::TogglePaneLayout),
            ("Alt+F10", Command::ToggleTree),
        ];
        for (k, c) in common {
            km.bind(k, *c);
        }
        match p {
            Profile::Hybrid => {
                km.bind("F2", Command::Rename);
                km.bind("Delete", Command::Delete);
                km.bind("Shift+Delete", Command::DeletePermanent);
                km.bind("Ctrl+C", Command::ClipboardCopy);
                km.bind("Ctrl+X", Command::ClipboardCut);
                km.bind("Ctrl+V", Command::ClipboardPaste);
                km.bind("Ctrl+Shift+F6", Command::Rename);
            }
            Profile::Tc => {
                km.bind("F2", Command::Refresh);
                km.bind("Shift+F6", Command::Rename);
                km.bind("Delete", Command::Delete);
                km.bind("Ctrl+C", Command::ClipboardCopy);
                km.bind("Ctrl+X", Command::ClipboardCut);
                km.bind("Ctrl+V", Command::ClipboardPaste);
                km.bind("Ctrl+Shift+C", Command::CopyNames);
            }
            Profile::Explorer => {
                km.bind("F2", Command::Rename);
                km.bind("F5", Command::Refresh);
                km.bind("Delete", Command::Delete);
                km.bind("Shift+Delete", Command::DeletePermanent);
                km.bind("Ctrl+C", Command::ClipboardCopy);
                km.bind("Ctrl+X", Command::ClipboardCut);
                km.bind("Ctrl+V", Command::ClipboardPaste);
                km.bind("Ctrl+Shift+N", Command::MkDir);
                // 资源管理器没有 F6/F7/F8 操作键
                km.unbind("F6");
                km.unbind("F7");
                km.unbind("F8");
                km.unbind("Shift+F8");
            }
        }
        km
    }

    /// 绑定一条；写法无法识别时忽略并返回 false。
    pub fn bind(&mut self, chord: &str, cmd: Command) -> bool {
        match normalize_chord(chord) {
            Some(k) => {
                self.map.insert(k, cmd);
                true
            }
            None => false,
        }
    }

    pub fn unbind(&mut self, chord: &str) {
        if let Some(k) = normalize_chord(chord) {
            self.map.remove(&k);
            self.tools.remove(&k);
        }
    }

    /// 查外部工具绑定。
    pub fn lookup_tool(&self, chord: &str) -> Option<&str> {
        self.tools.get(chord).map(String::as_str)
    }

    /// 某工具绑定的和弦（显示用）。
    pub fn chords_of_tool(&self, tool_id: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .tools
            .iter()
            .filter(|(_, t)| *t == tool_id)
            .map(|(k, _)| display_chord(k))
            .collect();
        v.sort();
        v
    }

    /// 叠加用户覆盖：值为空串或 `none` 表示解除绑定；命令名认 id 与 TC 别名。
    /// 返回无法识别的条目（键名或命令名）供提示。
    pub fn apply_overrides<'a>(
        &mut self,
        bindings: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Vec<String> {
        let mut bad = Vec::new();
        for (chord, cmd) in bindings {
            let cmd = cmd.trim();
            if cmd.is_empty() || cmd.eq_ignore_ascii_case("none") {
                self.unbind(chord);
                continue;
            }
            if let Some(tool) = cmd.strip_prefix("tool:") {
                match normalize_chord(chord) {
                    Some(k) => {
                        self.map.remove(&k);
                        self.tools.insert(k, tool.trim().to_string());
                    }
                    None => bad.push(format!("无法识别的按键: {chord}")),
                }
                continue;
            }
            match Command::from_id(cmd) {
                Some(c) => {
                    if !self.bind(chord, c) {
                        bad.push(format!("无法识别的按键: {chord}"));
                    }
                }
                None => bad.push(format!("无法识别的命令: {cmd}（按键 {chord}）")),
            }
        }
        bad
    }

    /// 查表。`chord` 须已规范化（GUI 层用 [`normalize_chord`] 或同规则生成）。
    pub fn lookup(&self, chord: &str) -> Option<Command> {
        self.map.get(chord).copied()
    }

    /// 某命令当前绑定的所有和弦（用于菜单里显示快捷键、帮助页）。修饰键少的在前——
    /// 菜单只显示第一个，`F2` 比 `Ctrl+Shift+F6` 更该露脸。
    pub fn chords_of(&self, cmd: Command) -> Vec<String> {
        let mut v: Vec<String> = self
            .map
            .iter()
            .filter(|(_, c)| **c == cmd)
            .map(|(k, _)| display_chord(k))
            .collect();
        v.sort_by_key(|s| (s.matches('+').count(), s.clone()));
        v
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// 规范化键 → 人类可读写法（`ctrl+shift+f5` → `Ctrl+Shift+F5`）。
pub fn display_chord(k: &str) -> String {
    // 键名本身带 `+` 的先切出来（与 normalize_chord 的两种特例对应）。
    let (mods, key): (&str, &str) = if let Some(rest) = k.strip_suffix("numpad+") {
        (rest, "Numpad+")
    } else if let Some(rest) = k.strip_suffix("++") {
        (rest, "+")
    } else if k == "+" {
        ("", "+")
    } else {
        match k.rfind('+') {
            Some(i) => (&k[..=i], &k[i + 1..]),
            None => ("", k),
        }
    };
    let mut parts: Vec<String> = mods
        .split('+')
        .filter(|p| !p.is_empty())
        .map(|p| match p {
            "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            "meta" => "Meta".to_string(),
            other => other.to_string(),
        })
        .collect();
    let mut c = key.chars();
    let key = match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    };
    parts.push(key);
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 和弦规范化忽略顺序与大小写() {
        assert_eq!(
            normalize_chord("Shift+CTRL+f5").as_deref(),
            Some("ctrl+shift+f5")
        );
        assert_eq!(normalize_chord("Esc").as_deref(), Some("escape"));
        assert_eq!(normalize_chord("Ctrl++").as_deref(), Some("ctrl++"));
        assert_eq!(normalize_chord("num+").as_deref(), Some("numpad+"));
        assert_eq!(normalize_chord("ctrl+"), None);
        assert_eq!(normalize_chord(""), None);
    }

    #[test]
    fn 混合档_f2_重命名且保留_f5_复制() {
        let km = Keymap::profile(Profile::Hybrid);
        assert_eq!(km.lookup("f2"), Some(Command::Rename));
        assert_eq!(km.lookup("f5"), Some(Command::Copy));
        assert_eq!(km.lookup("ctrl+c"), Some(Command::ClipboardCopy));
        assert_eq!(km.lookup("ctrl+r"), Some(Command::Refresh));
        let tc = Keymap::profile(Profile::Tc);
        assert_eq!(tc.lookup("f2"), Some(Command::Refresh));
        let ex = Keymap::profile(Profile::Explorer);
        assert_eq!(ex.lookup("f5"), Some(Command::Refresh));
        assert_eq!(ex.lookup("f8"), None);
    }

    #[test]
    fn 覆盖可解绑并报告错误() {
        let mut km = Keymap::profile(Profile::Hybrid);
        let bad = km.apply_overrides([("F5", "none"), ("Ctrl+K", "cm_MkDir"), ("Ctrl+J", "bogus")]);
        assert_eq!(km.lookup("f5"), None);
        assert_eq!(km.lookup("ctrl+k"), Some(Command::MkDir));
        assert_eq!(bad.len(), 1);
        assert!(bad[0].contains("bogus"));
    }

    #[test]
    fn 外部工具绑定() {
        let mut km = Keymap::profile(Profile::Hybrid);
        let bad = km.apply_overrides([("Ctrl+1", "tool:vscode"), ("F5", "tool:x")]);
        assert!(bad.is_empty());
        assert_eq!(km.lookup_tool("ctrl+1"), Some("vscode"));
        assert_eq!(km.lookup("f5"), None, "绑成工具后原命令解除");
        assert_eq!(km.lookup_tool("f5"), Some("x"));
        assert_eq!(km.chords_of_tool("vscode"), vec!["Ctrl+1"]);
    }

    #[test]
    fn 显示写法() {
        assert_eq!(display_chord("ctrl+shift+f5"), "Ctrl+Shift+F5");
        assert_eq!(display_chord("numpad+"), "Numpad+");
    }
}
