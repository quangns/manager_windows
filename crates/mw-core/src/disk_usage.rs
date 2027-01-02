//! Quét dung lượng kiểu TreeSize: cộng dồn kích thước file theo cây thư mục, xếp từ lớn đến bé.
//! Quét song song các nhánh gần gốc, không đi theo junction/symlink, bỏ qua thư mục không có quyền.
use crate::Utc;
use crate::util::{Cancel, full_path, join};
use crate::walker::{is_dir_entry, is_reparse};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::{self, Metadata};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};

/// Một thư mục trong cây dung lượng. Chỉ lưu thư mục và tên ngắn (đường dẫn ghép từ gốc) để quét cả ổ vẫn nhẹ RAM.
#[derive(Clone, Debug, Default)]
pub struct DirNode {
    pub name: Box<str>,
    /// Tổng dung lượng cả cây con (byte, theo kích thước file).
    pub size: i64,
    /// Dung lượng các file nằm trực tiếp trong thư mục.
    pub files_size: i64,
    pub direct_files: u32,
    /// Số file / thư mục con của cả cây con.
    pub file_count: u32,
    pub dir_count: u32,
    /// Lần sửa mới nhất (Unix giây) của file bất kỳ trong cây con; 0 = không có file.
    pub modified: i64,
    /// Junction/symlink: không đi vào (tránh đếm trùng, vd. data đã chuyển ổ bằng tab Chuyển data).
    pub is_link: bool,
    /// Không có quyền đọc thư mục này.
    pub denied: bool,
    /// Thư mục con, đã xếp từ lớn đến bé.
    pub children: Vec<DirNode>,
}

impl DirNode {
    /// Nút theo dãy chỉ số từ gốc.
    pub fn at(&self, path: &[usize]) -> Option<&DirNode> {
        path.iter().try_fold(self, |n, i| n.children.get(*i))
    }

    fn subtract(&mut self, bytes: i64, files: u32, dirs: u32) {
        self.size = (self.size - bytes).max(0);
        self.file_count = self.file_count.saturating_sub(files);
        self.dir_count = self.dir_count.saturating_sub(dirs);
    }

    /// Bỏ thư mục ở `path` (vừa bị xoá), trừ dung lượng lên tới gốc.
    pub fn remove(&mut self, path: &[usize]) -> Option<DirNode> {
        let (&last, up) = path.split_last()?;
        let gone = {
            let mut n = &mut *self;
            for i in up {
                n = n.children.get_mut(*i)?;
            }
            if last >= n.children.len() {
                return None;
            }
            n.children.remove(last)
        };
        self.subtract_along(up, gone.size, gone.file_count, gone.dir_count + 1);
        Some(gone)
    }

    /// Một file nằm trực tiếp trong thư mục ở `path` vừa bị xoá.
    pub fn remove_file(&mut self, path: &[usize], bytes: i64) {
        self.subtract_along(path, bytes, 1, 0);
        let mut n = self;
        for i in path {
            let Some(c) = n.children.get_mut(*i) else { return };
            n = c;
        }
        n.files_size = (n.files_size - bytes).max(0);
        n.direct_files = n.direct_files.saturating_sub(1);
    }

    fn subtract_along(&mut self, path: &[usize], bytes: i64, files: u32, dirs: u32) {
        let mut n = self;
        n.subtract(bytes, files, dirs);
        for i in path {
            let Some(c) = n.children.get_mut(*i) else { return };
            c.subtract(bytes, files, dirs);
            n = c;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BigFile {
    pub size: i64,
    pub path: String,
    pub modified: Utc,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub files: i64,
    pub dirs: i64,
    pub bytes: i64,
    pub current: String,
}

#[derive(Clone, Debug, Default)]
pub struct DiskUsage {
    pub root: DirNode,
    pub root_path: String,
    /// File lớn nhất, xếp từ lớn đến bé.
    pub top_files: Vec<BigFile>,
    /// Số thư mục không đọc được (thiếu quyền, đang bị xoá…).
    pub errors: i64,
    /// File chỉ nằm trên mây (OneDrive "Files On-Demand"…): không tính dung lượng vì không chiếm ổ.
    pub cloud_only: i64,
    pub seconds: f64,
    pub cancelled: bool,
}

impl DiskUsage {
    /// Đường dẫn đầy đủ của nút theo dãy chỉ số.
    pub fn full_path(&self, path: &[usize]) -> String {
        let mut s = self.root_path.clone();
        let mut n = &self.root;
        for i in path {
            let Some(c) = n.children.get(*i) else { break };
            s = join(&s, &c.name);
            n = c;
        }
        s
    }
}

/// Số liệu đang quét, đọc được từ luồng khác để vẽ tiến độ.
#[derive(Default)]
pub struct Scanner {
    files: AtomicI64,
    dirs: AtomicI64,
    bytes: AtomicI64,
    cloud: AtomicI64,
    errors: AtomicI64,
    threshold: AtomicI64,
    workers: AtomicUsize,
    current: Mutex<String>,
    top: Mutex<BinaryHeap<Reverse<BigFile>>>,
    top_count: usize,
    pub cancel: Cancel,
    /// Gọi ở đầu mỗi luồng quét (để hạ ưu tiên luồng).
    pub on_thread: Option<fn()>,
}

fn attributes(m: &Metadata) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        0
    }
}

/// RECALL_ON_DATA_ACCESS | RECALL_ON_OPEN | OFFLINE.
const CLOUD_ONLY: u32 = 0x0040_0000 | 0x0004_0000 | 0x1000;

fn size_of(m: &Metadata) -> i64 {
    if attributes(m) & CLOUD_ONLY != 0 || is_reparse(m) { 0 } else { m.len() as i64 }
}

impl Scanner {
    pub fn new(top_count: usize, cancel: Cancel) -> Self {
        Scanner { top_count, cancel, threshold: AtomicI64::new(-1), ..Default::default() }
    }

