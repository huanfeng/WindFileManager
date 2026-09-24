//! 文件着色规则（`colors.toml`）：按扩展名 / 类型 / 隐藏 / 新旧给列表里的条目上前景色。
//!
//! TC 老用户最依赖的视觉习惯之一：一眼分出可执行文件、压缩包、图片、今天新增的文件。
//! 规则从上到下第一条命中的生效；没命中用主题正文色。颜色分浅色 / 深色主题两套
//! （`fg` / `fg_dark`），深色没写就用浅色那个。
//!
//! # 两种着色为什么不抢同一块地方
//!
//! 这里有两套互不相干的信息想说：**这是什么类型的文件**（[`ColorRule`]）与
//! **它有多新**（[`AgeColors`]）。一行字只有一个颜色，谁压过谁都会丢掉一半信息。
//!
//! 出路是把一行名字拆成两段各管一头：主名染年龄色，扩展名染类型色，
//! 于是 `setup.exe` 是"橙主名 + 绿后缀"——既是今天下载的，也是个可执行文件。
//! 只有当这个文件**旧到没有年龄档命中**时才退回老样子：整行类型色。这样配置
//! 关掉年龄着色、或看一个多年没动的目录，外观与从前完全一致。
//!
//! 出口是 [`ColorsConfig::colors_for`]，返回 [`EntryColors`] 两段色；
//! 老接口 [`ColorsConfig::color_for`] 仍在，只管类型那一段。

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

/// 年龄着色的一档：修改时间在 `days` 天以内就用这个颜色。
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct AgeTier {
    /// 上界，单位天。按升序排的第一个满足 `age <= days` 的档命中。
    pub days: u32,
    /// `#RRGGBB`。
    pub fg: String,
    /// 深色主题下的颜色，空 = 同 `fg`。
    pub fg_dark: String,
}

/// 按修改时间的梯度着色（TC 的"高亮最近改过的文件"，这里做成多档）。
///
/// 档位**由调用方按 `days` 升序理解**，但不要求配置文件里就是有序的：
/// [`Self::color_for`] 自己找 `days` 最小的那个命中档。手写配置很容易把顺序写乱，
/// 让顺序决定结果的话，那就是一个只在"文件刚好几天大"时才现形的 bug。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgeColors {
    /// 默认开。关掉之后整行退回类型色，与本功能上线前一模一样。
    pub enabled: bool,
    pub tiers: Vec<AgeTier>,
}

impl Default for AgeColors {
    fn default() -> Self {
        let tier = |days: u32, fg: &str, fg_dark: &str| AgeTier {
            days,
            fg: fg.into(),
            fg_dark: fg_dark.into(),
        };
        Self {
            enabled: true,
            tiers: vec![
                tier(1, "#C2410C", "#FB923C"),
                tier(3, "#B45309", "#E8A33D"),
                tier(7, "#8A6320", "#C8933C"),
                tier(30, "#6B5A3E", "#9A8A6B"),
            ],
        }
    }
}

impl AgeColors {
    /// 命中的档的颜色。关闭、`..`、没有修改时间、或比最大的档还旧都返回 None。
    pub fn color_for(
        &self,
        e: &Entry,
        dark: bool,
        now: std::time::SystemTime,
    ) -> Option<(u8, u8, u8)> {
        if !self.enabled || e.is_parent() {
            return None;
        }
        // 时间戳比"现在"还晚（时钟回拨、网络盘时间偏了）按 0 秒算：那显然是最新的，
        // 而 `duration_since` 在这种情况下给的是 Err，直接丢掉会让最新的文件反倒不着色。
        let m = e.modified?;
        let age_days = now
            .duration_since(m)
            .map(|d| d.as_secs() / 86_400)
            .unwrap_or(0);
        self.tiers
            .iter()
            .filter(|t| age_days <= u64::from(t.days))
            .min_by_key(|t| t.days)
            .and_then(|t| {
                parse_hex(if dark && !t.fg_dark.is_empty() {
                    &t.fg_dark
                } else {
                    &t.fg
                })
            })
    }
}

/// 一个条目的两段前景色。`None` = 这一段交给调用方的主题色去定。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryColors {
    /// 主名，以及大小 / 时间这些其他列。
    pub stem: Option<(u8, u8, u8)>,
    /// 扩展名（含"扩展名"列）。
    pub ext: Option<(u8, u8, u8)>,
}

