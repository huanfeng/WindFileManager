//! 队列与工作线程。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use windfm_vfs::VfsRef;

use crate::ops::{run_job, JobEvent, JobSpec, Run};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

struct Queued {
    id: JobId,
    spec: JobSpec,
    cancel: Arc<AtomicBool>,
}

/// 任务引擎句柄。`Clone` 后各处提交的是同一条队列。
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Queued>,
    next: Arc<AtomicU64>,
    cancels: Arc<Mutex<HashMap<JobId, Arc<AtomicBool>>>>,
}

impl Engine {
    /// 启动工作线程。`report` 在工作线程上被调用，须自行把事件送回 UI 线程。
    pub fn new(vfs: VfsRef, report: impl Fn(JobEvent) + Send + 'static) -> Engine {
        let (tx, rx) = mpsc::channel::<Queued>();
        let cancels: Arc<Mutex<HashMap<JobId, Arc<AtomicBool>>>> = Default::default();
        let cancels_w = cancels.clone();
        thread::Builder::new()
            .name("windfm-ops".into())
            .spawn(move || {
                for q in rx {
                    {
                        let mut run = Run::new(q.id, vfs.as_ref(), &q.cancel, &report);
                        run_job(&mut run, &q.spec);
                    }
                    cancels_w.lock().unwrap().remove(&q.id);
                }
            })
            .expect("spawn ops thread");
        Engine {
            tx,
            next: Arc::new(AtomicU64::new(1)),
            cancels,
        }
    }

    pub fn submit(&self, spec: JobSpec) -> JobId {
        let id = JobId(self.next.fetch_add(1, Ordering::Relaxed));
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels.lock().unwrap().insert(id, cancel.clone());
        let _ = self.tx.send(Queued { id, spec, cancel });
        id
    }

    /// 取消一个任务：进行中的尽快停下，排队中的启动即结束。
    pub fn cancel(&self, id: JobId) {
        if let Some(c) = self.cancels.lock().unwrap().get(&id) {
            c.store(true, Ordering::Relaxed);
        }
    }

    pub fn cancel_all(&self) {
        for c in self.cancels.lock().unwrap().values() {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// 队列里（含进行中）还有多少任务。
    pub fn pending(&self) -> usize {
        self.cancels.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Decision, JobKind};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn engine() -> (Engine, Receiver<JobEvent>) {
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(windfm_vfs::local(), move |ev| {
            let _ = tx.send(ev);
        });
        (e, rx)
    }

    /// 收事件直到 Finished；冲突按 `decide` 回复。
    fn drain(
        rx: &Receiver<JobEvent>,
        mut decide: impl FnMut(&std::path::Path) -> (Decision, bool),
    ) -> (bool, usize, Vec<String>) {
        let mut errors = Vec::new();
        loop {
            let ev = rx.recv_timeout(Duration::from_secs(10)).expect("事件超时");
            match ev {
                JobEvent::Conflict { path, reply, .. } => {
                    let _ = reply.send(decide(&path));
                }
                JobEvent::Error { message, .. } => errors.push(message),
                JobEvent::Finished {
                    cancelled,
                    errors: n,
                    ..
                } => return (cancelled, n, errors),
                _ => {}
            }
        }
    }

    fn tree(base: &std::path::Path) {
        fs::create_dir_all(base.join("src/sub")).unwrap();
        fs::write(base.join("src/a.txt"), b"aaaa").unwrap();
        fs::write(base.join("src/sub/b.txt"), b"bb").unwrap();
    }

    #[test]
    fn 复制整棵树并保留修改时间() {
        let d = temp("copy");
        tree(&d);
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled);
        assert_eq!(n, 0);
        assert_eq!(fs::read(d.join("dst/src/a.txt")).unwrap(), b"aaaa");
        assert_eq!(fs::read(d.join("dst/src/sub/b.txt")).unwrap(), b"bb");
        let m1 = fs::metadata(d.join("src/a.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let m2 = fs::metadata(d.join("dst/src/a.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(m1, m2, "复制保留修改时间");
        // 源还在
        assert!(d.join("src/a.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 冲突_跳过与覆盖() {
        let d = temp("conflict");
        fs::write(d.join("a.txt"), b"new").unwrap();
        fs::create_dir(d.join("dst")).unwrap();
        fs::write(d.join("dst/a.txt"), b"old").unwrap();
        let (e, rx) = engine();
        let spec = JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt")],
            dest_dir: Some(d.join("dst")),
        };
        e.submit(spec.clone());
        let mut asked = 0;
        drain(&rx, |_| {
            asked += 1;
            (Decision::Skip, false)
        });
        assert_eq!(asked, 1);
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"old", "跳过不覆盖");
        e.submit(spec);
        drain(&rx, |_| (Decision::Overwrite, true));
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"new");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 移动同卷走重命名_跨目录后源消失() {
        let d = temp("move");
        tree(&d);
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled && n == 0);
        assert!(!d.join("src").exists());
        assert!(d.join("dst/src/sub/b.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 永久删除自底向上() {
        let d = temp("delete");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::DeletePermanent,
            sources: vec![d.join("src")],
            dest_dir: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!d.join("src").exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// 复制到自己所在目录：源与目标同路径，必须跳过而不是把源截断成空。
    #[test]
    fn 复制到同一路径不会截断源文件() {
        let d = temp("same");
        fs::write(d.join("a.txt"), b"keep me").unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt")],
            dest_dir: Some(d.clone()),
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Overwrite, true));
        assert_eq!(n, 1, "{errs:?}");
        assert!(errs[0].contains("同一路径"));
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 容量计算汇总() {
        let d = temp("calc");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::CalcSize,
            sources: vec![d.join("src")],
            dest_dir: None,
        });
        loop {
            if let JobEvent::Finished { stats, .. } = rx.recv().unwrap() {
                let st = stats.unwrap();
                assert_eq!((st.bytes, st.files, st.dirs), (6, 2, 1));
                break;
            }
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 复制进自己的子目录被拒() {
        let d = temp("self");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("src/sub")),
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 1);
        assert!(errs[0].contains("源目录之内"));
        let _ = fs::remove_dir_all(&d);
    }
}
