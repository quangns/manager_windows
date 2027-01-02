//! Ổ đĩa, junction, copy bằng robocopy, phân quyền thư mục, Thùng rác, mở Explorer.
use crate::{Result, Wide, own};
use mw_core::cleanup::Deleter;
use mw_core::relocation::{Copier, Links, VolumeInfo, Volumes};
use mw_core::util::*;
use std::io;
use std::os::windows::process::CommandExt;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Interface, PCWSTR, w};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Junction (mount point) của NTFS: không cần quyền admin, chỉ trỏ được tới thư mục trên ổ cục bộ.
pub struct Junctions;

impl Links for Junctions {
    fn create(&self, link: &str, target: &str) -> io::Result<()> {
        let target = full_path(target);
        if !std::path::Path::new(&target).is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotFound, target));
        }
        std::fs::create_dir_all(link)?;
        set_mount_point(link, &target).map_err(|e| {
            let _ = std::fs::remove_dir(link); // chỉ xoá thư mục rỗng vừa tạo
            crate::io(e)
        })
    }

    fn target(&self, path: &str) -> Option<String> {
        let t = std::fs::read_link(path).ok()?.to_string_lossy().into_owned();
        Some(t.strip_prefix(r"\\?\").or(t.strip_prefix(r"\??\")).unwrap_or(&t).to_string())
    }
}

fn set_mount_point(link: &str, target: &str) -> Result<()> {
    let substitute: Vec<u16> = format!(r"\??\{target}").encode_utf16().collect();
    let print: Vec<u16> = target.encode_utf16().collect();
    let (s, p) = (substitute.len() * 2, print.len() * 2);
    // REPARSE_DATA_BUFFER: vị trí và độ dài hai tên, rồi hai tên, mỗi tên kết thúc bằng NUL.
    let mut b: Vec<u16> = vec![0, 0, (8 + s + p + 4) as u16, 0, 0, s as u16, s as u16 + 2, p as u16];
    b.extend(substitute.iter().chain(&[0]).chain(&print).chain(&[0]));
    [b[0], b[1]] = [IO_REPARSE_TAG_MOUNT_POINT as u16, (IO_REPARSE_TAG_MOUNT_POINT >> 16) as u16];
    unsafe {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let h = own(CreateFileW(Wide::new(link).p(), GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, flags, None)?);
        DeviceIoControl(*h, FSCTL_SET_REPARSE_POINT, Some(b.as_ptr().cast()), (b.len() * 2) as u32, None, 0, None, None)
    }
}

pub struct Drives;

impl Volumes for Drives {
    fn get(&self, path: &str) -> Option<VolumeInfo> {
        let d = drive(&full_path(path))?;
        Some(VolumeInfo { ntfs: eq_ci(&d.format, "NTFS"), fixed: d.fixed, free: d.free, root: trim_sep(&d.root).trim_end_matches('\\').into() })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Drive {
    /// Ví dụ `C:\`.
    pub root: String,
    pub label: String,
    pub format: String,
    pub fixed: bool,
    pub total: i64,
    pub free: i64,
}

/// Thông tin ổ chứa đường dẫn này; None nếu ổ không sẵn sàng.
pub fn drive(path: &str) -> Option<Drive> {
    let root = format!("{}\\", path.get(..2).filter(|r| r.ends_with(':'))?);
    let r = Wide::new(&root);
    let (mut label, mut format) = ([0u16; 64], [0u16; 32]);
    let (mut free, mut total) = (0, 0);
    unsafe {
        GetVolumeInformationW(r.p(), Some(&mut label), None, None, None, Some(&mut format)).ok()?;
        GetDiskFreeSpaceExW(r.p(), Some(&mut free), Some(&mut total), None).ok()?;
        let fixed = GetDriveTypeW(r.p()) == 3;
        Some(Drive { label: crate::text(&label), format: crate::text(&format), fixed, total: total as i64, free: free as i64, root })
    }
}

/// Các ổ cố định đang sẵn sàng.
pub fn fixed_drives() -> Vec<Drive> {
    drives(|r| unsafe { GetDriveTypeW(Wide::new(r).p()) } == 3)
}

/// Ổ cố định và ổ cắm ngoài đang đọc được.
pub fn all_drives() -> Vec<Drive> {
    drives(|r| matches!(unsafe { GetDriveTypeW(Wide::new(r).p()) }, 2 | 3))
}

/// Các ổ dữ liệu: ổ cố định nằm trên đĩa thật, khác ổ cài Windows. Bỏ ổ ảo: ổ `subst` trỏ về thư mục của ổ khác
/// (cùng một file hiện hai lần), ổ của Google Drive… (đọc file là tải về).
pub fn data_drives() -> Vec<Drive> {
    let system = crate::sys::system_drive();
    fixed_drives().into_iter().filter(|d| !eq_ci(&d.root, system) && on_disk(&d.root)).collect()
}

/// Ổ này có phải một phân vùng trên đĩa thật không.
pub fn on_disk(root: &str) -> bool {
    use windows::Win32::System::Ioctl::VOLUME_DISK_EXTENTS;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    let device = Wide::new(format!(r"\\.\{}", root.trim_end_matches('\\')));
    let mut extents = VOLUME_DISK_EXTENTS::default();
    let mut got = 0;
    unsafe {
        let Ok(h) = CreateFileW(device.p(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None) else { return false };
        let h = own(h);
        let size = size_of::<VOLUME_DISK_EXTENTS>() as u32;
        match DeviceIoControl(*h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, 0, Some((&raw mut extents).cast()), size, Some(&mut got), None) {
            Ok(()) => extents.NumberOfDiskExtents > 0,
            Err(e) => e.code() == ERROR_MORE_DATA.to_hresult(), // ổ trải trên nhiều đĩa
        }
    }
}

fn drives(wanted: impl Fn(&str) -> bool) -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char)).filter(|r| wanted(r)).filter_map(|r| drive(&r)).collect()
}

/// Copy bằng robocopy: giữ thuộc tính và thời gian, bỏ qua junction bên trong (/XJ).
/// Quyền NTFS kế thừa từ thư mục đích riêng tư, không copy ACL gốc.
pub struct Robocopy;

impl Copier for Robocopy {
    fn copy(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()> {
        robocopy(from, to, &[], ct)
    }
    fn mirror(&self, from: &str, to: &str, ct: &Cancel) -> io::Result<()> {
        robocopy(from, to, &["/PURGE"], ct)
    }
}

fn robocopy(from: &str, to: &str, extra: &[&str], ct: &Cancel) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("robocopy.exe")
        .args([from, to, "/E", "/COPY:DAT", "/DCOPY:DAT", "/XJ", "/R:1", "/W:1", "/MT:4", "/NFL", "/NDL", "/NP", "/NJH"])
        .args(extra)
        // Chép vài chục GB không được làm đứng máy.
        .creation_flags(CREATE_NO_WINDOW | windows::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = io::Read::read_to_end(&mut out, &mut b);
        b
    });
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if ct.is_set() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Đã huỷ"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let out = reader.join().unwrap_or_default();
    match status.code() {
        Some(c) if c < 8 => Ok(()), // mã thoát robocopy >= 8 là có lỗi
        c => {
            let detail = String::from_utf8_lossy(&out);
            let sep = if detail.trim().is_empty() { "" } else { ": " };
            Err(io::Error::other(format!("robocopy lỗi (mã {}){sep}{}", c.unwrap_or(-1), detail.trim())))
        }
    }
}

