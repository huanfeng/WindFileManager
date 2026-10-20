//! Windows 上的进程 / 管道细节：查本进程是否已提权、建管道、以管理员身份拉起辅助进程。

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_CANCELLED, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, HWND,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE,
};

/// 辅助进程连上来的最长等待。UAC 已经点过了，剩下只是进程启动的时间。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// 本进程是否已经以管理员身份运行（那就不需要辅助进程）。
pub fn is_elevated() -> bool {
    // SAFETY: 句柄由 OpenProcessToken 填出、用完即关；TOKEN_ELEVATION 按大小传入。
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut te = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut te as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && te.TokenIsElevated != 0
    }
}

pub fn pipe_server_pid(pipe: &File) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: 句柄在 `pipe` 存活期间有效。
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    Some(pid)
}

fn pipe_client_pid(pipe: &OwnedHandle) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: 同上。
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    Some(pid)
}

/// UAC 窗口的父窗口：前台窗口是本进程的才用（用户刚在我们的对话框上点了继续），
/// 否则不挂，免得挂到别的程序上。
fn owner_window() -> HWND {
    // SAFETY: 只读查询。
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            hwnd
        } else {
            HWND::default()
        }
    }
}

/// 管道名：带进程号和随机数，别人猜不到也撞不上。
fn pipe_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    format!(
        r"\\.\pipe\windfm-admin-{}-{:016x}",
        std::process::id(),
        h.finish()
    )
}

/// 一条已连上的辅助进程连接。`child` 留着进程句柄，drop 时一起关。
pub struct Launched {
    pub pipe: File,
    child: OwnedHandle,
}

impl Launched {
    /// 辅助进程还在（没闲置退出、没被杀）。
    pub fn alive(&self) -> bool {
        // SAFETY: child 有效。
        unsafe { WaitForSingleObject(HANDLE(self.child.as_raw_handle()), 0) != WAIT_OBJECT_0 }
    }
}

/// 管道只给本用户（对象属主）、管理员组、SYSTEM 访问。默认 DACL 还给 Everyone 读，
/// 别人只读连上这唯一一个实例，真正的辅助进程就连不进来了。
const PIPE_SDDL: &str = "D:P(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)";

fn create_pipe(name: &str) -> io::Result<OwnedHandle> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: sd 由系统分配，用完 LocalFree；SECURITY_ATTRIBUTES 在调用期间存活。
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(PIPE_SDDL),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(io::Error::other)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let raw = CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            Some(&sa),
        );
        let err = io::Error::last_os_error();
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if raw == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        // raw 是刚建成的有效句柄，此后只由 OwnedHandle 持有。
        Ok(OwnedHandle::from_raw_handle(raw.0))
    }
}

/// 建管道、以管理员身份拉起辅助进程（弹 UAC）、等它连上并核对是它本人。
pub fn launch() -> io::Result<Launched> {
    let name = pipe_name();
    let pipe = create_pipe(&name)?;
    let exe = std::env::current_exe()?;
    let exe = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(format!(
        "{} {} {}",
        crate::HELPER_ARG,
        name,
        std::process::id()
    ));
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner_window(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: info 里的字符串在调用期间存活。
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "没有获得管理员授权",
            ));
        }
        return Err(io::Error::other(format!("无法以管理员身份启动：{e}")));
    }
    if info.hProcess.is_invalid() {
        return Err(io::Error::other("无法以管理员身份启动：拿不到进程句柄"));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS 让句柄归我们关。
    let child = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };

    // ConnectNamedPipe 会一直阻塞，放到线程里等，主线程好盯着超时和子进程是否已退出。
    let raw_pipe = pipe.as_raw_handle() as usize;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: 主线程在收到本线程的回信之前不会关掉这个句柄。
        let r = unsafe { ConnectNamedPipe(HANDLE(raw_pipe as *mut _), None) };
        let ok = match r {
            Ok(()) => true,
            Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };
        let _ = tx.send(ok);
    });
    let began = Instant::now();
    let connected = loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ok) => break ok,
            Err(mpsc::RecvTimeoutError::Disconnected) => break false,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // SAFETY: child 有效。
                let exited = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 0) }
                    == WAIT_OBJECT_0;
                if exited || began.elapsed() > CONNECT_TIMEOUT {
                    // 自己连一下把等待线程放出来，再丢弃整条连接
                    let _ = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&name);
                    if rx.recv_timeout(Duration::from_secs(5)).is_err() {
                        // 等待线程还卡在 ConnectNamedPipe 里：句柄不能关（它还在用），
                        // 宁可漏掉这一个句柄
                        std::mem::forget(pipe);
                    }
                    return Err(io::Error::other("管理员辅助进程没有连上"));
                }
            }
        }
    };
    if !connected {
        return Err(io::Error::other("管理员辅助进程没有连上"));
    }
    // SAFETY: child 有效。
    let child_pid = unsafe { GetProcessId(HANDLE(child.as_raw_handle())) };
    if pipe_client_pid(&pipe) != Some(child_pid) {
        return Err(io::Error::other("连上管道的不是管理员辅助进程"));
    }
    Ok(Launched {
        pipe: File::from(pipe),
        child,
    })
}
