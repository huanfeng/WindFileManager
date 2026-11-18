//! Windows 原生文件拖放期间，主窗口也接收自己的悬停和落点事件。

use std::{cell::Cell, rc::Rc};

use windows::core::{implement, Ref, Result};
use windows::Win32::Foundation::{E_POINTER, HWND, POINT, POINTL};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize, RegisterDragDrop,
    RevokeDragDrop, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, KillTimer, SetTimer};
use windui::geometry::Point;

pub enum DragEvent {
    Over(Point),
    Leave,
    Drop { pos: Point, shift: bool },
}

/// 仅在本次 OLE 拖放开始前注册，结束后恢复框架原有的外部文件拖入路径。
/// 在窗口所属的 UI 线程、已退出控件事件回调栈时调用。
/// 回调返回当前落点是否可接收拖放，离开事件的返回值不参与效果判断。
pub fn with_drop_target<T>(
    hwnd: isize,
    on_event: impl Fn(DragEvent) -> bool + 'static,
    drag: impl FnOnce() -> T,
) -> Result<T> {
    let hwnd = HWND(hwnd as *mut _);

    // SAFETY: 调用方在拥有 hwnd 的 STA UI 线程；每次成功初始化都由守卫配对收尾。
    unsafe { OleInitialize(None)? };
    let _ole = OleGuard;
    let repaint = Rc::new(HoverRepaint {
        hwnd,
        running: Cell::new(false),
    });
    let target: IDropTarget = DropTarget {
        hwnd,
        on_event: Box::new(on_event),
        repaint: repaint.clone(),
    }
    .into();
    // SAFETY: hwnd 属于本线程，OLE 已初始化，COM 在撤销注册前持有对 target 的引用。
    unsafe { RegisterDragDrop(hwnd, &target)? };
    let _registration = DropRegistration(repaint);
    Ok(drag())
}

struct OleGuard;

impl Drop for OleGuard {
    fn drop(&mut self) {
        // SAFETY: 与同一线程上的 OleInitialize 配对。
        unsafe { OleUninitialize() };
    }
}

struct DropRegistration(Rc<HoverRepaint>);

impl Drop for DropRegistration {
    fn drop(&mut self) {
        self.0.stop();
        // SAFETY: 只有在本线程注册成功后才创建守卫。窗口可能在拖动期间关闭。
        let _ = unsafe { RevokeDragDrop(self.0.hwnd) };
        self.0.invalidate();
    }
}

struct HoverRepaint {
    hwnd: HWND,
    running: Cell<bool>,
}

impl HoverRepaint {
    fn id(&self) -> usize {
        self as *const Self as usize
    }

    fn start(&self) {
        if self.running.get() {
            return;
        }
        // OLE 的模态消息循环不运行 windui 的帧调度。悬停不动时也要更新标签计时与滚动。
        // SAFETY: hwnd 属于此 UI 线程，Rc 分配的地址在这次注册期间稳定且只作为定时器 ID。
        let timer = unsafe { SetTimer(Some(self.hwnd), self.id(), 33, Some(repaint_hover)) };
        self.running.set(timer != 0);
    }

    fn stop(&self) {
        if self.running.replace(false) {
            // SAFETY: 与同一个 HWND 和 ID 上的 SetTimer 配对。
            let _ = unsafe { KillTimer(Some(self.hwnd), self.id()) };
        }
    }

    fn invalidate(&self) {
        invalidate_visible_window(self.hwnd);
    }
}

unsafe extern "system" fn repaint_hover(hwnd: HWND, _message: u32, _id: usize, _time: u32) {
    invalidate_visible_window(hwnd);
}

fn invalidate_visible_window(hwnd: HWND) {
    // SAFETY: 只使用 Win32 提供的窗口句柄，不通过定时器 ID 访问内存。
    // KillTimer 后仍可能派发已排队的一帧，窗口关闭或隐藏后会直接跳过。
    unsafe {
        if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

// 回调和悬停状态属于注册窗口所在的 STA，跨线程调用须由 COM 封送回来。
#[implement(IDropTarget, Agile = false)]
struct DropTarget {
    hwnd: HWND,
    on_event: Box<dyn Fn(DragEvent) -> bool>,
    repaint: Rc<HoverRepaint>,
}

impl DropTarget {
    fn client_position(&self, screen: &POINTL) -> Option<Point> {
        let mut client = POINT {
            x: screen.x,
            y: screen.y,
        };
        // SAFETY: client 是可写的 POINT，hwnd 是当前注册的目标窗口句柄。
        if !unsafe { ScreenToClient(self.hwnd, &mut client) }.as_bool() {
            return None;
        }
        // SAFETY: 同上。与 windui 的现有文件拖入路径使用相同的物理转逻辑坐标计算。
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 {
            return None;
        }
        let scale = dpi as f32 / 96.0;
        Some(Point::new(
            (client.x as f32 / scale).round() as i32,
            (client.y as f32 / scale).round() as i32,
        ))
    }

    fn update(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        screen: &POINTL,
        effect: &mut DROPEFFECT,
        dropping: bool,
    ) {
        let allowed = *effect;
        *effect = DROPEFFECT_NONE;
        let Some(pos) = self.client_position(screen) else {
            self.emit(DragEvent::Leave);
            return;
        };
        let shift = keys & MK_SHIFT != MODIFIERKEYS_FLAGS(0);
        // 窗口内保持 WindFM 的习惯：默认复制，Shift 移动。压缩包只提供复制效果。
        if shift && allowed & DROPEFFECT_MOVE != DROPEFFECT_NONE {
            *effect = DROPEFFECT_MOVE;
        } else if allowed & DROPEFFECT_COPY != DROPEFFECT_NONE {
            *effect = DROPEFFECT_COPY;
        }
        let accepted = self.emit(if *effect == DROPEFFECT_NONE {
            DragEvent::Leave
        } else if dropping {
            DragEvent::Drop { pos, shift }
        } else {
            DragEvent::Over(pos)
        });
        if !accepted {
            *effect = DROPEFFECT_NONE;
        }
    }

    fn emit(&self, event: DragEvent) -> bool {
        if matches!(event, DragEvent::Over(_)) {
            self.repaint.start();
        } else {
            self.repaint.stop();
        }
        let accepted = (self.on_event)(event);
        self.repaint.invalidate();
        accepted
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        _data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pos: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.DragOver(keys, pos, effect)
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pos: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: OLE 提供调用期间有效的 in/out 效果指针。
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        self.update(keys, pos, effect, false);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.emit(DragEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        _data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pos: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: 与 DragOver 相同，OLE 提供调用期间有效的 in/out 指针。
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        self.update(keys, pos, effect, true);
        Ok(())
    }
}
