//! Cài đặt: ngôn ngữ, chế độ sáng/tối, tự chạy cùng Windows, nơi lưu dữ liệu.
use super::*;
use mw_core::config::location;
use mw_core::util::*;
use mw_win::files;

const TAB: usize = 12;
const LANGUAGES: [&str; 3] = ["auto", "vi", "en"];
const THEMES: [(&str, &str); 3] = [("auto", "Theme_Auto"), ("light", "Theme_Light"), ("dark", "Theme_Dark")];

pub struct SettingsTab {
    ctx: Rc<Ctx>,
}

impl SettingsTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(SettingsTab { ctx });
        let win = me.ctx.win();
        let g = win.global::<Setup>();
        let c = me.ctx.host.config();
        g.set_autostart(c.start_with_windows);
        g.set_usage(c.usage.enabled);
        g.set_retention(c.usage.retention_days.to_string().into());
        g.set_backup_keep(c.relocation.backup_keep_days.to_string().into());
        g.set_data_dir(me.ctx.host.dir.as_str().into());
        g.set_default_dir(me.ctx.host.default_dir.as_str().into());
        g.set_custom_dir(!same_path(&me.ctx.host.dir, &me.ctx.host.default_dir));
        me.labels();
        let a = me.clone();
        g.on_save(move || a.save());
        let a = me.clone();
        g.on_open_data(move || _ = files::open(&a.ctx.host.dir));
        g.on_open_link(|url| _ = files::open(&url));
        let a = me.clone();
        g.on_change_data(move || {
            let Some(p) = a.ctx.dialog(|h| files::pick_folder(h, "")) else { return };
            // Đặt trong thư mục con "ManagerWindows" để không lẫn với file khác của người dùng.
            let own = eq_ci(file_name(p.trim_end_matches('\\')), "ManagerWindows");
            a.move_data(if own { p } else { join(&p, "ManagerWindows") });
        });
        let a = me.clone();
        g.on_reset_data(move || a.move_data(a.ctx.host.default_dir.clone()));
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Setup>();
        let c = self.ctx.host.config();
        g.set_languages(strings([t("Lang_Auto"), "Tiếng Việt".into(), "English".into()]));
        g.set_themes(strings(THEMES.map(|x| t(x.1))));
        g.set_language(LANGUAGES.iter().position(|x| *x == c.language).unwrap_or(0) as i32);
        g.set_theme(THEMES.iter().position(|x| x.0 == c.theme).unwrap_or(0) as i32);
    }

    fn save(&self) {
        let win = self.ctx.win();
        let g = win.global::<Setup>();
        let old = self.ctx.host.config();
        let number = |s: SharedString, old: i32, low: i32, high: i32| s.trim().parse::<i32>().map_or(old, |v| v.clamp(low, high));
        let retention = number(g.get_retention(), old.usage.retention_days, 7, 3650);
        let keep = number(g.get_backup_keep(), old.relocation.backup_keep_days, 1, 365);
        let language = LANGUAGES[g.get_language().clamp(0, 2) as usize];
        let theme = THEMES[g.get_theme().clamp(0, 2) as usize].0;
        self.ctx.save(|c| {
            (c.language, c.theme) = (language.into(), theme.into());
            (c.start_with_windows, c.usage.enabled) = (g.get_autostart(), g.get_usage());
            (c.usage.retention_days, c.relocation.backup_keep_days) = (retention, keep);
        });
        g.set_retention(retention.to_string().into());
        g.set_backup_keep(keep.to_string().into());
        let changed = old.language != language;
        if changed {
            self.ctx.host.apply_language();
        }
        with_ui(|u| {
            u.apply_theme();
            if changed {
                u.relabel();
            }
        });
        self.ctx.status(TAB, t("Saved"));
    }

    /// Chép cấu hình, thống kê, log sang thư mục mới rồi khởi động lại app.
    fn move_data(self: &Rc<Self>, target: String) {
        let (from, default_dir) = (self.ctx.host.dir.clone(), self.ctx.host.default_dir.clone());
        if let Err(key) = location::validate(&target, &from) {
            return self.ctx.info(&f(key, &[("path", &target)]));
        }
        // Thư mục đích đã có dữ liệu của app (ví dụ từng dùng trước đây): hỏi dùng lại hay ghi đè.
        let mut copy = true;
        if location::has_data(&target) {
            let text = f("Data_ExistingAsk", &[("path", &target)]);
            match self.ctx.dialog(|h| unsafe { MessageBoxW(Some(h), Wide::new(text).p(), Wide::new(t("App_Title")).p(), MB_YESNOCANCEL | MB_ICONQUESTION) }) {
                IDYES => copy = false,
                IDNO => {}
                _ => return,
            }
        }
        if !self.ctx.confirm(&f(if copy { "Data_ConfirmMove" } else { "Data_ConfirmUse" }, &[("from", &from), ("to", &target)])) {
            return;
        }
        let job = move |host: &Host| -> Result<(), String> {
            if copy {
                bridge::tell(cmd::FLUSH_USAGE, ());
                location::copy_files(&from, &target).map_err(|e| e.to_string())?;
                host.db.backup_to(&join(&target, "data.db")).map_err(|e| e.to_string())?;
            }
            // Dữ liệu cũ chỉ xoá ở lần chạy sau (không còn mở file cũ); dùng lại dữ liệu có sẵn thì giữ nguyên dữ liệu cũ.
            location::set(&default_dir, Some(&target), copy.then_some(from.as_str())).map_err(|e| e.to_string())?;
            log::info("data", format!("đổi nơi lưu dữ liệu {from} → {target} (chép: {copy})"));
            Ok(())
        };
        let me = self.clone();
        self.ctx.run(TAB, job, move |r| match r {
            Ok(()) => {
                work(|| bridge::tell(cmd::RESTART, ()), |_| {});
                String::new()
            }
            Err(e) => {
                log::error("data", &e);
                me.ctx.info(&f("Data_Failed", &[("error", &e)]));
                String::new()
            }
        });
        self.ctx.state(TAB, true, t("Data_Copying"));
    }
}

impl Page for Rc<SettingsTab> {
    fn show(&self) {}
    fn relabel(&self) {
        self.labels();
    }
}
