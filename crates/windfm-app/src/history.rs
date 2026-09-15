//! 面向用户的操作历史：每个复制 / 移动 / 删除任务结束记一行，落在
//! `<配置目录>/state/history.log`。与 `windfm.log` 分开——那个是给排障看的技术日志，
//! 这个回答的是"昨天我把哪个目录挪到哪儿去了"，一行一件事，纯文本，随手能 grep。
//! 只追加不轮转：一行百来字节，一年也就几 MB，删了也不影响程序。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use windfm_ops::JobKind;

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join("state").join("history.log")
}

/// 追加一条：`时间  操作  N 项 [→ 目标]  结果  首个源…`。失败只记技术日志，不打扰用户。
pub fn append(
    config_dir: &Path,
    kind: JobKind,
    cancelled: bool,
    errors: usize,
    sources: &[PathBuf],
    dest: Option<&Path>,
) {
    let line = format_line(chrono::Local::now(), kind, cancelled, errors, sources, dest);
    let p = path(config_dir);
    let r = p
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| OpenOptions::new().create(true).append(true).open(&p))
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = r {
        log::warn!("写操作历史失败 {}: {e}", p.display());
    }
}

fn format_line(
    now: chrono::DateTime<chrono::Local>,
    kind: JobKind,
    cancelled: bool,
    errors: usize,
    sources: &[PathBuf],
    dest: Option<&Path>,
) -> String {
    let result = if cancelled {
        "已取消".to_string()
    } else if errors > 0 {
        format!("{errors} 项出错")
    } else {
        "完成".to_string()
    };
    let mut s = format!(
        "{}  {}  {} 项",
        now.format("%Y-%m-%d %H:%M:%S"),
        kind.label(),
        sources.len()
    );
    if let Some(d) = dest {
        s.push_str(&format!("  → {}", d.display()));
    }
    s.push_str(&format!("  {result}"));
    // 源列出前 3 个，够认出是哪一批；再多就是数字了
    let shown: Vec<String> = sources
        .iter()
        .take(3)
        .map(|p| p.display().to_string())
        .collect();
    if !shown.is_empty() {
        s.push_str("  ");
        s.push_str(&shown.join(" | "));
        if sources.len() > 3 {
            s.push_str(&format!(" … 等 {} 项", sources.len()));
        }
    }
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 一行一件事() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 9, 15, 13, 5, 0)
            .unwrap();
        use chrono::TimeZone;
        let srcs: Vec<PathBuf> = (0..5)
            .map(|i| PathBuf::from(format!("C:\\a\\f{i}")))
            .collect();
        let line = format_line(
            now,
            JobKind::Move,
            false,
            2,
            &srcs,
            Some(Path::new("D:\\b")),
        );
        assert_eq!(
            line,
            "2026-09-15 13:05:00  移动  5 项  → D:\\b  2 项出错  C:\\a\\f0 | C:\\a\\f1 | C:\\a\\f2 … 等 5 项\n"
        );
        let line = format_line(now, JobKind::DeleteTrash, true, 0, &srcs[..1], None);
        assert!(line.ends_with("  已取消  C:\\a\\f0\n"), "{line}");
    }
}
