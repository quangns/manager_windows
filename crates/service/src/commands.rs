//! Lệnh nhận từ app. Người gọi có thể là bất kỳ ai đang đăng nhập, nên chỉ đụng tới tiến trình trong phiên của chính họ.
use crate::cleaner::Cleaner;
use mw_core::ipc::*;
use mw_core::priority::is_protected;
use mw_core::storage::Database;
use mw_core::tab_sleep::TabSleepRequest;
use mw_core::thermal::ThermalSnapshot;
use mw_core::util::{Cancel, now, round1};
use mw_core::{Utc, log};
use mw_win::{hardware, policies, priority, process, sensors, sys};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub type Handler = Arc<dyn Fn(Request, Option<u32>) -> Response + Send + Sync>;

pub fn handler(cleaner: Arc<Cleaner>, db: Arc<Database>) -> Handler {
    let thermal = Thermal::default();
    Arc::new(move |req, session| run(&req, session, &cleaner, &db, &thermal).unwrap_or_else(Response::fail))
}

fn run(req: &Request, session: Option<u32>, cleaner: &Cleaner, db: &Database, thermal: &Thermal) -> Result<Response, String> {
    Ok(match req.command.as_str() {
        cmd::PING => Response::success(serde_json::json!({ "version": env!("CARGO_PKG_VERSION") })),
        cmd::PREVIEW_SYSTEM_CLEANUP => Response::success(cleaner.preview()),
        cmd::RUN_SYSTEM_CLEANUP => Response::success(cleaner.run(Some(&req.payload::<RunCleanup>()?.rule_ids), "manual", &Cancel::default())?),
        cmd::SET_PRIORITY => {
            let p: SetPriority = req.payload()?;
            own_process(p.pid, session)?.ok_or("Process không tồn tại")?;
            if !priority::set(p.pid, p.level, p.eco, p.clear_eco) {
                return Err("Không đặt được ưu tiên".into());
            }
            Response::success(())
        }
        cmd::KILL_PROCESS => {
            let pid = req.payload::<Pid>()?.pid;
            if let Some(p) = own_process(pid, session)? {
                log::info("kill", format!("đóng {} ({pid}) theo yêu cầu phiên {session:?}", p.name));
                process::kill(pid).map_err(|e| e.message())?;
            }
            Response::success(())
        }
        cmd::TRIM_MEMORY => {
            let s = session.ok_or("Không xác định được phiên của bạn")?;
            let (trimmed, failed) = process::trim_all(|p| p.session == s && !is_protected(&p.name));
            let standby_purged = sys::purge_standby();
            log::info("trim", format!("phiên {s}: trim {trimmed}, lỗi {failed}, xả standby {standby_purged}"));
            Response::success(TrimResult { trimmed, failed, standby_purged })
        }
        cmd::SET_BROWSER_TAB_SLEEP => {
            let p: TabSleepRequest = req.payload()?;
            // Danh sách mục đã đặt ở v0.11.0 nằm trong service.json: gộp sang file chung một lần rồi xoá khỏi đây.
            let mut c = cleaner.load();
            let legacy = c.browser_policy_owned.take().filter(|o| !o.is_empty());
            let results = policies::apply_request(&p, legacy.as_ref()).inspect_err(|e| log::error("tab-sleep", e))?;
            if legacy.is_some() {
                cleaner.save(&c);
            }
            log::info("tab-sleep", format!("bật {}, mức {}, trình duyệt {}, {} trang ngoại lệ", p.enabled, p.savings, p.browsers.join(","), p.exceptions.len()));
            Response::success(results)
        }
        cmd::GET_TEMPERATURES => Response::success(thermal.read()),
        cmd::GET_DISK_RELIABILITY => Response::success(hardware::reliability()),
        cmd::ANALYZE_FRAGMENTATION => Response::success(hardware::fragmentation(req.payload::<DriveLetter>()?.drive)),
        cmd::GET_LAUNCH_COUNTS => {
            let p: LaunchCounts = req.payload()?;
            Response::success(db.launch_counts(p.from_utc, p.to_utc).map_err(|e| e.to_string())?)
        }
        _ => return Err("Lệnh không hỗ trợ".into()),
    })
}

/// Tiến trình này nếu thuộc phiên của người gọi và không được bảo vệ; None nếu đã thoát.
fn own_process(pid: u32, session: Option<u32>) -> Result<Option<process::Raw>, String> {
    let Some(p) = process::find(pid) else { return Ok(None) };
    if is_protected(&p.name) {
        return Err("Process được bảo vệ".into());
    }
    if session != Some(p.session) {
        return Err("Process không thuộc phiên của bạn".into());
    }
    Ok(Some(p))
}

/// Một bộ đọc cảm biến dùng chung cho mọi kết nối; app hỏi mỗi vài giây nên giữ kết quả 1,5 giây.
#[derive(Default)]
struct Thermal(Mutex<ThermalState>);

#[derive(Default)]
struct ThermalState {
    sensor: Option<sensors::CpuSensor>,
    tried: Option<Instant>,
    last: ThermalSnapshot,
}

impl Thermal {
    fn read(&self) -> ThermalSnapshot {
        let mut s = self.0.lock().unwrap();
        let fresh = |at: Utc| (now() - at).num_milliseconds() < 1500;
        if fresh(s.last.at_utc) {
            return s.last.clone();
        }
        // Người dùng có thể cài PawnIO sau khi dịch vụ đã chạy: thử mở lại mỗi phút.
        if s.sensor.is_none() && s.tried.is_none_or(|t| t.elapsed().as_secs() >= 60) {
            s.tried = Some(Instant::now());
            s.sensor = sensors::CpuSensor::open();
        }
        let read = s.sensor.as_ref().and_then(|c| c.read());
        s.last = ThermalSnapshot {
            cpu_c: read.map(|r| round1(r.0)),
            cpu_max_core_c: read.and_then(|r| r.1).map(round1),
            cpu_source: read.map(|_| "sensor".into()),
            gpus: vec![],
            at_utc: now(),
        };
        s.last.clone()
    }
}
