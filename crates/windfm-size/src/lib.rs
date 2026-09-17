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
                if believable(path, st) {
                    self.remember(path, st, Source::Everything);
                    return Some((st, Source::Everything));
                }
                // 不可信就当它没答，落到下面的实际遍历。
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

/// Everything 给出的统计可不可信。
///
/// 它对**没索引的卷**（网络盘、`subst` 出来的盘、某些文件系统）是正常应答 **0 条**，
/// 在协议层面与"这个目录真的是空的"无法区分。照单全收的结果就是：网络盘上每个目录
/// 都显示 0 字节，还被缓存住，几十秒内连重算都不会发生。
///
/// 非零的结果一律可信（Everything 不会凭空多报）。只有 0 需要核验，而"真的是空目录"
/// 极易证伪——读一条目录项就够，不必遍历整棵树。读不动（权限、网络断开）时按"不可信"
/// 处理：让实际遍历去跑，它会把错误如实报出来，好过默默显示 0。
fn believable(path: &Path, st: DirStats) -> bool {
    if st.files > 0 || st.dirs > 0 {
        return true;
    }
    std::fs::read_dir(path).is_ok_and(|mut it| it.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-size-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 零结果_只有真空目录才可信() {
        let d = temp("believable");

        // 空目录：0 是对的
        assert!(
            believable(&d, DirStats::default()),
            "真空目录报 0 应当可信"
        );

        // 非空目录报 0：Everything 没索引这个卷，必须判为不可信、退回实际遍历
        std::fs::write(d.join("a.txt"), b"x").unwrap();
        assert!(
            !believable(&d, DirStats::default()),
            "目录里明明有东西却报 0，说明这个卷没被索引"
        );

        // 只有子目录、没有文件，同样不可信
        let d2 = temp("believable-subdir");
        std::fs::create_dir(d2.join("sub")).unwrap();
        assert!(!believable(&d2, DirStats::default()));

        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn 非零结果一律可信_不做多余的读盘() {
        // Everything 不会凭空多报；非零时不该再去碰磁盘（网络盘上那一次 read_dir
        // 也是要往返的）。用一个不存在的路径来证明这条分支没有读盘。
        let ghost = Path::new(r"Z:\definitely\not\there");
        let st = DirStats {
            files: 3,
            dirs: 1,
            bytes: 1234,
        };
        assert!(believable(ghost, st));
    }

    #[test]
    fn 读不动的目录按不可信处理() {
        // 路径根本不存在 → read_dir 失败 → 不可信 → 交给实际遍历去如实报错，
        // 好过默默显示 0。
        assert!(!believable(
            Path::new(r"Z:\definitely\not\there"),
            DirStats::default()
        ));
    }
}
