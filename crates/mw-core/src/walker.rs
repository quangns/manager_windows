//! Duyệt cây thư mục KHÔNG đi theo reparse point (junction/symlink). Quan trọng vì sau khi chuyển data app sang ổ
//! khác, junction trong AppData trỏ tới data thật: đi theo nó là có thể xoá nhầm.
use crate::Utc;
use crate::util::Cancel;
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub size: i64,
    pub modified: Utc,
    pub accessed: Utc,
    pub created: Utc,
}

pub fn is_reparse(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.file_type().is_symlink()
    }
}

/// Mục này là thư mục (kể cả junction/symlink thư mục trên Windows, dù đích không còn).
pub fn is_dir_entry(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x10 != 0
    }
    #[cfg(not(windows))]
    {
        m.is_dir()
    }
}

fn time(t: io::Result<std::time::SystemTime>) -> Utc {
    t.map(Utc::from).unwrap_or_default()
}

impl FileEntry {
    pub fn new(path: String, m: &Metadata) -> Self {
        FileEntry { path, size: m.len() as i64, modified: time(m.modified()), accessed: time(m.accessed()), created: time(m.created()) }
    }
}

/// Mọi file dưới `root`. `skip` nhận đường dẫn thư mục con, trả true để bỏ qua cả nhánh.
pub fn for_each_file(root: &str, recursive: bool, skip: &dyn Fn(&Path) -> bool, ct: &Cancel, f: &mut dyn FnMut(FileEntry)) {
    match fs::symlink_metadata(root) {
        Ok(m) if m.is_dir() && !is_reparse(&m) => {}
        _ => return,
    }
    let mut stack = vec![Path::new(root).to_path_buf()];
    while let Some(dir) = stack.pop() {
        if ct.is_set() {
            return;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if is_reparse(&m) {
                continue;
            }
            if m.is_dir() {
                let p = e.path();
                if recursive && !skip(&p) {
                    stack.push(p);
                }
            } else {
                f(FileEntry::new(e.path().to_string_lossy().into_owned(), &m));
            }
        }
    }
}

pub fn files(root: &str, ct: &Cancel) -> Vec<FileEntry> {
    let mut v = Vec::new();
    for_each_file(root, true, &|_| false, ct, &mut |f| v.push(f));
    v
}

/// Thư mục con trực tiếp (không phải reparse point).
pub fn directories(root: &str) -> Vec<String> {
    let Ok(rd) = fs::read_dir(root) else { return vec![] };
    rd.flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && !is_reparse(&m)))
        .map(|e| e.path().to_string_lossy().into_owned())
        .collect()
}

/// (tổng byte, số file).
pub fn measure(root: &str, ct: &Cancel) -> (i64, i64) {
    let (mut bytes, mut files) = (0, 0);
    for_each_file(root, true, &|_| false, ct, &mut |f| {
        bytes += f.size;
        files += 1;
    });
    (bytes, files)
}

pub fn clear_readonly(path: &Path, m: &Metadata) {
    let mut p = m.permissions();
    if p.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        let _ = fs::set_permissions(path, p);
    }
}

/// Gỡ một liên kết thư mục mà không đụng nội dung đích.
pub fn remove_link(path: &Path) -> io::Result<()> {
    if cfg!(windows) { fs::remove_dir(path) } else { fs::remove_file(path) }
}

/// Xoá cả cây thư mục, gặp reparse point thì chỉ gỡ liên kết chứ không xoá nội dung đích.
pub fn delete_tree(root: &str) -> io::Result<()> {
    fn go(dir: &Path) -> io::Result<()> {
        let m = fs::symlink_metadata(dir)?;
        if is_reparse(&m) {
            return remove_link(dir);
        }
        for e in fs::read_dir(dir)? {
            let e = e?;
            let (m, p) = (e.metadata()?, e.path());
            if is_dir_entry(&m) {
                go(&p)?;
            } else {
                clear_readonly(&p, &m);
                fs::remove_file(&p)?;
            }
        }
        clear_readonly(dir, &m);
        fs::remove_dir(dir)
    }
    if fs::symlink_metadata(root).is_err() { Ok(()) } else { go(Path::new(root)) }
}
