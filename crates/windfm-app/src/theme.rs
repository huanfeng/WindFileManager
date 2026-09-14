//! 主题：从 `config.toml` 的 `theme` / `accent` 派生 windui 主题。
//!
//! 只改调色板里与强调色相关的几个槽位，其余（间距、圆角、各控件主题）沿用 windui 的
//! 浅色 / 深色默认——它们已经和 Windows 11 / macOS 的现代控件观感对齐，应用层只需要
//! 决定"明暗"和"品牌色"两件事。

use windui::geometry::Color;
use windui::theme::Theme;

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
    t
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
        // 没写强调色时保持 windui 默认
        cfg.accent.clear();
        let d = build(&cfg);
        assert_eq!(d.palette.accent, Theme::default().palette.accent);
    }
}
