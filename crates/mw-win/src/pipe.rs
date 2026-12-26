//! Named pipe: dịch vụ ↔ app, cửa sổ ↔ phần chạy ngầm. Giao thức ở mw_core::ipc.
use crate::files::SecurityDescriptor;
use crate::{Handle, Result, Wide, own, sys};
use mw_core::ipc::{self, Request, Response};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Pipes::*;

/// Quyền người gọi cần: đọc, ghi, KHÔNG có quyền tạo thêm đầu pipe (để không ai mạo danh dịch vụ).
const CLIENT_ACCESS: u32 = 0x0012_019B;

struct Stream {
    h: Handle,
    deadline: Instant,
}

impl Stream {
    /// Số byte đang chờ đọc; None khi đầu kia đã đóng.
    fn available(&self) -> Option<u32> {
        let mut n = 0;
        unsafe { PeekNamedPipe(*self.h, None, 0, None, Some(&mut n), None) }.ok().map(|()| n)
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut nap = 1;
        loop {
            match self.available() {
                None => return Ok(0),
                Some(0) if Instant::now() >= self.deadline => return Err(io::Error::new(io::ErrorKind::TimedOut, "Hết giờ chờ")),
                Some(0) => std::thread::sleep(Duration::from_millis(nap)),
                Some(n) => {
                    let len = buf.len().min(n as usize);
                    let mut got = 0;
                    unsafe { ReadFile(*self.h, Some(&mut buf[..len]), Some(&mut got), None) }.map_err(crate::io)?;
                    return Ok(got as usize);
                }
            }
            nap = (nap * 2).min(50);
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = 0;
        unsafe { WriteFile(*self.h, Some(buf), Some(&mut n), None) }.map_err(crate::io)?;
        Ok(n as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Gửi một yêu cầu và đợi trả lời. `connect_error` là câu báo khi không có ai nghe ở pipe này.
pub fn call(pipe: &str, req: &Request, timeout: Duration, connect_error: &str) -> Response {
    let name = Wide::new(pipe);
    // IDENTIFICATION: đầu bên kia biết ta là ai nhưng không mượn được quyền của ta.
    let flags = SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
    let until = Instant::now() + Duration::from_secs(2);
    let mut missing = 0;
    let h = loop {
        match unsafe { CreateFileW(name.p(), CLIENT_ACCESS, FILE_SHARE_NONE, None, OPEN_EXISTING, flags, None) } {
            Ok(h) => break own(h),
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() && Instant::now() < until => unsafe { _ = WaitNamedPipeW(name.p(), 500) },
            // Giữa lúc đầu nghe cũ đóng và đầu mới mở có một khoảng rất ngắn không có ai.
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() && missing < 2 => {
                missing += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return Response::fail(connect_error),
        }
    };
    ipc::call(Stream { h, deadline: Instant::now() + timeout }, req)
}

pub const NO_SERVICE: &str = "Không kết nối được service ManagerWindows";

/// Gọi dịch vụ nền. Lệnh dọn rác hệ thống và đo phân mảnh có thể chạy lâu.
pub fn call_service(req: &Request) -> Response {
    let minutes = if matches!(req.command.as_str(), ipc::cmd::RUN_SYSTEM_CLEANUP | ipc::cmd::ANALYZE_FRAGMENTATION) { 30 } else { 2 };
    call(ipc::SERVICE_PIPE, req, Duration::from_secs(minutes * 60), NO_SERVICE)
}

/// Nghe ở pipe này mãi mãi, mỗi kết nối một luồng. Handler nhận phiên đăng nhập của người gọi (None nếu không rõ).
pub fn serve(pipe: &str, sddl: &str, max: u32, handler: Arc<dyn Fn(Request, Option<u32>) -> Response + Send + Sync>) -> Result<()> {
    let name = Wide::new(pipe);
    let sd = SecurityDescriptor::new(sddl)?;
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0.0, bInheritHandle: false.into() };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let mut started = false;
    loop {
        let h = unsafe { CreateNamedPipeW(name.p(), PIPE_ACCESS_DUPLEX, mode, max, 256 << 10, 64 << 10, 0, Some(&sa)) };
        if h.is_invalid() {
            let e = windows::core::Error::from_thread();
            if !started && e.code() != ERROR_PIPE_BUSY.to_hresult() {
                return Err(e);
            }
            // Đang có đủ kết nối: đợi một chút rồi thử lại.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        started = true;
        let h = own(h);
        match unsafe { ConnectNamedPipe(*h, None) } {
            Err(e) if e.code() != ERROR_PIPE_CONNECTED.to_hresult() => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            _ => {}
        }
        let (handler, raw) = (handler.clone(), SendHandle(h));
        std::thread::spawn(move || one(raw, &*handler));
    }
}

struct SendHandle(Handle);
unsafe impl Send for SendHandle {}

fn one(h: SendHandle, handler: &dyn Fn(Request, Option<u32>) -> Response) {
    let mut s = Stream { h: h.0, deadline: Instant::now() + Duration::from_secs(10) };
    let mut pid = 0;
    let session = unsafe { GetNamedPipeClientProcessId(*s.h, &mut pid) }.ok().and_then(|()| sys::session_of(pid));
    ipc::serve(&mut s, |r| handler(r, session));
    // Đợi bên kia đọc xong và đóng trước, nếu không câu trả lời có thể mất.
    let until = Instant::now() + Duration::from_secs(5);
    let mut nap = 1;
    while s.available().is_some() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(nap));
        nap = (nap * 2).min(50);
    }
    unsafe { _ = DisconnectNamedPipe(*s.h) };
}
