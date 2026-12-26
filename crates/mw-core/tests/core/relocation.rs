use crate::*;
use mw_core::relocation::*;
use mw_core::util::join;
use std::cell::{Cell, RefCell};
use std::io;

#[derive(Default)]
struct Symlinks {
    fail: Cell<bool>,
}
impl Links for Symlinks {
    fn create(&self, link: &str, target: &str) -> io::Result<()> {
        if self.fail.get() {
            return Err(io::Error::other("giả lập lỗi"));
        }
        std::os::unix::fs::symlink(target, link)
    }
    fn target(&self, path: &str) -> Option<String> {
        std::fs::read_link(path).ok().map(|p| p.to_string_lossy().into())
    }
}

struct Vols(fn(&str) -> VolumeInfo);
impl Volumes for Vols {
    fn get(&self, path: &str) -> Option<VolumeInfo> {
        Some(self.0(path))
    }
}
fn vol(ntfs: bool, fixed: bool, free: i64, root: &str) -> VolumeInfo {
    VolumeInfo { ntfs, fixed, free, root: root.into() }
}
fn two_disks(p: &str) -> VolumeInfo {
    vol(true, true, i64::MAX / 2, if p.contains("dst") { "D:" } else { "C:" })
}

struct PartialCopier;
impl Copier for PartialCopier {
    fn copy(&self, _: &str, to: &str, _: &mw_core::util::Cancel) -> io::Result<()> {
        std::fs::create_dir_all(to)?;
        std::fs::write(join(to, "partial"), "x")
    }
    fn mirror(&self, from: &str, to: &str, ct: &mw_core::util::Cancel) -> io::Result<()> {
        self.copy(from, to, ct)
    }
}

struct Fx {
    t: TempDir,
    links: Symlinks,
    vols: Vols,
    history: RefCell<Vec<RelocationState>>,
    src: String,
}

impl Fx {
    fn new() -> Self {
        let t = TempDir::new();
        let src = t.dir("src/ZaloData");
        t.file("src/ZaloData/msg.db", 1000, None);
        t.file("src/ZaloData/files/photo.jpg", 2000, None);
        t.dir("src/ZaloData/emptydir");
        t.dir("dst");
        Fx { t, links: Default::default(), vols: Vols(two_disks), history: Default::default(), src }
    }
    fn record(&self) -> RelocationRecord {
        create(&self.src, &join(&self.t.path(), "dst"), Some("zalo"))
    }
    fn with<R>(&self, copier: &dyn Copier, f: impl FnOnce(&Engine) -> R) -> R {
        f(&Engine { links: &self.links, volumes: &self.vols, copier, save: &|r| self.history.borrow_mut().push(r.state) })
    }
    fn run(&self, r: &mut RelocationRecord) -> io::Result<()> {
        self.with(&PlainCopier, |e| e.run(r, &ct()))
    }
    fn rollback(&self, r: &mut RelocationRecord) {
        self.with(&PlainCopier, |e| e.rollback(r, &ct())).unwrap()
    }
    fn src(&self, f: &str) -> String {
        join(&self.src, f)
    }
}

#[test]
fn run_moves_data_and_leaves_link() {
    let f = Fx::new();
    let mut r = f.record();
    assert!(f.with(&PlainCopier, |e| e.precheck(&mut r)).is_empty());
    f.run(&mut r).unwrap();
    assert_eq!(r.state, RelocationState::Completed);
    assert_eq!(f.links.target(&f.src).as_ref(), Some(&r.target));
    assert!(exists(f.src("files/photo.jpg"))); // đọc qua liên kết
    assert!(exists(join(&r.target, "emptydir")) && exists(&r.backup));
    assert_eq!(check(&f.links, &r), RelocationHealth::Healthy);
    use RelocationState::*;
    assert_eq!(*f.history.borrow(), [Copying, Copied, SourceRenamed, Linked, Completed]);
}

#[test]
fn rollback_after_completion_restores_original() {
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    f.rollback(&mut r);
    assert_eq!(r.state, RelocationState::RolledBack);
    assert!(f.links.target(&f.src).is_none() && exists(f.src("msg.db")));
    assert!(!exists(&r.backup) && !exists(&r.target));
}

#[test]
fn rollback_keeps_what_the_app_wrote_after_the_move() {
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    // App chạy qua liên kết: thêm, sửa và xoá file.
    std::fs::write(join(&f.src, "moi.txt"), "tin nhắn mới").unwrap();
    std::fs::write(join(&f.src, "msg.db"), vec![9u8; 1500]).unwrap();
    std::fs::remove_file(join(&f.src, "files/photo.jpg")).unwrap();
    f.rollback(&mut r);
    assert_eq!(r.state, RelocationState::RolledBack);
    assert!(f.links.target(&f.src).is_none());
    assert_eq!(std::fs::read_to_string(join(&f.src, "moi.txt")).unwrap(), "tin nhắn mới");
    assert_eq!(std::fs::read(join(&f.src, "msg.db")).unwrap(), vec![9u8; 1500]);
    assert!(!std::path::Path::new(&join(&f.src, "files/photo.jpg")).exists());
    assert!(!std::path::Path::new(&r.target).exists() && !std::path::Path::new(&r.backup).exists());
}

