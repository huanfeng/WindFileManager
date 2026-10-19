//! 系统原生上下文菜单：资源管理器右键那一套（打开方式、发送到、第三方扩展…）。
//!
//! Windows 走 `IShellFolder::GetUIObjectOf` 取 `IContextMenu`，把菜单项填进一个
//! `HMENU`，`TrackPopupMenuEx` 弹出并阻塞到用户选完，再 `InvokeCommand`。
//! "发送到"、"打开方式"这类子菜单是 Shell 在 `WM_INITMENUPOPUP` 时才填的，
//! 所以弹菜单期间要临时子类化窗口把这几条消息转给 `IContextMenu3::HandleMenuMsg2`。
//!
//! 弹菜单自带消息泵、阻塞到关闭为止——调用方必须在事件分发返回之后再调
//! （windui 的 `ctx.defer_blocking`）。菜单最前面可以塞几项自己的（`extra`），
//! 用户选了它们返回 [`MenuChoice::Custom`]，由调用方自己执行。

use std::path::{Path, PathBuf};

/// 弹出结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuChoice {
    /// 用户选了系统菜单项，已交 Shell 执行。
    Invoked,
    /// 用户选了调用方塞进去的自定义项（`extra` 里的 id）。
    Custom(u32),
    /// 关掉了菜单，什么都没选。
    Cancelled,
}

/// 自定义项 id 的偏移：Shell 的命令 id 用 1..0x7FFF，自定义项放到这之上。
#[cfg(windows)]
const CUSTOM_BASE: u32 = 0x8000;

