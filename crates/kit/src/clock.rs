//! How times are written: 19:16, 7:16 or 7:16 PM. File names keep 24 hours, so they sort.
use gtk::glib;
use std::sync::atomic::{AtomicU8, Ordering};

pub const KEY: &str = "clock_hours";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Hours {
    #[default]
    Day,
    Half,
    /// With AM and PM.
    Named,
}

/// Every thread of the process writes times the same way; `UNREAD` until the first is.
static HOURS: AtomicU8 = AtomicU8::new(UNREAD);
const UNREAD: u8 = u8::MAX;

impl Hours {
    pub fn read(chosen: &str) -> Self {
        match chosen { "12" => Self::Half, "12-ampm" => Self::Named, _ => Self::Day }
    }

    /// `minute` of the day.
    pub fn write(self, minute: u32) -> String {
        let (h, m) = (minute / 60 % 24, minute % 60);
        let half = (h + 11) % 12 + 1;
        match self {
            Self::Day => format!("{h:02}:{m:02}"),
            Self::Half => format!("{half}:{m:02}"),
            Self::Named => format!("{half}:{m:02} {}", if h < 12 { "AM" } else { "PM" }),
        }
    }
}

pub fn hours() -> Hours {
    match HOURS.load(Ordering::Relaxed) {
        UNREAD => refresh(),
        n if n == Hours::Half as u8 => Hours::Half,
        n if n == Hours::Named as u8 => Hours::Named,
        _ => Hours::Day,
    }
}

pub fn set(hours: Hours) {
    HOURS.store(hours as u8, Ordering::Relaxed);
}

/// Reads the setting again.
pub fn refresh() -> Hours {
    let hours = Hours::read(&crate::prefs::text(&crate::prefs::read(), KEY, "24"));
    set(hours);
    hours
}

/// `minute` of the day, as chosen.
pub fn minute(minute: u32) -> String {
    hours().write(minute)
}

pub fn time(t: &glib::DateTime) -> String {
    minute((t.hour() * 60 + t.minute()) as u32)
}

/// At `unix` seconds, here.
pub fn at(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix).map(|t| time(&t)).unwrap_or_default()
}

/// The time now, for a clock: with 24 hours as `format` has it, config.toml's own.
pub fn now(format: &str) -> String {
    let Ok(t) = glib::DateTime::now_local() else { return String::new() };
    if hours() != Hours::Day { return time(&t); }
    t.format(format).map(|s| s.to_string()).unwrap_or_default()
}

/// A time as settings store it, "20:00", as chosen.
pub fn stored(hhmm: &str) -> String {
    let parts = hhmm.trim().split_once(':').and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)));
    parts.filter(|(h, m)| *h < 24 && *m < 60).map_or_else(|| hhmm.to_string(), |(h, m)| minute(h * 60 + m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midnight_and_noon_are_twelve_with_half_days() {
        let all = |h: u32, m: u32| [Hours::Day, Hours::Half, Hours::Named].map(|f| f.write(h * 60 + m));
        assert_eq!(all(0, 0), ["00:00", "12:00", "12:00 AM"]);
        assert_eq!(all(0, 5), ["00:05", "12:05", "12:05 AM"]);
        assert_eq!(all(7, 16), ["07:16", "7:16", "7:16 AM"]);
        assert_eq!(all(12, 0), ["12:00", "12:00", "12:00 PM"]);
        assert_eq!(all(13, 0), ["13:00", "1:00", "1:00 PM"]);
        assert_eq!(all(23, 59), ["23:59", "11:59", "11:59 PM"]);
    }

    #[test]
    fn an_unknown_choice_keeps_24_hours() {
        assert_eq!(["24", "12", "12-ampm", "", "am"].map(Hours::read), [Hours::Day, Hours::Half, Hours::Named, Hours::Day, Hours::Day]);
    }

    #[test]
    fn a_stored_time_that_is_none_shows_as_it_is() {
        set(Hours::Day);
        assert_eq!([stored("20:00"), stored("7:05"), stored("24:00"), stored("soon")], ["20:00", "07:05", "24:00", "soon"]);
    }
}
