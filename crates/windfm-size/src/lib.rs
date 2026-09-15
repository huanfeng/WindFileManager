//! 目录容量服务：策略链自动选最快可用者。
//!
//! | 策略 | 前提 | 速度 |
//! |------|------|------|
//! | [`everything`] | Windows 且 Everything 正在运行 | 大目录几十毫秒——它已经把整卷索引在内存里 |
//! | [`fast_walk`] | 无 | 受磁盘限制，多线程并行枚举子目录 |
//!
//! MFT 全卷索引（Everything 的做法本身）需要管理员权限打开卷句柄，作为后续可选组件；
//! 这里先把"借力 Everything"与"并行遍历"两条做扎实，接口与设计文档 §5.10 一致。
//!
//! 结果按路径缓存一小段时间：Space 连按、Alt+Shift+Enter 算整栏时同一目录不重复扫。

#[cfg(windows)]
pub mod everything;
pub mod fast_walk;
pub mod search;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use windfm_vfs::walk::DirStats;

/// 缓存有效期：目录监视只盯当前目录，子树深处的变化感知不到，靠过期兜底。
const CACHE_TTL: Duration = Duration::from_secs(45);

/// 策略链 + 缓存。实现 [`windfm_ops::SizeProvider`]，交给操作引擎。
pub struct SizeService {
    use_everything: AtomicBool,
    threads: usize,
    cache: Mutex<HashMap<PathBuf, (DirStats, Instant, Source)>>,
}

/// 结果来自哪条策略（状态栏 / 日志用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Everything,
    Walk,
}

impl SizeService {
    /// `threads` 为 0 = 按 CPU 数自动。
    pub fn new(use_everything: bool, threads: usize) -> Self {
        Self {
            use_everything: AtomicBool::new(use_everything),
            threads,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_use_everything(&self, on: bool) {
        self.use_everything.store(on, Ordering::Relaxed);
    }

    /// 让某个目录（及其祖先）的缓存失效：目录里刚做过复制 / 删除时调用。
    pub fn invalidate(&self, path: &Path) {
        let mut c = self.cache.lock().unwrap();
        c.retain(|k, _| !path.starts_with(k));
    }

    /// 统计并返回来源；`None` = 两条策略都不适用（压缩包内等），调用方退回 vfs 遍历。
    pub fn dir_stats_with_source(
        &self,
        path: &Path,
        cancel: &AtomicBool,
    ) -> Option<(DirStats, Source)> {
        if windfm_vfs::split_archive_path(path).is_some() {
            return None;
        }
        if let Some((st, at, src)) = self.cache.lock().unwrap().get(path) {
            if at.elapsed() < CACHE_TTL {
                return Some((*st, *src));
            }
        }
        #[cfg(windows)]
        if self.use_everything.load(Ordering::Relaxed) {
            if let Some(st) = everything::dir_stats(path, Duration::from_secs(4)) {
                self.remember(path, st, Source::Everything);
                return Some((st, Source::Everything));
            }
        }
        let st = fast_walk::dir_stats(path, self.threads, cancel)?;
        self.remember(path, st, Source::Walk);
        Some((st, Source::Walk))
    }

    fn remember(&self, path: &Path, st: DirStats, src: Source) {
        let mut c = self.cache.lock().unwrap();
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(path.to_path_buf(), (st, Instant::now(), src));
    }
}

impl windfm_ops::SizeProvider for SizeService {
    fn dir_stats(&self, path: &Path, cancel: &AtomicBool) -> Option<DirStats> {
        self.dir_stats_with_source(path, cancel).map(|(st, _)| st)
    }
}
