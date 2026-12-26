use crate::s;
use mw_core::tab_sleep::*;
use std::collections::BTreeSet;

const CHROME: &str = r"SOFTWARE\Policies\Google\Chrome";

fn own(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|x| x.to_string()).collect()
}
fn dword(name: &'static str, v: u32) -> PolicyOp {
    PolicyOp::SetDword(CHROME.into(), name, v)
}

#[test]
fn enable_on_clean_machine_sets_all_three_and_owns_them() {
    let p = plan(Browser::Chrome, true, 2, &s(&["chat.zalo.me", "meet.google.com"]), &Default::default(), &own(&[]));
    assert!(p.conflicts.is_empty());
    let ex = format!("{CHROME}\\TabDiscardingExceptions");
    for op in [
        dword(ENABLED_VALUE, 1), dword(SAVINGS_VALUE, 2), PolicyOp::SetString(ex.clone(), "1".into(), "chat.zalo.me".into()),
        PolicyOp::SetString(ex, "2".into(), "meet.google.com".into()),
    ] {
        assert!(p.ops.contains(&op), "{op:?}");
    }
    assert_eq!(p.owned, own(&[ENABLED_VALUE, SAVINGS_VALUE, EXCEPTIONS_KEY]));
    assert!(!p.ops.iter().any(|o| matches!(o, PolicyOp::DeleteKey(_) | PolicyOp::DeleteValue(..))));
}

#[test]
fn never_overwrites_policies_set_by_an_administrator() {
    let admin = PolicySnapshot { enabled: Some(0), savings: None, has_exceptions: true };
    let p = plan(Browser::Chrome, true, 1, &s(&["a.com"]), &admin, &own(&[]));
    assert_eq!(p.conflicts, [ENABLED_VALUE, EXCEPTIONS_KEY]);
    assert_eq!(p.ops, [dword(SAVINGS_VALUE, 1)]);
    assert_eq!(p.owned, own(&[SAVINGS_VALUE]));
}

#[test]
fn updating_rewrites_own_exception_list() {
    let cur = PolicySnapshot { enabled: Some(1), savings: Some(1), has_exceptions: true };
    let p = plan(Browser::Chrome, true, 0, &s(&["x.com", "X.com ", "y.com"]), &cur, &own(&[ENABLED_VALUE, SAVINGS_VALUE, EXCEPTIONS_KEY]));
    assert!(p.conflicts.is_empty());
    let delete = p.ops.iter().position(|o| matches!(o, PolicyOp::DeleteKey(_))).unwrap();
    let set: Vec<_> = p.ops.iter().enumerate().filter_map(|(i, o)| if let PolicyOp::SetString(_, _, v) = o { Some((i, v.as_str())) } else { None }).collect();
    assert_eq!(set.iter().map(|x| x.1).collect::<Vec<_>>(), ["x.com", "y.com"]); // bỏ trùng
    assert!(delete < set[0].0); // xoá trước, ghi sau
}

#[test]
fn disable_removes_only_what_the_app_set() {
    let cur = PolicySnapshot { enabled: Some(1), savings: Some(2), has_exceptions: true };
    let p = plan(Browser::Brave, false, 1, &[], &cur, &own(&[ENABLED_VALUE]));
    assert_eq!(p.ops, [PolicyOp::DeleteValue(r"SOFTWARE\Policies\BraveSoftware\Brave".into(), ENABLED_VALUE)]);
    assert!(p.owned.is_empty());
    assert!(plan(Browser::CocCoc, false, 1, &[], &cur, &own(&[])).ops.is_empty());
}

#[test]
fn validates_url_patterns_and_requests() {
    for (p, ok) in [
        ("chat.zalo.me", true), ("https://meet.google.com/*", true), ("[*.]youtube.com", true), ("", false), ("has space.com", false),
        ("tab\tchar", false), ("quote\".com", false),
    ] {
        assert_eq!(is_valid_exception(p), ok, "{p}");
    }
    let (valid, invalid) = parse_exceptions("chat.zalo.me\r\nmeet.google.com, bad url\n\nCHAT.zalo.me");
    assert_eq!((valid, invalid), (s(&["chat.zalo.me", "meet.google.com"]), s(&["bad url"])));
    let many: Vec<String> = (0..105).map(|i| format!("s{i}.com")).collect();
    let (valid, over) = parse_exceptions(&many.join("\n"));
    assert_eq!((valid.len(), over.len()), (100, 5));

    let req = |savings, browsers: &[&str], ex: &[String]| validate(&TabSleepRequest { enabled: true, savings, browsers: s(browsers), exceptions: ex.to_vec() });
    assert_eq!(req(1, &["Chrome", "CocCoc", "Brave"], &s(&["chat.zalo.me"])).unwrap().len(), 3);
    assert!(req(3, &["Chrome"], &[]).is_err());
    for b in ["Firefox", "7", "chrome"] {
        assert!(req(1, &[b], &[]).is_err(), "{b}");
    }
    assert!(req(1, &["Chrome"], &s(&["bad site"])).is_err());
    assert!(req(1, &["Chrome"], &many).is_err());
}

#[test]
fn defaults_are_off_and_keep_chat_sites_awake() {
    let o = TabSleepOptions::default();
    assert!(!o.enabled && o.savings == Savings::Balanced);
    assert!(o.exceptions.contains(&"chat.zalo.me".to_string()));
    assert!(o.exceptions.iter().all(|e| is_valid_exception(e)));
}
