//! 主题：从 `config.toml` 的 `theme` / `accent` 派生 windui 主题。
//!
//! 调色板是 WindFM 自己的一套（[`light_palette`] / [`dark_palette`]），其余（间距、圆角、
//! 各控件主题）沿用 windui 的浅色 / 深色默认——它们已经和 Windows 11 / macOS 的现代控件
//! 观感对齐。配置里的 `accent` 再覆盖强调色那几个槽位。

use windui::geometry::Color;
use windui::theme::{Palette, Theme};

use windfm_core::config::ThemeMode;
use windfm_core::Config;

/// 按配置与系统偏好选明暗。
pub fn is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::System => windui::event::system_prefers_dark(),
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

/// 造主题：明暗 + 强调色。`accent` 解析失败（不是 `#RRGGBB`）就当没写。
pub fn build(cfg: &Config) -> Theme {
    let dark = is_dark(cfg.theme);
    let mut t = if dark {
        Theme::dark()
    } else {
        Theme::default()
    };
    t.palette = if dark {
        dark_palette()
    } else {
        light_palette()
    };
    if let Some(c) = parse_accent(&cfg.accent) {
        let p = &mut t.palette;
        p.accent = c;
        // 深色底上 hover 更亮、按下更暗；浅色底反过来——与 windui 两套默认调色板的走向一致。
        if dark {
            p.accent_hover = c.lighten(0.12);
            p.accent_active = c.darken(0.10);
        } else {
            p.accent_hover = c.lighten(0.10);
            p.accent_active = c.darken(0.12);
        }
        p.on_accent = c.pick_fg(Color::hex(0x111111), Color::WHITE);
    }
    soften_segments(&mut t, dark);
    t
}

/// 分段控件的选中段：强调色淡底 + 强调色文字、贴边铺满，不用 windui 默认的实心胶囊。
///
/// 设置页一屏有好几组分段，全是实心色块时选中项比页标题还抢眼，层级就乱了。
/// 淡底仍一眼能看出选了哪个，但把视觉重心让回给标题与正文。必须在强调色覆盖
/// 之后调用——颜色取的是最终的 `palette.accent`。
fn soften_segments(t: &mut Theme, dark: bool) {
    let a = t.palette.accent;
    let (alpha, text) = if dark {
        (0x38, a.lighten(0.22))
    } else {
        (0x24, a.darken(0.12))
    };
    t.segment.selected_bg = Some(Color::rgba(a.r, a.g, a.b, alpha));
    t.segment.selected_text = Some(text);
    // 选中段贴边铺满，不在框里再浮一颗留着缝的胶囊
    t.segment.pill_inset = Some(0.0);
}

/// 浅色调色板：取自设计稿（Windows 11 文件管理器那一路的冷灰蓝）。
///
/// 层次靠三档底色拉开（照资源管理器：着色的外壳带、浅色的命令带、白色的内容）：
/// 菜单栏、盘符条、标签条、状态行是带一点蓝的灰 `bg`；工具栏与功能键栏这两条命令带
/// 是更浅的 `surface_alt`，与外壳之间各有一条 `border` 线；地址行与列表是纯白 `surface`。
/// `bg` 与白之间要有看得出来的落差——原先只差一丝，整个外壳和内容糊成一片。
/// 正文近黑，日期 / 大小 / 表头这些次要信息退到 `text_muted` 的灰——设计稿里一眼先看到
/// 名字，靠的就是这一档灰。
pub fn light_palette() -> Palette {
    Palette {
        accent: Color::hex(0x0770D2),
        accent_hover: Color::hex(0x2586E0),
        accent_active: Color::hex(0x055DAF),
        accent_text: None,
        on_accent: Color::WHITE,
        bg: Color::hex(0xE8EDF4),
        surface: Color::WHITE,
        surface_alt: Color::hex(0xF5F7FA),
        surface_inverse: Color::hex(0x2B2F36),
        on_surface_inverse: Color::hex(0xF3F5F8),
        text: Color::hex(0x1B1D22),
        text_muted: Color::hex(0x5A6272),
        text_subtle: Color::hex(0x8A919C),
        text_disabled: Color::hex(0xB4BAC3),
        border: Color::hex(0xD3DBE5),
        track: Color::hex(0xD3DBE5),
        placeholder: Color::hex(0xA2A9B4),
        divider: Color::hex(0xE3E8EF),
        danger: Color::hex(0xD93A3F),
        success: Color::hex(0x2E9A4A),
        warning: Color::hex(0xC96F0A),
    }
}

/// 深色调色板：设计稿只有浅色，这里按同一套层次（外壳 < 卡片 < 过渡）与同一个冷色调
/// 推出来，强调色提亮一档保证在深底上的对比。
pub fn dark_palette() -> Palette {
    Palette {
        accent: Color::hex(0x4B9BEF),
        accent_hover: Color::hex(0x6AAEF4),
        accent_active: Color::hex(0x3584D8),
        accent_text: None,
        on_accent: Color::WHITE,
        bg: Color::hex(0x1C2027),
        surface: Color::hex(0x252A32),
        surface_alt: Color::hex(0x2B313A),
        surface_inverse: Color::hex(0xE6E9EE),
        on_surface_inverse: Color::hex(0x1C2027),
        text: Color::hex(0xE6E9EE),
        text_muted: Color::hex(0xA0A8B5),
        text_subtle: Color::hex(0x7C8594),
        text_disabled: Color::hex(0x59616E),
        border: Color::hex(0x3A414D),
        track: Color::hex(0x363D48),
        placeholder: Color::hex(0x6E7684),
        divider: Color::hex(0x323843),
        danger: Color::hex(0xE5484D),
        success: Color::hex(0x3FB950),
        warning: Color::hex(0xD29922),
    }
}

/// `#RRGGBB` / `#RGB` → 颜色；空串或格式错返回 None。
pub fn parse_accent(s: &str) -> Option<Color> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    Color::from_hex_str(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 强调色解析() {
        assert!(parse_accent("").is_none());
        assert!(parse_accent("  ").is_none());
        assert!(parse_accent("blue").is_none());
        let c = parse_accent("#0E9AA7").unwrap();
        assert_eq!((c.r, c.g, c.b), (0x0E, 0x9A, 0xA7));
    }

    #[test]
    fn 强调色写进调色板() {
        let mut cfg = Config {
            theme: ThemeMode::Light,
            accent: "#2E9E5B".into(),
            ..Config::default()
        };
        let t = build(&cfg);
        assert_eq!(
            (t.palette.accent.r, t.palette.accent.g, t.palette.accent.b),
            (0x2E, 0x9E, 0x5B)
        );
        assert_ne!(t.palette.accent_hover, t.palette.accent);
        // 没写强调色时用 WindFM 自己的调色板
        cfg.accent.clear();
        let d = build(&cfg);
        assert_eq!(d.palette.accent, light_palette().accent);
    }
}
