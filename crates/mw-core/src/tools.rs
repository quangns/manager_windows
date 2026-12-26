//! Tab "Công cụ": phím tắt toàn cục, chụp màn hình, ghim cửa sổ, mini monitor.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ToolsOptions {
    pub hotkeys_enabled: bool,
    pub hotkeys: HotkeyOptions,
    pub capture: CaptureOptions,
    pub overlay: OverlayOptions,
}

impl Default for ToolsOptions {
    fn default() -> Self {
        ToolsOptions { hotkeys_enabled: true, hotkeys: Default::default(), capture: Default::default(), overlay: Default::default() }
    }
}

/// Phím tắt dạng "Ctrl+Alt+A"; để trống = không dùng.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct HotkeyOptions {
    pub region_capture: String,
    pub window_capture: String,
    pub full_capture: String,
    pub toggle_pin: String,
    pub toggle_overlay: String,
}

impl Default for HotkeyOptions {
    fn default() -> Self {
        HotkeyOptions {
            region_capture: "Ctrl+Alt+A".into(),
            window_capture: "Ctrl+Alt+W".into(),
            full_capture: "Ctrl+Alt+F".into(),
            toggle_pin: "Ctrl+Alt+T".into(),
            toggle_overlay: "Ctrl+Alt+M".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct CaptureOptions {
    /// Mở phần chỉnh sửa (khoanh vùng, tô, đánh số) sau khi chụp; tắt thì chỉ sao chép/lưu ngay.
    pub open_editor: bool,
    pub copy_to_clipboard: bool,
    /// Tự lưu file PNG vào `save_folder` (khi không mở trình chỉnh sửa, hoặc khi bấm Lưu).
    pub auto_save: bool,
    /// Trống = Pictures\Manager Windows.
    pub save_folder: String,
    /// Màu vẽ dùng lần trước (#RRGGBB).
    pub color: String,
    /// Độ dày nét: 1 mảnh, 2 vừa, 3 đậm.
    pub thickness: i32,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        CaptureOptions { open_editor: true, copy_to_clipboard: true, auto_save: false, save_folder: String::new(), color: "#E53935".into(), thickness: 2 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct OverlayOptions {
    pub visible: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub disk: bool,
    /// Hiện nhiệt độ cạnh % CPU / GPU (khi đọc được cảm biến).
    pub temps: bool,
    /// true = một hàng ngang, false = cột dọc.
    pub horizontal: bool,
    /// Cỡ chữ: "small" | "medium" | "large".
    pub size: String,
    /// Khoá vị trí và cho chuột bấm xuyên qua (không che app bên dưới).
    pub click_through: bool,
    /// Vị trí (DIP); None = góc trên bên phải màn hình chính.
    pub left: Option<f64>,
    pub top: Option<f64>,
    /// Nền: "transparent" (chỉ chữ) | "solid" (khối màu `background_color`).
    pub background: String,
    /// Màu nền dạng #RRGGBB khi `background` = "solid".
    pub background_color: String,
    /// Độ đậm nền 10–100 (%).
    pub background_opacity: i32,
    /// Màu chữ: "auto" (theo nền / chế độ sáng-tối) | "light" | "dark".
    pub text_color: String,
}

impl Default for OverlayOptions {
    fn default() -> Self {
        OverlayOptions {
            visible: false,
            cpu: true,
            gpu: true,
            ram: true,
            disk: true,
            temps: true,
            horizontal: true,
            size: "medium".into(),
            click_through: false,
            left: None,
            top: None,
            background: "transparent".into(),
            background_color: DEFAULT_OVERLAY_COLOR.into(),
            background_opacity: 80,
            text_color: "auto".into(),
        }
    }
}

// ---------- Hình học vùng chọn khi chụp màn hình ----------

/// Hình chữ nhật (pixel hoặc DIP).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Con trỏ so với vùng chọn: cộng bit cạnh trái/trên/phải/dưới (kéo để đổi kích thước).
pub mod zone {
    pub const OUTSIDE: u8 = 0;
    pub const INSIDE: u8 = 1;
    pub const LEFT: u8 = 2;
    pub const TOP: u8 = 4;
    pub const RIGHT: u8 = 8;
    pub const BOTTOM: u8 = 16;
}

/// `clamp` không panic khi khoảng bị đảo.
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.min(hi.max(lo)).max(lo)
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    /// Từ hai góc bất kỳ (kéo ngược chiều vẫn ra hình dương).
    pub fn from_corners(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        Rect::new(x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs())
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x <= self.right() && y <= self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (l, t) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        if r <= l || b <= t { Rect::default() } else { Rect::new(l, t, r - l, b - t) }
    }

    /// Con trỏ ở đâu so với vùng chọn; `grip` = bán kính bắt cạnh/góc.
    pub fn hit(&self, x: f64, y: f64, grip: f64) -> u8 {
        if self.is_empty() || x < self.x - grip || x > self.right() + grip || y < self.y - grip || y > self.bottom() + grip {
            return zone::OUTSIDE;
        }
        let near = |v: f64, a: f64, b: f64, za, zb| if (v - a).abs() <= grip { za } else if (v - b).abs() <= grip { zb } else { 0 };
        let z = near(x, self.x, self.right(), zone::LEFT, zone::RIGHT) | near(y, self.y, self.bottom(), zone::TOP, zone::BOTTOM);
        if z != 0 { z } else { self.contains(x, y) as u8 }
    }

    /// Kéo cạnh/góc `z` tới (x, y); kéo vượt cạnh đối diện thì vùng tự lật. Giới hạn trong `bounds`.
    pub fn resize(&self, z: u8, x: f64, y: f64, bounds: &Rect) -> Rect {
        let (x, y) = (clamp(x, bounds.x, bounds.right()), clamp(y, bounds.y, bounds.bottom()));
        let pick = |bit, v, old| if z & bit != 0 { v } else { old };
        Rect::from_corners(pick(zone::LEFT, x, self.x), pick(zone::TOP, y, self.y), pick(zone::RIGHT, x, self.right()), pick(zone::BOTTOM, y, self.bottom()))
    }

    /// Dời thêm (dx, dy), giữ nguyên kích thước và không ra ngoài `bounds`.
    pub fn shift(&self, dx: f64, dy: f64, bounds: &Rect) -> Rect {
        Rect { x: clamp(self.x + dx, bounds.x, bounds.right() - self.w), y: clamp(self.y + dy, bounds.y, bounds.bottom() - self.h), ..*self }
    }
}

const BAR_GAP: f64 = 6.0;

/// Thanh công cụ dọc: bên phải vùng chọn, hết chỗ thì bên trái, vẫn không đủ thì nằm trong mép phải. Trả góc trên trái.
pub fn place_side_bar(sel: &Rect, w: f64, h: f64, screen: &Rect) -> (f64, f64) {
    let mut x = sel.right() + BAR_GAP;
    if x + w > screen.right() {
        x = sel.x - BAR_GAP - w;
    }
    if x < screen.x {
        x = sel.right() - BAR_GAP - w;
    }
    (clamp(x, screen.x, screen.right() - w), clamp(sel.y, screen.y, screen.bottom() - h))
}

/// Thanh thao tác ngang: dưới vùng chọn, canh theo mép phải; hết chỗ thì phía trên, vẫn không đủ thì nằm trong mép dưới.
pub fn place_bottom_bar(sel: &Rect, w: f64, h: f64, screen: &Rect) -> (f64, f64) {
    let mut y = sel.bottom() + BAR_GAP;
    if y + h > screen.bottom() {
        y = sel.y - BAR_GAP - h;
    }
    if y < screen.y {
        y = sel.bottom() - BAR_GAP - h;
    }
    (clamp(sel.right() - w, screen.x, screen.right() - w), clamp(y, screen.y, screen.bottom() - h))
}

// ---------- % GPU ----------

/// "luid_…_phys_0_eng_3_engtype_3D": bỏ phần pid để gộp mọi tiến trình dùng cùng một engine.
fn engine_key(instance: &str) -> &str {
    instance.find("luid_").map_or(instance, |i| &instance[i..])
}

/// "pid_1234_luid_…" → 1234.
fn engine_pid(instance: &str) -> Option<u32> {
    instance.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// % GPU giống Task Manager từ bộ đếm "\GPU Engine(*)\Utilization Percentage": toàn máy = engine bận nhất
/// (cộng các tiến trình theo từng engine), từng tiến trình = engine bận nhất của tiến trình đó.
pub fn gpu_usage(samples: &[(String, f64)]) -> (f64, HashMap<u32, f64>) {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    let mut per_pid: HashMap<(u32, &str), f64> = HashMap::new();
    for (name, v) in samples.iter().filter(|s| s.1 > 0.0) {
        let key = engine_key(name);
        *engines.entry(key).or_default() += v;
        if let Some(pid) = engine_pid(name) {
            *per_pid.entry((pid, key)).or_default() += v;
        }
    }
    let mut out: HashMap<u32, f64> = HashMap::new();
    for ((pid, _), v) in per_pid {
        let e = out.entry(pid).or_default();
        *e = e.max(v).min(100.0);
    }
    (engines.into_values().fold(0.0, f64::max).min(100.0), out)
}

// ---------- Phím tắt ----------

/// Tên phím → mã phím ảo. Nhiều tên cùng mã: tên đứng trước là tên dùng khi ghi.
#[rustfmt::skip]
const NAMED: [(&str, u32); 40] = [
    ("PrintScreen", 0x2C), ("Snapshot", 0x2C), ("Pause", 0x13), ("Scroll", 0x91), ("Space", 0x20), ("Enter", 0x0D), ("Return", 0x0D),
    ("Tab", 0x09), ("Escape", 0x1B), ("Back", 0x08), ("Insert", 0x2D), ("Delete", 0x2E), ("Home", 0x24), ("End", 0x23), ("PageUp", 0x21),
    ("Prior", 0x21), ("PageDown", 0x22), ("Next", 0x22), ("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28), ("OemMinus", 0xBD),
    ("OemPlus", 0xBB), ("OemComma", 0xBC), ("OemPeriod", 0xBE), ("Oem1", 0xBA), ("OemSemicolon", 0xBA), ("Oem2", 0xBF), ("OemQuestion", 0xBF),
    ("Oem3", 0xC0), ("OemTilde", 0xC0), ("Oem4", 0xDB), ("OemOpenBrackets", 0xDB), ("Oem5", 0xDC), ("OemPipe", 0xDC), ("Oem6", 0xDD),
    ("OemCloseBrackets", 0xDD), ("Oem7", 0xDE), ("OemQuotes", 0xDE),
];

/// Tổ hợp phím tắt toàn cục, đọc/ghi dạng "Ctrl+Shift+Alt+Win+Key" (thứ tự cố định khi ghi).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: String,
}

impl Hotkey {
    /// Phải có phím chính, và có Ctrl/Alt/Win (Shift + chữ sẽ cản việc gõ chữ hoa) trừ F1–F24, Print Screen….
    pub fn is_valid(&self) -> bool {
        let alone = ["PrintScreen", "Snapshot", "Pause", "Scroll"].iter().any(|k| k.eq_ignore_ascii_case(&self.key));
        !self.key.is_empty() && (self.ctrl || self.alt || self.win || alone || function_key(&self.key).is_some())
    }

    pub fn parse(text: &str) -> Option<Hotkey> {
        let mut h = Hotkey::default();
        for raw in text.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match raw.to_lowercase().as_str() {
                "ctrl" | "control" => h.ctrl = true,
                "alt" => h.alt = true,
                "shift" => h.shift = true,
                "win" | "windows" => h.win = true,
                _ if !h.key.is_empty() => return None, // hai phím chính
                _ => h.key = if raw.chars().count() == 1 { raw.to_uppercase() } else { raw.into() },
            }
        }
        h.is_valid().then_some(h)
    }

    /// Mã phím ảo của phím chính.
    pub fn virtual_key(&self) -> Option<u32> {
        let k = self.key.as_str();
        if let Some(n) = function_key(k) {
            return Some(0x6F + n);
        }
        let b = k.as_bytes();
        match b.len() {
            1 if b[0].is_ascii_alphanumeric() => Some(b[0].to_ascii_uppercase() as u32),
            // WPF ghi phím số là "D1", bàn phím số là "NumPad1".
            2 if b[0].eq_ignore_ascii_case(&b'D') && b[1].is_ascii_digit() => Some(b[1] as u32),
            7 if k[..6].eq_ignore_ascii_case("NumPad") && b[6].is_ascii_digit() => Some(0x60 + (b[6] - b'0') as u32),
            _ => NAMED.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|x| x.1),
        }
    }
}

/// Tên của phím để ghi vào phím tắt; None = phím bổ trợ, chuột hoặc phím không dùng được.
pub fn key_name(vk: u32) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some((vk as u8 as char).to_string()),
        0x60..=0x69 => Some(format!("NumPad{}", vk - 0x60)),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
        _ => NAMED.iter().find(|x| x.1 == vk).map(|x| x.0.into()),
    }
}

fn function_key(k: &str) -> Option<u32> {
    k.strip_prefix(['F', 'f'])?.parse().ok().filter(|n| (1..=24).contains(n))
}

impl std::fmt::Display for Hotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl"), (self.shift, "Shift"), (self.alt, "Alt"), (self.win, "Win")] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

// ---------- Màu mini monitor ----------

pub const DEFAULT_OVERLAY_COLOR: &str = "#1F1F23";
/// Màu gợi ý trong tab Công cụ: than, trắng, xanh teal đậm, xanh dương đậm, đen.
pub const OVERLAY_PRESETS: [&str; 5] = [DEFAULT_OVERLAY_COLOR, "#FFFFFF", "#0F3D3A", "#1E3A8A", "#000000"];

/// Màu của mini monitor (ARGB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayColors {
    pub background: u32,
    /// Chữ sáng trên nền tối, ngược lại chữ tối trên nền sáng.
    pub light_text: bool,
    pub label: u32,
    pub value: u32,
    pub warning: u32,
    pub critical: u32,
    pub outline: u32,
}

