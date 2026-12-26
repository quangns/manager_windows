//! Thông báo ngắn giữa cạnh dưới màn hình (ví dụ "Đã ghim …"), tự tắt, không lấy focus của app đang dùng.
use super::canvas::{Canvas, Face, Shape};
use super::window::{self, Handler};
use mw_core::tools::Rect;
use mw_win::desktop::{self, Px};
use std::cell::Cell;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Toast {
    canvas: Canvas,
    alpha: Cell<i32>,
}

thread_local!(static CURRENT: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) });

pub fn show(text: &str, dark: bool) {
    unsafe {
        let old = CURRENT.take();
        if !old.is_invalid() {
            let _ = DestroyWindow(old);
        }
        let p = desktop::cursor();
        let (_, work) = desktop::monitor_at(p.x, p.y);
        let s = window::scale_at(p.x, p.y);
        let Some(probe) = Canvas::new(1, 1) else { return };
        let (tw, th) = probe.measure(Face::Ui, 14.0 * s, text, 520.0 * s);
        let (w, h) = ((tw + 37.0 * s).ceil(), (th + 21.0 * s).ceil());
        let Some(canvas) = Canvas::new(w as i32, h as i32) else { return };
        let (surface, hairline, ink) = if dark { (0xff18181b, 0xff34343a, 0xfffafafa) } else { (0xffffffff, 0xffe4e4e7, 0xff18181b) };
        let r = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
        canvas.fill(Shape::Round(r, 10.0 * s), surface);
        canvas.stroke(Shape::Round(r, 10.0 * s), hairline, 1.0);
        canvas.text(Face::Ui, 14.0 * s, text, (18.5 * s, 10.5 * s), tw + 1.0, ink);
        let at = (work.x + (work.w - canvas.w) / 2, work.y + work.h - canvas.h - (48.0 * s) as i32);
        let toast = Rc::new(Toast { canvas, alpha: Cell::new(255) });
        let Ok(hwnd) = window::create("", window::overlay_style(true), Px { x: at.0, y: at.1, w: 1, h: 1 }, toast.clone()) else { return };
        toast.canvas.show(hwnd, Some(at), 255);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 1800 + text.chars().count() as u32 * 15, None);
        CURRENT.set(hwnd);
    }
}

impl Handler for Toast {
    fn message(&self, h: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg != WM_TIMER {
            return None;
        }
        // Mờ dần trong 250 ms.
        let a = self.alpha.get() - 25;
        self.alpha.set(a);
        unsafe {
            if a <= 0 {
                if CURRENT.get() == h {
                    CURRENT.set(HWND::default());
                }
                let _ = DestroyWindow(h);
            } else {
                self.canvas.show(h, None, a as u8);
                SetTimer(Some(h), 1, 25, None);
            }
        }
        Some(LRESULT(0))
    }
}
