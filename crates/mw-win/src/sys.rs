//! Thông tin chung về máy và phiên đăng nhập.
use crate::{Handle, Result, own, text};
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::core::{PCWSTR, w};

windows::core::link!("ntdll.dll" "system" fn NtSetSystemInformation(class: i32, info: *const c_void, len: u32) -> i32);

pub fn cpu_count() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| unsafe { GetActiveProcessorCount(0xffff) }.max(1) as usize)
}

/// Đang chạy trên Wine (dùng để chạy thử): vài hàm driver của Windows chưa có ở đó, gọi là app bị đóng.
pub fn is_wine() -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    unsafe { GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|m| GetProcAddress(m, windows::core::s!("wine_get_version")).is_some()) }
}

/// Phiên đăng nhập của tiến trình này.
pub fn session() -> u32 {
    static S: OnceLock<u32> = OnceLock::new();
    *S.get_or_init(|| session_of(std::process::id()).unwrap_or(0))
}

pub fn session_of(pid: u32) -> Option<u32> {
    let mut s = 0;
    unsafe { ProcessIdToSessionId(pid, &mut s) }.ok()?;
    Some(s)
}

/// Số giây kể từ lần cuối người dùng chạm phím/chuột (chỉ đúng khi gọi từ phiên người dùng).
pub fn idle_seconds() -> f64 {
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if !unsafe { GetLastInputInfo(&mut i) }.as_bool() {
        return 0.0;
    }
    // dwTime là tick 32 bit: phép trừ có quay vòng vẫn đúng sau 49 ngày.
    (unsafe { GetTickCount64() } as u32).wrapping_sub(i.dwTime) as f64 / 1000.0
}

/// Số giây máy đã thức từ lúc khởi động, không tính lúc ngủ/ngủ đông.
pub fn awake_seconds() -> f64 {
    let mut t = 0;
    let _ = unsafe { QueryUnbiasedInterruptTime(&mut t) };
    t as f64 / 1e7
}

pub fn uptime_seconds() -> i64 {
    unsafe { GetTickCount64() as i64 / 1000 }
}

pub fn power() -> Option<SYSTEM_POWER_STATUS> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    Some(s)
}

pub fn on_battery() -> bool {
    power().is_some_and(|s| s.ACLineStatus == 0)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub total: i64,
    pub free: i64,
}

impl Memory {
    pub fn used_percent(&self) -> f64 {
        if self.total > 0 { 100.0 * (self.total - self.free) as f64 / self.total as f64 } else { 0.0 }
    }
}

pub fn memory() -> Memory {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let _ = unsafe { GlobalMemoryStatusEx(&mut m) };
    Memory { total: m.ullTotalPhys as i64, free: m.ullAvailPhys as i64 }
}

/// Windows có cập nhật thời điểm truy cập cuối không (bit thấp của NtfsDisableLastAccessUpdate = 1 nghĩa là tắt).
pub fn last_access_reliable() -> bool {
    crate::reg::dword(crate::reg::LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\FileSystem", "NtfsDisableLastAccessUpdate").is_none_or(|v| v & 1 == 0)
}

/// Thư mục Windows, ví dụ C:\Windows.
pub fn windows_dir() -> &'static str {
    static D: OnceLock<String> = OnceLock::new();
    D.get_or_init(|| {
        let mut b = [0u16; 260];
        unsafe { GetSystemWindowsDirectoryW(Some(&mut b)) };
        text(&b)
    })
}

/// Gốc ổ hệ thống, ví dụ C:\.
/// Việc nặng chạy lâu (quét ổ, tính mã băm, dọn): nhường CPU cho app người dùng đang mở.
pub fn calm_thread() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

pub fn system_drive() -> &'static str {
    &windows_dir()[..3]
}

fn token(access: TOKEN_ACCESS_MASK) -> Result<Handle> {
    let mut h = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut h)? };
    Ok(own(h))
}

/// App đang chạy quyền Administrator (đã nâng quyền).
pub fn is_elevated() -> bool {
    static E: OnceLock<bool> = OnceLock::new();
    *E.get_or_init(|| {
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        token(TOKEN_QUERY)
            .and_then(|t| unsafe { GetTokenInformation(*t, TokenElevation, Some((&raw mut e).cast()), size_of_val(&e) as u32, &mut n) })
            .is_ok_and(|()| e.TokenIsElevated != 0)
    })
}

/// SID của người dùng hiện tại dạng chuỗi (S-1-5-21-…).
pub fn user_sid() -> Result<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    let t = token(TOKEN_QUERY)?;
    let mut buf = [0u64; 32];
    let mut n = 0;
    unsafe {
        GetTokenInformation(*t, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n)?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?;
        let out = s.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(s.0.cast())));
        Ok(out)
    }
}

pub fn enable_privilege(name: PCWSTR) -> bool {
    let Ok(t) = token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY) else { return false };
    let mut luid = LUID::default();
    unsafe {
        if LookupPrivilegeValueW(None, name, &mut luid).is_err() {
            return false;
        }
        let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
        AdjustTokenPrivileges(*t, false, Some(&tp), 0, None, None).is_ok() && GetLastError() == ERROR_SUCCESS
    }
}

/// Xả bộ nhớ đệm standby (như RAMMap). Chỉ được khi chạy quyền SYSTEM/Administrators.
pub fn purge_standby() -> bool {
    let cmd = 4i32;
    enable_privilege(w!("SeProfileSingleProcessPrivilege")) && unsafe { NtSetSystemInformation(80, (&raw const cmd).cast(), 4) } == 0
}

/// Trả phần RAM chỉ dùng lúc khởi động; trang nào cần lại thì Windows tự nạp.
pub fn purge_own_memory() {
    crate::process::trim(std::process::id());
}

/// Cho tiến trình này nhường CPU (chạy nền ở nhân tiết kiệm điện) và trả bớt RAM.
pub fn run_as_background() {
    let _ = crate::priority::set(std::process::id(), mw_core::priority::Level::BelowNormal, true, false);
}

/// Ngôn ngữ giao diện của Windows, ví dụ "vi-VN".
pub fn ui_language() -> String {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut buf = [0u16; 85];
    unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0) };
    crate::text(&buf)
}

/// Người dùng chọn chế độ tối cho app trong Settings của Windows.
pub fn prefers_dark() -> bool {
    crate::reg::dword(windows_registry::CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme") == Some(0)
}

/// Trả bộ nhớ vừa giải phóng cho Windows (sau khi đóng một việc dùng nhiều RAM).
pub fn release_unused_memory() {
    crate::process::trim(std::process::id());
}
