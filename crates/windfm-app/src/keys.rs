//! windui 按键事件 → 键位表和弦字符串（与 `windfm_core::keymap::normalize_chord` 同一格式）。

use windui::event::{Key, KeyEvent};

/// 生成规范化和弦。**裸字符**（无 Ctrl/Alt/Meta 的 `Key::Char`）返回 `None`——那是
/// 面板快速搜索的输入，不查键位表；带修饰键的字母走 `Key::Other(大写 ASCII)`，
/// 这是 windui 两平台统一的约定。
pub fn chord_of(ev: &KeyEvent) -> Option<String> {
    let mods_held = ev.ctrl || ev.alt || ev.meta;
    let key: String = match ev.key {
        Key::Tab => "tab".into(),
        Key::Enter => "enter".into(),
        Key::Escape => "escape".into(),
        Key::Backspace => "backspace".into(),
        Key::Delete => "delete".into(),
        Key::Space => "space".into(),
        Key::Left => "left".into(),
        Key::Right => "right".into(),
        Key::Up => "up".into(),
        Key::Down => "down".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::PageUp => "pageup".into(),
        Key::PageDown => "pagedown".into(),
        Key::Insert => "insert".into(),
        Key::F(n) => format!("f{n}"),
        Key::NumpadAdd => "numpad+".into(),
        Key::NumpadSubtract => "numpad-".into(),
        Key::NumpadMultiply => "numpad*".into(),
        Key::NumpadDivide => "numpad/".into(),
        Key::ContextMenu => "menu".into(),
        // Alt 键本身归 windui 宿主（单击 Alt 激活菜单栏），不进键位表。
        Key::Alt => return None,
        Key::Char(c) => {
            if !mods_held {
                return None;
            }
            c.to_lowercase().to_string()
        }
        Key::Other(vk) => {
            // 字母 / 数字的虚拟键码就是其大写 ASCII。无修饰键时 WM_CHAR 随后会送
            // `Key::Char`，这里放行避免一次按键触发两次。
            if !mods_held {
                return None;
            }
            match vk {
                0x41..=0x5A | 0x30..=0x39 => (vk as u8 as char).to_ascii_lowercase().to_string(),
                _ => return None,
            }
        }
    };
    let mut out = String::new();
    if ev.ctrl {
        out.push_str("ctrl+");
    }
    if ev.alt {
        out.push_str("alt+");
    }
    if ev.shift {
        out.push_str("shift+");
    }
    if ev.meta {
        out.push_str("meta+");
    }
    out.push_str(&key);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(key: Key, ctrl: bool, alt: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            key,
            pressed: true,
            shift,
            ctrl,
            alt,
            meta: false,
        }
    }

    #[test]
    fn 与核心规范化格式一致() {
        use windfm_core::keymap::normalize_chord;
        assert_eq!(
            chord_of(&ev(Key::F(5), false, false, false)),
            normalize_chord("F5")
        );
        assert_eq!(
            chord_of(&ev(Key::F(1), false, true, false)),
            normalize_chord("Alt+F1")
        );
        assert_eq!(
            chord_of(&ev(Key::Other(0x43), true, false, false)),
            normalize_chord("Ctrl+C")
        );
        assert_eq!(
            chord_of(&ev(Key::Enter, false, true, true)),
            normalize_chord("Shift+Alt+Enter")
        );
        assert_eq!(
            chord_of(&ev(Key::NumpadAdd, false, false, false)),
            normalize_chord("Numpad+")
        );
    }

    #[test]
    fn 裸字符留给快速搜索() {
        assert_eq!(chord_of(&ev(Key::Char('a'), false, false, false)), None);
        assert_eq!(chord_of(&ev(Key::Other(0x41), false, false, false)), None);
        assert_eq!(chord_of(&ev(Key::Char('A'), false, false, true)), None);
    }
}