/// Đặt quyền (và chủ sở hữu, nếu có phần `O:`) theo chuỗi SDDL, bỏ quyền kế thừa từ thư mục cha.
pub fn set_acl(path: &str, sddl: &str) -> Result<()> {
    let sd = SecurityDescriptor::new(sddl)?;
    let (mut present, mut defaulted, mut acl, mut owner) = (false.into(), false.into(), std::ptr::null_mut(), PSID::default());
    unsafe {
        GetSecurityDescriptorDacl(sd.0, &mut present, &mut acl, &mut defaulted)?;
        GetSecurityDescriptorOwner(sd.0, &mut owner, &mut defaulted)?;
        let mut what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if !owner.is_invalid() {
            what |= OWNER_SECURITY_INFORMATION;
        }
        SetNamedSecurityInfoW(Wide::new(path).p(), SE_FILE_OBJECT, what, Some(owner), None, Some(acl), None).ok()
    }
}

pub(crate) struct SecurityDescriptor(pub PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    pub fn new(sddl: &str) -> Result<Self> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(Wide::new(sddl).p(), SDDL_REVISION_1, &mut sd, None)? };
        Ok(SecurityDescriptor(sd))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// File/thư mục do SYSTEM hoặc Administrators sở hữu (người dùng thường không tạo sẵn để giả mạo được).
