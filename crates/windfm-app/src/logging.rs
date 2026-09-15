//! 统一日志：`log` 门面 + 写文件的后端。
//!
//! release 是 GUI 子系统、没有控制台，`eprintln!` 等于没打；用户报"没反应"时唯一能
//! 拿到的证据是日志文件。所有层（windui 平台层、宿主、WindFM 各 crate）都经 `log` 门面
//! 落到同一个文件 `<配置目录>/state/windfm.log`，带时间、级别、模块路径，
//! 排查时按模块与时间对齐就能看出一条操作在哪一层断掉。
//!
//! 级别（低到高：error / warn / info / debug / trace）由环境变量 `WINDFM_LOG` 决定，
//! 缺省 `debug`；`WINDFM_TRACE=1` 等价于 `trace`（指针、按键逐条记录，量大）。
//! 第三方 crate（notify、wgpu…）的输出压到 warn 以上，免得淹没自己的。
//! 文件超过 4 MB 时启动把它挪成 `windfm.log.1`（只留一代）；debug 构建同时回显到 stderr。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use log::{Level, LevelFilter, Log, Metadata, Record};

const ROTATE_BYTES: u64 = 4 * 1024 * 1024;

struct FileLogger {
    file: Mutex<Option<File>>,
    level: LevelFilter,
    echo_stderr: bool,
}

impl Log for FileLogger {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= self.level && m.level() <= cap_for(m.target())
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!(
            "{} {:5} {}: {}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
            r.level(),
            r.target(),
            r.args()
        );
        if self.echo_stderr {
            eprint!("{line}");
        }
        if let Ok(mut f) = self.file.lock() {
            if let Some(f) = f.as_mut() {
                let _ = f.write_all(line.as_bytes());
                // error 级别立刻落盘：崩溃前的最后几行最要紧。
                if r.level() <= Level::Error {
                    let _ = f.flush();
                }
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.file.lock() {
            if let Some(f) = f.as_mut() {
                let _ = f.flush();
            }
        }
    }
}

/// 第三方 crate 的日志上限：只留 warn 及以上。
fn cap_for(target: &str) -> Level {
    if target.starts_with("windfm") || target.starts_with("windui") {
        Level::Trace
    } else {
        Level::Warn
    }
}

/// 从环境变量取级别：`WINDFM_LOG=trace|debug|info|warn|error|off`，`WINDFM_TRACE=1` 即 trace。
fn level_from_env() -> LevelFilter {
    if let Some(v) = std::env::var_os("WINDFM_LOG") {
        let v = v.to_string_lossy().to_ascii_lowercase();
        return match v.as_str() {
            "trace" => LevelFilter::Trace,
            "debug" => LevelFilter::Debug,
            "info" => LevelFilter::Info,
            "warn" | "warning" => LevelFilter::Warn,
            "error" => LevelFilter::Error,
            "off" | "none" => LevelFilter::Off,
            _ => LevelFilter::Debug,
        };
    }
    if std::env::var_os("WINDFM_TRACE").is_some() {
        return LevelFilter::Trace;
    }
    LevelFilter::Debug
}

/// 超过阈值就挪成 `.1`（覆盖上一代）。
fn rotate(path: &Path) {
    let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > ROTATE_BYTES);
    if too_big {
        let old = path.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(path, &old);
    }
}

/// 安装日志后端并返回日志文件路径。只能调一次；失败（目录不可写）时退化为只回显 stderr。
pub fn init(path: PathBuf) -> PathBuf {
    let level = level_from_env();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    rotate(&path);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
    let logger = FileLogger {
        file: Mutex::new(file),
        level,
        echo_stderr: cfg!(debug_assertions),
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 第三方日志压到warn() {
        assert_eq!(cap_for("windfm_app::app"), Level::Trace);
        assert_eq!(cap_for("windui::platform::win32"), Level::Trace);
        assert_eq!(cap_for("notify::windows"), Level::Warn);
    }
}