/// 弹出系统上下文菜单。
///
/// - `hwnd`：宿主窗口句柄（`windui::platform::native_window_handle()`）。
/// - `dir`：当前目录；`items` 为空时弹的是目录背景菜单（新建、刷新、属性…）。
/// - `items`：选中的条目，须都在 `dir` 下。
/// - `client_pos`：窗口客户区内的**逻辑**坐标，这里按窗口 DPI 换成屏幕坐标。
/// - `extra`：塞在最前面的自定义项 `(id, 文字)`，空则不加。
#[cfg(windows)]
pub fn show_shell_menu(
    hwnd: isize,
    dir: &Path,
    items: &[PathBuf],
    client_pos: (i32, i32),
    extra: &[(u32, String)],
) -> Result<MenuChoice, String> {
    use windows::core::{Interface, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, IContextMenu, IContextMenu2, IContextMenu3, ILFindLastID, ILFree,
        IShellFolder, RemoveWindowSubclass, SHBindToObject, SHBindToParent, SHParseDisplayName,
        SetWindowSubclass, CMF_EXPLORE, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, InsertMenuW, TrackPopupMenuEx, MF_BYPOSITION, MF_SEPARATOR,
        MF_STRING, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_DRAWITEM, WM_INITMENUPOPUP,
        WM_MEASUREITEM, WM_MENUCHAR,
    };

    // 弹菜单期间的消息转发目标（同一线程、同一时刻只有一个菜单）。
    thread_local! {
        static FORWARD: std::cell::RefCell<Option<(Option<IContextMenu3>, Option<IContextMenu2>)>> =
            const { std::cell::RefCell::new(None) };
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if matches!(
            msg,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            let handled = FORWARD.with(|f| {
                let f = f.borrow();
                let (m3, m2) = f.as_ref()?;
                if let Some(m3) = m3 {
                    let mut res = LRESULT(0);
                    if m3
                        .HandleMenuMsg2(msg, wparam, lparam, Some(&mut res))
                        .is_ok()
                    {
                        return Some(res);
                    }
                }
                if let Some(m2) = m2 {
                    if m2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                        return Some(LRESULT(0));
                    }
                }
                None
            });
            if let Some(r) = handled {
                return r;
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// 释放 PIDL 的守卫。
    struct Pidl(*mut ITEMIDLIST);
    impl Drop for Pidl {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ILFree(Some(self.0)) };
            }
        }
    }

    fn wide(p: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let hwnd = HWND(hwnd as *mut std::ffi::c_void);
    unsafe {
        // 已经初始化过（别的公寓模式）也无妨，Shell 接口在 STA 线程上照常工作。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let parse = |p: &Path| -> Result<Pidl, String> {
            let w = wide(p);
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)
                .map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(Pidl(pidl))
        };

        // 取 IContextMenu：有条目走父文件夹的 GetUIObjectOf，没条目走文件夹自己的视图对象。
        // GetUIObjectOf 只认同一文件夹下的子项：跨目录的条目会被当成第一项那个目录里的
        // 同名文件，菜单动作就落到了别的文件上，宁可不弹。
        if items
            .iter()
            .any(|p| p.parent() != items.first().and_then(|f| f.parent()))
        {
            return Err("所选的项不在同一个目录里，系统菜单无法处理".into());
        }
        let pidls: Vec<Pidl> = items.iter().map(|p| parse(p)).collect::<Result<_, _>>()?;
        let menu: IContextMenu = if pidls.is_empty() {
            let dir_pidl = parse(dir)?;
            let folder: IShellFolder = SHBindToObject(None::<&IShellFolder>, dir_pidl.0, None)
                .map_err(|e| e.to_string())?;
            folder.CreateViewObject(hwnd).map_err(|e| e.to_string())?
        } else {
            let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
            let folder: IShellFolder =
                SHBindToParent(pidls[0].0, Some(&mut last)).map_err(|e| e.to_string())?;
            let children: Vec<*const ITEMIDLIST> = pidls
                .iter()
                .map(|p| ILFindLastID(p.0) as *const ITEMIDLIST)
                .collect();
            folder
                .GetUIObjectOf(hwnd, &children, None)
                .map_err(|e| e.to_string())?
        };
        let m3 = menu.cast::<IContextMenu3>().ok();
        let m2 = if m3.is_none() {
            menu.cast::<IContextMenu2>().ok()
        } else {
            None
        };

        let hmenu = CreatePopupMenu().map_err(|e| e.to_string())?;
        let result = (|| -> Result<MenuChoice, String> {
            let mut index = 0u32;
            for (id, label) in extra {
                let w: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                InsertMenuW(
                    hmenu,
                    index,
                    MF_BYPOSITION | MF_STRING,
                    (CUSTOM_BASE + *id) as usize,
                    PCWSTR(w.as_ptr()),
                )
                .map_err(|e| e.to_string())?;
                index += 1;
            }
            if !extra.is_empty() {
                InsertMenuW(
                    hmenu,
                    index,
                    MF_BYPOSITION | MF_SEPARATOR,
                    0,
                    PCWSTR::null(),
                )
                .map_err(|e| e.to_string())?;
                index += 1;
            }
            let hr =
                menu.QueryContextMenu(hmenu, index, 1, CUSTOM_BASE - 1, CMF_NORMAL | CMF_EXPLORE);
            if hr.is_err() {
                return Err(format!("QueryContextMenu 失败: {hr}"));
            }

            // 逻辑坐标 → 物理 → 屏幕
            let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
            let mut pt = POINT {
                x: (client_pos.0 as f32 * scale).round() as i32,
                y: (client_pos.1 as f32 * scale).round() as i32,
            };
            let _ = ClientToScreen(hwnd, &mut pt);

            FORWARD.with(|f| *f.borrow_mut() = Some((m3.clone(), m2.clone())));
            let _ = SetWindowSubclass(hwnd, Some(subclass_proc), 0x5746, 0);
            let picked = TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                pt.x,
                pt.y,
                hwnd,
                None,
            )
            .0 as u32;
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), 0x5746);
            FORWARD.with(|f| *f.borrow_mut() = None);

            if picked == 0 {
                return Ok(MenuChoice::Cancelled);
            }
            if picked >= CUSTOM_BASE {
                return Ok(MenuChoice::Custom(picked - CUSTOM_BASE));
            }
            let verb = (picked - 1) as usize;
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                // CMIC_MASK_UNICODE：用 lpVerbW 那一组
                fMask: 0x4000 | CMIC_MASK_PTINVOKE,
                hwnd,
                lpVerb: PCSTR(verb as *const u8),
                lpVerbW: PCWSTR(verb as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            menu.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)
                .map_err(|e| format!("执行菜单命令失败: {e}"))?;
            Ok(MenuChoice::Invoked)
        })();
        let _ = DestroyMenu(hmenu);
        result
    }
}

#[cfg(not(windows))]
pub fn show_shell_menu(
    _hwnd: isize,
    _dir: &Path,
    _items: &[PathBuf],
    _client_pos: (i32, i32),
    _extra: &[(u32, String)],
) -> Result<MenuChoice, String> {
    Err("本平台没有系统上下文菜单".into())
}