impl EntryColors {
    /// 两段同色——调用方据此判断"其实不用分段画"，省掉一次测量与一次绘制。
    pub fn is_uniform(&self) -> bool {
        self.stem == self.ext
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ColorsConfig {
    pub rules: Vec<ColorRule>,
    /// 按修改时间的梯度着色。老的 `colors.toml` 里没有这一节，serde 补默认值——
    /// 于是升级上来的用户也默认开着，符合"默认开"的要求。
    pub age: AgeColors,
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
            ],
            // "今天新增"不再作为一条规则：它现在是 `age` 的第一档，
            // 留在这里只会抢走新文件的**扩展名**颜色，把类型信息挤掉。
            age: AgeColors::default(),
        }
    }

    /// 一个条目的两段颜色。见模块文档"两种着色为什么不抢同一块地方"。
    pub fn colors_for(&self, e: &Entry, dark: bool, now: std::time::SystemTime) -> EntryColors {
        let ty = self.color_for(e, dark, now);
        match self.age.color_for(e, dark, now) {
            // 够新：主名说年龄，后缀说类型（没有类型规则命中就也用年龄色，
            // 免得后缀突兀地掉回正文色）
            Some(age) => EntryColors {
                stem: Some(age),
                ext: ty.or(Some(age)),
            },
            // 旧文件：整行类型色，与本功能上线前一致
            None => EntryColors { stem: ty, ext: ty },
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
        // "今天新增"已从规则表里退场（改由 age 管），无扩展名的新文件不再命中任何类型规则
        assert_eq!(c.color_for(&file("notes"), false, now), None);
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
            ..Default::default()
        };
        assert_eq!(
            c.color_for(&file("m.rs"), true, now),
            Some((0x11, 0x22, 0x33))
        );
        assert!(parse_hex("#12345").is_none());
    }

    /// 档位命中取 `days` 最小的那一个，且**不依赖配置里的书写顺序**。
    #[test]
    fn 年龄档取最小满足项而非首个() {
        let now = std::time::SystemTime::now();
        let aged = |days: u64| {
            let mut e = file("x.bin");
            // +1 秒避开"整好等于边界"的抖动；命中判据是 age_days <= days
            e.modified = Some(now - std::time::Duration::from_secs(days * 86_400 + 1));
            e
        };
        // 故意乱序写：30 在前、1 在后
        let a = AgeColors {
            enabled: true,
            tiers: vec![
                AgeTier {
                    days: 30,
                    fg: "#303030".into(),
                    fg_dark: String::new(),
                },
                AgeTier {
                    days: 1,
                    fg: "#010101".into(),
                    fg_dark: "#0F0F0F".into(),
                },
            ],
        };
        assert_eq!(
            a.color_for(&aged(0), false, now),
            Some((1, 1, 1)),
            "今天 → 最小档"
        );
        assert_eq!(a.color_for(&aged(0), true, now), Some((0x0F, 0x0F, 0x0F)));
        assert_eq!(a.color_for(&aged(5), false, now), Some((0x30, 0x30, 0x30)));
        assert_eq!(a.color_for(&aged(90), false, now), None, "比最大的档还旧");
        assert_eq!(a.color_for(&Entry::parent(), false, now), None);
        // 时钟回拨 / 网络盘时间偏后：按"最新"算，而不是因为 Err 就不着色
        let mut future = file("f.bin");
        future.modified = Some(now + std::time::Duration::from_secs(3600));
        assert_eq!(a.color_for(&future, false, now), Some((1, 1, 1)));
        // 关掉就整个让位
        let off = AgeColors {
            enabled: false,
            ..a.clone()
        };
        assert_eq!(off.color_for(&aged(0), false, now), None);
    }

    /// 分段：够新的文件主名说年龄、后缀说类型；旧文件整行类型色。
    #[test]
    fn 两段色按新旧分工() {
        let now = std::time::SystemTime::now();
        let c = ColorsConfig::defaults();
        let mut fresh = file("setup.exe");
        fresh.modified = Some(now);
        let got = c.colors_for(&fresh, false, now);
        assert_eq!(got.stem, Some((0xC2, 0x41, 0x0C)), "主名用第一档年龄色");
        assert_eq!(got.ext, Some((0x1F, 0x7A, 0x3F)), "后缀仍是可执行的绿");
        assert!(!got.is_uniform());

        // 没有类型规则命中的新文件：两段同色，绘制侧据此走单段快路
        let mut plain = file("notes");
        plain.modified = Some(now);
        let got = c.colors_for(&plain, false, now);
        assert_eq!(got.stem, got.ext);
        assert!(got.is_uniform());

        // 旧文件：整行类型色，与本功能上线前一致
        let mut old = file("setup.exe");
        old.modified = Some(std::time::SystemTime::UNIX_EPOCH);
        let got = c.colors_for(&old, false, now);
        assert_eq!(got.stem, Some((0x1F, 0x7A, 0x3F)));
        assert!(got.is_uniform());
    }
}
