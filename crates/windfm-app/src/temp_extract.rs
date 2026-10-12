//! 压缩包**内**的条目交给外部程序（系统剪贴板、拖出窗口）之前，先解到临时目录。
//!
//! 包内路径（`x.zip\a\b.txt`）只有 WindFM 的 vfs 认得，资源管理器拿到会报"找不到"。
//! 所以要么先解出来交真实路径，要么只在 WindFM 内部流转。解出来的东西可能很大，
//! 超过 `extract_confirm_mb` 先问一句，免得一次误操作解出几个 G。
//!
//! 临时目录：`%TEMP%/windfm/xfer/<进程号>-<序号>/`，每次一个新目录，免得与上一次
//! 同名文件撞上冲突询问。不在退出时删：剪贴板上的文件可能在 WindFM 退出之后才被粘贴；
//! 改为启动时清掉一天以前的。

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use windfm_vfs::Vfs;

/// 文件数超过这个也要问：几万个小文件，字节数不大，解起来照样慢、照样塞满临时目录。
const CONFIRM_FILES: u64 = 5000;

/// 临时目录保留多久。
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// 要解出来的量（按包内索引记的解压后大小，不必真解）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub bytes: u64,
    pub files: u64,
}

impl Estimate {
    /// 超过阈值要先问。`limit_mb == 0` 表示从不问。
    pub fn needs_confirm(&self, limit_mb: u64) -> bool {
        limit_mb != 0 && (self.bytes > limit_mb * 1024 * 1024 || self.files > CONFIRM_FILES)
    }

    /// "1.2 GB，3,456 个文件"。
    pub fn describe(&self) -> String {
        format!(
            "{}，{} 个文件",
            windfm_core::format::human_size(self.bytes),
            windfm_core::format::grouped(self.files)
        )
    }
}

/// 估算 `paths` 解出来有多大。包的索引已缓存（面板列它时读过），这里只是查表。
pub fn estimate(vfs: &dyn Vfs, paths: &[PathBuf]) -> io::Result<Estimate> {
    let cancel = AtomicBool::new(false);
    let mut est = Estimate::default();
    for p in paths {
        let md = vfs.metadata(p)?;
        if md.is_dir {
            let st = windfm_vfs::walk::dir_stats(vfs, p, &cancel)?;
            est.bytes += st.bytes;
            est.files += st.files;
        } else {
            est.bytes += md.size;
            est.files += 1;
        }
    }
    Ok(est)
}

fn root() -> PathBuf {
    std::env::temp_dir().join("windfm").join("xfer")
}

/// 新建一个本次专用的空目录。
pub fn fresh_dir() -> io::Result<PathBuf> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = root().join(format!("{}-{n}", std::process::id()));
    // 上次同进程号留下的残余（进程号会复用）：清掉，保证是空的
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `sources` 解进 `dir` 之后各自的路径（顶层名字不变）。
pub fn outputs(sources: &[PathBuf], dir: &Path) -> Vec<PathBuf> {
    sources
        .iter()
        .filter_map(|s| s.file_name().map(|n| dir.join(n)))
        .collect()
}

/// 在 `dir` 里给 `sources` 的顶层各项先占个位（空文件 / 空目录）。
///
/// 拖出时文件要到松手才解出来，但拖动途中接收方就会看这些路径（判断光标、是否接收），
/// 路径不存在有的程序会拒收。占位让它们看到的是"存在的文件"。
pub fn placeholders(vfs: &dyn Vfs, sources: &[PathBuf], dir: &Path) -> io::Result<Vec<PathBuf>> {
    let out = outputs(sources, dir);
    for (src, o) in sources.iter().zip(&out) {
        if vfs.metadata(src)?.is_dir {
            std::fs::create_dir_all(o)?;
        } else {
            std::fs::File::create(o)?;
        }
    }
    Ok(out)
}

