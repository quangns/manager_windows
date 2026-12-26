//! Đồ nghề chung của các trang: việc nền, bảng, trạng thái bận, ô chữ.
use super::{Cell, Col, Row, Table};
use mw_core::log;
use slint::{Model, ModelNotify, ModelRc, ModelTracker, SharedString, VecModel};
use std::any::Any;
use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

type Done = Box<dyn FnOnce(Box<dyn Any + Send>)>;

thread_local! {
    static WAITING: RefCell<HashMap<u64, Done>> = Default::default();
    static NEXT: StdCell<u64> = const { StdCell::new(1) };
}

/// Chạy `job` ở luồng nền rồi đưa kết quả về luồng giao diện.
pub fn work<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let id = NEXT.replace(NEXT.get() + 1);
    WAITING.with_borrow_mut(|w| w.insert(id, Box::new(move |r| done(*r.downcast::<T>().expect("đúng kiểu kết quả")))));
    let run = move || {
        let r = job();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(f) = WAITING.with_borrow_mut(|w| w.remove(&id)) {
                f(Box::new(r));
            }
        });
    };
    if let Err(e) = std::thread::Builder::new().name("viec-nen".into()).spawn(run) {
        log::error("ui", e);
    }
}

/// Báo tiến độ từ luồng nền: `f` chạy trên luồng giao diện.
pub fn on_ui(f: impl FnOnce() + Send + 'static) {
    let _ = slint::invoke_from_event_loop(f);
}

/// Thay nội dung model mà chỉ đụng vào dòng có đổi, để danh sách không nhảy về đầu khi cập nhật.
pub fn sync<T: Clone + PartialEq + 'static>(m: &VecModel<T>, new: Vec<T>) {
    let old = m.row_count();
    let n = new.len();
    for (i, v) in new.into_iter().enumerate() {
        if i >= old {
            m.push(v);
        } else if m.row_data(i).as_ref() != Some(&v) {
            m.set_row_data(i, v);
        }
    }
    for i in (n..old).rev() {
        m.remove(i);
    }
}

pub fn list<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

pub fn strings<S: Into<SharedString>>(v: impl IntoIterator<Item = S>) -> ModelRc<SharedString> {
    list(v.into_iter().map(Into::into).collect())
}

/// Mỗi dòng một mục, bỏ dòng trống.
pub fn lines(s: &str) -> Vec<String> {
    s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

pub mod tone {
    pub const NORMAL: i32 = 0;
    pub const MUTED: i32 = 1;
    pub const GOOD: i32 = 2;
    pub const WARN: i32 = 3;
    pub const CRITICAL: i32 = 4;
    pub const ACCENT: i32 = 5;
}

// ---------- Ô trong bảng ----------

pub fn txt(s: impl Into<SharedString>) -> Cell {
    Cell { text: s.into(), ..Default::default() }
}

pub fn num(s: impl Into<SharedString>) -> Cell {
    Cell { kind: 1, ..txt(s) }
}

pub fn badge(s: impl Into<SharedString>, tone: i32, icon: &str) -> Cell {
    Cell { kind: 2, tone, icon: icon.into(), ..txt(s) }
}

pub fn links(labels: &[&str]) -> Cell {
    let at = |i: usize| labels.get(i).copied().unwrap_or_default().into();
    Cell { kind: 3, link2: at(1), link3: at(2), ..txt(at(0)) }
}

pub fn check(on: bool) -> Cell {
    Cell { kind: 4, on, ..Default::default() }
}

pub fn bar(value: f64, s: impl Into<SharedString>) -> Cell {
    Cell { kind: 5, value: value as f32, tone: tone::ACCENT, ..txt(s) }
}

/// Nút của cây: `arrow` rỗng nghĩa là không mở được.
pub fn node(depth: usize, arrow: &str, icon: &str, tone: i32, s: impl Into<SharedString>) -> Cell {
    Cell { kind: 7, indent: depth as i32, link2: arrow.into(), icon: icon.into(), tone, ..txt(s) }
}

/// Ô chọn; các mục nằm ở `choices` của bảng.
pub fn choice(index: usize) -> Cell {
    Cell { kind: 8, indent: index as i32, ..Default::default() }
}

/// Thanh tỉ lệ kiểu biểu đồ (không nền).
pub fn share(value: f64, s: impl Into<SharedString>) -> Cell {
    Cell { on: true, ..bar(value, s) }
}

impl Cell {
    pub fn sub(self, s: impl Into<SharedString>) -> Self {
        Cell { sub: s.into(), ..self }
    }
    pub fn tone(self, tone: i32) -> Self {
        Cell { tone, ..self }
    }
    pub fn tip(self, s: impl Into<SharedString>) -> Self {
        Cell { tip: s.into(), ..self }
    }
    /// Biểu tượng theo màu `tone`, chữ vẫn màu thường.
    pub fn mark(self, icon: &str, tone: i32) -> Self {
        Cell { kind: 6, icon: icon.into(), tone, ..self }
    }
}

// ---------- Bảng ----------

pub struct Column {
    key: &'static str,
    width: f32,
    weight: f32,
    right: bool,
    sortable: bool,
}

/// Cột rộng cố định.
pub const fn fixed(key: &'static str, width: f32) -> Column {
    Column { key, width, weight: 0.0, right: false, sortable: false }
}

/// Cột chia phần chỗ còn lại theo tỉ lệ.
pub const fn flex(key: &'static str, weight: f32) -> Column {
    Column { key, width: 0.0, weight, right: false, sortable: false }
}

impl Column {
    pub const fn right(self) -> Self {
        Column { right: true, ..self }
    }
    pub const fn sort(self) -> Self {
        Column { sortable: true, ..self }
    }
}

#[derive(Clone, PartialEq)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub selected: bool,
    pub dim: bool,
}

