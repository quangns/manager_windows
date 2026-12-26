//! Chuyển thư mục data sang ổ khác và để lại junction ở chỗ cũ. Mỗi bước được lưu trạng thái để có thể
//! làm tiếp hoặc hoàn tác nếu bị ngắt giữa chừng (mất điện, app bị kill…).
//! Trình tự: copy → kiểm tra → đổi tên nguồn thành *.mwbak → tạo junction → xác minh.
use crate::Utc;
use crate::cleanup::{expand_path, localized, strip_json_comments};
use crate::util::*;
use crate::walker;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Default)]
pub enum RelocationMethod {
    /// Chuyển data rồi để junction ở chỗ cũ.
    #[default]
    Junction,
    /// Không nên dùng junction (Outlook, WSL, OneDrive…): chỉ hiển thị hướng dẫn.
    Manual,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppProfile {
    pub id: String,
    pub name: String,
    /// Tên process (không có .exe) cần đóng trước khi chuyển.
    pub process_names: Vec<String>,
    /// Thư mục data ứng viên, có biến môi trường; chỉ những thư mục tồn tại mới được hiển thị.
    pub folders: Vec<String>,
    pub method: RelocationMethod,
    pub notes: BTreeMap<String, String>,
}

impl AppProfile {
    pub fn note(&self, lang: &str) -> &str {
        localized(&self.notes, lang).unwrap_or("")
    }
}

pub fn parse_profiles(json: &str) -> Result<Vec<AppProfile>, String> {
    serde_json::from_str(&strip_json_comments(json)).map_err(|e| e.to_string())
}

/// Tạo/gỡ liên kết thư mục. Windows dùng junction, test trên Linux dùng symlink.
pub trait Links {
    fn create(&self, link: &str, target: &str) -> io::Result<()>;
    /// Đích của liên kết, None nếu không phải liên kết.
    fn target(&self, path: &str) -> Option<String>;
    fn remove(&self, link: &str) -> io::Result<()> {
        walker::remove_link(Path::new(link))
    }
}

#[derive(Clone, Debug)]
pub struct VolumeInfo {
    pub ntfs: bool,
    pub fixed: bool,
    pub free: i64,
    pub root: String,
}

pub trait Volumes {
    fn get(&self, path: &str) -> Option<VolumeInfo>;
}

pub trait Copier {
    fn copy(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()>;
    /// Làm `to` giống hệt `from`: chép file mới và file đã sửa, xoá file thừa. Lỗi giữa chừng thì `from` vẫn nguyên.
    fn mirror(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()>;
}

#[derive(Clone, Debug)]
pub struct DetectedFolder {
    pub profile: Option<AppProfile>,
    pub path: String,
    pub bytes: i64,
    pub link_target: Option<String>,
}

/// Dò thư mục data của app trên máy: theo hồ sơ có sẵn và các thư mục lớn bất thường trong AppData.
pub fn detect(links: &dyn Links, profiles: &[AppProfile], unknown_min: i64, ct: &Cancel) -> Vec<DetectedFolder> {
    let mut out = vec![];
    let mut known: Vec<String> = vec![];
    for p in profiles {
        for folder in p.folders.iter().flat_map(|f| expand_path(f)) {
            let target = links.target(&folder);
            let bytes = walker::measure(target.as_ref().unwrap_or(&folder), ct).0;
            known.push(folder.clone());
            out.push(DetectedFolder { profile: Some(p.clone()), path: folder, bytes, link_target: target });
        }
    }
    // Thư mục lớn trong AppData chưa có hồ sơ: vẫn gợi ý để người dùng tự quyết.
    for root in [env("APPDATA"), env("LOCALAPPDATA")].iter().filter(|r| !r.is_empty()) {
        for dir in walker::directories(root) {
            if ct.is_set() {
                return out;
            }
            if known.iter().any(|k| is_under(k, &dir) || is_under(&dir, k)) {
                continue;
            }
            let bytes = walker::measure(&dir, ct).0;
            if bytes >= unknown_min {
                out.push(DetectedFolder { profile: None, path: dir, bytes, link_target: None });
            }
        }
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.bytes));
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RelocationState {
    Planned,
    Copying,
    Copied,
    SourceRenamed,
    Linked,
    /// Đã xong, còn giữ bản backup *.mwbak ở chỗ cũ.
    Completed,
    /// Đã xong và đã xoá backup.
    BackupDeleted,
    RolledBack,
    Failed,
}

impl RelocationState {
    const ALL: [Self; 9] = [
        Self::Planned, Self::Copying, Self::Copied, Self::SourceRenamed, Self::Linked, Self::Completed, Self::BackupDeleted, Self::RolledBack,
        Self::Failed,
    ];
    /// Tên lưu trong DB: không đổi.
    pub fn name(self) -> String {
        format!("{self:?}")
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.name() == s)
    }
}

#[derive(Clone, Debug)]
pub struct RelocationRecord {
    pub id: String,
    pub app_id: Option<String>,
    pub source: String,
    pub target: String,
    pub backup: String,
    pub state: RelocationState,
    /// Bước đang làm khi bị lỗi, để biết cách làm tiếp/hoàn tác.
    pub failed_at: Option<RelocationState>,
    pub bytes: i64,
    pub created: Utc,
    pub updated: Utc,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrecheckProblem {
    SourceMissing,
    SourceAlreadyLinked,
    SameVolume,
    TargetVolumeMissing,
    TargetNotNtfs,
    TargetNotFixed,
    NotEnoughSpace,
    TargetNotEmpty,
    TargetInsideSource,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RelocationHealth {
    Healthy,
    TargetMissing,
    LinkMissing,
    LinkWrongTarget,
    NotApplicable,
}

pub const BACKUP_SUFFIX: &str = ".mwbak";
/// Chừa thêm 1 GB cho ổ đích sau khi chuyển.
pub const SPARE_BYTES: i64 = 1 << 30;

pub struct Engine<'a> {
    pub links: &'a dyn Links,
    pub volumes: &'a dyn Volumes,
    pub copier: &'a dyn Copier,
    pub save: &'a dyn Fn(&RelocationRecord),
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

fn is_dir(p: &str) -> bool {
    Path::new(p).is_dir()
}

pub fn create(source: &str, target_root: &str, app_id: Option<&str>) -> RelocationRecord {
    let source = full_path(source);
    let target = join(&join(&full_path(target_root), app_id.unwrap_or("Custom")), file_name(&source));
    let now = now();
    use std::hash::{BuildHasher, Hasher};
    let rnd = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    RelocationRecord {
        id: format!("{:016x}{:016x}", rnd(), rnd()),
        app_id: app_id.map(String::from),
        backup: format!("{source}{BACKUP_SUFFIX}"),
        source,
        target,
        state: RelocationState::Planned,
        failed_at: None,
        bytes: 0,
        created: now,
        updated: now,
        error: None,
    }
}

impl Engine<'_> {
    pub fn precheck(&self, r: &mut RelocationRecord) -> Vec<PrecheckProblem> {
        use PrecheckProblem::*;
        if !is_dir(&r.source) {
            return vec![SourceMissing];
        }
        if self.links.target(&r.source).is_some() {
            return vec![SourceAlreadyLinked];
        }
        let mut problems = vec![];
        if is_under(&r.target, &r.source) {
            problems.push(TargetInsideSource);
        }
        let Some(dst) = self.volumes.get(&r.target) else {
            problems.push(TargetVolumeMissing);
            return problems;
        };
        if self.volumes.get(&r.source).is_some_and(|s| eq_ci(&s.root, &dst.root)) {
            problems.push(SameVolume);
        }
        if !dst.ntfs {
            problems.push(TargetNotNtfs);
        }
        if !dst.fixed {
            problems.push(TargetNotFixed);
        }
        r.bytes = walker::measure(&r.source, &Cancel::default()).0;
        if dst.free < r.bytes + SPARE_BYTES {
            problems.push(NotEnoughSpace);
        }
        if std::fs::read_dir(&r.target).is_ok_and(|mut d| d.next().is_some()) {
            problems.push(TargetNotEmpty);
        }
        problems
    }

    /// Chạy (hoặc chạy tiếp) tới khi Completed. Lỗi thì record ở trạng thái Failed, gọi `rollback` để quay lại.
    pub fn run(&self, r: &mut RelocationRecord, ct: &Cancel) -> io::Result<()> {
        loop {
            if ct.is_set() {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if matches!(r.state, RelocationState::Completed | RelocationState::BackupDeleted | RelocationState::RolledBack) {
                return Ok(());
            }
            match self.step(r, ct) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                Err(e) => {
                    r.failed_at = Some(r.state);
                    r.error = Some(e.to_string());
                    self.set(r, RelocationState::Failed);
                    return Err(e);
                }
            }
        }
    }

    fn step(&self, r: &mut RelocationRecord, ct: &Cancel) -> io::Result<()> {
        use RelocationState::*;
        match r.state {
            Planned | Copying => {
                self.set(r, Copying);
                // Bị ngắt giữa lúc copy: xoá bản dở dang ở đích rồi copy lại từ đầu.
                walker::delete_tree(&r.target)?;
                if let Some(p) = parent(&r.target) {
                    std::fs::create_dir_all(p)?;
                }
                self.copier.copy(&r.source, &r.target, ct)?;
                verify(&r.source, &r.target, ct)?;
                self.set(r, Copied);
            }
            Copied => {
                if is_dir(&r.backup) {
                    return Err(err(format!("Đã có thư mục backup {}", r.backup)));
                }
                // Đổi tên cùng ổ: nếu app còn mở file bên trong thì sẽ lỗi ở đây, chưa mất gì.
                std::fs::rename(&r.source, &r.backup)?;
                self.set(r, SourceRenamed);
            }
            SourceRenamed => {
                if !is_dir(&r.source) {
                    self.links.create(&r.source, &r.target)?;
                }
                self.set(r, Linked);
            }
            Linked => {
                if self.check(r) != RelocationHealth::Healthy {
                    return Err(err("Junction không trỏ đúng thư mục đích"));
                }
                self.set(r, Completed);
            }
            Failed => {
                // Làm tiếp từ bước bị lỗi. Lỗi lúc đổi tên nguồn (app còn mở file) nghĩa là data có thể
                // đã thay đổi sau khi copy → copy lại từ đầu cho chắc.
                r.state = match r.failed_at {
                    None | Some(Copied) | Some(Failed) => Planned,
                    Some(s) => s,
                };
                r.error = None;
            }
            Completed | BackupDeleted | RolledBack => {}
        }
        Ok(())
    }

    /// Đưa data về chỗ cũ, gỡ junction. Dựa vào hiện trạng ổ đĩa nên an toàn với mọi trạng thái.
    pub fn rollback(&self, r: &mut RelocationRecord, ct: &Cancel) -> io::Result<()> {
        let linked = self.links.target(&r.source).is_some();
        if is_dir(&r.backup) {
            if !linked && is_dir(&r.source) {
                return Err(err(format!("Chỗ cũ {} đã có thư mục thật, không ghi đè. Hãy kiểm tra thủ công.", r.source)));
            }
            // Từ lúc chuyển, app ghi dữ liệu mới vào đích còn backup đứng yên: đưa phần mới vào backup trước đã.
            // Junction gỡ sau cùng nên lỗi ở bước này (hết chỗ, file đang mở) thì app vẫn chạy bình thường ở ổ đích.
            // Đích trống trơn (gắn nhầm ổ, bị format) thì giữ nguyên backup.
            if walker::measure(&r.target, ct).1 > 0 {
                self.copier.mirror(&r.target, &r.backup, ct)?;
                verify(&r.target, &r.backup, ct)?;
            }
        }
        if linked {
            self.links.remove(&r.source)?;
        }
        if is_dir(&r.backup) {
            std::fs::rename(&r.backup, &r.source)?;
            walker::delete_tree(&r.target)?;
        } else if !is_dir(&r.source) {
            // Backup đã xoá: data chỉ còn ở đích → copy về, kiểm tra khớp rồi mới xoá đích.
            if !is_dir(&r.target) {
                return Err(err(format!("Không tìm thấy data ở {}", r.target)));
            }
            self.copier.copy(&r.target, &r.source, ct)?;
            verify(&r.target, &r.source, ct)?;
            walker::delete_tree(&r.target)?;
        } else {
            // Nguồn chưa bị đổi tên (lỗi lúc copy): bản ở đích chỉ là bản copy dở.
            walker::delete_tree(&r.target)?;
        }
        r.error = None;
        r.failed_at = None;
        self.set(r, RelocationState::RolledBack);
        Ok(())
    }

    pub fn delete_backup(&self, r: &mut RelocationRecord) -> io::Result<()> {
        if r.state != RelocationState::Completed {
            return Err(err("Chỉ xoá backup khi đã chuyển xong"));
        }
        if self.check(r) != RelocationHealth::Healthy {
            return Err(err("Junction đang lỗi, không xoá backup"));
        }
        walker::delete_tree(&r.backup)?;
        self.set(r, RelocationState::BackupDeleted);
        Ok(())
    }

    pub fn check(&self, r: &RelocationRecord) -> RelocationHealth {
        check(self.links, r)
    }

    fn set(&self, r: &mut RelocationRecord, s: RelocationState) {
        r.state = s;
        r.updated = now();
        (self.save)(r);
    }
}

pub fn check(links: &dyn Links, r: &RelocationRecord) -> RelocationHealth {
    use RelocationState::*;
    if !matches!(r.state, Linked | Completed | BackupDeleted) {
        return RelocationHealth::NotApplicable;
    }
    if !is_dir(&r.target) {
        return RelocationHealth::TargetMissing;
    }
    match links.target(&r.source) {
        None => RelocationHealth::LinkMissing,
        Some(t) if same_path(&t, &r.target) => RelocationHealth::Healthy,
        Some(_) => RelocationHealth::LinkWrongTarget,
    }
}

fn verify(source: &str, target: &str, ct: &Cancel) -> io::Result<()> {
    let (sb, sf) = walker::measure(source, ct);
    let (tb, tf) = walker::measure(target, ct);
    if ct.is_set() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    if (sb, sf) != (tb, tf) {
        return Err(err(format!("Bản copy không khớp: nguồn {sf} file/{sb} byte, đích {tf} file/{tb} byte")));
    }
    Ok(())
}

/// Copy từng file, giữ thời gian sửa đổi (test). Bản Windows dùng robocopy để giữ cả ACL.
pub struct PlainCopier;

impl Copier for PlainCopier {
    fn copy(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let m = e.metadata()?;
            if ct.is_set() {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if walker::is_reparse(&m) {
                continue;
            }
            let (src, dst) = (e.path().to_string_lossy().into_owned(), join(to, &e.file_name().to_string_lossy()));
            if m.is_dir() {
                self.copy(&src, &dst, ct)?;
            } else {
                std::fs::copy(&src, &dst)?;
                std::fs::File::options().write(true).open(&dst)?.set_modified(m.modified()?)?;
            }
        }
        Ok(())
    }

    fn mirror(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()> {
        walker::delete_tree(to)?;
        self.copy(from, to, ct)
    }
}