pub fn owned_by_admin(path: &str) -> bool {
    let (mut owner, mut sd) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    unsafe {
        let r = GetNamedSecurityInfoW(Wide::new(path).p(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, &mut sd);
        let sd = SecurityDescriptor(sd);
        let ok = r.is_ok()
            && (IsWellKnownSid(owner, WinLocalSystemSid).as_bool() || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool());
        drop(sd);
        ok
    }
}

/// Thư mục chỉ người dùng hiện tại, SYSTEM và Administrators truy cập được (data Zalo… là dữ liệu riêng tư).
pub fn ensure_private(path: &str) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    let sid = crate::sys::user_sid().map_err(crate::io)?;
    set_acl(path, &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})")).map_err(crate::io)
}

/// Không cho xoá gốc ổ, thư mục hệ thống/chương trình và các thư mục gốc của người dùng.
pub fn is_protected(path: &str) -> bool {
    let root = full_path(path);
    if trim_sep(&root).len() <= 3 {
        return true;
    }
    let profile = env("USERPROFILE");
    let exact = [parent(&profile).unwrap_or_default(), profile, env("PROGRAMDATA"), env("APPDATA"), env("LOCALAPPDATA")];
    let under = [crate::sys::windows_dir().to_string(), env("ProgramFiles"), env("ProgramFiles(x86)"), env("ProgramW6432")];
    exact.iter().any(|e| !e.is_empty() && same_path(e, path)) || under.iter().any(|u| !u.is_empty() && is_under(path, u))
}

/// Xoá file và Thùng rác thật của Windows.
pub struct Shell;

impl Deleter for Shell {
    fn recycle(&self, path: &str) -> io::Result<()> {
        let from = Wide::double(&full_path(path));
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: from.p(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING).0 as u16,
            ..Default::default()
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 || op.fAnyOperationsAborted.as_bool() {
            return Err(io::Error::other(format!("Không chuyển được vào Thùng rác (mã {rc}): {path}")));
        }
        Ok(())
    }

    fn bin_size(&self) -> i64 {
        let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut i) }.map_or(0, |()| i.i64Size)
    }

    fn empty_bin(&self) -> io::Result<()> {
        match unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) } {
            Err(e) if e.code() != E_UNEXPECTED => Err(crate::io(e)), // E_UNEXPECTED: Thùng rác đã rỗng
            _ => Ok(()),
        }
    }
}

/// Thư mục cá nhân (Desktop, Documents, Downloads…): luật dọn không bao giờ được trỏ thẳng vào.
pub fn personal_folders() -> Vec<String> {
    [&FOLDERID_Desktop, &FOLDERID_Documents, &FOLDERID_Downloads, &FOLDERID_Pictures, &FOLDERID_Music, &FOLDERID_Videos, &FOLDERID_Public]
        .into_iter()
        .filter_map(known_folder)
        .collect()
}

