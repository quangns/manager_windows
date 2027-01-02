//! Chạy trên Windows thật (GitHub Actions: .github/workflows/windows.yml), không chạy được trên Wine/Linux.
#![cfg(windows)]
use mw_core::cleanup::Deleter;
use mw_core::health::Fragmentation;
use mw_core::ipc::{Request, Response};
use mw_core::priority::Level;
use mw_core::relocation::{Engine, Links, RelocationHealth, RelocationState, VolumeInfo, Volumes, check, create};
use mw_core::util::Cancel;
use mw_win::{desktop, files, hardware, instance, meters, pipe, priority, process, sys, wmi};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("mw-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
    fn at(&self, p: &str) -> String {
        self.0.join(p).to_string_lossy().into()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Tiến trình con ăn trọn một nhân CPU.
struct Busy(Child);
impl Busy {
    fn new() -> Busy {
        let child = Command::new("powershell.exe").args(["-NoProfile", "-Command", "while ($true) {}"]).stdout(Stdio::null()).spawn().unwrap();
        sleep(Duration::from_secs(3));
        Busy(child)
    }
    fn pid(&self) -> u32 {
        self.0.id()
    }
    /// Số giây CPU dùng trong một giây tới.
    fn cpu(&self) -> f64 {
        let used = || process::find(self.pid()).unwrap().cpu as f64 / 1e7;
        let before = used();
        sleep(Duration::from_secs(1));
        used() - before
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Máy test có thể chỉ có một ổ: giả làm hai ổ khác nhau, còn chép file và junction là thật.
struct TwoDrives;
impl Volumes for TwoDrives {
    fn get(&self, path: &str) -> Option<VolumeInfo> {
        let v = files::Drives.get(path)?;
        Some(VolumeInfo { root: if path.contains("dich") { "D:".into() } else { "C:".into() }, ..v })
    }
}

#[test]
fn moves_a_folder_behind_a_junction_and_back() {
    let t = Temp::new("junction");
    let source = t.at("nguồn");
    let nested = Path::new(&source).join("ảnh gia đình").join("2026");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("tết.txt"), "chúc mừng năm mới").unwrap();
    std::fs::write(Path::new(&source).join("data.db"), vec![7u8; 3 << 20]).unwrap();
    let inside = nested.join("tết.txt");

    let engine = Engine { links: &files::Junctions, volumes: &TwoDrives, copier: &files::Robocopy, save: &|_| () };
    let mut r = create(&source, &t.at("dich"), Some("zalo"));
    assert_eq!(engine.precheck(&mut r), []);
    engine.run(&mut r, &Cancel::default()).unwrap();
    assert_eq!(r.state, RelocationState::Completed);
    assert_eq!(files::Junctions.target(&source).map(|t| t.to_lowercase()), Some(r.target.to_lowercase()));
    assert_eq!(std::fs::read_to_string(&inside).unwrap(), "chúc mừng năm mới");
    assert_eq!(check(&files::Junctions, &r), RelocationHealth::Healthy);

    // App ghi thêm file qua junction: hoàn tác phải mang theo cả file mới.
    std::fs::write(nested.join("mới.txt"), "mới").unwrap();
    engine.rollback(&mut r, &Cancel::default()).unwrap();
    assert_eq!(r.state, RelocationState::RolledBack);
    assert_eq!(files::Junctions.target(&source), None);
    assert_eq!(std::fs::read_to_string(&inside).unwrap(), "chúc mừng năm mới");
    assert!(nested.join("mới.txt").exists());
    assert!(!Path::new(&r.target).exists() && !Path::new(&r.backup).exists());
}

#[test]
fn deletes_into_the_recycle_bin() {
    let t = Temp::new("bin");
    let file = t.at("bỏ đi.txt");
    std::fs::write(&file, vec![1u8; 5000]).unwrap();
    let before = files::Shell.bin_size();
    files::Shell.recycle(&file).unwrap();
    assert!(!Path::new(&file).exists());
    assert!(files::Shell.bin_size() >= before + 5000);
}

#[test]
fn private_folder_and_protected_paths() {
    let t = Temp::new("acl");
    let dir = t.at("riêng");
    files::ensure_private(&dir).unwrap();
    std::fs::write(Path::new(&dir).join("a"), "a").unwrap();
    for p in [r"C:\", r"C:\Windows\Temp\x", r"C:\Program Files\App", &std::env::var("USERPROFILE").unwrap()] {
        assert!(files::is_protected(p), "{p}");
    }
    assert!(!files::is_protected(&dir));
}

#[test]
fn hibernates_and_wakes_a_process() {
    let p = Busy::new();
    assert!(p.cpu() > 0.3);
    assert!(process::suspend(p.pid(), true));
    process::trim(p.pid());
    assert!(p.cpu() < 0.05);
    assert!(process::suspend(p.pid(), false));
    assert!(p.cpu() > 0.3);
    process::kill(p.pid()).unwrap();
    assert!(process::wait_exit(p.pid(), 5000));
}

#[test]
fn lowers_and_restores_priority() {
    let p = Busy::new();
    assert!(priority::set(p.pid(), Level::Normal, false, false)); // tiến trình con có thể thừa kế mức thấp của trình chạy test
    assert!(priority::set(p.pid(), Level::BelowNormal, true, false));
    let (level, eco) = priority::query(p.pid());
    assert_eq!(level, Some(Level::BelowNormal));
    println!("EcoQoS: {eco}"); // Windows 10 không có
    assert!(priority::set(p.pid(), Level::Normal, false, true));
    assert_eq!(priority::query(p.pid()), (Some(Level::Normal), false));
}

#[test]
fn lists_processes() {
    let me = process::find(std::process::id()).unwrap();
    assert!(me.ram > 1 << 20 && me.threads > 0 && me.session == sys::session());
    assert_eq!(process::path(me.pid).unwrap().to_lowercase(), std::env::current_exe().unwrap().to_string_lossy().to_lowercase());
    assert!(process::command_line(me.pid).unwrap().to_lowercase().contains("windows"));
    let mut s = process::Sampler::default();
    let busy = Busy::new();
    s.sample();
    sleep(Duration::from_secs(1));
    let found = s.sample().into_iter().find(|x| x.pid == busy.pid()).unwrap();
    assert!(found.cpu > 0.0);
}

#[test]
fn reads_meters_and_hardware() {
    let (mut cpu, disk, gpu) = (meters::CpuMeter::default(), meters::DiskMeter::default(), meters::GpuMeter::default());
    cpu.sample();
    disk.sample();
    gpu.sample();
    sleep(Duration::from_secs(1));
    assert!((0.0..=100.0).contains(&cpu.sample()));
    disk.sample();
    println!("GPU: {:?}", gpu.sample().0);
    assert!((1.0..100.0).contains(&sys::memory().used_percent()));

    wmi::init_com();
    let c = hardware::config();
    println!("{c:#?}");
    assert!(c.cpu.is_some() && c.os.is_some() && c.ram_bytes > 0);
    let disks = hardware::disks(true);
    println!("{disks:#?}");
    assert!(!disks.is_empty());
    println!("{:?}", hardware::events(30));
    assert!(!files::fixed_drives().is_empty());
    println!("ổ dữ liệu: {:?}", files::data_drives());
}

/// Ổ `subst` chỉ là tên khác của một thư mục: quét cả hai là thấy mỗi file hai lần.
#[test]
fn subst_drive_is_not_a_data_drive() {
    assert!(files::on_disk(sys::system_drive()));
    let dir = std::env::temp_dir();
    assert!(Command::new("subst.exe").args(["Q:", dir.to_str().unwrap()]).status().unwrap().success());
    let (listed, real) = (files::fixed_drives().iter().any(|d| d.root == "Q:\\"), files::on_disk("Q:\\"));
    let _ = Command::new("subst.exe").args(["Q:", "/D"]).status();
    assert!(listed && !real, "{listed} {real}");
}

/// Máy của GitHub Actions chạy test bằng quyền admin nên đo được thật.
#[test]
fn measures_fragmentation() {
    let r = hardware::fragmentation('c');
    println!("{r:?}");
    assert_eq!(r.code, Fragmentation::OK);
    assert!((0..=100).contains(&r.percent) && r.files > 1000 && r.fragmented_files <= r.files);
    // Phải khớp công cụ của Windows: "Total fragmented space = 33%". Chênh 1% vì test khác đang ghi file.
    let out = Command::new("defrag.exe").args(["C:", "/A", "/V"]).output().unwrap().stdout;
    let text: String = out.iter().filter(|b| **b != 0).map(|b| *b as char).collect();
    println!("{text}");
    // Ổ ảo cấp phát động (thường gặp ở máy ảo): defrag.exe chỉ phân tích slab, không có dòng này để đối chiếu.
    match text.lines().find(|l| l.contains("Total fragmented space")) {
        Some(line) => {
            let expected: i32 = line.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
            assert!((r.percent - expected).abs() <= 1, "{} khác {expected}", r.percent);
        }
        None => println!("defrag.exe không báo độ phân mảnh của ổ này, bỏ qua bước đối chiếu"),
    }
    assert_eq!(hardware::fragmentation('\'').code, Fragmentation::NOT_SUPPORTED);
}

#[test]
fn answers_over_a_named_pipe() {
    let name = format!(r"\\.\pipe\mw-test-{}", std::process::id());
    let n = name.clone();
    std::thread::spawn(move || {
        let handler = |r: Request, session: Option<u32>| Response::success((r.command, session));
        pipe::serve(&n, "D:P(A;;GA;;;WD)", 8, Arc::new(handler)).unwrap();
    });
    sleep(Duration::from_millis(300));
    let callers: Vec<_> = (0..6)
        .map(|i| {
            let name = name.clone();
            std::thread::spawn(move || {
                let req = Request { command: format!("lệnh {i}"), payload: None };
                pipe::call(&name, &req, Duration::from_secs(5), "không có ai").into_result::<(String, Option<u32>)>()
            })
        })
        .collect();
    for (i, c) in callers.into_iter().enumerate() {
        assert_eq!(c.join().unwrap(), Ok((format!("lệnh {i}"), Some(sys::session()))));
    }
    assert_eq!(pipe::call(r"\\.\pipe\mw-khong-co", &Request::default(), Duration::from_secs(1), "không có ai").error.as_deref(), Some("không có ai"));
}

#[test]
fn captures_the_screen() {
    let screen = desktop::virtual_screen();
    let img = desktop::capture(screen).expect("chụp màn hình");
    assert_eq!((img.w as i32, img.h as i32), (screen.w, screen.h));
}

#[test]
fn only_one_instance_holds_the_lock() {
    let name = windows::core::w!("Local\\mw-test-lock");
    let (first, is_new) = instance::Lock::new(name).unwrap();
    let (_second, second_new) = instance::Lock::new(name).unwrap();
    assert!(is_new && !second_new);
    drop(first);
}
