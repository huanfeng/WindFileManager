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

/// 这个和弦算不算**全局加速键**——焦点不在文件列表上时也该生效。
///
/// 判据是"带修饰键，或是功能键"。这条线不是随手划的：键位表里 `Enter`、`Space`、
/// `Backspace` 都有绑定（进入 / 标记并算容量 / 上级目录），它们是**面板**的键。
/// 若不分青红皂白地全局兜底，焦点落在盘符栏时敲一下空格就会去算容量——键按下去
/// 的地方和生效的地方对不上，是最让人摸不着头脑的一类 bug。
///
/// 带修饰键的（Alt+1、Ctrl+L）与功能键（F5、F7）则相反：用户按它们时心里想的
/// 从来就是"对这个窗口做件事"，跟焦点在哪无关。TC 的划分也是这样。
pub fn is_global_chord(chord: &str) -> bool {
    if chord.contains('+') {
        return true;
    }
    // Tab 在哪儿按都该换一栏。不留给框架的焦点环遍历：那会顺着环一路轮到工具栏、
    // 标题栏的最小化 / 最大化 / 关闭按钮上去，而这扇窗里配得上 Tab 的目标只有两栏。
    // 与下面那些"裸键归面板"的键不同，Tab 落在盘符栏、工具栏上本来也没有别的用途。
    if chord == "tab" {
        return true;
    }
    // f1..f12：`chord_of` 对功能键产出的就是这个形状。
    chord
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n))
}

#[cfg(test)]
mod global_chord_tests {
    use super::is_global_chord;

    #[test]
    fn 带修饰键与功能键是全局的() {
        for c in ["alt+1", "ctrl+l", "ctrl+shift+n", "f5", "f12", "alt+f4"] {
            assert!(is_global_chord(c), "{c} 应是全局加速键");
        }
    }

    #[test]
    fn tab_是全局的_不能留给焦点环遍历() {
        // 留给框架遍历的话，焦点会顺着环轮到工具栏、标题栏的关闭按钮上去
        assert!(is_global_chord("tab"));
        assert!(is_global_chord("shift+tab"), "反向也一样");
    }

    #[test]
    fn 裸键归面板_否则按下与生效的地方对不上() {
        for c in [
            "enter",
            "space",
            "backspace",
            "delete",
            "up",
            "down",
            "insert",
        ] {
            assert!(
                !is_global_chord(c),
                "{c} 是面板的键，全局兜底会让人在盘符栏敲空格就触发算容量"
            );
        }
    }

    #[test]
    fn 以f开头但不是功能键的不算() {
        // `chord_of` 对字母键只在带修饰时产出，这里防的是将来有人加了名字以 f 开头的键。
        assert!(!is_global_chord("f"));
        assert!(!is_global_chord("f0"));
        assert!(!is_global_chord("f13"));
        assert!(!is_global_chord("find"));
    }
}
