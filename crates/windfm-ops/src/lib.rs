//! 文件操作引擎。
//!
//! 一个后台工作线程按提交顺序串行执行任务（设计 §5.4：默认入队串行）。UI 侧通过
//! [`Engine::new`] 传入的回调收事件——回调在**工作线程**上被调用，调用方负责把事件
//! 送回 UI 线程（windui 用 `App::channel` 的 `Sender`）。
//!
//! 冲突询问是"后台阻塞等 UI 决定"：工作线程发 [`JobEvent::Conflict`] 并附一个回信
//! 通道，UI 弹对话框，用户选完把 [`Decision`] 发回，工作线程才继续。

pub mod compare;
pub mod engine;
pub mod ops;

pub use engine::{Engine, JobId};

/// 目录容量的快速提供者（Everything IPC、并行遍历、将来的 MFT 索引）。
/// 返回 `None` 表示不适用（压缩包内等），引擎退回逐目录 vfs 遍历。
pub trait SizeProvider: Send + Sync {
    fn dir_stats(
        &self,
        path: &std::path::Path,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<DirStats>;
}
pub use ops::{Decision, JobEvent, JobKind, JobSpec};
pub use windfm_vfs::walk::DirStats;
