//! Tiến trình: chụp cả bảng một lượt như Task Manager, đo %CPU/IO, đóng, tạm dừng, giải phóng RAM.
use crate::{Handle, Result, desktop, from_filetime, own, sys, text};
use mw_core::leftovers::ProcInfo;
use mw_core::processes::ProcessSample;
use mw_core::util::strip_exe;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::*;
use windows::core::PWSTR;

windows::core::link!("ntdll.dll" "system" fn NtQuerySystemInformation(class: i32, buf: *mut c_void, len: u32, needed: *mut u32) -> i32);
windows::core::link!("ntdll.dll" "system" fn NtQueryInformationProcess(h: HANDLE, class: i32, buf: *mut c_void, len: u32, needed: *mut u32) -> i32);
windows::core::link!("ntdll.dll" "system" fn NtSuspendProcess(h: HANDLE) -> i32);
windows::core::link!("ntdll.dll" "system" fn NtResumeProcess(h: HANDLE) -> i32);

/// Phần đầu SYSTEM_PROCESS_INFORMATION (winternl.h) tới bộ đếm I/O; danh sách luồng theo sau không dùng.
#[repr(C)]
struct SystemProcess {
    next: u32,
    threads: u32,
    private_ws: i64,
    faults: u32,
    threads_peak: u32,
    cycles: u64,
    create: i64,
    user: i64,
    kernel: i64,
    image: UNICODE_STRING,
    base_priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    key: usize,
    peak_virtual: usize,
    virtual_size: usize,
    page_faults: u32,
    peak_ws: usize,
    ws: usize,
    quotas: [usize; 4],
    pagefile: usize,
    peak_pagefile: usize,
    private_pages: usize,
    ops: [i64; 3],
    read: i64,
    write: i64,
    other: i64,
}

/// Một dòng trong bảng tiến trình của Windows. Có cả tiến trình quyền admin/SYSTEM mà app không mở được.
#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub pid: u32,
    pub parent: u32,
    /// Tên không có ".exe".
    pub name: String,
    pub session: u32,
    /// FILETIME lúc khởi động: cùng pid mà khác số này là tiến trình khác.
    pub start: i64,
    /// Tổng thời gian CPU, đơn vị 100 ns.
    pub cpu: i64,
    pub ram: i64,
    pub io: i64,
    pub threads: u32,
}

pub fn snapshot() -> Vec<Raw> {
    let mut buf: Vec<u64> = vec![0; 32 << 10];
    for _ in 0..6 {
        let mut needed = 0u32;
        let status = unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut needed) };
        if status == 0 {
            return unsafe { parse(buf.as_ptr().cast()) };
        }
        if status != STATUS_INFO_LENGTH_MISMATCH.0 {
            break;
        }
        // Dư chỗ cho tiến trình mới sinh giữa hai lần gọi.
        buf = vec![0; (needed as usize).max(buf.len() * 8) / 8 + (16 << 10)];
    }
    vec![]
}

unsafe fn parse(mut p: *const u8) -> Vec<Raw> {
    let mut out = vec![];
    loop {
        let i = unsafe { &*p.cast::<SystemProcess>() };
        // 0: Idle, là thời gian rảnh của CPU chứ không phải tiến trình.
        if i.pid != 0 {
            let name = if i.image.Buffer.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(i.image.Buffer.0, i.image.Length as usize / 2) })
            };
            out.push(Raw {
                pid: i.pid as u32,
                parent: i.parent as u32,
                name: strip_exe(&name).to_string(),
                session: i.session,
                start: i.create,
                cpu: i.user + i.kernel,
                ram: i.ws as i64,
                io: i.read + i.write,
                threads: i.threads,
            });
        }
        if i.next == 0 {
            return out;
        }
        p = unsafe { p.add(i.next as usize) };
    }
}

pub fn find(pid: u32) -> Option<Raw> {
    snapshot().into_iter().find(|p| p.pid == pid)
}

pub fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Result<Handle> {
    unsafe { OpenProcess(access, false, pid) }.map(own)
}

pub fn path(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(*h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n) }.ok()?;
    Some(text(&buf))
}

/// Dòng lệnh đã mở tiến trình (cần cho mở lại app).
pub fn command_line(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut needed = 0u32;
    unsafe { NtQueryInformationProcess(*h, 60, std::ptr::null_mut(), 0, &mut needed) };
    let mut buf: Vec<u64> = vec![0; needed as usize / 8 + 2];
    let ok = unsafe { NtQueryInformationProcess(*h, 60, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut needed) } == 0;
    let s = unsafe { &*buf.as_ptr().cast::<UNICODE_STRING>() };
    if !ok || s.Buffer.is_null() {
        return None;
    }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2) }))
}

