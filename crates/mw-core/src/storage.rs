//! SQLite cục bộ. App dùng %LOCALAPPDATA%\ManagerWindows\data.db (riêng từng user),
//! dịch vụ dùng %ProgramData%\ManagerWindows\service.db. Thời gian lưu dạng Unix giây (UTC).
//! Cấu trúc bảng giữ nguyên từ bản .NET nên đọc được dữ liệu cũ.
use crate::Utc;
use crate::load_history::*;
use crate::relocation::{RelocationRecord, RelocationState};
use crate::usage::{AppUsage, UsageSession, exe_name};
use crate::util::from_unix;
use chrono::{Local, Timelike};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

pub type Res<T> = rusqlite::Result<T>;

pub struct Database(Mutex<Connection>);

const MIGRATIONS: [&str; 2] = [
    "CREATE TABLE cleanup_runs (id INTEGER PRIMARY KEY AUTOINCREMENT, started_utc INTEGER NOT NULL, finished_utc INTEGER NOT NULL,
        trigger TEXT NOT NULL, freed_bytes INTEGER NOT NULL, deleted INTEGER NOT NULL, failed INTEGER NOT NULL);
     CREATE TABLE relocations (id TEXT PRIMARY KEY, app_id TEXT, source TEXT NOT NULL, target TEXT NOT NULL, backup TEXT NOT NULL,
        state TEXT NOT NULL, failed_at TEXT, bytes INTEGER NOT NULL, created_utc INTEGER NOT NULL, updated_utc INTEGER NOT NULL, error TEXT);
     CREATE TABLE usage_sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, exe TEXT NOT NULL, start_utc INTEGER NOT NULL, end_utc INTEGER NOT NULL);
     CREATE INDEX ix_usage_start ON usage_sessions(start_utc);
     CREATE TABLE process_starts (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, start_utc INTEGER NOT NULL);
     CREATE INDEX ix_starts_start ON process_starts(start_utc);",
    // v0.14.0: lịch sử tải máy. keep = 1: giữ tới hết hạn lưu; 0: chỉ giữ 1 giờ gần nhất.
    // load_runs: phiên app chưa có stopped_utc = app không thoát bình thường (treo máy, mất điện…).
    "CREATE TABLE load_samples (id INTEGER PRIMARY KEY AUTOINCREMENT, at_utc INTEGER NOT NULL, keep INTEGER NOT NULL, cpu REAL NOT NULL,
        gpu REAL, ram REAL NOT NULL, disk REAL NOT NULL, cpu_temp REAL, gpu_temp REAL, processes INTEGER NOT NULL, threads INTEGER NOT NULL,
        apps BLOB NOT NULL);
     CREATE INDEX ix_load_samples_at ON load_samples(at_utc);
     CREATE TABLE load_incidents (id INTEGER PRIMARY KEY AUTOINCREMENT, problem TEXT NOT NULL, start_utc INTEGER NOT NULL, end_utc INTEGER,
        peak REAL NOT NULL, culprits TEXT NOT NULL, throttled TEXT NOT NULL);
     CREATE INDEX ix_load_incidents_start ON load_incidents(start_utc);
     CREATE TABLE load_runs (id INTEGER PRIMARY KEY AUTOINCREMENT, started_utc INTEGER NOT NULL, stopped_utc INTEGER);",
];

#[derive(Clone, Debug, PartialEq)]
pub struct CleanupRun {
    pub started: Utc,
    pub finished: Utc,
    pub trigger: String,
    pub freed: i64,
    pub deleted: i32,
    pub failed: i32,
}

