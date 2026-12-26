//! Từ các tiến trình của một app, tìm tiến trình gốc (cha không thuộc app, vd. tiến trình chính của Chrome) và lệnh
//! đã dùng để mở nó, để khởi động lại đúng như cũ.
use crate::util::*;

#[derive(Clone, Debug, Default)]
pub struct LaunchInfo {
    pub pid: u32,
    pub parent: u32,
    pub command_line: Option<String>,
    pub path: Option<String>,
}

/// Lệnh mở lại app: file exe và tham số.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchCommand {
    pub exe: String,
    pub args: String,
}

/// Nhiều tiến trình gốc mở cùng một lệnh (vd. hai cửa sổ Notepad) thì mở lại đủ số lượng.
pub fn plan(processes: &[LaunchInfo]) -> Vec<LaunchCommand> {
    let mut roots: Vec<&LaunchInfo> = processes.iter().filter(|p| !processes.iter().any(|q| q.pid == p.parent)).collect();
    if roots.is_empty() {
        roots = processes.iter().take(1).collect();
    }
    roots
        .into_iter()
        .filter_map(|r| match &r.command_line {
            Some(c) if !c.trim().is_empty() => Some(split(c)),
            _ => r.path.clone().map(|exe| LaunchCommand { exe, args: String::new() }),
        })
        .collect()
}

/// Tách dòng lệnh Windows thành exe + phần tham số còn lại (giữ nguyên dấu ngoặc của tham số).
pub fn split(line: &str) -> LaunchCommand {
    let s = line.trim_start();
    let cmd = |exe: &str, args: &str| LaunchCommand { exe: exe.into(), args: args.trim().into() };
    if let Some(rest) = s.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => cmd(&rest[..end], &rest[end + 1..]),
            None => cmd(rest, ""),
        };
    }
    // Không có ngoặc: exe kết thúc ở ".exe" đầu tiên (đường dẫn có thể chứa dấu cách), không thì ở dấu cách đầu tiên.
    let exe_end = (0..s.len().saturating_sub(3)).find(|i| s.is_char_boundary(*i) && s.is_char_boundary(i + 4) && eq_ci(&s[*i..i + 4], ".exe"));
    if let Some(i) = exe_end.filter(|i| *i > 0 && (i + 4 == s.len() || s.as_bytes()[i + 4] == b' ')) {
        return cmd(&s[..i + 4], &s[i + 4..]);
    }
    match s.find(' ') {
        Some(i) => cmd(&s[..i], &s[i + 1..]),
        None => cmd(s, ""),
    }
}
