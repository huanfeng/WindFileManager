//! 这份程序是怎么装上的，决定「有新版」时该告诉用户做什么。
//!
//! 现在只有两种分发物：scoop 包与 zip。将来若出安装版，加一个枚举值、
//! 在 [`Channel::detect_with`] 里认出来、在 [`Channel::upgrade`] 里给出动作即可，
//! 调用方（对话框）只按 [`Upgrade`] 渲染，不认识具体渠道。

use std::path::{Path, PathBuf};

/// scoop 里的应用名，也是 bucket 里 manifest 的名字。
pub const APP_NAME: &str = "wind-filemanager";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// 装在 scoop 的 `apps\wind-filemanager\` 下。
    Scoop,
    /// 从 zip 解压出来的绿色版（含 exe 旁有 `portable` 标记的）。
    Zip,
}

/// 「有新版」时给用户的动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Upgrade {
    /// 让用户在终端里执行这条命令（可复制）。
    Command(String),
    /// 让用户去下载页取新包自行替换。
    Download,
}

impl Channel {
    /// 按当前 exe 路径识别；scoop 的安装根从环境变量 `SCOOP` / `SCOOP_GLOBAL` 推。
    pub fn detect(exe: &Path) -> Channel {
        let mut roots: Vec<PathBuf> = Vec::new();
        for var in ["SCOOP", "SCOOP_GLOBAL"] {
            if let Some(v) = std::env::var_os(var) {
                roots.push(PathBuf::from(v));
            }
        }
        Channel::detect_with(exe, &roots)
    }

    /// 可注入 scoop 根目录的版本，便于测试。
    ///
    /// 两条证据，满足任一即认：exe 在某个 scoop 根的 `apps\wind-filemanager\` 下；
    /// 或路径里依次出现 含 `scoop` 的目录 / `apps` / `wind-filemanager`
    /// （scoop 装在默认位置、或自定义位置但目录名里带 scoop 时的兜底）。
    pub fn detect_with(exe: &Path, scoop_roots: &[PathBuf]) -> Channel {
        let app_dir = |root: &Path| root.join("apps").join(APP_NAME);
        if scoop_roots.iter().any(|r| starts_with_ci(exe, &app_dir(r))) {
            return Channel::Scoop;
        }
        let parts: Vec<String> = exe
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let hit = parts.windows(2).enumerate().any(|(i, w)| {
            w[0] == "apps" && w[1] == APP_NAME && parts[..i].iter().any(|p| p.contains("scoop"))
        });
        if hit {
            Channel::Scoop
        } else {
            Channel::Zip
        }
    }

    pub fn upgrade(self) -> Upgrade {
        match self {
            // `scoop update <app>` 会先刷新 bucket 再升级这个应用，一条命令够用
            Channel::Scoop => Upgrade::Command(format!("scoop update {APP_NAME}")),
            Channel::Zip => Upgrade::Download,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Channel::Scoop => "scoop",
            Channel::Zip => "zip（绿色版）",
        }
    }
}

/// Windows 路径不分大小写；按组件比，免得 `C:\Scoop` 与 `c:\scoop` 对不上。
fn starts_with_ci(path: &Path, prefix: &Path) -> bool {
    let norm = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    let (a, b) = (norm(path), norm(prefix));
    a.len() >= b.len() && a[..b.len()] == b[..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认_scoop_目录认作_scoop() {
        let exe = Path::new(r"C:\Users\me\scoop\apps\wind-filemanager\0.2.0\windfm.exe");
        assert_eq!(Channel::detect_with(exe, &[]), Channel::Scoop);
        let cur = Path::new(r"C:\Users\me\scoop\apps\wind-filemanager\current\windfm.exe");
        assert_eq!(Channel::detect_with(cur, &[]), Channel::Scoop);
    }

    #[test]
    fn 自定义根目录靠环境变量认出来_且不分大小写() {
        let exe = Path::new(r"D:\Tools\Pkg\apps\wind-filemanager\current\windfm.exe");
        assert_eq!(Channel::detect_with(exe, &[]), Channel::Zip);
        let roots = [PathBuf::from(r"d:\tools\pkg")];
        assert_eq!(Channel::detect_with(exe, &roots), Channel::Scoop);
    }

    #[test]
    fn 别的_app_或普通目录是_zip() {
        for p in [
            r"C:\Users\me\scoop\apps\other\1.0\windfm.exe",
            r"D:\Apps\windfm\windfm.exe",
            r"C:\Users\me\apps\wind-filemanager\windfm.exe",
        ] {
            assert_eq!(Channel::detect_with(Path::new(p), &[]), Channel::Zip, "{p}");
        }
    }

    #[test]
    fn 升级动作随渠道不同() {
        assert_eq!(
            Channel::Scoop.upgrade(),
            Upgrade::Command("scoop update wind-filemanager".into())
        );
        assert_eq!(Channel::Zip.upgrade(), Upgrade::Download);
    }
}
