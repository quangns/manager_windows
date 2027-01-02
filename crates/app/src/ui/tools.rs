//! Công cụ: phím tắt, chụp màn hình, ghim cửa sổ luôn trên cùng, mini monitor. Mọi thay đổi lưu ngay.
use super::*;
use crate::agent::pin;
use crate::bridge::{Status, ask, tell};
use crate::host::describe;
use mw_core::tools::{HotkeyOptions, OVERLAY_PRESETS, key_name, parse_rgb};
use mw_win::{files, process};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const TAB: usize = 11;
/// (tên trong cấu hình, khoá chữ), theo thứ tự của [`keys`].
const HOTKEYS: [(&str, &str); 5] =
    [("RegionCapture", "Hotkey_Region"), ("WindowCapture", "Hotkey_Window"), ("FullCapture", "Hotkey_Full"), ("TogglePin", "Hotkey_Pin"), ("ToggleOverlay", "Hotkey_Overlay")];
const SIZES: [(&str, &str); 3] = [("small", "Mini_SizeSmall"), ("medium", "Mini_SizeMedium"), ("large", "Mini_SizeLarge")];
const BACKGROUNDS: [(&str, &str); 2] = [("transparent", "Mini_BgTransparent"), ("solid", "Mini_BgSolid")];
const INKS: [(&str, &str); 3] = [("auto", "Mini_TextAuto"), ("light", "Mini_TextLight"), ("dark", "Mini_TextDark")];

fn keys(h: &mut HotkeyOptions) -> [&mut String; 5] {
    [&mut h.region_capture, &mut h.window_capture, &mut h.full_capture, &mut h.toggle_pin, &mut h.toggle_overlay]
}

fn position(all: &[(&str, &str)], value: &str) -> i32 {
    all.iter().position(|x| x.0 == value).unwrap_or(0) as i32
}

fn value(all: &[(&str, &str)], i: i32) -> String {
    all[(i.max(0) as usize).min(all.len() - 1)].0.into()
}

#[derive(Clone)]
struct OpenWindow {
    h: isize,
    title: String,
    app: String,
    pinned: bool,
}

fn open_windows() -> Vec<OpenWindow> {
    let me = std::process::id();
    let row = |w: desktop::Window| {
        let app = process::find(w.pid).map(|p| describe(&p.name, process::path(w.pid).as_deref())).unwrap_or_default();
        OpenWindow { h: w.hwnd.0 as isize, title: w.title, app, pinned: w.topmost }
    };
    let mut v: Vec<OpenWindow> = desktop::windows(true).into_iter().filter(|w| w.pid != me).map(row).collect();
    v.sort_by_key(|w| !w.pinned);
    v
}

pub struct ToolsTab {
    ctx: Rc<Ctx>,
    hotkeys: Rc<VecModel<HotkeyRow>>,
    windows: Grid,
    open: RefCell<Vec<OpenWindow>>,
    status: RefCell<Status>,
    recorder: Timer,
}

