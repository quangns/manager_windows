use crate::*;
use chrono::TimeDelta;
use mw_core::cleanup::*;
use mw_core::config::location;
use mw_core::disk_usage::{Scanner, list_files};
use mw_core::suggestions::*;
use mw_core::util::*;
use mw_core::walker::{self, FileEntry};
use std::os::unix::fs::symlink;

fn now() -> Utc {
    at(2026, 11, 3, 12)
}
fn days(n: i64) -> Option<Utc> {
    Some(now() - TimeDelta::days(n))
}
fn rule(root: &str, min_age: i32, patterns: &[&str]) -> CleanupRule {
    CleanupRule { id: "t".into(), paths: vec![root.into()], patterns: s(patterns), min_age_days: min_age, ..Default::default() }
}
fn plan1(r: CleanupRule) -> CleanupPlan {
    plan(&[r], now(), &PermanentDeleter, &ct())
}
fn run(p: &CleanupPlan) -> CleanupResult {
    execute(p, now(), &PermanentDeleter, &ct())
}

#[test]
fn plan_only_takes_old_files_matching_pattern() {
    let t = TempDir::new();
    let root = t.dir("temp");
    t.file("temp/old.tmp", 100, days(10));
    t.file("temp/new.tmp", 100, Some(now() - TimeDelta::hours(1)));
    t.file("temp/old.keep", 100, days(10));
    t.file("temp/sub/old2.tmp", 50, days(5));
    let p = plan1(rule(&root, 2, &["*.tmp"]));
    let mut names: Vec<_> = p.rules[0].files.iter().map(|f| file_name(&f.path)).collect();
    names.sort();
    assert_eq!(names, ["old.tmp", "old2.tmp"]);
    assert_eq!(p.bytes(), 150);
}

#[test]
fn plan_does_not_follow_symlink_into_other_folder() {
    let t = TempDir::new();
    let (root, precious) = (t.dir("temp"), t.dir("precious"));
    t.file("precious/data.db", 100, days(100));
    symlink(&precious, join(&root, "link")).unwrap();
    let p = plan1(rule(&root, 1, &["*"]));
    run(&p);
    assert!(p.rules[0].files.is_empty());
    assert!(exists(join(&precious, "data.db")));
}

#[test]
fn execute_deletes_files_and_old_empty_dirs_but_keeps_root() {
    let t = TempDir::new();
    let root = t.dir("temp");
    let f = t.file("temp/a/b/x.log", 10, days(10));
    touch(t.0.join("temp/a/b"), days(10).unwrap());
    touch(t.0.join("temp/a"), days(10).unwrap());
    let r = run(&plan1(rule(&root, 2, &["*"])));
    assert_eq!((r.deleted, r.freed), (1, 10));
    assert!(!exists(f) && exists(&root) && !exists(t.0.join("temp/a/b")));
}

#[test]
fn execute_rechecks_age_before_deleting() {
    let t = TempDir::new();
    let root = t.dir("temp");
    let f = t.file("temp/x.tmp", 10, days(10));
    let p = plan1(rule(&root, 2, &["*"]));
    touch(&f, now()); // file được ghi lại sau khi chạy thử: không được xoá
    assert_eq!(run(&p).deleted, 0);
    assert!(exists(f));
}

#[test]
fn excluded_files_are_kept_when_executing() {
    let t = TempDir::new();
    let root = t.dir("cache");
    let keep = t.file("cache/keep.db", 100, days(10));
    let drop = t.file("cache/drop.tmp", 50, days(10));
    let p = plan1(rule(&root, 2, &["*"]));
    assert_eq!(p.bytes(), 150);
    let p = p.without(&CiSet::new([&keep]));
    assert_eq!(p.bytes(), 50);
    assert_eq!(run(&p).deleted, 1);
    assert!(exists(keep) && !exists(drop));
}

#[test]
fn expand_path_handles_wildcards_and_unknown_variables() {
    let t = TempDir::new();
    for d in ["User Data/Default/Cache", "User Data/Profile 1/Cache", "User Data/Profile 2/NoCache"] {
        t.dir(d);
    }
    let found = expand_path(&format!("{}/User Data/*/Cache", t.path()));
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|p| p.ends_with("Cache")));
    assert!(expand_path("%MW_NOT_DEFINED_VAR%/Temp").is_empty());
}

#[test]
fn dangerous_roots_are_rejected() {
    assert!(is_dangerous_root("/"));
    assert!(is_dangerous_root(&env("HOME")));
    assert!(!is_dangerous_root(&std::env::temp_dir().to_string_lossy()));
}

#[test]
fn default_rules_and_profiles_are_valid() {
    let rules = parse_rules(include_str!("../../../../rules/cleanup-rules.json")).unwrap();
    assert!(rules.iter().any(|r| r.kind == RuleKind::RecycleBin));
    for r in &rules {
        assert!(r.name.contains_key("vi") && r.name.contains_key("en"), "{}", r.id);
        assert!(r.kind != RuleKind::Files || !r.paths.is_empty(), "{}", r.id);
        // Mục "nên xem lại" phải là phạm vi người dùng: app liệt kê file được mà không cần quyền hệ thống.
        assert!(r.risk != RuleRisk::Review || r.scope == RuleScope::User, "{}", r.id);
    }
    let profiles = mw_core::relocation::parse_profiles(include_str!("../../../../rules/app-profiles.json")).unwrap();
    assert!(profiles.iter().any(|p| p.id == "zalo"));
    assert_eq!(CiSet::new(profiles.iter().map(|p| &p.id)).len(), profiles.len());
}

