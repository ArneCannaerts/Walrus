//! The `time` provider: date and time in any time zone.
//!
//! Nothing is sampled or polled. A value is computed from the clock when it
//! is read, together with the moment it will next differ, so a clock that
//! shows minutes wakes the host once a minute and a date wakes it at
//! midnight. Time zone rules (daylight saving, odd offsets) come from jiff.

use crate::{Change, Reading};
use jiff::civil::Weekday;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use walrus_scene::bind::{Field, Granularity, SourceDecl, Value, check_strftime};

/// Names of weekdays and months, and AM/PM.
pub use names::Names;

mod names {
    /// Weekdays start on Monday.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Names {
        pub weekdays: [String; 7],
        pub weekdays_short: [String; 7],
        pub months: [String; 12],
        pub months_short: [String; 12],
        pub am: String,
        pub pm: String,
    }

    impl Names {
        pub fn english() -> Names {
            let s = |v: [&str; 7]| v.map(String::from);
            let m = |v: [&str; 12]| v.map(String::from);
            Names {
                weekdays: s(["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]),
                weekdays_short: s(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]),
                months: m([
                    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
                    "December",
                ]),
                months_short: m(["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]),
                am: "AM".into(),
                pm: "PM".into(),
            }
        }
    }
}

/// How often Windows is asked for the system time zone again (the user can
/// change it while the host runs).
const ZONE_REFRESH: Duration = Duration::from_secs(10);

/// A little after a boundary, so the wake-up never lands just before it.
const SLACK: Duration = Duration::from_millis(2);

/// One configured time source.
#[derive(Debug)]
pub struct TimeSource {
    zone: Zone,
    names: Names,
}

#[derive(Debug)]
enum Zone {
    /// The Windows time zone, looked up again every [`ZONE_REFRESH`].
    System(Mutex<(Instant, TimeZone)>),
    Fixed(TimeZone),
    /// A zone name jiff does not know: values are unavailable.
    Unknown,
}

impl TimeSource {
    /// Builds the source for `decl`'s `zone` and `locale`. An unknown zone
    /// makes every value unavailable (and is logged once, here).
    pub fn new(decl: &SourceDecl) -> TimeSource {
        let zone = match decl.zone.as_deref() {
            None | Some("") => Zone::System(Mutex::new((Instant::now(), TimeZone::system()))),
            Some(name) => match TimeZone::get(name) {
                Ok(tz) => Zone::Fixed(tz),
                Err(e) => {
                    tracing::warn!("time source {:?}: unknown time zone {name:?}: {e}", decl.name);
                    Zone::Unknown
                }
            },
        };
        TimeSource { zone, names: names_for(decl.locale.as_deref()) }
    }

    fn zone(&self) -> Option<TimeZone> {
        match &self.zone {
            Zone::Fixed(tz) => Some(tz.clone()),
            Zone::Unknown => None,
            Zone::System(cache) => {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                if c.0.elapsed() >= ZONE_REFRESH {
                    *c = (Instant::now(), TimeZone::system());
                }
                Some(c.1.clone())
            }
        }
    }

    /// The value of `field` now.
    pub fn read(&self, field: &Field) -> Option<Reading> {
        self.read_at(Timestamp::now(), field)
    }

    /// The value of `field` at `now`, and when it next differs.
    pub fn read_at(&self, now: Timestamp, field: &Field) -> Option<Reading> {
        let tz = self.zone()?;
        let z = now.to_zoned(tz);
        match field {
            Field::Strftime(format) => {
                let unit = check_strftime(format).ok()?;
                Some(Reading { value: Value::text(self.strftime(&z, format)), change: next(&z, unit) })
            }
            Field::Named(name) => self.named(&z, name),
        }
    }

    fn named(&self, z: &Zoned, name: &str) -> Option<Reading> {
        let sec = z.second() as f64;
        let frac = z.subsec_nanosecond() as f64 / 1e9;
        let n = |v: f64, unit| Some(Reading { value: Value::Number(v), change: next(z, unit) });
        let t = |v: String, unit| Some(Reading { value: Value::text(v), change: next(z, unit) });
        use Granularity::*;
        match name {
            "hour" => n(z.hour() as f64, Hour),
            "hour12" => n(hour12(z) as f64, Hour),
            "minute" => n(z.minute() as f64, Minute),
            "second" => n(sec, Second),
            "second_f" => Some(Reading { value: Value::Number(sec + frac), change: Change::Continuous }),
            "minute_f" => n(z.minute() as f64 + sec / 60.0, Second),
            "hour_f" => n((z.hour() % 12) as f64 + z.minute() as f64 / 60.0, Minute),
            "ampm" => t(if z.hour() < 12 { self.names.am.clone() } else { self.names.pm.clone() }, Hour),
            "day" => n(z.day() as f64, Day),
            "month" => n(z.month() as f64, Day),
            "year" => n(z.year() as f64, Day),
            "weekday" => n(weekday_index(z) as f64 + 1.0, Day),
            "weekday_name" => t(capitalized(&self.names.weekdays[weekday_index(z)]), Day),
            "weekday_short" => t(capitalized(&self.names.weekdays_short[weekday_index(z)]), Day),
            "month_name" => t(capitalized(&self.names.months[z.month() as usize - 1]), Day),
            "month_short" => t(capitalized(&self.names.months_short[z.month() as usize - 1]), Day),
            "day_of_year" => n(z.day_of_year() as f64, Day),
            "week" => n(z.date().iso_week_date().week() as f64, Day),
            "unix" => n(z.timestamp().as_second() as f64, Second),
            "offset" => n(z.offset().seconds() as f64 / 3600.0, Hour),
            "zone" => t(zone_name(z), Hour),
            _ => None,
        }
    }

    /// `format` with its `%` specifiers filled in (see
    /// [`walrus_scene::bind::check_strftime`] for the list).
    pub fn strftime(&self, z: &Zoned, format: &str) -> String {
        let mut out = String::new();
        let mut chars = format.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let mut spec = chars.next().unwrap_or('%');
            let unpadded = spec == '-';
            if unpadded {
                spec = chars.next().unwrap_or('%');
            }
            let two = |v: i64| if unpadded { v.to_string() } else { format!("{v:02}") };
            let (mi, wd) = (z.month() as usize - 1, weekday_index(z));
            match spec {
                'Y' => out.push_str(&z.year().to_string()),
                'y' => out.push_str(&two((z.year() % 100) as i64)),
                'm' => out.push_str(&two(z.month() as i64)),
                'd' => out.push_str(&two(z.day() as i64)),
                'e' => out.push_str(&if unpadded { z.day().to_string() } else { format!("{:2}", z.day()) }),
                'H' => out.push_str(&two(z.hour() as i64)),
                'I' => out.push_str(&two(hour12(z) as i64)),
                'M' => out.push_str(&two(z.minute() as i64)),
                'S' => out.push_str(&two(z.second() as i64)),
                'p' => out.push_str(if z.hour() < 12 { &self.names.am } else { &self.names.pm }),
                'A' => out.push_str(&capitalized(&self.names.weekdays[wd])),
                'a' => out.push_str(&capitalized(&self.names.weekdays_short[wd])),
                'B' => out.push_str(&capitalized(&self.names.months[mi])),
                'b' | 'h' => out.push_str(&capitalized(&self.names.months_short[mi])),
                'j' => out.push_str(&if unpadded { z.day_of_year().to_string() } else { format!("{:03}", z.day_of_year()) }),
                'u' => out.push_str(&(wd + 1).to_string()),
                'w' => out.push_str(&((wd + 1) % 7).to_string()),
                'V' => out.push_str(&two(z.date().iso_week_date().week() as i64)),
                'Z' => out.push_str(&zone_abbreviation(z)),
                'z' => {
                    let s = z.offset().seconds();
                    let (sign, s) = if s < 0 { ('-', -s) } else { ('+', s) };
                    out.push_str(&format!("{sign}{:02}{:02}", s / 3600, s / 60 % 60));
                }
                'F' => out.push_str(&format!("{:04}-{:02}-{:02}", z.year(), z.month(), z.day())),
                'T' => out.push_str(&format!("{:02}:{:02}:{:02}", z.hour(), z.minute(), z.second())),
                'R' => out.push_str(&format!("{:02}:{:02}", z.hour(), z.minute())),
                'D' => out.push_str(&format!("{:02}/{:02}/{:02}", z.month(), z.day(), z.year() % 100)),
                '%' => out.push('%'),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
        }
        out
    }
}

/// Windows names for the locale (`None`: the user's display language), or
/// English where Windows has none.
fn names_for(locale: Option<&str>) -> Names {
    #[cfg(windows)]
    if let Some(n) = walrus_platform::locale::locale_names(locale.filter(|l| !l.is_empty())) {
        return Names {
            weekdays: n.weekdays,
            weekdays_short: n.weekdays_short,
            months: n.months,
            months_short: n.months_short,
            am: n.am,
            pm: n.pm,
        };
    }
    #[cfg(not(windows))]
    let _ = locale;
    Names::english()
}

fn hour12(z: &Zoned) -> i8 {
    match z.hour() % 12 {
        0 => 12,
        h => h,
    }
}

/// 0 for Monday.
fn weekday_index(z: &Zoned) -> usize {
    match z.weekday() {
        Weekday::Monday => 0,
        Weekday::Tuesday => 1,
        Weekday::Wednesday => 2,
        Weekday::Thursday => 3,
        Weekday::Friday => 4,
        Weekday::Saturday => 5,
        Weekday::Sunday => 6,
    }
}

/// Windows gives names in the case the language writes them mid-sentence
/// (`dinsdag`); a clock shows them on their own.
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn zone_name(z: &Zoned) -> String {
    z.time_zone().iana_name().map_or_else(|| "Local".to_owned(), str::to_owned)
}

/// `CET`, `JST`: jiff does not carry abbreviations, so name the offset.
fn zone_abbreviation(z: &Zoned) -> String {
    let s = z.offset().seconds();
    let (sign, s) = if s < 0 { ('-', -s) } else { ('+', s) };
    if s % 3600 == 0 { format!("UTC{sign}{}", s / 3600) } else { format!("UTC{sign}{}:{:02}", s / 3600, s / 60 % 60) }
}

/// When a value that changes at `unit` boundaries next differs.
fn next(z: &Zoned, unit: Granularity) -> Change {
    let frac = z.subsec_nanosecond() as u64;
    let into_second = Duration::from_nanos(frac);
    let into_minute = Duration::from_secs(z.second() as u64) + into_second;
    let into_hour = Duration::from_secs(z.minute() as u64 * 60) + into_minute;
    let wait = match unit {
        Granularity::Second => Duration::from_secs(1).saturating_sub(into_second),
        Granularity::Minute => Duration::from_secs(60).saturating_sub(into_minute),
        Granularity::Hour => Duration::from_secs(3600).saturating_sub(into_hour),
        Granularity::Day => match z.tomorrow().and_then(|t| t.start_of_day()) {
            Ok(midnight) => {
                let secs = midnight.timestamp().as_nanosecond() - z.timestamp().as_nanosecond();
                Duration::from_nanos(secs.clamp(0, i128::from(u64::MAX)) as u64)
            }
            // Cannot happen within jiff's range; check again in an hour.
            Err(_) => Duration::from_secs(3600),
        },
    };
    Change::After(wait + SLACK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(zone: &str, locale: Option<&str>) -> TimeSource {
        TimeSource::new(&SourceDecl {
            name: "t".into(),
            zone: Some(zone.into()),
            locale: Some(locale.unwrap_or("en-US").into()),
            ..Default::default()
        })
    }

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn named(s: &TimeSource, at: &str, field: &str) -> Value {
        s.read_at(ts(at), &Field::Named(field.into())).unwrap().value
    }

    fn fmt(s: &TimeSource, at: &str, format: &str) -> String {
        match s.read_at(ts(at), &Field::Strftime(format.into())).unwrap().value {
            Value::Text(t) => t.to_string(),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn fields_follow_the_zone() {
        // 2026-12-09 11:05:30 UTC is 12:05 in Brussels, 20:05 in Tokyo and 06:05 in New York.
        let at = "2026-12-09T11:05:30Z";
        let brussels = source("Europe/Brussels", None);
        let tokyo = source("Asia/Tokyo", None);
        let ny = source("America/New_York", None);
        assert_eq!(named(&brussels, at, "hour"), Value::Number(12.0));
        assert_eq!(named(&tokyo, at, "hour"), Value::Number(20.0));
        assert_eq!(named(&ny, at, "hour"), Value::Number(6.0));
        assert_eq!(named(&tokyo, at, "hour12"), Value::Number(8.0));
        assert_eq!(named(&brussels, at, "hour12"), Value::Number(12.0), "noon is 12, not 0");
        assert_eq!(named(&brussels, at, "minute"), Value::Number(5.0));
        assert_eq!(named(&brussels, at, "second"), Value::Number(30.0));
        assert_eq!(named(&brussels, at, "ampm"), Value::text("PM"));
        assert_eq!(named(&ny, at, "ampm"), Value::text("AM"));
        assert_eq!(named(&brussels, at, "weekday"), Value::Number(3.0), "Wednesday");
        assert_eq!(named(&brussels, at, "weekday_name"), Value::text("Wednesday"));
        assert_eq!(named(&brussels, at, "month_name"), Value::text("December"));
        assert_eq!(named(&brussels, at, "day"), Value::Number(9.0));
        assert_eq!(named(&brussels, at, "day_of_year"), Value::Number(343.0));
        assert_eq!(named(&brussels, at, "week"), Value::Number(50.0));
        assert_eq!(named(&brussels, at, "offset"), Value::Number(1.0));
        assert_eq!(named(&tokyo, at, "offset"), Value::Number(9.0));
        assert_eq!(named(&tokyo, at, "zone"), Value::text("Asia/Tokyo"));
        assert_eq!(named(&brussels, at, "unix"), Value::Number(1_796_814_330.0));
        // The date differs between zones around midnight.
        assert_eq!(named(&tokyo, "2026-12-09T20:00:00Z", "day"), Value::Number(10.0));
        assert_eq!(named(&ny, "2026-12-09T20:00:00Z", "day"), Value::Number(9.0));
    }

    #[test]
    fn dial_angles_are_fractions_of_the_dial() {
        let s = source("Europe/Brussels", None);
        // 15:45:30 local.
        let at = "2026-12-09T14:45:30Z";
        assert_eq!(named(&s, at, "minute_f"), Value::Number(45.0 + 30.0 / 60.0));
        assert_eq!(named(&s, at, "hour_f"), Value::Number(3.75));
        let Value::Number(sf) = s.read_at(ts("2026-12-09T14:45:30.250Z"), &Field::Named("second_f".into())).unwrap().value else { panic!() };
        assert!((sf - 30.25).abs() < 1e-9);
    }

    #[test]
    fn odd_offsets_and_daylight_saving() {
        let kolkata = source("Asia/Kolkata", None);
        let kathmandu = source("Asia/Kathmandu", None);
        let at = "2026-12-09T11:05:30Z";
        assert_eq!((named(&kolkata, at, "hour"), named(&kolkata, at, "minute")), (Value::Number(16.0), Value::Number(35.0)));
        assert_eq!((named(&kathmandu, at, "hour"), named(&kathmandu, at, "minute")), (Value::Number(16.0), Value::Number(50.0)));
        assert_eq!(named(&kolkata, at, "offset"), Value::Number(5.5));

        let brussels = source("Europe/Brussels", None);
        // 2026-03-29: clocks go from 02:00 to 03:00 at 01:00 UTC.
        assert_eq!(named(&brussels, "2026-03-29T00:59:59Z", "hour"), Value::Number(1.0));
        assert_eq!(named(&brussels, "2026-03-29T01:00:00Z", "hour"), Value::Number(3.0));
        assert_eq!(named(&brussels, "2026-03-29T01:00:00Z", "offset"), Value::Number(2.0));
        // 2026-10-25: 03:00 goes back to 02:00 at 01:00 UTC, so 02:30 happens twice.
        assert_eq!(fmt(&brussels, "2026-10-25T00:30:00Z", "%H:%M"), "02:30");
        assert_eq!(fmt(&brussels, "2026-10-25T01:30:00Z", "%H:%M"), "02:30");
        assert_eq!(fmt(&brussels, "2026-10-25T02:30:00Z", "%H:%M"), "03:30");
    }

    #[test]
    fn strftime_formats() {
        let s = source("Europe/Brussels", None);
        let at = "2026-12-02T13:07:09Z"; // Wednesday 14:07:09 local
        assert_eq!(fmt(&s, at, "%H:%M:%S"), "14:07:09");
        assert_eq!(fmt(&s, at, "%-I:%M %p"), "2:07 PM");
        assert_eq!(fmt(&s, at, "%I:%M"), "02:07");
        assert_eq!(fmt(&s, at, "%A %-d %B %Y"), "Wednesday 2 December 2026");
        assert_eq!(fmt(&s, at, "%a %e %b"), "Wed  2 Dec");
        assert_eq!(fmt(&s, at, "%d/%m/%y"), "02/12/26");
        assert_eq!(fmt(&s, at, "%F %T %R"), "2026-12-02 14:07:09 14:07");
        assert_eq!(fmt(&s, at, "%j %-j %u %w %V"), "336 336 3 3 49");
        assert_eq!(fmt(&s, at, "%z %Z"), "+0100 UTC+1");
        assert_eq!(fmt(&s, at, "100%% on %-m/%-d"), "100% on 12/2");
        assert_eq!(fmt(&source("Asia/Kolkata", None), at, "%z %Z"), "+0530 UTC+5:30");
        assert_eq!(fmt(&s, "2026-12-06T13:00:00Z", "%u %w"), "7 0", "Sunday");
    }

    #[test]
    fn every_supported_specifier_is_implemented() {
        let s = source("Europe/Brussels", None);
        for spec in "YymdeHIMSpAaBbhjuwVZzFTRD%".chars() {
            let out = fmt(&s, "2026-12-02T13:07:09Z", &format!("%{spec}"));
            assert!(!out.is_empty() && !out.starts_with('%') || spec == '%', "%{spec} -> {out:?}");
        }
    }

    #[test]
    fn names_follow_the_locale() {
        let nl = source("Europe/Brussels", Some("nl-BE"));
        assert_eq!(fmt(&nl, "2026-12-02T13:07:09Z", "%A %-d %B"), "Woensdag 2 December");
        assert_eq!(named(&nl, "2026-12-02T13:07:09Z", "weekday_short"), Value::text("Wo"));
        let fr = source("Europe/Brussels", Some("fr-BE"));
        assert_eq!(fmt(&fr, "2026-12-02T13:07:09Z", "%A %B"), "Mercredi Décembre");
        // An unknown locale falls back to English.
        let odd = source("Europe/Brussels", Some("zz-nonsense"));
        assert_eq!(fmt(&odd, "2026-12-02T13:07:09Z", "%A"), "Wednesday");
    }

    #[test]
    fn unknown_zones_and_fields_give_nothing() {
        let bad = source("Mars/Olympus_Mons", None);
        assert!(bad.read_at(ts("2026-12-02T13:07:09Z"), &Field::Named("hour".into())).is_none());
        let ok = source("Europe/Brussels", None);
        assert!(ok.read_at(ts("2026-12-02T13:07:09Z"), &Field::Named("nope".into())).is_none());
        assert!(ok.read_at(ts("2026-12-02T13:07:09Z"), &Field::Strftime("%Q".into())).is_none());
    }

    fn after(r: Reading) -> Duration {
        match r.change {
            Change::After(d) => d,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn values_say_when_they_next_change() {
        let s = source("Europe/Brussels", None);
        let read = |at: &str, f: &str| after(s.read_at(ts(at), &Field::Named(f.into())).unwrap());
        // 14:07:09.25 local.
        let at = "2026-12-02T13:07:09.250Z";
        let ms = |d: Duration| (d.as_secs_f64() * 1000.0).round() as i64;
        assert_eq!(ms(read(at, "second")), 750 + 2);
        assert_eq!(ms(read(at, "minute_f")), 750 + 2, "the minute hand moves every second");
        assert_eq!(ms(read(at, "minute")), 50_750 + 2);
        assert_eq!(ms(read(at, "hour_f")), 50_750 + 2, "the hour hand moves every minute");
        assert_eq!(ms(read(at, "hour")), (52 * 60 + 50) * 1000 + 750 + 2);
        // Until midnight local time (24:00 - 14:07:09.25).
        assert_eq!(ms(read(at, "day")), ((9 * 60 + 52) * 60 + 50) * 1000 + 750 + 2);
        assert_eq!(s.read_at(ts(at), &Field::Named("second_f".into())).unwrap().change, Change::Continuous);
        // A format changes as often as the finest unit it shows.
        let f = |format: &str| ms(after(s.read_at(ts(at), &Field::Strftime(format.into())).unwrap()));
        assert_eq!(f("%H:%M"), 50_750 + 2);
        assert_eq!(f("%T"), 750 + 2);
        assert_eq!(f("%A %-d %B"), ((9 * 60 + 52) * 60 + 50) * 1000 + 750 + 2);
    }

    #[test]
    fn midnight_follows_daylight_saving_days() {
        let s = source("Europe/Brussels", None);
        // 2026-03-29 is 23 hours long.
        let r = s.read_at(ts("2026-03-29T10:00:00Z"), &Field::Named("day".into())).unwrap();
        // Local 12:00 CEST; next midnight local is 2026-03-30T00:00+02:00 = 2026-03-29T22:00Z, 12 h later.
        assert_eq!(after(r), Duration::from_secs(12 * 3600) + SLACK);
        // Just before the change: 2026-03-29T00:30Z = 01:30 CET; midnight is 2026-03-29T22:00Z.
        let r = s.read_at(ts("2026-03-29T00:30:00Z"), &Field::Named("day".into())).unwrap();
        assert_eq!(after(r), Duration::from_secs(21 * 3600 + 30 * 60) + SLACK);
    }

    #[test]
    fn the_system_zone_is_used_without_a_zone_option() {
        let s = TimeSource::new(&SourceDecl { name: "time".into(), ..Default::default() });
        let r = s.read(&Field::Named("hour".into())).expect("system zone");
        let Value::Number(h) = r.value else { panic!() };
        assert!((0.0..24.0).contains(&h));
    }
}