/// 把 `sources`（文件或目录）解进 `dir`，返回顶层的输出路径。同步执行，`cancel` 置位后
/// 尽快以 `Interrupted` 返回；`done` 累计已写出的字节（给进度框）。
pub fn extract_sync(
    vfs: &dyn Vfs,
    sources: &[PathBuf],
    dir: &Path,
    cancel: &AtomicBool,
    done: &AtomicU64,
) -> io::Result<Vec<PathBuf>> {
    let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "已取消");
    for src in sources {
        let base = src.parent().unwrap_or(src);
        for item in windfm_vfs::walk::walk(vfs, src, cancel)? {
            if cancel.load(Ordering::Relaxed) {
                return Err(interrupted());
            }
            let rel = safe_rel(&item.rel)?;
            let out = dir.join(rel);
            if item.is_dir {
                std::fs::create_dir_all(&out)?;
                continue;
            }
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut r = vfs.open_read(&base.join(&item.rel))?;
            // 顶层那项可能是 [`placeholders`] 放的空文件，覆盖它；更深的一律 create_new：
            // 本次的目录是新建的空目录，已有同名文件只可能是包里条目重名或被人抢先放了
            // 链接——都不该覆盖 / 跟随
            let top = rel.components().count() == 1;
            let mut w = std::fs::OpenOptions::new()
                .write(true)
                .create(top)
                .truncate(top)
                .create_new(!top)
                .open(&out)?;
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(interrupted());
                }
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])?;
                done.fetch_add(n as u64, Ordering::Relaxed);
            }
            if let Some(t) = item.modified {
                let _ = w.set_modified(t);
            }
        }
    }
    Ok(outputs(sources, dir))
}

/// 包内条目名来自不可信的压缩包：`../../x` 或绝对路径会让拼出的路径跑出临时目录
/// （Zip Slip）。只放行全部由普通名字组成的相对路径。
fn safe_rel(rel: &Path) -> io::Result<&Path> {
    use std::path::Component;
    if rel.components().all(|c| matches!(c, Component::Normal(_))) {
        Ok(rel)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("压缩包条目路径不安全: {}", rel.display()),
        ))
    }
}

/// 清掉一天以前的临时目录。启动时在后台线程调一次。
pub fn sweep_old() {
    let Ok(rd) = std::fs::read_dir(root()) else {
        return;
    };
    let now = SystemTime::now();
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > KEEP);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 超过字节或文件数才问_零表示从不问() {
        let mb = 1024 * 1024;
        let small = Estimate {
            bytes: 10 * mb,
            files: 3,
        };
        assert!(!small.needs_confirm(200));
        let big = Estimate {
            bytes: 300 * mb,
            files: 3,
        };
        assert!(big.needs_confirm(200));
        assert!(!big.needs_confirm(0));
        let many = Estimate {
            bytes: mb,
            files: CONFIRM_FILES + 1,
        };
        assert!(many.needs_confirm(200));
    }

    #[test]
    fn 跑出目录的条目名被拒() {
        assert!(safe_rel(Path::new("a/b.txt")).is_ok());
        assert!(safe_rel(Path::new("../x")).is_err());
        assert!(safe_rel(Path::new("a/../../x")).is_err());
        assert!(safe_rel(Path::new(r"C:\x")).is_err());
        assert!(safe_rel(Path::new("/x")).is_err());
    }

    #[test]
    fn 从压缩包里同步解出文件与目录() {
        let dir = std::env::temp_dir().join(format!("windfm-tx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("t.zip");
        windfm_vfs::create_empty_zip(&zip).unwrap();
        let vfs = windfm_vfs::composite();
        let put = |rel: &str, data: &[u8]| {
            let mut w = vfs.create(&zip.join(rel)).unwrap();
            std::io::Write::write_all(&mut w, data).unwrap();
            // 包内写入以 flush 收尾，直接 drop 视为放弃这一条
            std::io::Write::flush(&mut w).unwrap();
        };
        put("a.txt", b"hello");
        vfs.mkdir(&zip.join("sub")).unwrap();
        put("sub/b.txt", b"world!");
        let srcs = vec![zip.join("a.txt"), zip.join("sub")];
        let est = estimate(&*vfs, &srcs).unwrap();
        assert_eq!(
            est,
            Estimate {
                bytes: 11,
                files: 2
            }
        );

        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        // 先占位再解：顶层文件被覆盖、目录照常往里写
        let ph = placeholders(&*vfs, &srcs, &out).unwrap();
        assert_eq!(std::fs::metadata(&ph[0]).unwrap().len(), 0);
        let done = AtomicU64::new(0);
        let got = extract_sync(&*vfs, &srcs, &out, &AtomicBool::new(false), &done).unwrap();
        assert_eq!(done.load(Ordering::Relaxed), 11);
        assert_eq!(got, vec![out.join("a.txt"), out.join("sub")]);
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(out.join("sub/b.txt")).unwrap(), b"world!");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
