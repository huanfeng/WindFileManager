//! 文件着色规则（`colors.toml`）：按扩展名 / 类型 / 隐藏 / 新旧给列表里的条目上前景色。
//!
//! TC 老用户最依赖的视觉习惯之一：一眼分出可执行文件、压缩包、图片、今天新增的文件。
//! 规则从上到下第一条命中的生效；没命中用主题正文色。颜色分浅色 / 深色主题两套
//! （`fg` / `fg_dark`），深色没写就用浅色那个。

use serde::{Deserialize, Serialize};

use crate::entry::{Entry, EntryKind};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ColorRule {
    /// 给人看的名字（设置 / 文档里显示）。
    pub name: String,
    /// 扩展名列表（不带点、不分大小写）。空 = 不按扩展名限定。
    pub exts: Vec<String>,
    /// `dir` / `file` / 空（都算）。
    pub kind: String,
    /// 只匹配隐藏 / 系统文件（`Some(true)`），或只匹配普通文件（`Some(false)`）。
    pub hidden: Option<bool>,
    /// 修改时间在最近 N 天内。
    pub newer_days: Option<u32>,
    /// `#RRGGBB`。
    pub fg: String,
    /// 深色主题下的颜色，空 = 同 `fg`。
    pub fg_dark: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ColorsConfig {
    pub rules: Vec<ColorRule>,
}

impl ColorsConfig {
    /// 预置规则：与 TC 常见配色同一思路，但只留最常用的几类。
    pub fn defaults() -> Self {
        let rule = |name: &str, exts: &[&str], fg: &str, fg_dark: &str| ColorRule {
            name: name.into(),
            exts: exts.iter().map(|s| s.to_string()).collect(),
            fg: fg.into(),
            fg_dark: fg_dark.into(),
            ..Default::default()
        };
        Self {
            rules: vec![
                ColorRule {
                    name: "隐藏 / 系统".into(),
                    hidden: Some(true),
                    fg: "#8A8F98".into(),
                    fg_dark: "#7C8390".into(),
                    ..Default::default()
                },
                rule(
                    "可执行",
                    &["exe", "com", "bat", "cmd", "ps1", "msi", "sh", "app"],
                    "#1F7A3F",
                    "#5CCB84",
                ),
                rule(
                    "压缩包",
                    &[
                        "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "jar", "apk",
                    ],
                    "#7C3AED",
                    "#B794F6",
                ),
                rule(
                    "图片",
                    &[
                        "png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "heic", "tif",
                        "tiff",
                    ],
                    "#B45309",
                    "#F2B450",
                ),
                rule(
                    "音视频",
                    &[
                        "mp3", "flac", "wav", "aac", "ogg", "mp4", "mkv", "avi", "mov", "webm",
                    ],
                    "#0E7490",
                    "#5BC8E0",
                ),
                rule(
                    "文档",
                    &[
                        "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pdf", "md", "txt",
                    ],
                    "#1D4ED8",
                    "#8AB4F8",
                ),
                ColorRule {
                    name: "今天新增".into(),
                    kind: "file".into(),
                    newer_days: Some(1),
                    fg: "#C2410C".into(),
                    fg_dark: "#FB923C".into(),
                    ..Default::default()
                },
            ],
        }
    }

    /// 第一条命中规则的颜色 (r, g, b)。`dark` 选深色那套。
    /// `now` 由调用方每帧取一次传进来（逐行调用，不在这里反复问系统时间）。
    pub fn color_for(
        &self,
        e: &Entry,
        dark: bool,
        now: std::time::SystemTime,
    ) -> Option<(u8, u8, u8)> {
        if e.is_parent() {
            return None;
        }
        let ext = e.ext();
        let hidden = e.attrs.hidden || e.attrs.system;
        for r in &self.rules {
            if let Some(h) = r.hidden {
                if h != hidden {
                    continue;
                }
            }
            match r.kind.as_str() {
                "dir" if e.kind != EntryKind::Dir => continue,
                "file" if e.kind == EntryKind::Dir => continue,
                _ => {}
            }
            if !r.exts.is_empty() && !r.exts.iter().any(|x| x.eq_ignore_ascii_case(ext)) {
                continue;
            }
            if let Some(days) = r.newer_days {
                let fresh = e
                    .modified
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|d| d.as_secs() <= u64::from(days) * 86_400);
                if !fresh {
                    continue;
                }
            }
            let hex = if dark && !r.fg_dark.is_empty() {
                &r.fg_dark
            } else {
                &r.fg
            };
            if let Some(c) = parse_hex(hex) {
                return Some(c);
            }
        }
        None
    }
}

fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Attrs;

    fn file(name: &str) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            size: Some(1),
            modified: Some(std::time::SystemTime::now()),
            created: None,
            attrs: Attrs::default(),
        }
    }

    #[test]
    fn 默认规则按顺序命中() {
        // 条目的 modified 在 now 之后建，duration_since 会 Err；把"现在"往后拨一秒
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        let c = ColorsConfig::defaults();
        // exe 命中"可执行"（排在"今天新增"之前）
        assert_eq!(
            c.color_for(&file("a.EXE"), false, now),
            Some((0x1F, 0x7A, 0x3F))
        );
        assert_eq!(
            c.color_for(&file("a.exe"), true, now),
            Some((0x5C, 0xCB, 0x84))
        );
        // 无扩展名的新文件落到"今天新增"
        assert_eq!(
            c.color_for(&file("notes"), false, now),
            Some((0xC2, 0x41, 0x0C))
        );
        // 旧文件、无规则 → None
        let mut old = file("old.bin");
        old.modified = Some(std::time::SystemTime::UNIX_EPOCH);
        assert_eq!(c.color_for(&old, false, now), None);
        // 隐藏优先于扩展名
        let mut h = file("h.exe");
        h.attrs.hidden = true;
        assert_eq!(c.color_for(&h, false, now), Some((0x8A, 0x8F, 0x98)));
        // `..` 永不着色
        assert_eq!(c.color_for(&Entry::parent(), false, now), None);
    }

    #[test]
    fn 深色缺省回退浅色() {
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        let c = ColorsConfig {
            rules: vec![ColorRule {
                exts: vec!["rs".into()],
                fg: "#112233".into(),
                ..Default::default()
            }],
        };
        assert_eq!(
            c.color_for(&file("m.rs"), true, now),
            Some((0x11, 0x22, 0x33))
        );
        assert!(parse_hex("#12345").is_none());
    }
}
