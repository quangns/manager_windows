//! Tâm ngắm "giữ chuột kéo tới cửa sổ app rồi thả", tô khung cửa sổ đang trỏ. Đọc thẳng trạng thái nút chuột nên dù
//! Windows huỷ việc bắt chuột giữa chừng, thả chuột vẫn được tính.
use super::*;
use crate::agent::window::{self, Handler};
use mw_win::desktop::Px;
use windows::Win32::Foundation::{COLORREF, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

const ACCENT: COLORREF = COLORREF(0x6E760F);

struct Paint;

impl Handler for Paint {
    fn message(&self, h: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg != WM_ERASEBKGND {
            return None;
        }
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let b = CreateSolidBrush(ACCENT);
            FillRect(HDC(w.0 as *mut _), &r, b);
            let _ = DeleteObject(b.into());
        }
        Some(LRESULT(1))
    }
}

/// Khung viền quanh cửa sổ đang trỏ: click xuyên, không lấy focus.
struct Frame(HWND);

impl Frame {
    fn new() -> Self {
        let h = window::create("", window::overlay_style(true), Px::default(), Rc::new(Paint)).unwrap_or_default();
        let _ = unsafe { SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA) };
        Frame(h)
    }

    fn show(&self, target: Option<HWND>) {
        let r = target.map(desktop::bounds).unwrap_or_default();
        unsafe {
            if r.is_empty() {
                let _ = ShowWindow(self.0, SW_HIDE);
                return;
            }
            let t = (3.0 * window::scale_at(r.x + r.w / 2, r.y + r.h / 2)).round() as i32;
            let outer = CreateRectRgn(0, 0, r.w, r.h);
            let inner = CreateRectRgn(t, t, r.w - t, r.h - t);
            CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
            let _ = DeleteObject(inner.into());
            let _ = SetWindowPos(self.0, Some(HWND_TOPMOST), r.x, r.y, r.w, r.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            SetWindowRgn(self.0, Some(outer), true); // từ đây Windows giữ vùng này
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

thread_local!(static ACTIVE: RefCell<Option<Timer>> = const { RefCell::new(None) });

/// Gọi khi vừa nhấn chuột vào tâm ngắm. `hover` mỗi lần đổi cửa sổ đang trỏ; `done` một lần khi thả (None = đã huỷ bằng Esc,
/// Some(None) = thả vào chỗ không có cửa sổ app nào).
pub fn start(hover: impl Fn(Option<HWND>) + 'static, done: impl FnOnce(Option<Option<HWND>>) + 'static) {
    let frame = Frame::new();
    let last = StdCell::new(None::<Option<HWND>>);
    let done = StdCell::new(Some(done));
    let end = move |r| {
        // Đang ở trong chính đồng hồ này nên dọn nó (kèm khung viền) ở lượt sau.
        Timer::single_shot(Duration::ZERO, || ACTIVE.set(None));
        if let Some(f) = done.take() {
            f(r);
        }
    };
    let step = move || {
        if desktop::key_down(VK_ESCAPE) {
            return end(None);
        }
        let at = desktop::at_cursor(frame.0);
        if !desktop::primary_button_down() {
            // Con trỏ vừa rời cửa sổ đúng lúc nhả: lấy cửa sổ trỏ gần nhất.
            return end(Some(at.or(last.get().flatten())));
        }
        if last.replace(Some(at)) != Some(at) {
            frame.show(at);
            hover(at);
        }
    };
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(30), step);
    ACTIVE.set(Some(timer));
}
