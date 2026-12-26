//! Mở lại app bằng quyền Administrator (Windows hỏi UAC) để làm một việc rồi thoát, dùng khi không có dịch vụ nền.
//! Hai bên trao đổi qua hai file JSON tạm của người dùng: `<tham số> <file yêu cầu> <file kết quả>`.
use crate::host;
use mw_win::files;
use mw_win::windows::Win32::Foundation::ERROR_CANCELLED;
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub enum Failure {
    /// Bấm "Không" ở hộp thoại UAC.
    Cancelled,
    Error(String),
}

/// Gọi `arg` ở tiến trình quyền Administrator và đợi kết quả.
pub fn call<T: DeserializeOwned>(arg: &str, request: &impl Serialize) -> Result<T, Failure> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let dir = std::env::temp_dir().join("ManagerWindows");
    let name = arg.trim_start_matches('-');
    let ask = dir.join(format!("{name}-{stamp}.json"));
    let answer = dir.join(format!("{name}-{stamp}.result.json"));
    let result = exchange(arg, request, &dir, &ask, &answer);
    let _ = std::fs::remove_file(ask);
    let _ = std::fs::remove_file(answer);
    result
}

fn exchange<T: DeserializeOwned>(arg: &str, request: &impl Serialize, dir: &Path, ask: &Path, answer: &Path) -> Result<T, Failure> {
    let error = |e: &dyn std::fmt::Display| Failure::Error(e.to_string());
    std::fs::create_dir_all(dir).map_err(|e| error(&e))?;
    std::fs::write(ask, serde_json::to_vec(request).unwrap_or_default()).map_err(|e| error(&e))?;
    let code = files::run_elevated(&host::exe(), &format!("{arg} \"{}\" \"{}\"", ask.display(), answer.display()))
        .map_err(|e| if e.code() == ERROR_CANCELLED.to_hresult() { Failure::Cancelled } else { error(&e.message()) })?;
    let text = std::fs::read(answer).map_err(|_| error(&format!("Tiến trình quyền Administrator thoát với mã {code}")))?;
    serde_json::from_slice::<Result<T, String>>(&text).map_err(|e| error(&e))?.map_err(Failure::Error)
}

/// Phía quyền Administrator: đọc yêu cầu, làm, ghi kết quả. Trả mã thoát.
pub fn serve<R: DeserializeOwned, T: Serialize>(files: &[String], job: impl FnOnce(R) -> Result<T, String>) -> i32 {
    let [ask, answer, ..] = files else { return 2 };
    let read = || -> Result<R, String> { serde_json::from_slice(&std::fs::read(ask).map_err(|e| e.to_string())?).map_err(|e| e.to_string()) };
    let r = read().and_then(job);
    let saved = std::fs::write(answer, serde_json::to_vec(&r).unwrap_or_default()).is_ok();
    !(r.is_ok() && saved) as i32
}
