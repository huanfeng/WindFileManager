//! 用外部程序打开：默认关联程序、属性对话框、终端、用户配置的工具。

use std::path::Path;
use std::process::Command;

/// 被启动程序应当获得的工作目录。
///
/// 不给的话子进程继承的是**我们自己的**工作目录（通常是 windfm.exe 所在处），
/// 于是那些"在 exe 旁边找配置、往 exe 旁边写日志"的绿色软件会读错、写错地方。
/// 资源管理器双击一个 exe 时给的是它所在的文件夹，这里照同一条规矩：
/// 目录本身用它自己，文件用它的父目录。
fn launch_dir(path: &Path) -> Option<&Path> {
    let dir = if path.is_dir() { path } else { path.parent()? };
    dir.is_dir().then_some(dir)
}

/// 供一次性启动辅助进程使用。线程退出前完成关联程序的启动（包括 DDE）。
#[cfg(windows)]
pub fn open_default_in_helper(path: &Path) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let file = wide(path.as_os_str());
    let verb = wide_str("open");
    let dir = launch_dir(path).map(|dir| wide(dir.as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: dir
            .as_ref()
            .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(|e| format!("COM 初始化失败: {e}"))?;
        let result = ShellExecuteExW(&mut info);
        CoUninitialize();
        result.map_err(|e| format!("ShellExecuteEx 失败: {e}"))
    }
}

/// 用系统默认程序打开文件或目录。
pub fn open_default(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let file = wide(path.as_os_str());
        let verb = wide_str("open");
        // lpDirectory 必须显式给，见 `launch_dir`。空 Vec 时传 null（而不是指向空串）：
        // ShellExecute 对空串的处理没有保证，null 才是"照旧"的正式写法。
        let dir = launch_dir(path).map(|d| wide(d.as_os_str()));
        let dir_ptr = dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr()));
        let r = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                dir_ptr,
                SW_SHOWNORMAL,
            )
        };
        // 文档约定：返回值 > 32 为成功。
        if r.0 as usize > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecute 失败（{}）", r.0 as usize))
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(path);
        if let Some(d) = launch_dir(path) {
            cmd.current_dir(d);
        }
        cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path);
        if let Some(d) = launch_dir(path) {
            cmd.current_dir(d);
        }
        cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// 系统的属性对话框（Windows）；macOS 用 Finder 的"显示简介"。
pub fn show_properties(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
        };
        let file = wide(path.as_os_str());
        let verb = wide_str("properties");
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: 1,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"Finder\" to open information window of (POSIX file \"{}\" as alias)",
            path.display()
        );
        Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
        Err("此平台暂无属性对话框".into())
    }
}

/// 在目录打开终端。`terminal` 为空时用平台默认：Windows 优先 Windows Terminal，
/// 其次 cmd；macOS 用 Terminal.app。
pub fn open_terminal(dir: &Path, terminal: &str) -> Result<(), String> {
    if !terminal.trim().is_empty() {
        return run_tool(terminal, "", dir);
    }
    #[cfg(windows)]
    {
        if Command::new("wt.exe")
            .args(["-d", &dir.to_string_lossy()])
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        Command::new("cmd.exe")
            .args(["/c", "start", "cmd.exe"])
            .current_dir(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Command::new("x-terminal-emulator")
            .current_dir(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// 运行一条命令行。`exe` 可含参数模板已展开后的 `args`（简单按空白拆分，带引号的
/// 段落保持整体）。工作目录 `cwd`。
pub fn run_tool(exe: &str, args: &str, cwd: &Path) -> Result<(), String> {
    let exe = exe.trim();
    if exe.is_empty() {
        return Err("未配置程序".into());
    }
    let mut cmd = Command::new(exe);
    cmd.args(split_args(args));
    if cwd.is_dir() {
        cmd.current_dir(cwd);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("{exe}: {e}"))
}

/// 把命令行参数串按空白拆开，双引号内的空白不拆、引号本身去掉。
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut has = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quote = !in_quote;
                has = true;
            }
            c if c.is_whitespace() && !in_quote => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

#[cfg(windows)]
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 被启动的程序必须拿到**它自己那个目录**做工作目录。
    ///
    /// 不给的话它继承的是 windfm.exe 所在处，于是绿色软件会去我们的安装目录
    /// 读配置、写日志。这一条以前就是靠"没人注意"撑着的：ShellExecute 照样返回
    /// 成功，错只出现在别人的程序里。
    #[test]
    fn 启动目录取所在文件夹() {
        let dir = std::env::temp_dir().join("windfm-launch-dir");
        let file = dir.join("app.exe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, b"").unwrap();

        assert_eq!(launch_dir(&file), Some(dir.as_path()), "文件 → 它的父目录");
        assert_eq!(launch_dir(&dir), Some(dir.as_path()), "目录 → 它自己");
        // 父目录不存在（盘符根、已被删掉的路径）时不硬塞一个假目录进去
        assert_eq!(launch_dir(Path::new("no-such-relative-file")), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 参数拆分保留引号段() {
        assert_eq!(
            split_args(r#"-d "C:\My Dir" --x"#),
            vec!["-d", "C:\\My Dir", "--x"]
        );
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("\"\""), vec![""]);
    }
}