    pub fn progress(&self) -> Progress {
        Progress {
            files: self.files.load(Relaxed),
            dirs: self.dirs.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            current: self.current.lock().unwrap().clone(),
        }
    }

    pub fn scan(&self, root: &str) -> DiskUsage {
        self.on_thread.inspect(|f| f());
        let started = std::time::Instant::now();
        let root_path = full_path(root);
        let mut node = DirNode { name: root_path.as_str().into(), ..Default::default() };
        self.scan_dir(&mut node, &root_path, 0);
        let mut top: Vec<BigFile> = self.top.lock().unwrap().drain().map(|r| r.0).collect();
        top.sort_by_key(|x| std::cmp::Reverse(x.size));
        DiskUsage {
            root: node,
            root_path,
            top_files: top,
            errors: self.errors.load(Relaxed),
            cloud_only: self.cloud.load(Relaxed),
            seconds: started.elapsed().as_secs_f64(),
            cancelled: self.cancel.is_set(),
        }
    }

    fn offer(&self, path: String, size: i64, m: &Metadata) {
        if self.top_count == 0 {
            return;
        }
        let modified = m.modified().map(Utc::from).unwrap_or_default();
        let mut top = self.top.lock().unwrap();
        top.push(Reverse(BigFile { size, path, modified }));
        if top.len() > self.top_count {
            top.pop();
        }
        if top.len() >= self.top_count {
            self.threshold.store(top.peek().map_or(-1, |r| r.0.size), Relaxed);
        }
    }

    fn scan_dir(&self, node: &mut DirNode, path: &str, depth: usize) {
        if self.cancel.is_set() {
            return;
        }
        if depth < 4
            && let Ok(mut c) = self.current.try_lock()
        {
            path.clone_into(&mut c);
        }
        match fs::read_dir(path) {
            Err(_) => {
                node.denied = true;
                self.errors.fetch_add(1, Relaxed);
            }
            Ok(rd) => {
                for e in rd.flatten() {
                    let Ok(m) = e.metadata() else { continue };
                    if is_dir_entry(&m) {
                        let name = e.file_name().to_string_lossy().into_owned().into_boxed_str();
                        node.children.push(DirNode { name, is_link: is_reparse(&m), ..Default::default() });
                        continue;
                    }
                    node.direct_files += 1;
                    if attributes(&m) & CLOUD_ONLY != 0 {
                        self.cloud.fetch_add(1, Relaxed);
                    }
                    let size = size_of(&m);
                    node.files_size += size;
                    node.modified = node.modified.max(m.modified().map(|t| Utc::from(t).timestamp()).unwrap_or(0));
                    if size > self.threshold.load(Relaxed) {
                        self.offer(e.path().to_string_lossy().into_owned(), size, &m);
                    }
                }
            }
        }
        self.files.fetch_add(node.direct_files as i64, Relaxed);
        self.bytes.fetch_add(node.files_size, Relaxed);
        self.dirs.fetch_add(node.children.len() as i64, Relaxed);
        self.scan_children(node, path, depth);
        node.size = node.files_size + node.children.iter().map(|c| c.size).sum::<i64>();
        node.file_count = node.direct_files + node.children.iter().map(|c| c.file_count).sum::<u32>();
        node.dir_count = node.children.len() as u32 + node.children.iter().map(|c| c.dir_count).sum::<u32>();
        node.modified = node.children.iter().map(|c| c.modified).fold(node.modified, i64::max);
        node.children.sort_by_key(|x| std::cmp::Reverse(x.size));
        node.children.shrink_to_fit();
    }

    fn scan_children(&self, node: &mut DirNode, path: &str, depth: usize) {
        let mut todo: Vec<&mut DirNode> = node.children.iter_mut().filter(|c| !c.is_link).collect();
        let max = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        // Nhánh gần gốc: chia cho vài luồng, tổng số luồng phụ không vượt số nhân CPU.
        if depth < 3 && todo.len() > 1 && self.workers.load(Relaxed) < max {
            let queue = Mutex::new(todo.into_iter());
            let work = || {
                loop {
                    let next = queue.lock().unwrap().next();
                    let Some(c) = next else { break };
                    let p = join(path, &c.name);
                    self.scan_dir(c, &p, depth + 1);
                }
            };
            std::thread::scope(|s| {
                for _ in 1..max {
                    if self.workers.fetch_add(1, Relaxed) >= max {
                        self.workers.fetch_sub(1, Relaxed);
                        break;
                    }
                    s.spawn(|| {
                        self.on_thread.inspect(|f| f());
                        work();
                        self.workers.fetch_sub(1, Relaxed);
                    });
                }
                work();
            });
        } else {
            for c in &mut todo {
                let p = join(path, &c.name);
                self.scan_dir(c, &p, depth + 1);
            }
        }
    }
}

/// Đọc các file nằm trực tiếp trong thư mục (khi mở rộng một nút trên giao diện), lớn đến bé.
pub fn list_files(dir: &str) -> Vec<BigFile> {
    let mut v: Vec<BigFile> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| !is_dir_entry(m))?;
            Some(BigFile { size: size_of(&m), path: e.path().to_string_lossy().into_owned(), modified: m.modified().map(Utc::from).unwrap_or_default() })
        })
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.size));
    v
}