impl ToolsTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(ToolsTab {
            ctx,
            hotkeys: Default::default(),
            windows: Grid::new(vec![flex("Pin_ColWindow", 1.0), fixed("Col_App", 220.0), fixed("", 100.0).right()], (9, false)),
            open: Default::default(),
            status: Default::default(),
            recorder: Timer::default(),
        });
        let win = me.ctx.win();
        let g = win.global::<Tool>();
        g.set_hotkeys(me.hotkeys.clone().into());
        let swatch = |hex: &&str| {
            let c = parse_rgb(hex).unwrap_or(0);
            Swatch { hex: (*hex).into(), color: slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8) }
        };
        g.set_swatches(list(OVERLAY_PRESETS.iter().map(swatch).collect()));
        me.labels();

        let a = me.clone();
        g.on_capture(move |full| {
            let _ = unsafe { AllowSetForegroundWindow(a.status.borrow().pid) };
            work(move || tell(cmd::CAPTURE, if full { "full" } else { "region" }), |_| {});
        });
        let a = me.clone();
        g.on_hotkeys_changed(move || {
            let on = a.ctx.win().global::<Tool>().get_hotkeys_on();
            a.save(|c| c.hotkeys_enabled = on);
        });
        let a = me.clone();
        g.on_record(move |i, on| {
            // Chuyển thẳng từ ô này sang ô kia: ô mới có thể báo trước khi ô cũ báo rời.
            if on {
                a.record(i as usize)
            } else if a.ctx.win().global::<Tool>().get_recording() == i {
                a.stop_recording()
            }
        });
        let a = me.clone();
        g.on_clear(move |i| a.set_key(i as usize, ""));
        let a = me.clone();
        g.on_defaults(move || a.save(|c| c.hotkeys = Default::default()));
        let a = me.clone();
        g.on_capture_changed(move || {
            let win = a.ctx.win();
            let g = win.global::<Tool>();
            a.save(|c| (c.capture.open_editor, c.capture.copy_to_clipboard, c.capture.auto_save) = (g.get_editor(), g.get_clipboard(), g.get_auto_save()));
        });
        let a = me.clone();
        g.on_browse(move || {
            let now = host::capture_folder(&a.ctx.host.config().tools.capture);
            if let Some(p) = a.ctx.dialog(|h| files::pick_folder(h, &now.to_string_lossy())) {
                a.save(|c| c.capture.save_folder = p);
            }
        });
        let a = me.clone();
        g.on_open_folder(move || {
            let p = host::capture_folder(&a.ctx.host.config().tools.capture);
            let _ = std::fs::create_dir_all(&p);
            files::open(&p.to_string_lossy());
        });
        let a = me.clone();
        g.on_pick(move || a.pick());
        let a = me.clone();
        g.on_pin(move |i| {
            let h = a.open.borrow().get(i as usize).map(|w| w.h);
            h.inspect(|h| a.pin(HWND(*h as *mut _)));
        });
        let a = me.clone();
        g.on_unpin_all(move || {
            for w in a.open.borrow().iter().filter(|w| w.pinned) {
                desktop::set_topmost(HWND(w.h as *mut _), false);
            }
            a.read_windows();
        });
        let a = me.clone();
        g.on_refresh(move || a.read_windows());
        let a = me.clone();
        g.on_monitor_changed(move || {
            let on = a.ctx.win().global::<Tool>().get_monitor();
            work(move || tell(cmd::OVERLAY, on), |_| {});
        });
        let a = me.clone();
        g.on_overlay_changed(move || a.save_overlay());
        let a = me.clone();
        g.on_reset_position(move || {
            let on = a.status.borrow().overlay;
            let host = a.ctx.host.clone();
            let job = move || {
                // Tắt trước để mini monitor không ghi lại vị trí cũ.
                let _ = !on || tell(cmd::OVERLAY, false);
                let _ = host.update(|c| (c.tools.overlay.left, c.tools.overlay.top) = (None, None));
                tell(cmd::RELOAD, ());
                let _ = !on || tell(cmd::OVERLAY, true);
            };
            work(job, |()| {});
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Tool>();
        let names = |all: &[(&str, &str)]| strings(all.iter().map(|x| t(x.1)));
        g.set_sizes(names(&SIZES));
        g.set_backgrounds(names(&BACKGROUNDS));
        g.set_inks(names(&INKS));
        g.set_picker(t("Pin_PickerHint").into());
        g.set_windows(self.windows.data());
        self.fill();
        self.fill_windows();
    }

    /// Đưa cấu hình và trạng thái hiện tại lên màn hình.
    fn fill(&self) {
        let c = self.ctx.host.config().tools.clone();
        let win = self.ctx.win();
        let g = win.global::<Tool>();
        let status = self.status.borrow();
        g.set_hotkeys_on(c.hotkeys_enabled);
        let row = |((name, label), value): ((&str, &str), &mut String)| {
            let off = !c.hotkeys_enabled || value.trim().is_empty();
            let error = status.hotkeys.get(name).filter(|e| !off && !e.is_empty());
            let status = error.cloned().unwrap_or_else(|| t(if off { "Hotkey_Off" } else { "Hotkey_Ok" }));
            HotkeyRow { label: t(label).into(), value: value.as_str().into(), error: error.is_some(), status: status.into() }
        };
        sync(&self.hotkeys, HOTKEYS.into_iter().zip(keys(&mut c.hotkeys.clone())).map(row).collect());
        g.set_editor(c.capture.open_editor);
        g.set_clipboard(c.capture.copy_to_clipboard);
        g.set_auto_save(c.capture.auto_save);
        g.set_folder(host::capture_folder(&c.capture).to_string_lossy().as_ref().into());
        let o = &c.overlay;
        g.set_monitor(status.overlay);
        g.set_cpu(o.cpu);
        g.set_gpu(o.gpu);
        g.set_ram(o.ram);
        g.set_disk(o.disk);
        g.set_temps(o.temps);
        g.set_horizontal(o.horizontal);
        g.set_size(position(&SIZES, &o.size));
        g.set_background(position(&BACKGROUNDS, &o.background));
        g.set_color(o.background_color.as_str().into());
        g.set_opacity(o.background_opacity as f32);
        g.set_ink(position(&INKS, &o.text_color));
        g.set_click_through(o.click_through);
    }

    /// Lưu, để phần chạy ngầm áp dụng rồi hỏi lại kết quả (phím tắt có đăng ký được không).
    fn save(self: &Rc<Self>, change: impl FnOnce(&mut mw_core::tools::ToolsOptions)) {
        let _ = self.ctx.host.update(|c| change(&mut c.tools));
        self.fill();
        let me = self.clone();
        let job = || {
            tell(cmd::RELOAD, ());
            std::thread::sleep(Duration::from_millis(150)); // phím tắt được đăng ký ở luồng khác của phần chạy ngầm
            ask::<Status>(cmd::STATUS, ())
        };
        work(job, move |s| {
            *me.status.borrow_mut() = s.unwrap_or_default();
            me.fill();
        });
    }

    fn save_overlay(self: &Rc<Self>) {
        let win = self.ctx.win();
        let g = win.global::<Tool>();
        self.save(|c| {
            let o = &mut c.overlay;
            (o.cpu, o.gpu, o.ram, o.disk, o.temps) = (g.get_cpu(), g.get_gpu(), g.get_ram(), g.get_disk(), g.get_temps());
            (o.horizontal, o.click_through) = (g.get_horizontal(), g.get_click_through());
            o.size = value(&SIZES, g.get_size());
            o.background = value(&BACKGROUNDS, g.get_background());
            o.background_opacity = (g.get_opacity().round() as i32).clamp(10, 100);
            o.text_color = value(&INKS, g.get_ink());
            // Gõ sai định dạng thì giữ màu cũ.
            if let Some(rgb) = parse_rgb(&g.get_color()) {
                o.background_color = format!("#{rgb:06X}");
            }
        });
    }

    // ---------------- Phím tắt ----------------

    fn set_key(self: &Rc<Self>, i: usize, text: &str) {
        self.save(|c| *keys(&mut c.hotkeys)[i] = text.into());
    }

    /// Ô phím tắt vừa được chọn: nhả phím tắt toàn cục để tổ hợp vào ô thay vì chạy lệnh, rồi đọc bàn phím.
    fn record(self: &Rc<Self>, i: usize) {
        work(|| tell(cmd::HOTKEYS_PAUSED, true), |_| {});
        self.ctx.win().global::<Tool>().set_recording(i as i32);
        (8..=0xFE).for_each(|vk| _ = desktop::key_hit(vk)); // bỏ các phím đã bấm từ trước
        let me = self.clone();
        let done = StdCell::new(false);
        self.recorder.start(TimerMode::Repeated, Duration::from_millis(30), move || {
            let hit: Vec<u32> = (8..=0xFE).filter(|vk| desktop::key_hit(*vk)).collect();
            let mods = [(VK_CONTROL, "Ctrl+"), (VK_SHIFT, "Shift+"), (VK_MENU, "Alt+"), (VK_LWIN, "Win+"), (VK_RWIN, "Win+")];
            let text: String = mods.iter().filter(|m| hit.contains(&(m.0.0 as u32))).map(|m| m.1).collect();
            let key = hit.into_iter().find_map(key_name);
            let pending = if text.is_empty() || done.get() { String::new() } else { format!("{text}…") };
            me.ctx.win().global::<Tool>().set_pending(pending.into());
            match key {
                None => {
                    if text.is_empty() {
                        done.set(false); // đã nhả hết, sẵn sàng ghi tổ hợp khác
                    }
                }
                Some(_) if done.replace(true) => {}
                Some(k) => match (text.is_empty(), k.as_str()) {
                    (true, "Back" | "Delete") => me.set_key(i, ""),
                    (true, "Tab" | "Escape" | "Enter") | (false, "Tab") => {}
                    _ => me.set_key(i, &format!("{text}{k}")),
                },
            }
        });
    }

    fn stop_recording(&self) {
        let win = self.ctx.win();
        let g = win.global::<Tool>();
        if g.get_recording() < 0 {
            return;
        }
        self.recorder.stop();
        g.set_recording(-1);
        g.set_pending("".into());
        let _ = std::thread::spawn(|| tell(cmd::HOTKEYS_PAUSED, false)).join();
    }

    // ---------------- Ghim cửa sổ ----------------

    fn read_windows(self: &Rc<Self>) {
        let me = self.clone();
        work(open_windows, move |v| {
            *me.open.borrow_mut() = v;
            me.fill_windows();
        });
    }

    fn fill_windows(&self) {
        let v = self.open.borrow();
        let line = |w: &OpenWindow| -> Line {
            let title = txt(w.title.as_str()).tip(w.title.as_str());
            let title = if w.pinned { title.mark(icons::PIN, tone::ACCENT) } else { title };
            vec![title, txt(w.app.as_str()).tone(tone::MUTED), links(&[&t(if w.pinned { "Pin_Unpin" } else { "Pin_Pin" })])].into()
        };
        self.windows.set(v.iter().map(line).collect());
        self.ctx.win().global::<Tool>().set_window_count(v.len() as i32);
    }

    fn pin(self: &Rc<Self>, h: HWND) {
        self.ctx.status(TAB, pin(h).1);
        self.read_windows();
    }

    fn pick(self: &Rc<Self>) {
        let win = self.ctx.win();
        win.global::<Tool>().set_picking(true);
        let me = self.clone();
        let hover = move |h: Option<HWND>| {
            let text = match h {
                None => t("Pin_PickerNone"),
                Some(h) if desktop::pid_of(h) == std::process::id() => t("Hib_PickerSelf"),
                Some(h) => f("Pin_PickerOver", &[("title", &desktop::describe(h).title)]),
            };
            me.ctx.win().global::<Tool>().set_picker(text.into());
        };
        let me = self.clone();
        picker::start(hover, move |r| {
            let win = me.ctx.win();
            let g = win.global::<Tool>();
            g.set_picking(false);
            g.set_picker(t("Pin_PickerHint").into());
            if let Some(h) = r.flatten().filter(|h| desktop::pid_of(*h) != std::process::id()) {
                me.pin(h);
            }
        });
    }
}

impl Page for Rc<ToolsTab> {
    fn show(&self) {
        self.ctx.host.reload(); // mini monitor tự ghi cấu hình khi đổi từ menu của nó
        self.fill();
        self.read_windows();
        self.tick();
    }

    fn tick(&self) {
        let me = self.clone();
        work(|| ask::<Status>(cmd::STATUS, ()).unwrap_or_default(), move |s| {
            let changed = {
                let old = me.status.borrow();
                old.overlay != s.overlay || old.hotkeys != s.hotkeys
            };
            *me.status.borrow_mut() = s;
            if changed {
                me.fill();
            }
        });
    }

    fn hide(&self) {
        self.stop_recording();
    }

    fn relabel(&self) {
        self.labels();
    }
}