impl From<Vec<Cell>> for Line {
    fn from(cells: Vec<Cell>) -> Self {
        Line { cells, selected: false, dim: false }
    }
}

impl From<Line> for Row {
    fn from(l: Line) -> Self {
        Row { cells: list(l.cells), selected: l.selected, dim: l.dim }
    }
}

type Make = Box<dyn Fn(usize) -> Line>;

/// Bảng có thể vài chục nghìn dòng: chỉ dựng dòng đang nhìn thấy.
#[derive(Default)]
pub struct Big {
    count: StdCell<usize>,
    make: RefCell<Option<Make>>,
    notify: ModelNotify,
}

impl Model for Big {
    type Data = Row;
    fn row_count(&self) -> usize {
        self.count.get()
    }
    fn row_data(&self, i: usize) -> Option<Row> {
        (i < self.count.get()).then(|| self.make.borrow().as_ref().map(|m| m(i).into())).flatten()
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

impl Big {
    /// `make` dựng dòng thứ i từ dữ liệu của trang.
    pub fn new(make: impl Fn(usize) -> Line + 'static) -> Rc<Self> {
        Rc::new(Big { make: RefCell::new(Some(Box::new(make))), ..Default::default() })
    }
    pub fn reset(&self, count: usize) {
        self.count.set(count);
        self.notify.reset();
    }
    pub fn touch(&self, i: usize) {
        self.notify.row_changed(i);
    }
    /// Nội dung đổi nhưng số dòng giữ nguyên: không làm mất vị trí cuộn.
    pub fn touch_all(&self) {
        (0..self.count.get()).for_each(|i| self.notify.row_changed(i));
    }
}

/// Bảng phía Rust: nhớ nội dung đang hiện để lần cập nhật sau chỉ đổi dòng thật sự khác.
pub struct Grid {
    columns: Vec<Column>,
    rows: Rc<VecModel<Row>>,
    shown: RefCell<Vec<Line>>,
    /// (cột đang sắp xếp, giảm dần)
    pub order: StdCell<(usize, bool)>,
}

impl Grid {
    pub fn new(columns: Vec<Column>, order: (usize, bool)) -> Self {
        Grid { columns, rows: Default::default(), shown: Default::default(), order: StdCell::new(order) }
    }

    /// Dữ liệu cho phần giao diện; gọi lại khi đổi ngôn ngữ hoặc đổi cột sắp xếp.
    pub fn data(&self) -> Table {
        self.data_of(self.rows.clone())
    }

    pub fn data_of(&self, rows: Rc<impl Model<Data = Row> + 'static>) -> Table {
        let (by, desc) = self.order.get();
        let cols = self.columns.iter().enumerate().map(|(i, c)| Col {
            title: if c.key.is_empty() { Default::default() } else { mw_core::i18n::t(c.key).into() },
            width: c.width,
            weight: c.weight,
            right: c.right,
            sort: if !c.sortable { 0 } else if i != by { 1 } else { 2 + desc as i32 },
        });
        Table {
            cols: list(cols.collect()),
            rows: rows.into(),
            fixed: self.columns.iter().map(|c| c.width).sum(),
            weights: self.columns.iter().map(|c| c.weight).sum(),
        }
    }

    /// Bấm tiêu đề cột: đổi chiều nếu đang sắp theo cột đó, không thì sắp theo cột mới.
    pub fn sort_by(&self, col: usize) {
        let (by, desc) = self.order.get();
        let first_desc = self.columns.get(col).is_some_and(|c| c.right);
        self.order.set(if by == col { (col, !desc) } else { (col, first_desc) });
    }

    pub fn set(&self, new: Vec<Line>) {
        let mut old = self.shown.borrow_mut();
        for (i, l) in new.iter().enumerate() {
            if old.get(i) == Some(l) {
                continue;
            }
            let row = Row::from(l.clone());
            if i < old.len() { self.rows.set_row_data(i, row) } else { self.rows.push(row) }
        }
        for i in (new.len()..old.len()).rev() {
            self.rows.remove(i);
        }
        *old = new;
    }
}
