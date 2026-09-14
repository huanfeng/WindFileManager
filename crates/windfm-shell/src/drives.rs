//! 驱动器 / 卷枚举。

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Drive {
    /// 根路径：Windows `C:\`，macOS `/` 或 `/Volumes/Name`。
    pub path: PathBuf,
    /// 短名：Windows 盘符 `C`，macOS 卷名。
    pub short: String,
    /// 卷标（可能为空）。
    pub label: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
}

impl Drive {
    /// 驱动器栏与菜单里的显示名：`C: [系统]`。
    pub fn display(&self) -> String {
        if self.label.is_empty() {
            self.short.clone()
        } else {
            format!("{} [{}]", self.short, self.label)
        }
    }
}

#[cfg(windows)]
pub fn list_drives() -> Vec<Drive> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let kind = match unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } {
            2 => DriveKind::Removable,
            3 => DriveKind::Fixed,
            4 => DriveKind::Network,
            5 => DriveKind::Optical,
            6 => DriveKind::RamDisk,
            _ => DriveKind::Unknown,
        };
        // 光驱无盘、断开的网络盘：卷信息查询会阻塞几秒甚至弹"插入磁盘"框，
        // 只对固定盘与可移动盘即时查询，其他显示占位。
        let (label, total, free) = if matches!(kind, DriveKind::Fixed | DriveKind::Removable) {
            let mut name = [0u16; 64];
            let label = unsafe {
                GetVolumeInformationW(
                    PCWSTR(wide.as_ptr()),
                    Some(&mut name),
                    None,
                    None,
                    None,
                    None,
                )
            }
            .ok()
            .map(|_| {
                let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                String::from_utf16_lossy(&name[..n])
            })
            .unwrap_or_default();
            let (mut total, mut free) = (0u64, 0u64);
            let _ = unsafe {
                GetDiskFreeSpaceExW(
                    PCWSTR(wide.as_ptr()),
                    Some(&mut free),
                    Some(&mut total),
                    None,
                )
            };
            (label, total, free)
        } else {
            (String::new(), 0, 0)
        };
        out.push(Drive {
            path: PathBuf::from(&root),
            short: format!("{letter}:"),
            label,
            kind,
            total,
            free,
        });
    }
    out
}

#[cfg(not(windows))]
pub fn list_drives() -> Vec<Drive> {
    let mut out = vec![Drive {
        path: PathBuf::from("/"),
        short: "/".into(),
        label: String::new(),
        kind: DriveKind::Fixed,
        total: 0,
        free: 0,
    }];
    if let Ok(rd) = std::fs::read_dir("/Volumes") {
        for de in rd.flatten() {
            let p = de.path();
            let name = de.file_name().to_string_lossy().into_owned();
            out.push(Drive {
                path: p,
                short: name.clone(),
                label: String::new(),
                kind: DriveKind::Unknown,
                total: 0,
                free: 0,
            });
        }
    }
    out
}

/// 某路径所在卷的 (总容量, 可用)。查不到返回 None。
#[cfg(windows)]
pub fn volume_space(path: &std::path::Path) -> Option<(u64, u64)> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide_lossy()
        .chain(std::iter::once(0))
        .collect();
    let (mut total, mut free) = (0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free),
            Some(&mut total),
            None,
        )
    }
    .ok()?;
    Some((total, free))
}

#[cfg(not(windows))]
pub fn volume_space(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

#[cfg(windows)]
trait EncodeWideLossy {
    fn encode_wide_lossy(&self) -> std::vec::IntoIter<u16>;
}
#[cfg(windows)]
impl EncodeWideLossy for std::ffi::OsStr {
    fn encode_wide_lossy(&self) -> std::vec::IntoIter<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().collect::<Vec<u16>>().into_iter()
    }
}