fn folders(v: &[&str]) -> Scope {
    Scope { folders: s(v), ..Default::default() }
}

#[test]
fn whole_drive_skips_programs_and_moved_app_data() {
    let t = TempDir::new();
    let big = |p: &str, b: u8| t.filled(p, 2 << 20, days(400), b);
    big("Phim/cu.mkv", 1);
    big("game/data.pak", 2);
    t.file("game/play.exe", 10, None);
    t.file("game/engine.dll", 10, None);
    big("tool/res/old.bin", 3);
    t.file("tool/unins000.exe", 10, None);
    big("SteamLibrary/x/y.bin", 4);
    big("$RECYCLE.BIN/z.bin", 5);
    big("AppDataMoved/Zalo/msg.bin", 6);
    big("pagefile.sys", 7);
    t.file("Downloads/setup.exe", 10, days(60));
    t.file("Phim/le.exe", 10, days(60));
    let scope = Scope { drives: vec![t.path()], keep: vec![t.dir("AppDataMoved")], ..Default::default() };
    let r = scan(&scope, &Default::default(), now(), &|_| {}, &ct());
    let mut found: Vec<_> = r.iter().map(|x| (file_name(&x.path), x.kind)).collect();
    found.sort_by_key(|x| x.0);
    assert_eq!(found, [("cu.mkv", SuggestionKind::Stale), ("setup.exe", SuggestionKind::OldInstaller)]);
    // Người dùng tự gõ thư mục thì quét đúng thư mục đó, kể cả thư mục bị bỏ qua khi quét cả ổ.
    let scope = Scope { folders: vec![t.dir("game")], ..scope };
    assert!(scan(&scope, &Default::default(), now(), &|_| {}, &ct()).iter().any(|x| x.path.ends_with("data.pak")));
}

/// Gốc lồng nhau hoặc gõ hai lần: file không được thành bản trùng của chính nó.
#[test]
fn nested_roots_do_not_report_a_file_twice() {
    let t = TempDir::new();
    t.file("docs/a.bin", 3 << 20, days(400));
    let docs = t.dir("docs");
    let scope = Scope { folders: vec![docs.clone(), format!("{docs}/"), t.path()], drives: vec![t.path()], ..Default::default() };
    let r = scan(&scope, &Default::default(), now(), &|_| {}, &ct());
    assert_eq!(r.iter().map(|x| x.kind).collect::<Vec<_>>(), [SuggestionKind::Stale]);
}

#[test]
fn cancelled_scan_returns_nothing_more() {
    let t = TempDir::new();
    t.file("a.bin", 3 << 20, days(400));
    let c = ct();
    c.cancel();
    assert!(scan(&folders(&[&t.path()]), &Default::default(), now(), &|_| {}, &c).is_empty());
}

#[test]
fn finds_stale_large_and_duplicate_files() {
    let t = TempDir::new();
    t.filled("docs/old.pdf", 2 << 20, days(400), 1);
    t.filled("docs/recent.pdf", 2 << 20, days(5), 2);
    t.file("docs/tiny-old.txt", 100, days(400));
    t.file("docs/copy1.bin", 3 << 20, days(10));
    let b = t.file("docs/copy2.bin", 3 << 20, days(20));
    t.file("AppData/skip.bin", 3 << 20, days(999));
    let opt = SuggestionOptions { large_file_bytes: 10 << 20, ..Default::default() };
    let r = scan(&folders(&[&t.path()]), &opt, now(), &|_| {}, &ct());
    let has = |x: &str| r.iter().any(|f| f.path.contains(x));
    assert!(r.iter().any(|x| x.kind == SuggestionKind::Stale && x.path.ends_with("old.pdf")));
    assert!(!has("recent.pdf") && !has("tiny-old.txt") && !has("AppData"));
    // Hai file giống hệt: giữ bản dùng gần nhất (copy1), gợi ý xoá copy2.
    let dup: Vec<_> = r.iter().filter(|x| x.kind == SuggestionKind::Duplicate).collect();
    assert_eq!(dup.len(), 1);
    assert_eq!(dup[0].path, b);
}

#[test]
fn ignores_last_access_when_unreliable() {
    let old = days(100).unwrap();
    let f = FileEntry { path: "x".into(), size: 1, modified: old, accessed: now(), created: old };
    let opt = |r| SuggestionOptions { last_access_reliable: r, ..Default::default() };
    assert_eq!(last_used(&f, &opt(true)), now());
    assert_eq!(last_used(&f, &opt(false)), old);
}