fn known_folder(id: &windows::core::GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

pub fn pictures() -> String {
    known_folder(&FOLDERID_Pictures).unwrap_or_else(|| format!("{}\\Pictures", mw_core::util::env("USERPROFILE")))
}

/// Mở thư mục, file hoặc liên kết bằng app mặc định.
pub fn open(target: &str) -> bool {
    unsafe { ShellExecuteW(None, w!("open"), Wide::new(target).p(), None, None, SW_SHOWNORMAL) }.0 as usize > 32
}

/// Mở chương trình như người dùng nhấp đúp, kèm tham số.
pub fn launch(exe: &str, args: &str) -> bool {
    let dir = parent(exe).filter(|_| exe.contains('\\')).unwrap_or_default();
    let (exe, args, dir) = (Wide::new(exe), Wide::new(args), Wide::new(dir));
    unsafe { ShellExecuteW(None, w!("open"), exe.p(), args.p(), dir.p(), SW_SHOWNORMAL) }.0 as usize > 32
}

/// Chạy chương trình bằng quyền Administrator (Windows hỏi UAC) và chờ xong; trả mã thoát.
/// Người dùng bấm "Không" thì lỗi là [`ERROR_CANCELLED`].
pub fn run_elevated(exe: &str, args: &str) -> Result<u32> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    let (exe, args) = (Wide::new(exe), Wide::new(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: exe.p(),
        lpParameters: args.p(),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteExW(&mut i)?;
        let p = own(i.hProcess);
        WaitForSingleObject(*p, INFINITE);
        let mut code = 0;
        GetExitCodeProcess(*p, &mut code)?;
        Ok(code)
    }
}

/// Mở Explorer và chọn sẵn file này.
pub fn reveal(path: &str) -> bool {
    std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn().is_ok()
}

/// Hộp thoại chọn thư mục của Windows.
pub fn pick_folder(owner: HWND, start: &str) -> Option<String> {
    dialog::<IFileOpenDialog>(&FileOpenDialog, owner, start, FOS_PICKFOLDERS, &[], |_| Ok(()))
}

/// Hộp thoại mở file. `kinds`: (tên hiện, mẫu như "*.png;*.jpg").
pub fn pick_file(owner: HWND, kinds: &[(&str, &str)]) -> Option<String> {
    dialog::<IFileOpenDialog>(&FileOpenDialog, owner, "", FOS_FILEMUSTEXIST, kinds, |_| Ok(()))
}

/// Hộp thoại lưu file.
pub fn pick_save(owner: HWND, folder: &str, name: &str, kinds: &[(&str, &str)]) -> Option<String> {
    dialog::<IFileSaveDialog>(&FileSaveDialog, owner, folder, FOS_OVERWRITEPROMPT, kinds, |d| unsafe {
        d.SetDefaultExtension(Wide::new(kinds[0].1.trim_start_matches("*.")).p())?;
        d.SetFileName(Wide::new(name).p())
    })
}

fn dialog<D: Interface>(class: &windows::core::GUID, owner: HWND, folder: &str, options: FILEOPENDIALOGOPTIONS, kinds: &[(&str, &str)], setup: impl FnOnce(&IFileDialog) -> Result<()>) -> Option<String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    crate::wmi::init_com();
    let texts: Vec<(Wide, Wide)> = kinds.iter().map(|(a, b)| (Wide::new(a), Wide::new(b))).collect();
    let specs: Vec<COMDLG_FILTERSPEC> = texts.iter().map(|(a, b)| COMDLG_FILTERSPEC { pszName: a.p(), pszSpec: b.p() }).collect();
    unsafe {
        let d: IFileDialog = CoCreateInstance::<_, D>(class, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?;
        d.SetOptions(d.GetOptions().ok()? | options | FOS_FORCEFILESYSTEM).ok()?;
        if !specs.is_empty() {
            d.SetFileTypes(&specs).ok()?;
        }
        setup(&d).ok()?;
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(Wide::new(folder).p(), None) {
            let _ = d.SetFolder(&item);
        }
        d.Show((!owner.is_invalid()).then_some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

/// Tên dễ đọc trong thông tin phiên bản của exe ("Google Chrome").
pub fn description(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let file = Wide::new(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(file.p(), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(file.p(), None, size, data.as_mut_ptr().cast()).ok()?;
        let query = |key: &str| {
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            let ok = VerQueryValueW(data.as_ptr().cast(), Wide::new(key).p(), &mut p, &mut len).as_bool();
            (ok && len > 0 && !p.is_null()).then(|| std::slice::from_raw_parts(p.cast::<u16>(), len as usize))
        };
        let lang = query(r"\VarFileInfo\Translation").filter(|t| t.len() >= 2).map(|t| (t[0], t[1]));
        // Vài exe khai sai bảng mã: thử thêm hai bảng hay gặp.
        let tables = lang.into_iter().chain([(0x0409, 0x04b0), (0x0409, 0x04e4)]);
        tables.filter_map(|(l, c)| query(&format!(r"\StringFileInfo\{l:04x}{c:04x}\FileDescription"))).map(|s| crate::text(s).trim().to_string()).find(|s| !s.is_empty())
    }
}
