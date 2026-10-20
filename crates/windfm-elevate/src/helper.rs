//! 辅助进程这一端：连上主程序建的管道，逐条执行请求直到主程序断开。
//!
//! 它以管理员身份运行，所以只连**拉起它的那个进程**建的管道（核对管道服务端进程号），
//! 别的进程就算抢先建了同名管道也指挥不了它。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windfm_vfs::local::LocalFs;
use windfm_vfs::Vfs;

use crate::proto::{read_req, write_resp, Req};

/// 这么久没有请求、手上也没有打开着的文件，辅助进程就自己退出。下次再要提权会重新
/// 弹 UAC；换来的是管理员身份的进程不会在后台一直挂着。
pub const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);

/// 辅助进程的活动记录，给闲置看门狗看。
pub struct Activity {
    began: Instant,
    /// 最近一次请求处理完的时刻（相对 `began` 的毫秒）。
    last_ms: AtomicU64,
    /// 还有没关的写入句柄（复制大文件时两次写入之间可能隔很久，比如等用户答冲突）。
    open_files: AtomicBool,
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            last_ms: AtomicU64::new(0),
            open_files: AtomicBool::new(false),
        }
    }
}

impl Activity {
    fn touch(&self, open_files: bool) {
        self.last_ms
            .store(self.began.elapsed().as_millis() as u64, Ordering::SeqCst);
        self.open_files.store(open_files, Ordering::SeqCst);
    }

    /// 闲置够久了。
    pub fn idle_for(&self, limit: Duration) -> bool {
        let last = Duration::from_millis(self.last_ms.load(Ordering::SeqCst));
        !self.open_files.load(Ordering::SeqCst) && self.began.elapsed() - last >= limit
    }
}

/// 逐条执行请求，对端关闭即返回。读写分开传，管道句柄两头共用一个 `File`。
pub fn serve(r: impl Read, w: impl Write, activity: &Activity) -> io::Result<()> {
    let mut r = BufReader::new(r);
    let mut w = BufWriter::new(w);
    let mut files: HashMap<u32, File> = HashMap::new();
    let mut next = 1u32;
    while let Some(req) = read_req(&mut r)? {
        let resp = exec(req, &mut files, &mut next);
        write_resp(&mut w, &resp)?;
        activity.touch(!files.is_empty());
    }
    Ok(())
}

fn exec(req: Req, files: &mut HashMap<u32, File>, next: &mut u32) -> io::Result<u32> {
    // 与普通权限走同一份本地实现（只读文件先去掉只读位再删等细节都在那里）
    let fs = LocalFs;
    match req {
        Req::Mkdir(p) => fs.mkdir(&p).map(|_| 0),
        Req::MkdirAll(p) => fs::create_dir_all(&p).map(|_| 0),
        Req::Rename(a, b) => fs.rename(&a, &b).map(|_| 0),
        Req::RemoveFile(p) => fs.remove_file(&p).map(|_| 0),
        Req::RemoveDir(p) => fs.remove_dir(&p).map(|_| 0),
        Req::CreateNew(p) => fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
            .map(|_| 0),
        Req::Open(p) => {
            let f = File::create(&p)?;
            let h = *next;
            *next = next.wrapping_add(1).max(1);
            files.insert(h, f);
            Ok(h)
        }
        Req::Write(h, data) => match files.get_mut(&h) {
            Some(f) => f.write_all(&data).map(|_| 0),
            None => Err(io::Error::other("文件句柄无效")),
        },
        Req::Close(h) => {
            files.remove(&h);
            Ok(0)
        }
        Req::SetModified(p, t) => fs.set_modified(&p, t).map(|_| 0),
        Req::Trash(paths) => trash::delete_all(&paths)
            .map(|_| 0)
            .map_err(|e| io::Error::other(e.to_string())),
    }
}

/// 辅助进程入口。`args` 是 [`crate::HELPER_ARG`] 之后的参数：管道名、主程序进程号。
/// 返回进程退出码。
pub fn run_helper(args: &[String]) -> i32 {
    #[cfg(windows)]
    {
        let (Some(name), Some(parent)) = (args.first(), args.get(1)) else {
            return 2;
        };
        let Ok(parent) = parent.parse::<u32>() else {
            return 2;
        };
        if !name.starts_with(r"\\.\pipe\") {
            return 2;
        }
        let Ok(pipe) = fs::OpenOptions::new().read(true).write(true).open(name) else {
            return 3;
        };
        if crate::win::pipe_server_pid(&pipe) != Some(parent) {
            return 4;
        }
        let activity = std::sync::Arc::new(Activity::default());
        {
            let activity = activity.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(15));
                if activity.idle_for(IDLE_EXIT) {
                    // 主程序那边看到进程已退出，下次要用时重新拉起
                    std::process::exit(0);
                }
            });
        }
        match serve(&pipe, &pipe, &activity) {
            Ok(()) => 0,
            Err(_) => 5,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{read_resp, write_req};

    #[test]
    fn 按序执行并回应() {
        let d = std::env::temp_dir().join(format!("windfm-elevate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let sub = d.join("a").join("b");
        let file = sub.join("f.txt");
        let mut input = Vec::new();
        for req in [
            Req::MkdirAll(sub.clone()),
            Req::Open(file.clone()),
            Req::Write(1, b"hello ".to_vec()),
            Req::Write(1, b"world".to_vec()),
            Req::Close(1),
            Req::Write(1, b"x".to_vec()),
            Req::Mkdir(sub.clone()),
            Req::Rename(file.clone(), sub.join("g.txt")),
        ] {
            write_req(&mut input, &req).unwrap();
        }
        let mut out = Vec::new();
        let activity = Activity::default();
        serve(input.as_slice(), &mut out, &activity).unwrap();
        assert!(!activity.idle_for(Duration::from_secs(60)), "刚处理过请求");
        assert!(
            activity.idle_for(Duration::ZERO),
            "句柄都关了，零闲置即可退出"
        );
        let mut r = out.as_slice();
        let resps: Vec<_> = (0..8).map(|_| read_resp(&mut r).unwrap()).collect();
        assert!(resps[0].is_ok());
        assert_eq!(resps[1].as_ref().unwrap(), &1, "第一个句柄号是 1");
        assert!(resps[2].is_ok() && resps[3].is_ok() && resps[4].is_ok());
        assert!(resps[5].is_err(), "关闭后的句柄不能再写");
        assert_eq!(
            resps[6].as_ref().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(resps[7].is_ok());
        assert_eq!(fs::read(sub.join("g.txt")).unwrap(), b"hello world");
        assert!(r.is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
