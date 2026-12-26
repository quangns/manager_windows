//! Đo tốc độ đọc/ghi tuần tự của một ổ: ghi một file tạm rồi đọc lại, bỏ qua bộ nhớ đệm của Windows để ra tốc độ thật.
//! File tự xoá khi đóng.
use crate::{Result, Wide, own, sys};
use mw_core::util::Cancel;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;

const BLOCK: usize = 4 << 20;

/// Bộ đệm căn theo sector (NO_BUFFERING đòi hỏi).
#[repr(C, align(4096))]
struct Block([u8; BLOCK]);

/// Ổ hệ thống dùng thư mục Temp của người dùng (gốc C:\ cần quyền admin), ổ khác dùng gốc ổ.
pub fn test_folder(root: &str) -> String {
    if mw_core::util::eq_ci(root, sys::system_drive()) { std::env::temp_dir().to_string_lossy().into_owned() } else { root.to_string() }
}

/// Trả về (MB/s ghi, MB/s đọc). `progress` nhận 0..1.
pub fn run(root: &str, size_mb: usize, progress: impl Fn(f32), ct: &Cancel) -> Result<(f64, f64)> {
    let path = mw_core::util::join(&test_folder(root), &format!("ManagerWindows-speedtest-{}.tmp", std::process::id()));
    let blocks = (size_mb << 20) / BLOCK;
    let mut buf: Box<Block> = unsafe { Box::new_zeroed().assume_init() };
    // Dữ liệu ngẫu nhiên để bộ điều khiển SSD không nén được, ra số lạc quan giả.
    let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ std::process::id() as u64;
    for c in buf.0.as_chunks_mut::<8>().0 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        c.copy_from_slice(&x.to_le_bytes());
    }
    let flags = FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_DELETE_ON_CLOSE;
    let access = GENERIC_READ.0 | GENERIC_WRITE.0;
    unsafe {
        let h = own(CreateFileW(Wide::new(path).p(), access, FILE_SHARE_NONE, None, CREATE_ALWAYS, flags, None)?);
        let pass = |write: bool, buf: &mut Block| -> Result<f64> {
            SetFilePointerEx(*h, 0, None, FILE_BEGIN)?;
            let t = Instant::now();
            for i in 0..blocks {
                if ct.is_set() {
                    return Err(ERROR_CANCELLED.into());
                }
                if write { WriteFile(*h, Some(&buf.0), None, None)? } else { ReadFile(*h, Some(&mut buf.0), None, None)? }
                progress(((i + 1) as f32 / blocks as f32 + if write { 0.0 } else { 1.0 }) / 2.0);
            }
            Ok(((blocks * BLOCK) >> 20) as f64 / t.elapsed().as_secs_f64().max(1e-6))
        };
        Ok((pass(true, &mut buf)?, pass(false, &mut buf)?))
    }
}
