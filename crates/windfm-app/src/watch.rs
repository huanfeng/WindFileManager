//! 目录监视：当前目录有变化时自动刷新面板。
//!
//! 每栏一个常驻线程，**监视器归线程持有**：换目录是给线程发一条命令，建监视器
//! （`ReadDirectoryChangesW` 打开目录句柄）在线程上做——网络盘、断开的映射盘上这一步
//! 可能卡好几秒，此前在 UI 线程上做，切目录时整个界面跟着挂住。
//!
//! 事件在同一线程里合并，前后沿都刷：第一个事件**立刻**刷一次（外部程序删了个文件，
//! 面板马上跟上），随后的事件攒着，安静 400 ms 后再刷一次把最终状态显示出来——复制一批
//! 文件时系统会喷出成百上千个事件，逐个刷新会把面板刷成幻灯片。

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

const QUIET: Duration = Duration::from_millis(400);

enum Cmd {
    /// 改盯这个目录（`None` = 停止监视）。
    Watch(Option<PathBuf>),
    /// 监视器报了一次变化。
    Changed,
}

pub struct PaneWatcher {
    cmds: mpsc::Sender<Cmd>,
}

/// 建监视器盯 `dir`。失败（网络盘、权限）返回 `None`——没有监视只是不自动刷新。
fn make_watcher(dir: &Path, etx: mpsc::Sender<Cmd>) -> Option<RecommendedWatcher> {
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            // 纯访问类事件（读文件也会报）不算变化。
            if !matches!(ev.kind, notify::EventKind::Access(_)) {
                let _ = etx.send(Cmd::Changed);
            }
        }
    })
    .ok()?;
    w.watch(dir, RecursiveMode::NonRecursive).ok()?;
    Some(w)
}

impl PaneWatcher {
    /// 起监视线程；此时还没盯任何目录。`on_change` 在监视线程上被调用，返回 false 表示
    /// 接收方已消失、线程退出。
    pub fn new(pane: usize, on_change: impl Fn() -> bool + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let etx = tx.clone();
        std::thread::Builder::new()
            .name(format!("windfm-watch-{pane}"))
            .spawn(move || {
                let mut watcher: Option<RecommendedWatcher> = None;
                let apply = |cmd: Cmd, watcher: &mut Option<RecommendedWatcher>| -> bool {
                    match cmd {
                        Cmd::Watch(dir) => {
                            // 先放掉旧的再建新的：两个监视器同时盯着会把事件报两遍。
                            *watcher = None;
                            *watcher = dir.and_then(|d| make_watcher(&d, etx.clone()));
                            false
                        }
                        Cmd::Changed => true,
                    }
                };
                while let Ok(cmd) = rx.recv() {
                    if !apply(cmd, &mut watcher) {
                        continue;
                    }
                    // 前沿：第一个事件立刻刷
                    if !on_change() {
                        break;
                    }
                    // 后沿：安静期内的事件合并成一次，安静了才刷；期间没新事件就不重复。
                    // 换目录的命令照常处理——攒下的事件属于旧目录，切走了就不必再为它刷。
                    let mut more = false;
                    loop {
                        match rx.recv_timeout(QUIET) {
                            // 换目录命令把 `more` 清零：攒下的事件属于旧目录。
                            Ok(cmd) => more = apply(cmd, &mut watcher),
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    if more && !on_change() {
                        break;
                    }
                }
            })
            .expect("spawn watch thread");
        Self { cmds: tx }
    }

    /// 改盯 `dir`（不阻塞：建监视器在监视线程上做）。
    /// 压缩包内的路径盯包所在的目录：包文件一变（打包、包内删除）面板就重列。
    pub fn watch(&self, dir: &Path) {
        // 搜索结果不是一个目录，没有可盯的；操作完成后由 refresh_showing 刷新
        if windfm_vfs::results::is_results(dir) {
            let _ = self.cmds.send(Cmd::Watch(None));
            return;
        }
        let outer = windfm_vfs::split_archive_path(dir)
            .and_then(|(a, _)| a.parent().map(|p| p.to_path_buf()));
        let dir = outer.unwrap_or_else(|| dir.to_path_buf());
        let _ = self.cmds.send(Cmd::Watch(Some(dir)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 目录变化前沿立刻通知_后沿合并成一次() {
        let d = std::env::temp_dir().join(format!("windfm-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        let w = PaneWatcher::new(0, move || tx.send(()).is_ok());
        w.watch(&d);
        // 监视器在线程上建，就绪需要一点时间
        std::thread::sleep(Duration::from_millis(300));
        // 一批变化：前沿一次（不等安静期）+ 安静后至多一次，不再多。
        // 一次 write 在 Windows 上本身就是 Create + Modify 两个事件，所以哪怕只写一个
        // 文件也可能有后沿；断言的是"不超过两次"而不是恰好一次。
        for i in 0..5 {
            std::fs::write(d.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let t = std::time::Instant::now();
        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "建文件后应收到通知"
        );
        assert!(t.elapsed() < QUIET, "前沿通知不该等安静期");
        let trailing = rx.recv_timeout(QUIET * 2).is_ok();
        assert!(trailing, "一批写入安静后应再刷一次");
        assert!(rx.recv_timeout(QUIET * 2).is_err(), "不该有第三次");
        let _ = std::fs::remove_dir_all(&d);
    }
}
