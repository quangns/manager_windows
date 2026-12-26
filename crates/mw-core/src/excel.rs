//! Đọc thẳng file .xlsx/.xlsm (là file zip chứa XML) để tìm nguyên nhân làm file nặng, không cần mở Excel.
//! Đọc XML dạng luồng nên mở được sheet hàng trăm MB mà không tốn nhiều RAM.
use crate::util::*;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use zip::ZipArchive;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ExcelOptions {
    pub enabled: bool,
    pub heavy_file_mb: i32,
    /// Excel dùng RAM quá ngưỡng này cũng tính là nặng (kể cả khi không biết file nào đang mở).
    pub heavy_working_set_mb: i32,
    pub heavy_cpu_percent: i32,
}

impl Default for ExcelOptions {
    fn default() -> Self {
        ExcelOptions { enabled: true, heavy_file_mb: 30, heavy_working_set_mb: 1500, heavy_cpu_percent: 50 }
    }
}

impl ExcelOptions {
    /// `file`: kích thước file Excel đang mở (None nếu không xác định); `cpu`: CPU trung bình gần đây.
    pub fn is_heavy(&self, file: Option<i64>, ram: i64, cpu: f64) -> bool {
        self.enabled
            && (file.is_some_and(|f| f >= (self.heavy_file_mb as i64) << 20)
                || ram >= (self.heavy_working_set_mb as i64) << 20
                || cpu >= self.heavy_cpu_percent as f64 && ram >= 500 << 20)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SheetStats {
    pub name: String,
    /// Vùng dữ liệu Excel ghi nhận (thẻ dimension), vd. A1:XFD1048576.
    pub dimension: String,
    pub dimension_cells: i64,
    pub cells: i64,
    pub formulas: i64,
    pub volatile: i64,
    pub conditional_formats: i32,
    pub xml_bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

#[derive(Clone, Debug)]
pub struct ExcelSuggestion {
    pub code: &'static str,
    pub severity: Severity,
    pub args: Vec<(&'static str, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct ExcelReport {
    pub path: String,
    pub file_bytes: i64,
    /// false với .xls/.xlsb (định dạng nhị phân, chỉ đưa gợi ý chung).
    pub parsed: bool,
    pub parse_error: Option<String>,
    pub sheets: Vec<SheetStats>,
    pub cell_styles: i64,
    pub shared_strings: i64,
    pub external_links: i32,
    pub pivot_caches: i32,
    pub media_count: i32,
    pub media_bytes: i64,
    pub has_vba: bool,
    /// auto | manual | autoNoTable (thuộc tính calcMode trong workbook.xml).
    pub calc_mode: String,
    pub suggestions: Vec<ExcelSuggestion>,
}

#[derive(Clone, Debug, Default)]
pub struct ExcelEnvironment {
    pub office_64bit: Option<bool>,
    pub free_memory_percent: Option<f64>,
}

pub const LARGE_FILE: i64 = 30 << 20;

type Zip = ZipArchive<BufReader<File>>;

pub fn analyze(path: &str, env: &ExcelEnvironment, ct: &Cancel) -> std::io::Result<ExcelReport> {
    let mut r = ExcelReport { path: path.into(), file_bytes: std::fs::metadata(path)?.len() as i64, calc_mode: "auto".into(), ..Default::default() };
    if matches!(extension(path).as_str(), ".xlsx" | ".xlsm") {
        match parse(path, &mut r, ct) {
            Ok(()) => r.parsed = true,
            Err(e) => r.parse_error = Some(e),
        }
    }
    suggest(&mut r, env);
    Ok(r)
}

fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.as_ref() == name.as_bytes()).and_then(|a| a.unescape_value().ok()).map(|v| v.into_owned())
}

/// Gọi `f` cho từng thẻ mở của một file trong gói; `f` trả false để dừng sớm.
fn each_element(zip: &mut Zip, name: &str, f: &mut dyn FnMut(&BytesStart) -> bool) -> Result<bool, String> {
    let Ok(entry) = zip.by_name(name) else { return Ok(false) };
    let mut xml = Reader::from_reader(BufReader::new(entry));
    let mut buf = vec![];
    loop {
        match xml.read_event_into(&mut buf).map_err(|e| e.to_string())? {
            Event::Start(e) | Event::Empty(e) => {
                if !f(&e) {
                    break;
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(true)
}

fn count_attr(zip: &mut Zip, name: &str, element: &str, attribute: &str) -> Result<i64, String> {
    let mut n = 0;
    each_element(zip, name, &mut |e| {
        let hit = e.local_name().as_ref() == element.as_bytes();
        if hit {
            n = attr(e, attribute).and_then(|v| v.parse().ok()).unwrap_or(0);
        }
        !hit
    })?;
    Ok(n)
}

fn parse(path: &str, r: &mut ExcelReport, ct: &Cancel) -> Result<(), String> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
    let mut rels = HashMap::new();
    each_element(&mut zip, "xl/_rels/workbook.xml.rels", &mut |e| {
        if e.local_name().as_ref() == b"Relationship"
            && let (Some(id), Some(t)) = (attr(e, "Id"), attr(e, "Target"))
        {
            // Target tương đối với thư mục xl/, hoặc tuyệt đối bắt đầu bằng "/".
            rels.insert(id, t.strip_prefix('/').map_or_else(|| format!("xl/{t}"), String::from));
        }
        true
    })?;
    let mut sheets = vec![];
    let found = each_element(&mut zip, "xl/workbook.xml", &mut |e| {
        match e.local_name().as_ref() {
            b"sheet" => {
                let rid = e.attributes().flatten().find(|a| a.key.local_name().as_ref() == b"id" && a.key.prefix().is_some());
                if let Some(t) = rid.and_then(|a| a.unescape_value().ok()).and_then(|id| rels.get(&*id)) {
                    sheets.push((attr(e, "name").unwrap_or_default(), t.clone()));
                }
            }
            b"calcPr" => r.calc_mode = attr(e, "calcMode").unwrap_or_else(|| "auto".into()),
            b"pivotCache" => r.pivot_caches += 1,
            _ => {}
        }
        true
    })?;
    if !found {
        return Err("Thiếu xl/workbook.xml".into());
    }
    for (name, target) in sheets {
        if ct.is_set() {
            return Err("Đã dừng".into());
        }
        if let Ok(entry) = zip.by_name(&target) {
            r.sheets.push(parse_sheet(name, entry.size() as i64, BufReader::with_capacity(64 * 1024, entry))?);
        }
    }
    r.cell_styles = count_attr(&mut zip, "xl/styles.xml", "cellXfs", "count")?;
    r.shared_strings = count_attr(&mut zip, "xl/sharedStrings.xml", "sst", "uniqueCount")?;
    let mut pivot_files = 0;
    for i in 0..zip.len() {
        let Ok(e) = zip.by_index_raw(i) else { continue };
        let n = e.name();
        if starts_with_ci(n, "xl/externalLinks/externalLink") {
            r.external_links += 1;
        } else if starts_with_ci(n, "xl/media/") {
            r.media_count += 1;
            r.media_bytes += e.size() as i64;
        } else if eq_ci(n, "xl/vbaProject.bin") {
            r.has_vba = true;
        } else if starts_with_ci(n, "xl/pivotCache/pivotCacheDefinition") {
            pivot_files += 1;
        }
    }
    if r.pivot_caches == 0 {
        r.pivot_caches = pivot_files;
    }
    Ok(())
}

fn parse_sheet(name: String, xml_bytes: i64, input: impl BufRead) -> Result<SheetStats, String> {
    let mut s = SheetStats { name, xml_bytes, ..Default::default() };
    let mut xml = Reader::from_reader(input);
    let mut buf = vec![];
    let (mut in_formula, mut text) = (false, String::new());
    loop {
        let ev = xml.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        let empty = matches!(ev, Event::Empty(_));
        match ev {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"dimension" => {
                    s.dimension = attr(&e, "ref").unwrap_or_default();
                    s.dimension_cells = cells_in_range(&s.dimension);
                }
                b"c" => s.cells += 1,
                b"f" => {
                    s.formulas += 1;
                    in_formula = !empty;
                    text.clear();
                }
                b"conditionalFormatting" => s.conditional_formats += 1,
                _ => {}
            },
            Event::Text(t) if in_formula => text.push_str(&String::from_utf8_lossy(&t)),
            Event::End(e) if in_formula && e.local_name().as_ref() == b"f" => {
                in_formula = false;
                s.volatile += is_volatile(&text) as i64;
            }
            Event::Eof => return Ok(s),
            _ => {}
        }
        buf.clear();
    }
}

/// Công thức có hàm tính lại mỗi lần sửa bất kỳ ô nào.
fn is_volatile(formula: &str) -> bool {
    const F: [&str; 8] = ["INDIRECT", "OFFSET", "NOW", "TODAY", "RAND", "RANDBETWEEN", "CELL", "INFO"];
    let mut word = String::new();
    let mut spaced = false;
    for c in formula.chars() {
        if c == '(' && F.contains(&word.as_str()) {
            return true;
        }
        if c.is_whitespace() {
            spaced = true;
        } else if c.is_alphanumeric() || c == '_' {
            if spaced {
                word.clear();
            }
            spaced = false;
            word.extend(c.to_uppercase());
        } else {
            word.clear();
            spaced = false;
        }
    }
    false
}

pub fn cells_in_range(range: &str) -> i64 {
    fn cell(s: &str) -> Option<(i64, i64)> {
        let s = s.replace('$', "");
        let i = s.find(|c: char| c.is_ascii_digit()).filter(|i| *i > 0)?;
        let col = s[..i].chars().try_fold(0, |n, c| c.is_ascii_uppercase().then(|| n * 26 + (c as i64 - 'A' as i64 + 1)))?;
        Some((col, s[i..].parse().ok()?))
    }
    let mut p = range.split(':');
    let Some(a) = p.next().and_then(cell) else { return 0 };
    let Some(b) = p.next().map_or(Some(a), cell) else { return 0 };
    ((b.0 - a.0).abs() + 1) * ((b.1 - a.1).abs() + 1)
}

fn suggest(r: &mut ExcelReport, env: &ExcelEnvironment) {
    use Severity::*;
    let mut s: Vec<ExcelSuggestion> = vec![];
    let mut add = |code, severity, args: Vec<(&'static str, String)>| s.push(ExcelSuggestion { code, severity, args });
    let mb = |b: i64| trim_num(b as f64 / 1048576.0, 1);
    let large = r.file_bytes >= LARGE_FILE;
    if env.office_64bit == Some(false) && large {
        add("Office32Bit", Critical, vec![]);
    }
    if let Some(p) = env.free_memory_percent.filter(|p| *p < 15.0) {
        add("LowMemory", Critical, vec![("percent", format!("{p:.0}"))]);
    }
    let ext = extension(&r.path);
    if (large && ext == ".xlsx") || ext == ".xlsm" {
        add("SaveAsXlsb", Warning, vec![("size", mb(r.file_bytes))]);
    }
    if ext == ".xls" {
        add("OldXlsFormat", Warning, vec![]);
    }
    for sh in &r.sheets {
        // Vùng dữ liệu lớn gấp nhiều lần số ô thực có: thường do định dạng cả cột/dòng hoặc xoá dữ liệu nhưng giữ định dạng.
        if sh.dimension_cells > 1_000_000 && sh.dimension_cells > sh.cells * 20 {
            add("GhostUsedRange", Warning, vec![("sheet", sh.name.clone()), ("range", sh.dimension.clone())]);
        }
        if sh.conditional_formats > 50 {
            add("ManyConditionalFormats", Warning, vec![("sheet", sh.name.clone()), ("count", sh.conditional_formats.to_string())]);
        }
    }
    let volatile: i64 = r.sheets.iter().map(|x| x.volatile).sum();
    if volatile > 100 {
        add("VolatileFormulas", Warning, vec![("count", volatile.to_string())]);
    }
    let formulas: i64 = r.sheets.iter().map(|x| x.formulas).sum();
    if formulas > 100_000 && r.calc_mode != "manual" {
        add("ManualCalculation", Warning, vec![("count", formulas.to_string())]);
    }
    if r.cell_styles > 4000 {
        add("TooManyStyles", Warning, vec![("count", r.cell_styles.to_string())]);
    }
    if r.external_links > 0 {
        add("ExternalLinks", Warning, vec![("count", r.external_links.to_string())]);
    }
    if r.media_bytes > 10 << 20 {
        add("LargeImages", Warning, vec![("count", r.media_count.to_string()), ("size", mb(r.media_bytes))]);
    }
    if r.pivot_caches > 3 {
        add("ManyPivotCaches", Info, vec![("count", r.pivot_caches.to_string())]);
    }
    if r.sheets.iter().map(|x| x.cells).sum::<i64>() > 5_000_000 {
        add("UsePowerQuery", Info, vec![]);
    }
    // Gợi ý chung luôn có.
    add("DisableAddins", Info, vec![]);
    add("DisableHardwareAcceleration", Info, vec![]);
    r.suggestions = s;
}

/// Đọc cả một file nhỏ trong gói (chỉ dùng cho test).
#[doc(hidden)]
pub fn read_entry(path: &str, name: &str) -> Option<String> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path).ok()?)).ok()?;
    let mut s = String::new();
    zip.by_name(name).ok()?.read_to_string(&mut s).ok()?;
    Some(s)
}
