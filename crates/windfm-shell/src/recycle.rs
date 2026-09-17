//! 这个位置支不支持回收站。
//!
//! 只有本地卷才有回收站。网络共享、多数可移动介质、以及某些文件系统上，"删除到
//! 回收站"实际执行的是**永久删除**——而界面照样写着"移到回收站"，用户以为还能捞
//! 回来。这个模块就是为了让提示说实话。

use std::path::Path;

/// `path` 所在的位置能不能把删除项收进回收站。
///
/// 判据是问系统：`SHQueryRecycleBin` 对没有回收站的卷会报错。比"按盘符类型猜"准
/// ——同样是可移动盘，装了回收站的 U 盘与没装的读卡器表现不同，只有系统知道。
///
/// 拿不准时返回 `false`：宁可提示"永久删除"而实际进了回收站（用户虚惊一场、东西
/// 还在），也不能反过来——提示说能捞回来、实际却没了。
pub fn recycle_available(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};

        // 压缩包内没有回收站可言。
        let Some(root) = volume_root(path) else {
            return false;
        };
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: root 是有效的宽字符串，info 按文档填好了 cbSize。
        unsafe { SHQueryRecycleBinW(&HSTRING::from(root.as_str()), &mut info) }.is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// 路径所属的卷根（`D:\`、`\\server\share\`）。取不到就返回 `None`。
///
/// 用路径前缀而不去问系统：这一层已经覆盖实际会遇到的情形，且不必为一句提示文案
/// 去开卷句柄。与 windfm-ops 的调度器按卷限流同一套判据。
fn volume_root(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(pre) => match pre.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                Some(format!("{}:\\", (d as char).to_ascii_uppercase()))
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(format!(
                "\\\\{}\\{}\\",
                server.to_string_lossy(),
                share.to_string_lossy()
            )),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 卷根取自路径前缀() {
        assert_eq!(volume_root(Path::new(r"d:\a\b")).as_deref(), Some("D:\\"));
        // 期望值写成非 raw 串：raw 串结不了尾随反斜杠。
        assert_eq!(
            volume_root(Path::new(r"\\srv\share\x")).as_deref(),
            Some("\\\\srv\\share\\")
        );
        // 相对路径没有卷根可言
        assert!(volume_root(Path::new(r"a\b")).is_none());
    }

    #[test]
    fn 本地系统盘应当有回收站() {
        // 这是唯一能在任何 Windows 机器上稳定成立的断言：系统盘必有回收站。
        #[cfg(windows)]
        {
            let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
            assert!(
                recycle_available(Path::new(&format!("{sys}\\"))),
                "系统盘 {sys} 应当支持回收站"
            );
        }
    }

    #[test]
    fn 网络共享上没有回收站() {
        // 反方向的证据：能判"有"不算本事，要能判"没有"才救得了人。
        // 用一个必然不存在的共享——SHQueryRecycleBin 对它会报错，正是我们要的答案。
        #[cfg(windows)]
        assert!(!recycle_available(Path::new(
            r"\\windfm-no-such-host\share\x"
        )));
    }

    #[test]
    fn 取不到卷根时按不支持处理() {
        // 宁可提示"永久删除"而实际进了回收站，也不能反过来。
        assert!(!recycle_available(Path::new("relative/path")));
    }
}