pub fn is_alive(pid: u32) -> bool {
    open(pid, PROCESS_SYNCHRONIZE).is_ok_and(|h| unsafe { WaitForSingleObject(*h, 0) } == WAIT_TIMEOUT)
}

/// Đợi tiến trình thoát, tối đa `ms`. Không mở được coi như đã thoát.
pub fn wait_exit(pid: u32, ms: u32) -> bool {
    open(pid, PROCESS_SYNCHRONIZE).map_or(true, |h| unsafe { WaitForSingleObject(*h, ms) } == WAIT_OBJECT_0)
}

/// Đóng ngay tiến trình. Đã tự thoát thì coi là xong.
pub fn kill(pid: u32) -> Result<()> {
    match open(pid, PROCESS_TERMINATE) {
        Ok(h) => unsafe { TerminateProcess(*h, 1) },
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Tạm dừng hoặc chạy tiếp mọi luồng (giống cách Windows tạm dừng app Store).
pub fn suspend(pid: u32, on: bool) -> bool {
    open(pid, PROCESS_SUSPEND_RESUME).is_ok_and(|h| unsafe { if on { NtSuspendProcess(*h) } else { NtResumeProcess(*h) } } == 0)
}

/// Đẩy trang bộ nhớ của tiến trình ra khỏi RAM; app tự nạp lại phần cần khi dùng tiếp.
pub fn trim(pid: u32) -> bool {
    open(pid, PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION).is_ok_and(|h| unsafe { EmptyWorkingSet(*h) }.is_ok())
}

/// Trim mọi tiến trình thoả điều kiện; trả về số thành công/thất bại.
pub fn trim_all(include: impl Fn(&Raw) -> bool) -> (i32, i32) {
    let (mut ok, mut failed) = (0, 0);
    for p in snapshot().iter().filter(|p| p.pid != 4 && include(p)) {
        if trim(p.pid) { ok += 1 } else { failed += 1 }
    }
    (ok, failed)
}

pub fn parents(all: &[Raw]) -> HashMap<u32, u32> {
    all.iter().map(|p| (p.pid, p.parent)).collect()
}

/// Tên các app đang có cửa sổ hiển thị (chữ thường).
pub fn windowed_names() -> HashSet<String> {
    let pids = desktop::pids_with_windows();
    snapshot().into_iter().filter(|p| pids.contains(&p.pid)).map(|p| p.name.to_lowercase()).collect()
}

/// Chụp mọi tiến trình kèm cửa sổ, cửa sổ treo: dùng để tìm tiến trình sót.
pub fn proc_infos() -> Vec<ProcInfo> {
    let (windows, hung) = (desktop::pids_with_windows(), desktop::hung_pids());
    let session = sys::session();
    snapshot()
        .into_iter()
        .map(|p| ProcInfo {
            pid: p.pid,
            parent: p.parent,
            path: if p.session == session { path(p.pid) } else { None },
            session: p.session,
            start: from_filetime(p.start),
            has_window: windows.contains(&p.pid),
            hung: hung.contains(&p.pid),
            cpu_seconds: p.cpu as f64 / 1e7,
            ram: p.ram,
            name: p.name,
        })
        .collect()
}

struct Last {
    start: i64,
    cpu: i64,
    io: i64,
    path: Option<String>,
}

/// Lấy mẫu mọi tiến trình: %CPU (so với toàn máy), RAM, I/O, phiên, có cửa sổ hay không.
#[derive(Default)]
pub struct Sampler {
    last: HashMap<u32, Last>,
    at: Option<Instant>,
}

impl Sampler {
    pub fn sample(&mut self) -> Vec<ProcessSample> {
        let windows = desktop::pids_with_windows();
        let all = snapshot();
        let now = Instant::now();
        let seconds = self.at.replace(now).map_or(0.0, |t| (now - t).as_secs_f64());
        let wall = seconds * 1e7 * sys::cpu_count() as f64;
        let mut next = HashMap::with_capacity(all.len());
        let out = all
            .into_iter()
            .map(|p| {
                let (mut cpu, mut io) = (0.0, 0.0);
                let path = match self.last.remove(&p.pid).filter(|l| l.start == p.start) {
                    Some(l) => {
                        if wall > 0.0 {
                            cpu = ((p.cpu - l.cpu) as f64 * 100.0 / wall).clamp(0.0, 100.0);
                            io = (p.io - l.io).max(0) as f64 / seconds;
                        }
                        l.path
                    }
                    None if p.pid == 4 => None,
                    None => path(p.pid),
                };
                next.insert(p.pid, Last { start: p.start, cpu: p.cpu, io: p.io, path: path.clone() });
                ProcessSample { pid: p.pid, name: p.name, path, session: p.session, has_window: windows.contains(&p.pid), cpu, ram: p.ram, io, threads: p.threads }
            })
            .collect();
        self.last = next;
        out
    }
}
