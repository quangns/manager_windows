//! Truy vấn và gọi hàm WMI gọn nhẹ.
use crate::Result;
use std::collections::HashMap;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::*;
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, HSTRING, Interface};

/// Bật COM cho luồng hiện tại (gọi nhiều lần vô hại).
pub fn init_com() {
    thread_local!(static DONE: () = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // Đã đặt mức bảo mật rồi thì lệnh này báo lỗi, bỏ qua.
        let _ = CoInitializeSecurity(None, -1, None, None, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE, None);
    });
    DONE.with(|()| ());
}

#[derive(Clone, Debug)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Str(String),
}

/// Một dòng kết quả: tên cột → giá trị.
pub struct Row(HashMap<&'static str, Value>);

impl Row {
    pub fn str(&self, name: &str) -> Option<String> {
        let s = match self.0.get(name)? {
            Value::Str(s) => s.trim().to_string(),
            Value::Int(i) => i.to_string(),
            Value::Bool(b) => b.to_string(),
        };
        (!s.is_empty()).then_some(s)
    }
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.0.get(name)? {
            Value::Int(i) => Some(*i),
            Value::Bool(b) => Some(*b as i64),
            Value::Str(s) => s.trim().parse().ok(), // số 64 bit trong WMI là chuỗi
        }
    }
    pub fn bool(&self, name: &str) -> Option<bool> {
        self.int(name).map(|v| v != 0)
    }
    /// Thời gian CIM "yyyyMMddHHmmss.ffffff+phút" → giờ máy.
    pub fn date(&self, name: &str) -> Option<chrono::NaiveDateTime> {
        chrono::NaiveDateTime::parse_from_str(self.str(name)?.get(..14)?, "%Y%m%d%H%M%S").ok()
    }
}

fn connect(scope: &str) -> Result<IWbemServices> {
    init_com();
    unsafe {
        let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let b = BSTR::new();
        let s = loc.ConnectServer(&BSTR::from(scope), &b, &b, &b, 0, &b, None)?;
        // 10 = WINNT, 0 = không uỷ quyền tên miền.
        CoSetProxyBlanket(&s, 10, 0, None, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
        Ok(s)
    }
}

/// Chạy truy vấn `SELECT cột FROM lớp`. Lỗi hoặc quá 15 giây thì trả phần đã đọc được.
pub fn query(scope: &str, columns: &[&'static str], class: &str) -> Vec<Row> {
    let wql = format!("SELECT {} FROM {class}", columns.join(", "));
    let mut out = vec![];
    let _ = (|| -> Result<()> {
        let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        let rows = unsafe { connect(scope)?.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None)? };
        while let Some(o) = next(&rows, 15_000) {
            out.push(row(&o, columns));
        }
        Ok(())
    })();
    out
}

fn row(o: &IWbemClassObject, columns: &[&'static str]) -> Row {
    Row(columns.iter().filter_map(|c| Some((*c, get(o, c)?))).collect())
}

/// Gọi hàm không tham số của đối tượng đầu tiên khớp `wql`, đợi tới khi xong.
/// Trả mã `ReturnValue` và các cột của đối tượng nằm trong tham số ra `out`.
pub fn call(scope: &str, wql: &str, method: &str, out: &str, columns: &[&'static str]) -> Result<(u32, Row)> {
    let services = connect(scope)?;
    let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
    unsafe {
        let rows = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None)?;
        let missing = || windows::core::Error::from_hresult(windows::core::HRESULT(WBEM_E_NOT_FOUND.0));
        let Some(Value::Str(path)) = next(&rows, 15_000).and_then(|o| get(&o, "__RELPATH")) else { return Err(missing()) };
        let mut result = None;
        services.ExecMethod(&BSTR::from(path), &BSTR::from(method), Default::default(), None, None, Some(&mut result), None)?;
        let result = result.ok_or_else(missing)?;
        let code = match get(&result, "ReturnValue") {
            Some(Value::Int(c)) => c as u32,
            _ => return Err(missing()),
        };
        let mut v = VARIANT::default();
        let _ = result.Get(&HSTRING::from(out), 0, &mut v, None, None);
        let inner = if v.vt() == VT_UNKNOWN { v.Anonymous.Anonymous.Anonymous.punkVal.as_ref().and_then(|u| u.cast::<IWbemClassObject>().ok()) } else { None };
        Ok((code, inner.map_or_else(|| Row(HashMap::new()), |o| row(&o, columns))))
    }
}

fn next(rows: &IEnumWbemClassObject, ms: i32) -> Option<IWbemClassObject> {
    let (mut one, mut n) = ([None], 0);
    unsafe { rows.Next(ms, &mut one, &mut n) }.ok().ok()?;
    one[0].take()
}

/// Đọc thẳng các kiểu WMI hay dùng; mảng và kiểu khác coi như không có.
fn get(o: &IWbemClassObject, name: &str) -> Option<Value> {
    let mut v = VARIANT::default();
    unsafe {
        o.Get(&HSTRING::from(name), 0, &mut v, None, None).ok()?;
        let d = &v.Anonymous.Anonymous.Anonymous;
        Some(match v.vt() {
            VT_BSTR => Value::Str(d.bstrVal.to_string()),
            VT_BOOL => Value::Bool(d.boolVal.as_bool()),
            VT_I1 | VT_UI1 => Value::Int(d.bVal as i64),
            VT_I2 => Value::Int(d.iVal as i64),
            VT_UI2 => Value::Int(d.uiVal as i64),
            VT_I4 => Value::Int(d.lVal as i64),
            VT_UI4 => Value::Int(d.ulVal as i64),
            VT_I8 | VT_UI8 => Value::Int(d.llVal),
            VT_R4 => Value::Int(d.fltVal as i64),
            VT_R8 => Value::Int(d.dblVal as i64),
            _ => return None,
        })
    }
}

/// Nghe sự kiện tiến trình mới (cần quyền admin). `f` trả false để dừng; được gọi với None mỗi 2 giây khi không có gì.
pub fn watch_process_starts(mut f: impl FnMut(Option<String>) -> bool) -> Result<()> {
    let services = connect(r"root\cimv2")?;
    let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
    let wql = BSTR::from("SELECT ProcessName FROM Win32_ProcessStartTrace");
    let events = unsafe { services.ExecNotificationQuery(&BSTR::from("WQL"), &wql, flags, None)? };
    loop {
        let (mut one, mut n) = ([None], 0);
        let hr = unsafe { events.Next(2000, &mut one, &mut n) };
        hr.ok()?; // hết giờ chờ (WBEM_S_TIMEDOUT) là mã thành công
        let name = match one[0].take().and_then(|o| get(&o, "ProcessName")) {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        };
        if !f(name) {
            return Ok(());
        }
    }
}