#[test]
fn failed_rollback_leaves_the_moved_data_in_use() {
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    std::fs::write(join(&f.src, "moi.txt"), "mới").unwrap();
    assert!(f.with(&PartialCopier, |e| e.rollback(&mut r, &ct())).is_err());
    assert_eq!(std::fs::read_to_string(join(&f.src, "moi.txt")).unwrap(), "mới"); // vẫn đọc qua liên kết
    f.rollback(&mut r);
    assert_eq!(std::fs::read_to_string(join(&f.src, "moi.txt")).unwrap(), "mới");

    // Ổ đích trống trơn (gắn nhầm ổ, bị format): không được làm trống luôn bản backup.
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    std::fs::remove_dir_all(&r.target).unwrap();
    std::fs::create_dir_all(&r.target).unwrap();
    f.rollback(&mut r);
    assert_eq!(std::fs::read(join(&f.src, "msg.db")).unwrap().len(), 1000);
}

#[test]
fn rollback_after_backup_deleted_copies_data_back() {
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    std::fs::write(f.src("new-after-move.txt"), "hi").unwrap(); // ghi qua liên kết
    f.with(&PlainCopier, |e| e.delete_backup(&mut r)).unwrap();
    assert!(!exists(&r.backup));
    f.rollback(&mut r);
    assert!(f.links.target(&f.src).is_none());
    assert!(exists(f.src("new-after-move.txt")) && exists(f.src("files/photo.jpg")) && !exists(&r.target));
}

#[test]
fn failure_while_linking_can_resume_or_roll_back() {
    let f = Fx::new();
    f.links.fail.set(true);
    let mut r = f.record();
    assert!(f.run(&mut r).is_err());
    assert_eq!((r.state, r.failed_at), (RelocationState::Failed, Some(RelocationState::SourceRenamed)));
    assert!(!exists(&f.src));
    let mut other = r.clone();
    f.links.fail.set(false);
    f.run(&mut r).unwrap(); // làm tiếp sau khi hết lỗi
    assert_eq!(r.state, RelocationState::Completed);
    f.rollback(&mut r);

    let f = Fx::new();
    f.links.fail.set(true);
    other = RelocationRecord { source: f.src.clone(), ..other };
    drop(other);
    let mut r = f.record();
    assert!(f.run(&mut r).is_err());
    f.rollback(&mut r);
    assert!(exists(f.src("msg.db")) && !exists(&r.target));
    assert_eq!(r.state, RelocationState::RolledBack);
}

#[test]
fn resume_after_rename_failure_recopies_changed_data() {
    let f = Fx::new();
    let mut r = f.record();
    std::fs::create_dir(&r.backup).unwrap(); // chiếm chỗ backup: bước đổi tên lỗi
    let late = f.src("late.txt");
    let save = |r: &RelocationRecord| {
        // Giả lập app ghi thêm file ngay sau khi chép xong.
        if r.state == RelocationState::Copied && !exists(&late) {
            std::fs::write(&late, "written after copy").unwrap();
        }
    };
    let e = Engine { links: &f.links, volumes: &f.vols, copier: &PlainCopier, save: &save };
    assert!(e.run(&mut r, &ct()).is_err());
    assert_eq!(r.failed_at, Some(RelocationState::Copied));
    std::fs::remove_dir(&r.backup).unwrap();
    e.run(&mut r, &ct()).unwrap();
    assert_eq!(r.state, RelocationState::Completed);
    assert!(exists(join(&r.target, "late.txt")));
}

#[test]
fn incomplete_copy_fails_verification_and_source_is_untouched() {
    let f = Fx::new();
    let mut r = f.record();
    assert!(f.with(&PartialCopier, |e| e.run(&mut r, &ct())).is_err());
    assert_eq!(r.failed_at, Some(RelocationState::Copying));
    assert!(exists(f.src("msg.db")) && f.links.target(&f.src).is_none());
    f.rollback(&mut r);
    assert!(!exists(&r.target));
}

#[test]
fn precheck_reports_problems() {
    let mut f = Fx::new();
    f.vols = Vols(|p| if p.contains("dst") { vol(false, false, 10, "E:") } else { two_disks(p) });
    let mut r = f.record();
    let p = f.with(&PlainCopier, |e| e.precheck(&mut r));
    for x in [PrecheckProblem::TargetNotNtfs, PrecheckProblem::TargetNotFixed, PrecheckProblem::NotEnoughSpace] {
        assert!(p.contains(&x), "{x:?}");
    }
    f.vols = Vols(|_| vol(true, true, i64::MAX / 2, "C:"));
    assert!(f.with(&PlainCopier, |e| e.precheck(&mut r)).contains(&PrecheckProblem::SameVolume));
    f.vols = Vols(two_disks);
    f.run(&mut r).unwrap();
    let mut again = f.record();
    assert_eq!(f.with(&PlainCopier, |e| e.precheck(&mut again)), [PrecheckProblem::SourceAlreadyLinked]);
}

#[test]
fn health_check_detects_missing_target() {
    let f = Fx::new();
    let mut r = f.record();
    f.run(&mut r).unwrap();
    std::fs::rename(&r.target, format!("{}-gone", r.target)).unwrap();
    assert_eq!(check(&f.links, &r), RelocationHealth::TargetMissing);
    assert!(f.with(&PlainCopier, |e| e.delete_backup(&mut r)).is_err());
}
