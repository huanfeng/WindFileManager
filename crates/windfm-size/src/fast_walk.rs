//! 并行目录遍历：N 个线程共享一个目录栈，各自累计，最后合并。
//!
//! 目录枚举是 IO 等待为主的活，SSD 上多线程能把队列填满，比单线程快数倍；
//! 机械盘上收益小但也不慢。`DirEntry::metadata` 在 Windows 直接用枚举带回的数据，
//! 每个条目零额外系统调用。

use std::fs;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use windfm_vfs::walk::DirStats;

struct Shared {
    stack: Mutex<Vec<PathBuf>>,
    cv: Condvar,
    /// 正在处理中的目录数：栈空且它为 0 才算完。
    busy: AtomicUsize,
    done: AtomicBool,
}

/// 统计 `root` 子树。返回 `None` 表示被取消。读不到的子目录跳过（计入 `dirs`）。
pub fn dir_stats(root: &Path, threads: usize, cancel: &AtomicBool) -> Option<DirStats> {
    let n = if threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
    } else {
        threads.max(1)
    };
    let shared = Shared {
        stack: Mutex::new(vec![root.to_path_buf()]),
        cv: Condvar::new(),
        busy: AtomicUsize::new(0),
        done: AtomicBool::new(false),
    };
    let totals: Vec<DirStats> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .map(|_| s.spawn(|| worker(&shared, cancel)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut st = DirStats::default();
    for t in totals {
        st.bytes += t.bytes;
        st.files += t.files;
        st.dirs += t.dirs;
    }
    Some(st)
}

fn worker(sh: &Shared, cancel: &AtomicBool) -> DirStats {
    let mut st = DirStats::default();
    loop {
        let dir = {
            let mut stack = sh.stack.lock().unwrap();
            loop {
                if sh.done.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    sh.done.store(true, Ordering::Relaxed);
                    sh.cv.notify_all();
                    return st;
                }
                if let Some(d) = stack.pop() {
                    sh.busy.fetch_add(1, Ordering::AcqRel);
                    break d;
                }
                if sh.busy.load(Ordering::Acquire) == 0 {
                    // 没人在干活、栈也空了：全部完成
                    sh.done.store(true, Ordering::Relaxed);
                    sh.cv.notify_all();
                    return st;
                }
                stack = sh.cv.wait(stack).unwrap();
            }
        };
        let mut subdirs = Vec::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for de in rd.flatten() {
                let Ok(md) = de.metadata() else { continue };
                let ft = md.file_type();
                if ft.is_dir() {
                    st.dirs += 1;
                    subdirs.push(de.path());
                } else if ft.is_symlink() {
                    // 符号链接 / 交接点不跟进：跟进会把别处的东西算进来，还可能绕圈
                    st.files += 1;
                } else {
                    st.files += 1;
                    st.bytes += md.len();
                }
            }
        }
        {
            let mut stack = sh.stack.lock().unwrap();
            stack.extend(subdirs);
            sh.busy.fetch_sub(1, Ordering::AcqRel);
            sh.cv.notify_all();
        }
    }
}

/// 单线程参照实现（测试用）。
#[cfg(test)]
pub(crate) fn dir_stats_seq(root: &Path) -> std::io::Result<DirStats> {
    let mut st = DirStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for de in fs::read_dir(&dir)?.flatten() {
            let md = de.metadata()?;
            if md.file_type().is_dir() {
                st.dirs += 1;
                stack.push(de.path());
            } else {
                st.files += 1;
                if !md.file_type().is_symlink() {
                    st.bytes += md.len();
                }
            }
        }
    }
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-size-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 并行与单线程结果一致() {
        let d = temp("walk");
        // 三层、每层几个目录几个文件
        for a in 0..4 {
            for b in 0..3 {
                let p = d.join(format!("a{a}/b{b}/c"));
                fs::create_dir_all(&p).unwrap();
                fs::write(p.join("x.bin"), vec![0u8; 100 + a * 10 + b]).unwrap();
                fs::write(d.join(format!("a{a}/b{b}/y.txt")), b"hello").unwrap();
            }
        }
        let seq = dir_stats_seq(&d).unwrap();
        let par = dir_stats(&d, 0, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            (par.bytes, par.files, par.dirs),
            (seq.bytes, seq.files, seq.dirs)
        );
        assert_eq!(par.dirs, 4 + 12 + 12);
        assert_eq!(par.files, 24);
        let one = dir_stats(&d, 1, &AtomicBool::new(false)).unwrap();
        assert_eq!(one.bytes, seq.bytes);
        // 取消：立即返回 None
        assert!(dir_stats(&d, 0, &AtomicBool::new(true)).is_none());
        let _ = fs::remove_dir_all(&d);
    }
}