/// Chọn màu để chữ luôn đọc được: nền màu → chữ sáng/tối theo độ sáng của nền; nền trong suốt → theo chế độ sáng/tối
/// của app (chế độ sáng: cửa sổ phía sau thường sáng nên dùng chữ tối viền trắng).
pub fn overlay_colors(o: &OverlayOptions, app_dark: bool) -> OverlayColors {
    let solid = o.background == "solid";
    let rgb = parse_rgb(&o.background_color).unwrap_or(0x1F1F23);
    let light = match o.text_color.as_str() {
        "light" => true,
        "dark" => false,
        _ if solid => luminance(rgb) < 0.45,
        _ => app_dark,
    };
    // Nền trong suốt vẫn để alpha 1 để bấm/kéo được; "click xuyên" thì trong suốt hẳn.
    let alpha = if solid { (o.background_opacity.clamp(10, 100) * 255 + 50) as u32 / 100 } else { !o.click_through as u32 };
    let background = alpha << 24 | rgb;
    if light {
        OverlayColors { background, light_text: true, label: 0xFFB4E4DD, value: 0xFFFFFFFF, warning: 0xFFFBD34D, critical: 0xFFFF6B6B, outline: 0xFF000000 }
    } else {
        OverlayColors { background, light_text: false, label: 0xFF0F766E, value: 0xFF18181B, warning: 0xFFB45309, critical: 0xFFB91C1C, outline: 0xFFFFFFFF }
    }
}

/// #RRGGBB hoặc RRGGBB → 0xRRGGBB.
pub fn parse_rgb(hex: &str) -> Option<u32> {
    let h = hex.trim().trim_start_matches('#');
    (h.len() == 6 && h.is_ascii()).then(|| u32::from_str_radix(h, 16).ok()).flatten()
}

/// Độ sáng tương đối (WCAG) 0–1 của màu 0xRRGGBB.
pub fn luminance(rgb: u32) -> f64 {
    let ch = |c: u32| {
        let s = (c & 0xFF) as f64 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(rgb >> 16) + 0.7152 * ch(rgb >> 8) + 0.0722 * ch(rgb)
}

/// Tỉ lệ tương phản WCAG giữa hai màu 0xRRGGBB (1–21).
pub fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}
