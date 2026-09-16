//! 显示用格式化：大小、日期。

use std::time::SystemTime;

use crate::config::SizeFormat;

/// 人类可读大小：`1023 B` / `12.4 KB` / `3.2 GB`。小于 10 保留一位小数，否则取整。
/// 状态行、进度、属性等处用；列表的大小列按配置走 [`format_size`]。
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{v:.0} {}", UNITS[i])
    }
}

/// 列表大小列：按 [`SizeFormat`] 格式化。
///
/// - `Auto`：按量级挑单位，KB 以上一位小数（`1.5 KB` / `369.4 MB` / `3.2 GB`），
///   同一列里单位对齐在右边，一眼能比大小；
/// - `Bytes`：千分位字节数（`378,252,435`），精确但十位数会撑爆窄列；
/// - `Kb` / `Mb`：固定单位，KB 向上取整（资源管理器的做法，1 字节也是 `1 KB`），
///   MB 一位小数。
pub fn format_size(bytes: u64, fmt: SizeFormat) -> String {
    const KB: f64 = 1024.0;
    match fmt {
        SizeFormat::Bytes => grouped(bytes),
        SizeFormat::Kb => format!("{} KB", grouped(bytes.div_ceil(1024))),
        SizeFormat::Mb => {
            let v = bytes as f64 / (KB * KB);
            format!("{} MB", grouped_fixed1(v))
        }
        SizeFormat::Auto => {
            const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
            if bytes < 1024 {
                return format!("{bytes} B");
            }
            let mut v = bytes as f64;
            let mut i = 0;
            while v >= 1024.0 && i < UNITS.len() - 1 {
                v /= KB;
                i += 1;
            }
            format!("{} {}", grouped_fixed1(v), UNITS[i])
        }
    }
}

/// 一位小数、整数部分千分位：`1234.56` → `1,234.6`。
fn grouped_fixed1(v: f64) -> String {
    let s = format!("{v:.1}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, "0"));
    format!("{}.{frac}", grouped(int.parse::<u64>().unwrap_or(0)))
}

/// 千分位分组：`1234567` → `1,234,567`。列表大小列用它，比人类可读单位更便于对齐比较。
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 本地时间格式化（chrono strftime 语法）。
pub fn format_time(t: SystemTime, fmt: &str) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format(fmt).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 大小单位() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(12 * 1024 * 1024 + 400 * 1024), "12 MB");
        assert_eq!(human_size(3_435_973_836), "3.2 GB");
    }

    #[test]
    fn 大小列按配置() {
        let mib = 1024 * 1024;
        assert_eq!(format_size(0, SizeFormat::Auto), "0 B");
        assert_eq!(format_size(1023, SizeFormat::Auto), "1023 B");
        assert_eq!(format_size(1536, SizeFormat::Auto), "1.5 KB");
        assert_eq!(format_size(378_252_435, SizeFormat::Auto), "360.7 MB");
        assert_eq!(format_size(3_435_973_836, SizeFormat::Auto), "3.2 GB");
        assert_eq!(format_size(378_252_435, SizeFormat::Bytes), "378,252,435");
        assert_eq!(format_size(0, SizeFormat::Kb), "0 KB");
        assert_eq!(format_size(1, SizeFormat::Kb), "1 KB");
        assert_eq!(format_size(378_252_435, SizeFormat::Kb), "369,388 KB");
        assert_eq!(format_size(512, SizeFormat::Mb), "0.0 MB");
        assert_eq!(format_size(378_252_435, SizeFormat::Mb), "360.7 MB");
        assert_eq!(format_size(2000 * mib, SizeFormat::Mb), "2,000.0 MB");
    }

    #[test]
    fn 千分位() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1234567), "1,234,567");
    }
}

/// 剩余时间的人话：`45 秒` / `3 分 20 秒` / `1 小时 5 分`。
///
/// 只给两级精度——"1 小时 5 分 33 秒"里的秒对判断"还要等多久"毫无帮助，反倒让这串
/// 数字每秒都在跳。超过一天按天算，那种任务看的也不是秒。
pub fn human_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..=59 => format!("{secs} 秒"),
        60..=3599 => {
            let (m, s) = (secs / 60, secs % 60);
            if s == 0 {
                format!("{m} 分")
            } else {
                format!("{m} 分 {s} 秒")
            }
        }
        3600..=86399 => {
            let (h, m) = (secs / 3600, (secs % 3600) / 60);
            if m == 0 {
                format!("{h} 小时")
            } else {
                format!("{h} 小时 {m} 分")
            }
        }
        _ => {
            let (d, h) = (secs / 86400, (secs % 86400) / 3600);
            if h == 0 {
                format!("{d} 天")
            } else {
                format!("{d} 天 {h} 小时")
            }
        }
    }
}

#[cfg(test)]
mod duration_tests {
    use super::human_duration;
    use std::time::Duration;

    #[test]
    fn 剩余时间只给两级精度() {
        let s = |n| human_duration(Duration::from_secs(n));
        assert_eq!(s(0), "0 秒");
        assert_eq!(s(45), "45 秒");
        assert_eq!(s(59), "59 秒");
        assert_eq!(s(60), "1 分");
        assert_eq!(s(200), "3 分 20 秒");
        assert_eq!(s(3599), "59 分 59 秒");
        assert_eq!(s(3600), "1 小时");
        assert_eq!(s(3900), "1 小时 5 分");
        assert_eq!(s(86400), "1 天");
        assert_eq!(s(90000), "1 天 1 小时");
    }
}
