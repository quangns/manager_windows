use chrono::{Datelike, Days, NaiveDateTime, NaiveTime, Weekday};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Frequency {
    Off,
    Daily,
    Weekly,
}

/// Tên giống `DayOfWeek` của .NET để đọc được cấu hình cũ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Day {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl Day {
    pub const ALL: [Day; 7] = [Day::Sunday, Day::Monday, Day::Tuesday, Day::Wednesday, Day::Thursday, Day::Friday, Day::Saturday];
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Schedule {
    pub frequency: Frequency,
    pub day: Day,
    /// Giờ trong ngày (giờ máy) được phép bắt đầu.
    pub hour: i32,
    /// Chỉ chạy khi người dùng đã rảnh ít nhất N phút (0 = không cần).
    pub require_idle_minutes: i32,
    pub skip_on_battery: bool,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule { frequency: Frequency::Weekly, day: Day::Sunday, hour: 12, require_idle_minutes: 10, skip_on_battery: true }
    }
}

impl Schedule {
    /// Mốc chạy gần nhất đã tới (≤ now). Lỡ mốc vì tắt máy thì chạy bù ở lần kiểm tra kế tiếp.
    pub fn last_due(&self, now: NaiveDateTime) -> Option<NaiveDateTime> {
        let time = NaiveTime::from_hms_opt(self.hour.clamp(0, 23) as u32, 0, 0)?;
        let back = match self.frequency {
            Frequency::Off => return None,
            Frequency::Daily => 0,
            Frequency::Weekly => (now.weekday().num_days_from_sunday() + 7 - self.day as u32) % 7,
        };
        let due = now.date().checked_sub_days(Days::new(back as u64))?.and_time(time);
        let period = if self.frequency == Frequency::Daily { 1 } else { 7 };
        if due <= now { Some(due) } else { due.checked_sub_days(Days::new(period)) }
    }

    pub fn is_due(&self, last_run: Option<NaiveDateTime>, now: NaiveDateTime, idle_minutes: f64, on_battery: bool) -> bool {
        let Some(due) = self.last_due(now) else { return false };
        !last_run.is_some_and(|l| l >= due) && !(self.skip_on_battery && on_battery) && idle_minutes >= self.require_idle_minutes as f64
    }
}

const _: () = assert!(Weekday::Sun.num_days_from_monday() == 6);

/// Giờ máy lưu dạng ISO có múi giờ như .NET ("2026-12-20T12:00:00+07:00"); đọc được cả dạng không múi giờ.
pub mod local_time {
    use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<NaiveDateTime>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            None => s.serialize_none(),
            Some(t) => match Local.from_local_datetime(t).earliest() {
                Some(l) => s.serialize_str(&l.to_rfc3339()),
                None => s.serialize_str(&t.format("%Y-%m-%dT%H:%M:%S").to_string()),
            },
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDateTime>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        Ok(s.and_then(|s| {
            DateTime::parse_from_rfc3339(&s).map(|t| t.with_timezone(&Local).naive_local()).ok().or_else(|| s.parse::<NaiveDateTime>().ok())
        }))
    }
}
