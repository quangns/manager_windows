//! Đọc ghi registry (nhánh 64-bit vì app là 64-bit).
use mw_core::util::eq_ci;
pub use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

pub fn string(root: &Key, path: &str, name: &str) -> Option<String> {
    root.open(path).ok()?.get_string(name).ok()
}

pub fn dword(root: &Key, path: &str, name: &str) -> Option<u32> {
    root.open(path).ok()?.get_u32(name).ok()
}

pub fn exists(root: &Key, path: &str) -> bool {
    root.open(path).is_ok()
}

pub fn bytes(key: &Key, name: &str) -> Option<Vec<u8>> {
    key.get_value(name).ok().map(|v| v.to_vec())
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

/// Dòng lệnh tự chạy cùng Windows đang đăng ký cho app này.
pub fn autostart() -> Option<String> {
    string(CURRENT_USER, RUN, "ManagerWindows")
}

/// Bật/tắt tự chạy cùng Windows. Tắt thì chỉ gỡ khi mục đó trỏ tới đúng bản đang chạy (bản khác tự quản lý mục của nó).
pub fn set_autostart(exe: &str, on: bool) -> windows::core::Result<()> {
    if on {
        let cmd = format!("\"{exe}\" --tray");
        if autostart().is_some_and(|c| eq_ci(&c, &cmd)) {
            return Ok(());
        }
        return CURRENT_USER.create(RUN)?.set_string("ManagerWindows", &cmd);
    }
    if autostart().is_some_and(|c| c.to_lowercase().contains(&exe.to_lowercase())) {
        CURRENT_USER.create(RUN)?.remove_value("ManagerWindows")?;
    }
    Ok(())
}

/// StartupApproved: byte đầu lẻ (03, 07…) là đã tắt trong Task Manager.
fn disabled(approved: &Option<Key>, name: &str) -> bool {
    approved.as_ref().and_then(|k| bytes(k, name)).is_some_and(|b| b.first().is_some_and(|x| x & 1 == 1))
}

/// Số app tự chạy cùng Windows (khoá Run + thư mục Startup), bỏ các mục đã tắt.
pub fn startup_apps() -> usize {
    let mut n = 0;
    for (hive, run, sub) in [
        (CURRENT_USER, RUN, "Run"),
        (LOCAL_MACHINE, RUN, "Run"),
        (LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32"),
    ] {
        let approved = hive.open(format!("{APPROVED}\\{sub}")).ok();
        if let Ok(values) = hive.open(run).as_ref().map_err(Clone::clone).and_then(|k| k.values().map(|v| v.collect::<Vec<_>>())) {
            n += values.iter().filter(|(name, _)| !name.is_empty() && !disabled(&approved, name)).count();
        }
    }
    for (base, hive) in [("APPDATA", CURRENT_USER), ("ProgramData", LOCAL_MACHINE)] {
        let folder = format!("{}\\Microsoft\\Windows\\Start Menu\\Programs\\Startup", mw_core::util::env(base));
        let approved = hive.open(format!("{APPROVED}\\StartupFolder")).ok();
        n += std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| !eq_ci(f, "desktop.ini") && !disabled(&approved, f))
            .count();
    }
    n
}

/// Office 64-bit hay 32-bit; None nếu không rõ (chưa cài).
pub fn office_64bit() -> Option<bool> {
    // Click-to-Run (Microsoft 365, 2019 trở lên)
    if let Some(p) = string(LOCAL_MACHINE, r"SOFTWARE\Microsoft\Office\ClickToRun\Configuration", "Platform") {
        return Some(eq_ci(&p, "x64"));
    }
    // Bản MSI: khoá Outlook ghi Bitness
    if let Some(b) = ["16.0", "15.0", "14.0"].iter().find_map(|v| string(LOCAL_MACHINE, &format!(r"SOFTWARE\Microsoft\Office\{v}\Outlook"), "Bitness")) {
        return Some(eq_ci(&b, "x64"));
    }
    // Excel đang chạy từ "Program Files (x86)" là bản 32-bit.
    let excel = crate::process::snapshot().into_iter().find(|p| eq_ci(&p.name, "EXCEL"))?;
    crate::process::path(excel.pid).map(|p| !p.to_lowercase().contains("program files (x86)"))
}

/// File Excel mở gần đây theo registry MRU, mới nhất trước.
pub fn recent_excel_files() -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen = mw_core::util::CiSet::default();
    for ver in ["16.0", "15.0"] {
        let base = format!(r"Software\Microsoft\Office\{ver}\Excel");
        let mut keys: Vec<String> = vec![];
        if let Ok(ids) = CURRENT_USER.open(format!("{base}\\User MRU")).and_then(|k| k.keys().map(|i| i.collect::<Vec<_>>())) {
            keys.extend(ids.iter().map(|id| format!("{base}\\User MRU\\{id}\\File MRU")));
        }
        keys.push(format!("{base}\\File MRU"));
        for k in keys.iter().filter_map(|k| CURRENT_USER.open(k).ok()) {
            // Giá trị dạng: [F00000000][T01D9...][O00000000]*C:\path\file.xlsx
            let mut items: Vec<(u32, String)> = k
                .values()
                .into_iter()
                .flatten()
                .filter_map(|(n, v)| Some((n.strip_prefix("Item ")?.parse().unwrap_or(999), String::try_from(v).ok()?)))
                .collect();
            items.sort();
            for (_, v) in items {
                if let Some((_, path)) = v.rsplit_once('*').filter(|(_, p)| seen.insert(p)) {
                    out.push(path.into());
                }
            }
        }
    }
    out
}

/// Đoán file Excel đang mở từ tiêu đề cửa sổ ("Bao cao.xlsx - Excel") đối chiếu với danh sách mở gần đây.
pub fn guess_excel_file(title: &str) -> Option<String> {
    let mut name = title.rfind(" - ").filter(|i| *i > 0).map_or(title, |i| &title[..i]).trim().to_string();
    for suffix in ["  -  Compatibility Mode", " [Compatibility Mode]", " - Saved", " [Read-Only]"] {
        if let Some(i) = name.to_lowercase().find(&suffix.to_lowercase()).filter(|i| name.is_char_boundary(*i) && name.is_char_boundary(i + suffix.len())) {
            name.replace_range(i..i + suffix.len(), "");
        }
    }
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    recent_excel_files().into_iter().find(|f| {
        let file = mw_core::util::file_name(f);
        eq_ci(file, name) || file.rfind('.').is_some_and(|i| eq_ci(&file[..i], name))
    })
}
