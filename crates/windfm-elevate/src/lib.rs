//! 提权辅助进程。
//!
//! 系统目录里的删除、写入普通权限做不了。做法照 Total Commander：用户在"需要管理员
//! 权限"的询问上点了继续，就以管理员身份（UAC）再起一个 `windfm.exe --admin-helper`，
//! 两边经命名管道一问一答，被拒的那些操作交给它做。辅助进程在主程序退出（管道一断）
//! 或闲置 [`helper::IDLE_EXIT`] 后退出，期间不再弹 UAC。
//!
//! 管道由**主程序**建、辅助进程来连，两头各自核对对方的进程号：辅助进程只听拉起它的
//! 那个进程的，主程序也只认自己拉起的那个辅助进程。
//!
//! 已知的取舍（TC 同样如此，微软也不把 UAC 当安全边界）：辅助进程活着的时候，
//! 同一用户下能注入主程序的进程也就能借它以管理员身份读写文件。闲置退出把这个窗口
//! 限制在"刚做过提权操作的那一阵"。

pub mod helper;
pub mod proto;
#[cfg(windows)]
mod win;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use windfm_ops::AdminFs;

pub use helper::run_helper;
use proto::{read_resp, write_req, Req};

/// 辅助进程的命令行开关：`windfm.exe --admin-helper <管道名> <主程序进程号>`。
pub const HELPER_ARG: &str = "--admin-helper";

/// 本平台、本进程需要的提权通道。已经是管理员、或平台不支持时返回 `None`——
/// 这时普通权限被拒就是真被拒，问了也没用。
pub fn admin() -> Option<Arc<Elevator>> {
    #[cfg(windows)]
    {
        if win::is_elevated() {
            return None;
        }
        Some(Arc::new(Elevator::default()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 到辅助进程的连接。所有操作共用一条管道，一问一答在锁里完成。
#[derive(Default, Clone)]
pub struct Elevator {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    conn: Mutex<Slot>,
    /// 把"拉起辅助进程"串起来。UAC 弹着的时候后来者在这里等，不占着 `conn`——
    /// 否则别的线程连"现在有没有连接"都问不了。
    launching: Mutex<()>,
    /// 用户在 UAC 上点"否"的累计次数。排在后面等着拉起的线程据此知道"刚被拒过"，
    /// 不再紧接着又弹一次。
    refusals: AtomicU64,
}

#[derive(Default)]
struct Slot {
    conn: Option<Conn>,
    /// 连接代号，每拉起一次加一。辅助进程里的句柄号各自从 1 数起，旧连接上开的
    /// 写入器绝不能把数据写到新连接里同号的文件上去。
    gen: u64,
}

struct Conn {
    #[cfg(windows)]
    launched: win::Launched,
}

impl Conn {
    fn pipe(&mut self) -> &mut std::fs::File {
        #[cfg(windows)]
        {
            &mut self.launched.pipe
        }
        #[cfg(not(windows))]
        {
            unreachable!("非 Windows 没有辅助进程")
        }
    }

    fn alive(&self) -> bool {
        #[cfg(windows)]
        {
            self.launched.alive()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

fn gone() -> io::Error {
    io::Error::other("管理员辅助进程已退出")
}

impl Elevator {
    /// 一问一答，连同这次用的连接代号一起返回。`gen` 给了就只在那一代连接上做
    /// （写入器用），连接换过代直接报错。
    fn call(&self, req: &Req, gen: Option<u64>) -> io::Result<(u32, u64)> {
        let mut g = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        if gen.is_some_and(|n| n != g.gen) {
            return Err(gone());
        }
        let cur = g.gen;
        let Some(c) = g.conn.as_mut() else {
            return Err(gone());
        };
        let pipe = c.pipe();
        let r = write_req(pipe, req).and_then(|_| read_resp(pipe));
        match r {
            Ok(resp) => resp.map(|v| (v, cur)),
            Err(_) => {
                // 管道断了：丢掉这条连接，下次 start 会重新拉起（再弹一次 UAC）
                g.conn = None;
                Err(gone())
            }
        }
    }

    fn unit(&self, req: Req) -> io::Result<()> {
        self.call(&req, None).map(|_| ())
    }

    fn live(&self) -> bool {
        let mut g = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        if g.conn.as_ref().is_some_and(|c| !c.alive()) {
            // 辅助进程闲置退出或被杀了
            g.conn = None;
        }
        g.conn.is_some()
    }
}

impl AdminFs for Elevator {
    fn start(&self) -> io::Result<()> {
        if self.live() {
            return Ok(());
        }
        let seen = self.inner.refusals.load(Ordering::SeqCst);
        let _launching = self
            .inner
            .launching
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.live() {
            return Ok(());
        }
        if self.inner.refusals.load(Ordering::SeqCst) != seen {
            return Err(refused());
        }
        #[cfg(windows)]
        {
            match win::launch() {
                Ok(launched) => {
                    let mut g = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
                    g.gen += 1;
                    g.conn = Some(Conn { launched });
                    Ok(())
                }
                Err(e) => {
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        self.inner.refusals.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e)
                }
            }
        }
        #[cfg(not(windows))]
        {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    fn mkdir(&self, path: &Path) -> io::Result<()> {
        self.unit(Req::Mkdir(path.to_path_buf()))
    }

    fn mkdir_all(&self, path: &Path) -> io::Result<()> {
        self.unit(Req::MkdirAll(path.to_path_buf()))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.unit(Req::Rename(from.to_path_buf(), to.to_path_buf()))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.unit(Req::RemoveFile(path.to_path_buf()))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.unit(Req::RemoveDir(path.to_path_buf()))
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        let (handle, gen) = self.call(&Req::Open(path.to_path_buf()), None)?;
        Ok(Box::new(AdminWriter {
            el: self.clone(),
            handle,
            gen,
        }))
    }

    fn create_new(&self, path: &Path) -> io::Result<()> {
        self.unit(Req::CreateNew(path.to_path_buf()))
    }

    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        self.unit(Req::SetModified(path.to_path_buf(), time))
    }

    fn trash(&self, paths: &[PathBuf]) -> io::Result<()> {
        self.unit(Req::Trash(paths.to_vec()))
    }
}

/// 辅助进程那边打开的文件。数据按块转过去；drop 时关闭。只认打开它的那一代连接。
struct AdminWriter {
    el: Elevator,
    handle: u32,
    gen: u64,
}

impl Write for AdminWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(proto::MAX_CHUNK);
        self.el
            .call(&Req::Write(self.handle, buf[..n].to_vec()), Some(self.gen))?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for AdminWriter {
    fn drop(&mut self) {
        let _ = self.el.call(&Req::Close(self.handle), Some(self.gen));
    }
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "没有获得管理员授权")
}