impl Database {
    pub fn open(path: &str) -> Res<Self> {
        if let Some(dir) = Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut c = Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        // Bộ nhớ đệm nhỏ: dữ liệu ít, không cần giữ 2 MB mặc định trong RAM.
        c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -512;")?;
        let version: usize = c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // Cửa sổ và phần chạy ngầm có thể mở cùng lúc: kiểm tra lại sau khi giữ khoá.
            if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize == i {
                tx.execute_batch(sql)?;
                tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            }
            tx.commit()?;
        }
        Ok(Database(Mutex::new(c)))
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Chép toàn bộ sang file khác bằng SQLite online backup: nhất quán kể cả khi app đang ghi. File đích bị ghi đè.
    pub fn backup_to(&self, path: &str) -> Res<()> {
        if let Some(dir) = Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path}{ext}"));
        }
        self.db().backup("main", path, None)
    }

    // ---------- Dọn rác ----------

    pub fn add_cleanup_run(&self, r: &CleanupRun) -> Res<()> {
        self.db().execute(
            "INSERT INTO cleanup_runs(started_utc, finished_utc, trigger, freed_bytes, deleted, failed) VALUES (?, ?, ?, ?, ?, ?)",
            params![r.started.timestamp(), r.finished.timestamp(), r.trigger, r.freed, r.deleted, r.failed],
        )?;
        Ok(())
    }

    pub fn recent_cleanups(&self, limit: i64) -> Res<Vec<CleanupRun>> {
        let c = self.db();
        let mut q = c.prepare("SELECT started_utc, finished_utc, trigger, freed_bytes, deleted, failed FROM cleanup_runs ORDER BY id DESC LIMIT ?")?;
        q.query_map([limit], |r| {
            Ok(CleanupRun {
                started: from_unix(r.get(0)?),
                finished: from_unix(r.get(1)?),
                trigger: r.get(2)?,
                freed: r.get(3)?,
                deleted: r.get(4)?,
                failed: r.get(5)?,
            })
        })?
        .collect()
    }

    pub fn total_freed(&self) -> Res<i64> {
        self.db().query_row("SELECT COALESCE(SUM(freed_bytes), 0) FROM cleanup_runs", [], |r| r.get(0))
    }

    // ---------- Chuyển data ----------

    pub fn save_relocation(&self, r: &RelocationRecord) -> Res<()> {
        self.db().execute(
            "INSERT INTO relocations(id, app_id, source, target, backup, state, failed_at, bytes, created_utc, updated_utc, error)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET state = excluded.state, failed_at = excluded.failed_at, bytes = excluded.bytes,
                 updated_utc = excluded.updated_utc, error = excluded.error",
            params![
                r.id, r.app_id, r.source, r.target, r.backup, r.state.name(), r.failed_at.map(RelocationState::name), r.bytes,
                r.created.timestamp(), r.updated.timestamp(), r.error
            ],
        )?;
        Ok(())
    }

    /// Các lần chuyển còn hiệu lực (junction đang dùng hoặc đang dở dang), mới nhất trước.
    pub fn active_relocations(&self) -> Res<Vec<RelocationRecord>> {
        self.relocations("WHERE state <> 'RolledBack' ORDER BY created_utc DESC")
    }

    /// 50 lần chuyển gần nhất, kể cả đã hoàn tác.
    pub fn recent_relocations(&self) -> Res<Vec<RelocationRecord>> {
        self.relocations("ORDER BY created_utc DESC LIMIT 50")
    }

    fn relocations(&self, tail: &str) -> Res<Vec<RelocationRecord>> {
        let c = self.db();
        let mut q = c.prepare(&format!("SELECT id, app_id, source, target, backup, state, failed_at, bytes, created_utc, updated_utc, error FROM relocations {tail}"))?;
        q.query_map([], |r| {
            Ok(RelocationRecord {
                id: r.get(0)?,
                app_id: r.get(1)?,
                source: r.get(2)?,
                target: r.get(3)?,
                backup: r.get(4)?,
                state: RelocationState::parse(&r.get::<_, String>(5)?).unwrap_or(RelocationState::Failed),
                failed_at: r.get::<_, Option<String>>(6)?.as_deref().and_then(RelocationState::parse),
                bytes: r.get(7)?,
                created: from_unix(r.get(8)?),
                updated: from_unix(r.get(9)?),
                error: r.get(10)?,
            })
        })?
        .collect()
    }

    // ---------- Thời gian dùng app ----------

    pub fn add_sessions(&self, sessions: &[UsageSession]) -> Res<()> {
        let mut c = self.db();
        let tx = c.transaction()?;
        for s in sessions {
            tx.execute("INSERT INTO usage_sessions(exe, start_utc, end_utc) VALUES (?, ?, ?)", params![s.exe, s.start.timestamp(), s.end.timestamp()])?;
        }
        tx.commit()
    }

    pub fn add_process_starts(&self, starts: &[(String, Utc)]) -> Res<()> {
        let mut c = self.db();
        let tx = c.transaction()?;
        for (name, at) in starts {
            tx.execute("INSERT INTO process_starts(name, start_utc) VALUES (?, ?)", params![name, at.timestamp()])?;
        }
        tx.commit()
    }

    /// Số lần mở theo tên tiến trình (không có .exe).
    pub fn launch_counts(&self, from: Utc, to: Utc) -> Res<HashMap<String, i64>> {
        let c = self.db();
        let mut q = c.prepare("SELECT name, COUNT(*) FROM process_starts WHERE start_utc >= ? AND start_utc < ? GROUP BY name")?;
        q.query_map([from.timestamp(), to.timestamp()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    /// Top app theo thời gian dùng thực tế, kèm số lần mở.
    pub fn top_apps(&self, from: Utc, to: Utc, limit: i64, launches: &HashMap<String, i64>) -> Res<Vec<AppUsage>> {
        let c = self.db();
        let mut q = c.prepare(
            "SELECT exe, SUM(MIN(end_utc, ?2) - MAX(start_utc, ?1)), COUNT(*) FROM usage_sessions
             WHERE end_utc > ?1 AND start_utc < ?2 GROUP BY exe ORDER BY 2 DESC LIMIT ?3",
        )?;
        let by_name: HashMap<String, i64> = launches.iter().map(|(k, v)| (k.to_lowercase(), *v)).collect();
        q.query_map(params![from.timestamp(), to.timestamp(), limit], |r| {
            let exe: String = r.get(0)?;
            let launches = by_name.get(&exe_name(&exe).to_lowercase()).copied().unwrap_or(0);
            Ok(AppUsage { exe, seconds: r.get::<_, i64>(1)? as f64, launches, sessions: r.get(2)? })
        })?
        .collect()
    }

    /// Số giây dùng theo từng giờ trong ngày (0–23, giờ máy) để vẽ biểu đồ.
    pub fn hourly_seconds(&self, from: Utc, to: Utc) -> Res<[f64; 24]> {
        let c = self.db();
        let mut q = c.prepare("SELECT MAX(start_utc, ?1), MIN(end_utc, ?2) FROM usage_sessions WHERE end_utc > ?1 AND start_utc < ?2")?;
        let mut hours = [0.0; 24];
        let mut rows = q.query([from.timestamp(), to.timestamp()])?;
        while let Some(r) = rows.next()? {
            let (mut s, e): (i64, i64) = (r.get(0)?, r.get(1)?);
            while s < e {
                let l = from_unix(s).with_timezone(&Local);
                let next = (s + 3600 - (l.minute() * 60 + l.second()) as i64).min(e);
                hours[l.hour() as usize] += (next - s) as f64;
                s = next;
            }
        }
        Ok(hours)
    }

    pub fn purge_usage(&self, older_than: Utc) -> Res<()> {
        let c = self.db();
        c.execute("DELETE FROM usage_sessions WHERE end_utc < ?", [older_than.timestamp()])?;
        c.execute("DELETE FROM process_starts WHERE start_utc < ?", [older_than.timestamp()])?;
        Ok(())
    }

    // ---------- Lịch sử tải ----------

    /// `keep` = false: chỉ cần trong 1 giờ gần nhất (xem `purge_load`).
    pub fn add_sample(&self, s: &LoadSample, keep: bool) -> Res<()> {
        self.db().execute(
            &format!("INSERT INTO load_samples(keep, {SAMPLE_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![keep, s.at.timestamp(), s.cpu, s.gpu, s.ram, s.disk, s.cpu_temp, s.gpu_temp, s.processes, s.threads, pack(&s.apps)],
        )?;
        Ok(())
    }

    /// Các lần ghi trong khoảng [from, to], cũ nhất trước.
    pub fn samples(&self, from: Utc, to: Utc) -> Res<Vec<LoadSample>> {
        let c = self.db();
        let mut q = c.prepare(&format!("SELECT {SAMPLE_COLUMNS} FROM load_samples WHERE at_utc >= ? AND at_utc <= ? ORDER BY at_utc, id"))?;
        q.query_map([from.timestamp(), to.timestamp()], read_sample)?.collect()
    }

    /// Lúc ghi lần cũ nhất còn giữ.
    pub fn first_sample_at(&self) -> Res<Option<Utc>> {
        self.db().query_row("SELECT MIN(at_utc) FROM load_samples", [], |r| Ok(r.get::<_, Option<i64>>(0)?.map(from_unix)))
    }

    pub fn last_sample(&self) -> Res<Option<LoadSample>> {
        self.db().query_row(&format!("SELECT {SAMPLE_COLUMNS} FROM load_samples ORDER BY id DESC LIMIT 1"), [], read_sample).optional()
    }

    /// Thêm mới (id = 0) hoặc cập nhật; trả id.
    pub fn save_incident(&self, i: &LoadIncident) -> Res<i64> {
        let (culprits, throttled) = (json(&i.culprits), json(&i.throttled));
        let end = i.end.map(|e| e.timestamp());
        let c = self.db();
        if i.id == 0 {
            c.execute(
                "INSERT INTO load_incidents(problem, start_utc, end_utc, peak, culprits, throttled) VALUES (?, ?, ?, ?, ?, ?)",
                params![i.problem.name(), i.start.timestamp(), end, i.peak, culprits, throttled],
            )?;
            return Ok(c.last_insert_rowid());
        }
        c.execute(
            "UPDATE load_incidents SET end_utc = ?, peak = ?, culprits = ?, throttled = ? WHERE id = ?",
            params![end, i.peak, culprits, throttled, i.id],
        )?;
        Ok(i.id)
    }

    /// Các sự cố từ thời điểm này, mới nhất trước.
    pub fn incidents(&self, from: Utc) -> Res<Vec<LoadIncident>> {
        let c = self.db();
        let mut q = c.prepare(
            "SELECT id, problem, start_utc, end_utc, peak, culprits, throttled FROM load_incidents
             WHERE COALESCE(end_utc, start_utc) >= ? ORDER BY start_utc DESC, id DESC",
        )?;
        q.query_map([from.timestamp()], |r| {
            Ok(LoadIncident {
                id: r.get(0)?,
                problem: LoadProblem::parse(&r.get::<_, String>(1)?).unwrap_or(LoadProblem::Cpu),
                start: from_unix(r.get(2)?),
                end: r.get::<_, Option<i64>>(3)?.map(from_unix),
                peak: r.get(4)?,
                culprits: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                throttled: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
            })
        })?
        .collect()
    }

    /// Sự cố còn mở từ phiên trước (app bị tắt giữa chừng): đóng tại lần ghi cuối.
    pub fn close_open_incidents(&self, at: Utc) -> Res<()> {
        self.db().execute("UPDATE load_incidents SET end_utc = MAX(start_utc, ?) WHERE end_utc IS NULL", [at.timestamp()])?;
        Ok(())
    }

    /// Mở phiên ghi mới. Trả (id, phiên trước có được đóng không); không đóng = app/máy bị tắt đột ngột.
    pub fn start_run(&self, at: Utc) -> Res<(i64, bool)> {
        let c = self.db();
        let unclosed: i64 = c.query_row("SELECT COUNT(*) FROM load_runs WHERE stopped_utc IS NULL", [], |r| r.get(0))?;
        c.execute("DELETE FROM load_runs", [])?; // chỉ cần nhớ phiên gần nhất
        c.execute("INSERT INTO load_runs(started_utc) VALUES (?)", [at.timestamp()])?;
        Ok((c.last_insert_rowid(), unclosed == 0))
    }

    pub fn stop_run(&self, id: i64, at: Utc) -> Res<()> {
        self.db().execute("UPDATE load_runs SET stopped_utc = ? WHERE id = ?", [at.timestamp(), id])?;
        Ok(())
    }

    /// Xoá số liệu quá hạn; số liệu ghi dày lúc máy bình thường chỉ giữ tới `detail`.
    pub fn purge_load(&self, older_than: Utc, detail: Utc) -> Res<()> {
        let c = self.db();
        c.execute("DELETE FROM load_samples WHERE at_utc < ? OR (keep = 0 AND at_utc < ?)", [older_than.timestamp(), detail.timestamp()])?;
        c.execute("DELETE FROM load_incidents WHERE end_utc < ?", [older_than.timestamp()])?;
        Ok(())
    }
}

const SAMPLE_COLUMNS: &str = "at_utc, cpu, gpu, ram, disk, cpu_temp, gpu_temp, processes, threads, apps";

fn read_sample(r: &Row) -> Res<LoadSample> {
    Ok(LoadSample {
        at: from_unix(r.get(0)?),
        cpu: r.get(1)?,
        gpu: r.get(2)?,
        ram: r.get(3)?,
        disk: r.get(4)?,
        cpu_temp: r.get(5)?,
        gpu_temp: r.get(6)?,
        processes: r.get(7)?,
        threads: r.get(8)?,
        apps: unpack(r.get_ref(9)?.as_bytes().unwrap_or_default()),
    })
}

fn json(v: &impl serde::Serialize) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

/// Danh sách app chiếm gần hết dung lượng lịch sử và lặp lại nhiều nên nén trước khi ghi.
fn pack(apps: &[LoadApp]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
    let _ = z.write_all(json(&apps).as_bytes());
    z.finish().unwrap_or_default()
}

/// Bản .NET 0.14 nén bằng Brotli, bản Rust nén bằng zlib: thử zlib trước.
fn unpack(data: &[u8]) -> Vec<LoadApp> {
    let mut s = vec![];
    if flate2::read::ZlibDecoder::new(data).read_to_end(&mut s).is_err() {
        s.clear();
        let _ = brotli_decompressor::Decompressor::new(data, 4096).read_to_end(&mut s);
    }
    serde_json::from_slice(&s).unwrap_or_default()
}