#[test]
fn different_content_same_size_is_not_duplicate() {
    let t = TempDir::new();
    t.file("a.bin", 2 << 20, None);
    let b = t.file("b.bin", 2 << 20, None);
    let mut data = std::fs::read(&b).unwrap();
    *data.last_mut().unwrap() = 1; // khác ở cuối file, phần đầu 64 KB giống nhau
    std::fs::write(&b, data).unwrap();
    assert!(find_duplicates(walker::files(&t.path(), &ct()), &|_| {}, &ct()).is_empty());
}

#[test]
fn delete_tree_does_not_delete_link_target_contents() {
    let t = TempDir::new();
    let (keep, trash) = (t.dir("keep"), t.dir("trash"));
    let f = t.file("keep/important.txt", 10, None);
    symlink(&keep, join(&trash, "link")).unwrap();
    walker::delete_tree(&trash).unwrap();
    assert!(!exists(trash) && exists(f));
}

#[test]
fn disk_usage_sums_tree_sorts_and_skips_links() {
    let t = TempDir::new();
    for (f, n) in [("small/a.txt", 100), ("big/b.bin", 5000), ("big/deep/c.bin", 3000), ("mid/d.bin", 2000), ("root.txt", 10)] {
        t.file(f, n, None);
    }
    symlink(t.0.join("big"), t.0.join("link")).unwrap(); // không được đếm trùng (trên Linux là một "file" 0 byte)
    let r = Scanner::new(2, ct()).scan(&t.path());
    assert_eq!((r.root.size, r.root.file_count, r.errors), (10_110, 6, 0));
    let names: Vec<_> = r.root.children.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["big", "mid", "small"]);
    let big = &r.root.children[0];
    assert_eq!((big.size, big.files_size), (8000, 5000));
    assert_eq!(r.top_files.iter().map(|f| f.size).collect::<Vec<_>>(), [5000, 3000]);
}

#[test]
fn disk_usage_lists_files_and_subtracts_after_delete() {
    let t = TempDir::new();
    for (f, n) in [("x/one.bin", 300), ("x/two.bin", 700), ("x/sub/three.bin", 50)] {
        t.file(f, n, None);
    }
    let mut r = Scanner::new(10, ct()).scan(&t.path());
    assert_eq!(r.full_path(&[0]), join(&t.path(), "x"));
    assert_eq!(list_files(&r.full_path(&[0])).iter().map(|f| f.size).collect::<Vec<_>>(), [700, 300]);
    r.root.remove(&[0, 0]).unwrap();
    assert_eq!((r.root.children[0].size, r.root.size, r.root.file_count), (1000, 1000, 2));
    r.root.remove_file(&[0], 700);
    assert_eq!((r.root.size, r.root.children[0].files_size), (300, 300));
}

#[test]
fn disk_usage_cancelled_scan_returns_partial_totals() {
    let t = TempDir::new();
    t.file("a/f.bin", 10, None);
    let c = ct();
    c.cancel();
    let r = Scanner::new(10, c).scan(&t.path());
    assert!(r.cancelled && r.root.size == 0);
}

#[test]
fn data_location_pointer_redirects_and_falls_back() {
    let t = TempDir::new();
    let (def, target) = (t.dir("default"), t.dir("target"));
    assert_eq!(location::resolve(&def), (def.clone(), None));
    location::set(&def, Some(&target), Some(&def)).unwrap();
    assert_eq!(location::resolve(&def), (target.clone(), Some(def.clone())));
    location::clear_cleanup(&def);
    assert_eq!(location::resolve(&def), (target.clone(), None));
    // Ổ chứa thư mục mới bị rút ra: quay về mặc định thay vì tạo dữ liệu trống ở chỗ khác.
    std::fs::remove_dir(&target).unwrap();
    assert_eq!(location::resolve(&def).0, def);
    location::set(&def, Some(&def), None).unwrap();
    assert!(!exists(join(&def, "data-location.json")));
}

#[test]
fn data_location_validates_targets() {
    let t = TempDir::new();
    let def = t.dir("default");
    let target = join(&t.path(), "target");
    assert_eq!(location::validate(&def, &def), Err("Data_Same"));
    assert_eq!(location::validate(&join(&def, "sub"), &def), Err("Data_Nested"));
    assert_eq!(location::validate(&t.path(), &def), Err("Data_Nested"));
    assert_eq!(location::validate("relative/path", &def), Err("Data_Invalid"));
    assert_eq!(location::validate(&target, &def), Ok(()));
    assert!(exists(target));
}

#[test]
fn data_location_copies_then_cleans_only_app_files() {
    let t = TempDir::new();
    let (def, target) = (t.dir("default"), t.dir("target"));
    for f in ["config.json", "hibernated.json", "data.db", "logs/app.log", "user-notes.txt"] {
        t.file(&format!("default/{f}"), 3, None);
    }
    location::set(&def, Some(&target), Some(&def)).unwrap();
    location::copy_files(&def, &target).unwrap();
    assert!(location::has_data(&target) && exists(t.0.join("target/logs/app.log")));
    location::cleanup(&def);
    for (f, left) in [("config.json", false), ("data.db", false), ("logs", false), ("user-notes.txt", true), ("data-location.json", true)] {
        assert_eq!(exists(join(&def, f)), left, "{f}");
    }
}
