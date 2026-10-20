//! 文件操作引擎。
//!
//! 一个后台工作线程按提交顺序串行执行任务（设计 §5.4：默认入队串行）。UI 侧通过
//! [`Engine::new`] 传入的回调收事件——回调在**工作线程**上被调用，调用方负责把事件
//! 送回 UI 线程（windui 用 `App::channel` 的 `Sender`）。
//!
//! 冲突询问是"后台阻塞等 UI 决定"：工作线程发 [`JobEvent::Conflict`] 并附一个回信
//! 通道，UI 弹对话框，用户选完把 [`Decision`] 发回，工作线程才继续。
//!
//! 权限不够（系统目录等）也是同一套：工作线程发 [`JobEvent::NeedAdmin`]，用户选
//! "继续"就改走 [`AdminFs`]（以管理员身份运行的辅助进程）重做这一步。

pub mod compare;
pub mod engine;
pub mod ops;

pub use engine::{Engine, JobId, Limits, Pool};

/// 目录容量的快速提供者（Everything IPC、并行遍历、将来的 MFT 索引）。
/// 返回 `None` 表示不适用（压缩包内等），引擎退回逐目录 vfs 遍历。
pub trait SizeProvider: Send + Sync {
    fn dir_stats(
        &self,
        path: &std::path::Path,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<DirStats>;
}
pub use ops::{AdminDecision, Decision, JobEvent, JobKind, JobSpec};
pub use windfm_vfs::walk::DirStats;

/// 以管理员身份执行文件操作的通道（提权辅助进程）。
///
/// 普通权限被拒、用户点了"继续"才会走这里。[`AdminFs::start`] 负责把辅助进程拉起来
/// （可能弹 UAC），之后的各操作都假定它已就绪；辅助进程中途退出时各操作返回错误。
pub trait AdminFs: Send + Sync {
    /// 确保辅助进程在跑。用户在 UAC 上拒绝授权时返回错误。
    fn start(&self) -> std::io::Result<()>;
    fn mkdir(&self, path: &std::path::Path) -> std::io::Result<()>;
    fn mkdir_all(&self, path: &std::path::Path) -> std::io::Result<()>;
    fn rename(&self, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()>;
    fn remove_file(&self, path: &std::path::Path) -> std::io::Result<()>;
    fn remove_dir(&self, path: &std::path::Path) -> std::io::Result<()>;
    /// 创建（覆盖）文件并写入。写入器 drop 即关闭文件。
    fn create(&self, path: &std::path::Path) -> std::io::Result<Box<dyn std::io::Write + Send>>;
    /// 新建空文件，已存在则失败。
    fn create_new(&self, path: &std::path::Path) -> std::io::Result<()>;
    fn set_modified(
        &self,
        path: &std::path::Path,
        time: std::time::SystemTime,
    ) -> std::io::Result<()>;
    /// 删除到回收站。
    fn trash(&self, paths: &[std::path::PathBuf]) -> std::io::Result<()>;
}

/// 这个错误换成管理员身份有没有可能做成：只认"拒绝访问"，压缩包内的路径不算
/// （那是格式只读之类的问题，提权也没用）。
pub fn needs_admin(e: &std::io::Error, path: &std::path::Path) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied && !windfm_vfs::inside_archive(path)
}
