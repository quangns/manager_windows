//! Ưu tiên CPU của tiến trình: đọc, đặt, và nhớ mức ban đầu để trả lại.
use crate::process;
use mw_core::priority::{Decision, Level, ProcessSnapshot};
use std::collections::HashMap;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::*;

fn from_class(c: u32) -> Option<Level> {
    Some(match PROCESS_CREATION_FLAGS(c) {
        IDLE_PRIORITY_CLASS => Level::Idle,
        BELOW_NORMAL_PRIORITY_CLASS => Level::BelowNormal,
        NORMAL_PRIORITY_CLASS => Level::Normal,
        ABOVE_NORMAL_PRIORITY_CLASS => Level::AboveNormal,
        HIGH_PRIORITY_CLASS => Level::High,
        _ => return None, // REALTIME hoặc lỗi: không đụng
    })
}

fn to_class(l: Level) -> PROCESS_CREATION_FLAGS {
    match l {
        Level::Idle => IDLE_PRIORITY_CLASS,
        Level::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        Level::Normal => NORMAL_PRIORITY_CLASS,
        Level::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        Level::High => HIGH_PRIORITY_CLASS, // không bao giờ dùng REALTIME
    }
}

/// Mức ưu tiên hiện tại và tiến trình có đang bật EcoQoS không (Windows 11 22H2 trở lên; bản cũ luôn false).
pub fn query(pid: u32) -> (Option<Level>, bool) {
    let Ok(h) = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return (None, false) };
    let mut st = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ..Default::default() };
    let eco = unsafe { GetProcessInformation(*h, ProcessPowerThrottling, (&raw mut st).cast(), size_of_val(&st) as u32) }.is_ok()
        && st.ControlMask & st.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0;
    (from_class(unsafe { GetPriorityClass(*h) }), eco)
}

/// Đặt mức ưu tiên CPU, trả false nếu không đủ quyền.
/// `eco`: bật EcoQoS và hạ ưu tiên bộ nhớ (khi hạ app nền). `clear_eco`: gỡ EcoQoS app này đã đặt trước đó.
/// Còn lại không đụng EcoQoS: trình duyệt tự bật EcoQoS cho tab nền, tắt đi là tab nền chạy hết tốc lực.
pub fn set(pid: u32, level: Level, eco: bool, clear_eco: bool) -> bool {
    let Ok(h) = process::open(pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
    if unsafe { SetPriorityClass(*h, to_class(level)) }.is_err() {
        return false;
    }
    if eco {
        set_eco(*h, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, MEMORY_PRIORITY_LOW);
    } else if clear_eco {
        set_eco(*h, 0, MEMORY_PRIORITY_NORMAL); // 0: trả về cho Windows/app tự quyết, không ép tắt
    }
    true
}

fn set_eco(h: HANDLE, mask: u32, memory: MEMORY_PRIORITY) {
    let st = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: mask, StateMask: mask };
    let mem = MEMORY_PRIORITY_INFORMATION { MemoryPriority: memory };
    unsafe {
        // Windows 10 không có EcoQoS: lỗi thì bỏ qua.
        let _ = SetProcessInformation(h, ProcessPowerThrottling, (&raw const st).cast(), size_of_val(&st) as u32);
        let _ = SetProcessInformation(h, ProcessMemoryPriority, (&raw const mem).cast(), size_of_val(&mem) as u32);
    }
}

#[derive(Clone, Debug)]
pub struct Managed {
    pub name: String,
    pub original: Level,
    pub applied: Level,
    pub eco: bool,
}

/// Người đặt hộ khi app không đủ quyền: (pid, mức, eco, gỡ eco) → có được không.
pub type Fallback<'a> = &'a mut dyn FnMut(u32, Level, bool, bool) -> bool;

/// Áp dụng quyết định ưu tiên và nhớ mức ban đầu để trả lại khi tiến trình ra khỏi diện ưu tiên hoặc khi thoát app.
#[derive(Default)]
pub struct Applier {
    pub managed: HashMap<u32, Managed>,
}

impl Applier {
    pub fn apply(&mut self, decisions: &[Decision], snapshot: &[ProcessSnapshot], elevated: Fallback) {
        let mut put = |pid, l, eco, clear| set(pid, l, eco, clear) || elevated(pid, l, eco, clear);
        let current: HashMap<u32, &ProcessSnapshot> = snapshot.iter().map(|p| (p.pid, p)).collect();
        // Trả lại mức cũ cho tiến trình không còn trong diện ưu tiên, chỉ khi mức hiện tại vẫn là mức app này đặt.
        // Tiến trình đã tự đổi (vd. Chrome hạ tab vừa chuyển ra nền xuống Idle) thì để nguyên, không kéo lên lại.
        self.managed.retain(|pid, m| {
            if decisions.iter().any(|d| d.pid == *pid) {
                return true;
            }
            if current.get(pid).is_some_and(|p| p.name == m.name && p.current == Some(m.applied)) {
                put(*pid, m.original, false, m.eco);
            }
            false
        });
        for d in decisions {
            let Some(now) = current.get(&d.pid).and_then(|p| p.current) else { continue };
            let known = self.managed.get(&d.pid);
            if known.is_some_and(|m| m.applied == d.target && now == d.target) {
                continue;
            }
            let original = known.map_or(now, |m| m.original);
            // Đổi từ hạ (EcoQoS) sang mức khác: gỡ EcoQoS mình đã bật.
            if put(d.pid, d.target, d.eco, known.is_some_and(|m| m.eco) && !d.eco) {
                self.managed.insert(d.pid, Managed { name: d.name.clone(), original, applied: d.target, eco: d.eco });
            }
        }
    }

    pub fn restore_all(&mut self, elevated: Fallback) {
        if self.managed.is_empty() {
            return;
        }
        let names: HashMap<u32, String> = process::snapshot().into_iter().map(|p| (p.pid, p.name)).collect();
        for (pid, m) in self.managed.drain() {
            if names.get(&pid) == Some(&m.name) && query(pid).0 == Some(m.applied) && !set(pid, m.original, false, m.eco) {
                elevated(pid, m.original, false, m.eco);
            }
        }
    }
}
