//! 目录监视：当前目录有变化时自动刷新面板。
//!
//! 每栏一个 `notify` 监视器（非递归，只盯当前目录），换目录就换监视对象。事件在一个
//! 常驻线程里合并：连续变化只在安静 400 ms 后触发一次刷新——复制一批文件时系统会喷出
//! 成百上千个事件，逐个刷新会把面板刷成幻灯片。

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

const QUIET: Duration = Duration::from_millis(400);

pub struct PaneWatcher {
    watcher: Option<RecommendedWatcher>,
    /// 监视器回调 → 合并线程。
    events: mpsc::Sender<()>,
}

impl PaneWatcher {
    /// 建监视器骨架并起合并线程；此时还没盯任何目录。`on_change` 在合并线程上被调用，
    /// 返回 false 表示接收方已消失、线程退出。
    pub fn new(pane: usize, on_change: impl Fn() -> bool + Send + 'static) -> Self {
        let (etx, erx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name(format!("windfm-watch-{pane}"))
            .spawn(move || {
                // 收到第一个事件后等到安静期结束再发一次；期间新事件只是延后。
                while erx.recv().is_ok() {
                    while erx.recv_timeout(QUIET).is_ok() {}
                    if !on_change() {
                        break;
                    }
                }
            })
            .expect("spawn watch thread");
        Self {
            watcher: None,
            events: etx,
        }
    }

    /// 改盯 `dir`。失败（网络盘、权限）静默放弃——没有监视只是不自动刷新。
    /// 压缩包内的路径盯包所在的目录：包文件一变（打包、包内删除）面板就重列。
    pub fn watch(&mut self, dir: &Path) {
        self.watcher = None;
        let outer = windfm_vfs::split_archive_path(dir)
            .and_then(|(a, _)| a.parent().map(|p| p.to_path_buf()));
        let dir = outer.as_deref().unwrap_or(dir);
        let etx = self.events.clone();
        let Ok(mut w) = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                // 纯访问类事件（读文件也会报）不算变化。
                if !matches!(ev.kind, notify::EventKind::Access(_)) {
                    let _ = etx.send(());
                }
            }
        }) else {
            return;
        };
        if w.watch(dir, RecursiveMode::NonRecursive).is_ok() {
            self.watcher = Some(w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 目录变化合并成一次通知() {
        let d = std::env::temp_dir().join(format!("windfm-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        let mut w = PaneWatcher::new(0, move || tx.send(()).is_ok());
        w.watch(&d);
        // 监视器就绪需要一点时间
        std::thread::sleep(Duration::from_millis(200));
        for i in 0..5 {
            std::fs::write(d.join(format!("f{i}.txt")), b"x").unwrap();
        }
        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "建文件后应收到通知"
        );
        // 五次写入在安静期内合并为一次；再等一个安静期不该有第二次
        assert!(rx.recv_timeout(QUIET * 2).is_err(), "不该重复通知");
        let _ = std::fs::remove_dir_all(&d);
    }
}
