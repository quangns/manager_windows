//! Khoá, sự kiện dùng chung giữa các tiến trình của app.
use crate::{Handle, Result, own};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::core::PCWSTR;

/// Chạy `f` trong khoá dùng chung giữa các tiến trình; None nếu không lấy được khoá trong `ms`.
pub fn with_mutex<T>(name: PCWSTR, ms: u32, f: impl FnOnce() -> T) -> Option<T> {
    unsafe {
        let m = own(CreateMutexW(None, false, name).ok()?);
        // Tiến trình trước thoát giữa chừng (ABANDONED): vẫn có khoá.
        if !matches!(WaitForSingleObject(*m, ms), WAIT_OBJECT_0 | WAIT_ABANDONED) {
            return None;
        }
        let r = f();
        let _ = ReleaseMutex(*m);
        Some(r)
    }
}

/// Khoá "chỉ một phiên", giữ tới khi thoát.
pub struct Lock(Handle);

impl Lock {
    /// Trả (khoá, đã giữ được chưa).
    pub fn new(name: PCWSTR) -> Result<(Lock, bool)> {
        unsafe {
            let h = CreateMutexW(None, true, name)?;
            let mine = GetLastError() != ERROR_ALREADY_EXISTS;
            Ok((Lock(own(h)), mine))
        }
    }
    /// Chờ phiên kia nhả khoá (kể cả khi nó thoát mà không trả).
    pub fn wait(&self, ms: u32) -> bool {
        unsafe { matches!(WaitForSingleObject(*self.0, ms), WAIT_OBJECT_0 | WAIT_ABANDONED) }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
}

/// Sự kiện tự đặt lại, dùng để gọi tiến trình khác của app.
pub struct Event(Handle);

unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub fn create(name: PCWSTR) -> Result<Event> {
        unsafe { CreateEventW(None, false, false, name) }.map(|h| Event(own(h)))
    }
    /// Báo cho tiến trình đang giữ sự kiện này; false nếu không có ai.
    pub fn signal(name: PCWSTR) -> bool {
        unsafe { OpenEventW(EVENT_MODIFY_STATE, false, name).map(own).is_ok_and(|h| SetEvent(*h).is_ok()) }
    }
    /// Có tiến trình nào đang giữ sự kiện này không.
    pub fn exists(name: PCWSTR) -> bool {
        unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, name).map(own).is_ok() }
    }
    pub fn raw(&self) -> HANDLE {
        *self.0
    }
    pub fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(*self.0, ms) == WAIT_OBJECT_0 }
    }
}
