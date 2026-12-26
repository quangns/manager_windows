//! Cửa sổ Win32 nhỏ gọn: mỗi cửa sổ gắn với một [`Handler`], tự giải phóng khi cửa sổ bị huỷ.
use mw_win::Wide;
use mw_win::desktop::Px;
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

pub trait Handler {
    /// None = để Windows xử lý mặc định. Không giữ mượn `RefCell` khi gọi hàm có thể sinh thông điệp mới.
    fn message(&self, h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT>;
}

type Slot = Rc<dyn Handler>;

thread_local!(static NEW: RefCell<Option<Slot>> = const { RefCell::new(None) });

unsafe extern "system" fn dispatch(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE
            && let Some(s) = NEW.take()
        {
            SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(Box::new(s)) as isize);
        }
        let slot = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Slot;
        if slot.is_null() {
            return DefWindowProcW(h, msg, w, l);
        }
        let handler = (*slot).clone();
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            drop(Box::from_raw(slot));
        }
        handler.message(h, msg, w, l).unwrap_or_else(|| DefWindowProcW(h, msg, w, l))
    }
}

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }.unwrap_or_default().into()
}

/// Tạo cửa sổ không viền (chưa hiện).
pub fn create(title: &str, ex: WINDOW_EX_STYLE, r: Px, handler: Slot) -> Result<HWND> {
    const CLASS: PCWSTR = w!("ManagerWindows.Window");
    thread_local!(static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    unsafe {
        if !READY.replace(true) {
            let c = WNDCLASSW { lpfnWndProc: Some(dispatch), hInstance: instance(), lpszClassName: CLASS, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
            RegisterClassW(&c);
        }
        NEW.set(Some(handler));
        CreateWindowExW(ex, CLASS, Wide::new(title).p(), WS_POPUP, r.x, r.y, r.w, r.h, None, None, Some(instance()), None)
    }
}

/// Kiểu cửa sổ của lớp phủ: luôn trên cùng, không lấy focus, không hiện ở taskbar/Alt+Tab.
pub fn overlay_style(click_through: bool) -> WINDOW_EX_STYLE {
    let s = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if click_through { s | WS_EX_TRANSPARENT } else { s }
}

fn scale_of(m: HMONITOR) -> f64 {
    let (mut x, mut y) = (96, 96);
    let _ = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x.max(48) as f64 / 96.0
}

/// Mức phóng to của màn hình tại điểm này (1 = 100%).
pub fn scale_at(x: i32, y: i32) -> f64 {
    scale_of(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

pub fn primary_scale() -> f64 {
    scale_of(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

/// Toạ độ chuột trong lParam (có thể âm khi kéo ra ngoài cửa sổ).
pub fn point(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}
