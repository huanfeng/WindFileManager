use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use windfm_core::history::RecentDirs;
use windfm_core::Session;

#[derive(Clone, PartialEq)]
pub struct SessionSnapshot {
    pub session: Session,
    pub roam_homes: [Vec<Option<PathBuf>>; 2],
}

impl SessionSnapshot {
    pub fn into_session(mut self) -> Session {
        for (pane, homes) in self.session.panes.iter_mut().zip(self.roam_homes) {
            for (path, home) in pane.tabs.iter_mut().zip(homes) {
                // 锁定标签的家已经不存在时，仍保留它当前所在的目录。
                if let Some(home) = home.filter(|home| home.is_dir()) {
                    *path = home;
                }
            }
        }
        self.session
    }
}

pub struct StateWriter {
    tx: SyncSender<(SessionSnapshot, RecentDirs)>,
    worker: JoinHandle<()>,
}

impl StateWriter {
    pub fn start(state_dir: &Path) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<(SessionSnapshot, RecentDirs)>(1);
        let session_path = state_dir.join("session.toml");
        let recent_path = state_dir.join("recent_dirs.toml");
        let worker = thread::Builder::new()
            .name("windfm-state".into())
            .spawn(move || {
                let mut saved_session = None;
                let mut saved_recent = None;
                while let Ok((session, recent)) = rx.recv() {
                    if saved_session.as_ref() != Some(&session)
                        && save(&session_path, &session.clone().into_session())
                    {
                        saved_session = Some(session);
                    }
                    if saved_recent.as_ref() != Some(&recent) && save(&recent_path, &recent) {
                        saved_recent = Some(recent);
                    }
                }
            })?;
        Ok(Self { tx, worker })
    }

    pub fn checkpoint(&self, session: SessionSnapshot, recent: RecentDirs) {
        // 写盘慢时最多排一份。下个定时周期会重新取当前状态。
        let _ = self.tx.try_send((session, recent));
    }

    pub fn finish(self, session: SessionSnapshot, recent: RecentDirs) {
        let _ = self.tx.send((session, recent));
        drop(self.tx);
        if self.worker.join().is_err() {
            log::error!("会话保存线程异常退出");
        }
    }
}

pub fn save_state(state_dir: &Path, session: SessionSnapshot, recent: RecentDirs) {
    save(&state_dir.join("session.toml"), &session.into_session());
    save(&state_dir.join("recent_dirs.toml"), &recent);
}

fn save(path: &Path, value: &impl serde::Serialize) -> bool {
    if let Err(e) = windfm_core::config::save_toml_atomic(path, value) {
        log::warn!("保存 {} 失败: {e}", path.display());
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windfm_core::config::load_toml;

    #[test]
    fn 后台存档不等退出且退出保存最新快照() {
        let dir = std::env::temp_dir().join(format!("windfm-autosave-{}", std::process::id()));
        let writer = StateWriter::start(&dir).unwrap();
        let mut snapshot = SessionSnapshot {
            session: Session {
                ratio: 0.32,
                ..Session::default()
            },
            roam_homes: [Vec::new(), Vec::new()],
        };
        let mut recent = RecentDirs::default();
        recent.touch(&dir);
        writer.checkpoint(snapshot.clone(), recent.clone());

        let session_path = dir.join("session.toml");
        let recent_path = dir.join("recent_dirs.toml");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if load_toml::<Session>(&session_path).unwrap() == snapshot.session
                && load_toml::<RecentDirs>(&recent_path).unwrap() == recent
            {
                break;
            }
            assert!(Instant::now() < deadline, "退出前应已落盘");
            thread::sleep(Duration::from_millis(10));
        }

        snapshot.session.ratio = 0.61;
        writer.finish(snapshot.clone(), recent);
        assert_eq!(
            load_toml::<Session>(&session_path).unwrap(),
            snapshot.session
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
