use std::path::Path;

#[cfg(windows)]
const HELPER_ARG: &str = "--windfm-open-default-helper";

#[cfg(windows)]
pub fn run_helper_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(HELPER_ARG)) {
        return;
    }
    let result = args
        .next()
        .ok_or_else(|| "缺少要打开的路径".to_owned())
        .and_then(|path| windfm_shell::open::open_default_in_helper(Path::new(&path)));
    match result {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

/// 在后台调用。Windows 的关联程序可能在调用进程内加载 Shell 扩展，交给子进程隔离。
pub fn open(path: &Path) -> Result<(), String> {
    let started = std::time::Instant::now();
    log::info!("请求用默认程序打开 {}", path.display());
    let result = launch(path);
    let elapsed = started.elapsed().as_millis();
    match &result {
        Ok(()) => log::info!("已提交默认程序打开 {}（{elapsed} ms）", path.display()),
        Err(error) => log::warn!(
            "默认程序打开 {} 失败（{elapsed} ms）: {error}",
            path.display()
        ),
    }
    result
}

#[cfg(windows)]
fn launch(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let output = Command::new(exe)
        .arg(HELPER_ARG)
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("启动打开辅助进程失败: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let error = error.trim();
    if error.is_empty() {
        Err(format!("打开辅助进程退出（{}）", output.status))
    } else {
        Err(format!("{error}（{}）", output.status))
    }
}

#[cfg(not(windows))]
fn launch(path: &Path) -> Result<(), String> {
    windfm_shell::open_default(path)
}
