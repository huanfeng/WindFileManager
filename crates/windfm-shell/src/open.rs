//! 用外部程序打开：默认关联程序、属性对话框、终端、用户配置的工具。

use std::path::Path;
use std::process::Command;

/// 用系统默认程序打开文件或目录。
pub fn open_default(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let file = wide(path.as_os_str());
        let verb = wide_str("open");
        let r = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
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
        Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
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
