//! Đọc/ghi chính sách Memory Saver của trình duyệt dưới HKLM\SOFTWARE\Policies. Đọc được với quyền người dùng; ghi cần quyền
//! SYSTEM/Administrator: dịch vụ nền (bản cài đặt) hoặc chính app mở lại bằng quyền Admin (bản portable).
use crate::reg::LOCAL_MACHINE;
use crate::{Result, files, instance};
use mw_core::tab_sleep::*;
use std::collections::{BTreeMap, BTreeSet};
use windows::core::w;

pub type Owned = BTreeMap<String, BTreeSet<String>>;

pub fn read(b: Browser) -> PolicySnapshot {
    let Ok(k) = LOCAL_MACHINE.open(b.info().policy_key) else { return PolicySnapshot::default() };
    PolicySnapshot {
        enabled: k.get_u32(ENABLED_VALUE).ok(),
        savings: k.get_u32(SAVINGS_VALUE).ok(),
        has_exceptions: k.open(EXCEPTIONS_KEY).and_then(|e| e.values().map(|mut v| v.next().is_some())).unwrap_or(false),
    }
}

fn apply(ops: &[PolicyOp]) -> Result<()> {
    for op in ops {
        match op {
            PolicyOp::SetDword(key, name, v) => LOCAL_MACHINE.create(key)?.set_u32(name, *v)?,
            PolicyOp::SetString(key, name, v) => LOCAL_MACHINE.create(key)?.set_string(name, v)?,
            PolicyOp::DeleteValue(key, name) => {
                if LOCAL_MACHINE.open(key).is_ok_and(|k| k.get_type(name).is_ok()) {
                    LOCAL_MACHINE.options().read().write().open(key)?.remove_value(name)?;
                }
            }
            PolicyOp::DeleteKey(key) => {
                if LOCAL_MACHINE.open(key).is_ok() {
                    LOCAL_MACHINE.remove_tree(key)?;
                }
            }
        }
    }
    Ok(())
}

/// Danh sách mục do Manager Windows đặt, theo trình duyệt. Khi tắt/gỡ chỉ xoá đúng những mục này.
fn ownership_file() -> String {
    format!("{}\\ManagerWindows\\browser-policies.json", mw_core::util::env("ProgramData"))
}

/// File không do SYSTEM/Administrators tạo thì bỏ qua: khi đó mọi chính sách đang có được coi là của quản trị viên và giữ nguyên.
fn load_owned() -> Owned {
    let f = ownership_file();
    if !files::owned_by_admin(&f) {
        return Owned::default();
    }
    std::fs::read_to_string(f).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
}

/// Chỉ SYSTEM và Administrators được sửa file này, để không ai "nhận" chính sách của quản trị viên là do app đặt rồi khiến app xoá mất.
fn save_owned(owned: &Owned) -> std::io::Result<()> {
    let f = ownership_file();
    let tmp = format!("{f}.tmp");
    std::fs::create_dir_all(std::path::Path::new(&f).parent().unwrap())?;
    let _ = std::fs::remove_file(&tmp); // file tạm cũ có thể do người khác tạo: tạo mới để chủ sở hữu là tiến trình quyền cao này
    std::fs::write(&tmp, serde_json::to_string_pretty(owned)?)?;
    files::set_acl(&tmp, "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)").map_err(crate::io)?;
    std::fs::rename(&tmp, &f)
}

/// Ghi chính sách theo yêu cầu. Kiểm tra lại yêu cầu ở đây vì người gửi có thể là bất kỳ ai.
/// `legacy`: danh sách cũ (v0.11.0 lưu trong service.json) để gộp vào file chung.
pub fn apply_request(r: &TabSleepRequest, legacy: Option<&Owned>) -> std::result::Result<Vec<TabSleepResult>, String> {
    let browsers = validate(r)?;
    // Dịch vụ nền và app quyền Admin có thể chạy cùng lúc: khoá giữa các tiến trình.
    instance::with_mutex(w!(r"Global\ManagerWindows.BrowserPolicies"), 30_000, || {
        let mut owned = load_owned();
        for (k, v) in legacy.into_iter().flatten() {
            owned.entry(k.clone()).or_default().extend(v.iter().cloned());
        }
        let mut results = vec![];
        for b in Browser::ALL {
            let name = b.key();
            let mine = owned.get(&name).cloned().unwrap_or_default();
            let enable = r.enabled && browsers.contains(&b);
            let p = plan(b, enable, r.savings as u32, &r.exceptions, &read(b), &mine);
            if let Err(e) = apply(&p.ops) {
                let _ = save_owned(&owned);
                return Err(format!("Không ghi được chính sách {}: {}", b.info().name, e.message()));
            }
            let applied = enable && p.owned.contains(ENABLED_VALUE);
            if p.owned.is_empty() {
                owned.remove(&name);
            } else {
                owned.insert(name.clone(), p.owned);
            }
            // Lưu sau từng trình duyệt: lỗi giữa chừng vẫn biết mục nào do app đặt.
            save_owned(&owned).map_err(|e| e.to_string())?;
            results.push(TabSleepResult { browser: name, applied, conflicts: p.conflicts });
        }
        Ok(results)
    })
    .unwrap_or_else(|| Err("Đang có tiến trình khác ghi chính sách trình duyệt, thử lại sau".into()))
}

/// Trình duyệt có trên máy không (cả cài cho mọi người lẫn cho riêng người dùng).
pub fn is_installed(b: Browser) -> bool {
    b.install_paths().iter().any(|p| std::path::Path::new(p).is_file())
}
