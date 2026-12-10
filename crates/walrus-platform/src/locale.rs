//! Names of weekdays and months from Windows' locale data, so dates read in
//! the user's language without Walrus shipping translations.

use crate::{wide, wide_to_string};
use windows::Win32::Globalization::GetLocaleInfoEx;
use windows::core::PCWSTR;

// `LOCALE_*` type codes from winnls.h.
const LOCALE_S1159: u32 = 0x28;
const LOCALE_S2359: u32 = 0x29;
const LOCALE_SDAYNAME1: u32 = 0x2A; // Monday
const LOCALE_SABBREVDAYNAME1: u32 = 0x31;
const LOCALE_SMONTHNAME1: u32 = 0x38;
const LOCALE_SABBREVMONTHNAME1: u32 = 0x44;

/// Names in one locale. Weekdays start on Monday.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleNames {
    pub weekdays: [String; 7],
    pub weekdays_short: [String; 7],
    pub months: [String; 12],
    pub months_short: [String; 12],
    pub am: String,
    pub pm: String,
}

impl LocaleNames {
    /// English names, for when Windows has no data for a locale.
    pub fn english() -> Self {
        let s = |v: [&str; 7]| v.map(String::from);
        let m = |v: [&str; 12]| v.map(String::from);
        LocaleNames {
            weekdays: s(["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]),
            weekdays_short: s(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]),
            months: m([
                "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
            ]),
            months_short: m(["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]),
            am: "AM".into(),
            pm: "PM".into(),
        }
    }
}

fn info(locale: &[u16], kind: u32) -> Option<String> {
    let name = if locale.is_empty() { PCWSTR::null() } else { PCWSTR(locale.as_ptr()) };
    let mut buf = [0u16; 128];
    // SAFETY: `locale` is NUL-terminated (or null for the user's locale) and
    // `buf` is a valid output buffer of the given length.
    let n = unsafe { GetLocaleInfoEx(name, kind, Some(&mut buf)) };
    (n > 1).then(|| wide_to_string(&buf))
}

/// The user's locale as a BCP-47 tag (`nl-BE`), if Windows says.
pub fn user_locale_tag() -> Option<String> {
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a valid output buffer of LOCALE_NAME_MAX_LENGTH (85) wide characters.
    let n = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) };
    (n > 1).then(|| wide_to_string(&buf))
}

/// The names for `locale` (a BCP-47 tag such as `nl-BE`), or for the
/// user's display language when `None`. `None` if Windows does not know the
/// locale.
pub fn locale_names(locale: Option<&str>) -> Option<LocaleNames> {
    let tag = locale.map(wide).unwrap_or_default();
    let list = |first: u32, n: u32| -> Option<Vec<String>> { (0..n).map(|i| info(&tag, first + i)).collect() };
    let weekdays = list(LOCALE_SDAYNAME1, 7)?;
    let weekdays_short = list(LOCALE_SABBREVDAYNAME1, 7)?;
    let months = list(LOCALE_SMONTHNAME1, 12)?;
    let months_short = list(LOCALE_SABBREVMONTHNAME1, 12)?;
    Some(LocaleNames {
        weekdays: weekdays.try_into().ok()?,
        weekdays_short: weekdays_short.try_into().ok()?,
        months: months.try_into().ok()?,
        months_short: months_short.try_into().ok()?,
        am: info(&tag, LOCALE_S1159).unwrap_or_else(|| "AM".into()),
        pm: info(&tag, LOCALE_S2359).unwrap_or_else(|| "PM".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_knows_english_and_dutch() {
        let en = locale_names(Some("en-US")).expect("en-US");
        assert_eq!(en.weekdays[1], "Tuesday");
        assert_eq!(en.months_short[11], "Dec");
        assert_eq!(en.pm, "PM");
        let nl = locale_names(Some("nl-BE")).expect("nl-BE");
        assert_eq!(nl.weekdays[1].to_lowercase(), "dinsdag");
        assert_eq!(nl.months[11].to_lowercase(), "december");
        assert!(locale_names(None).is_some(), "the user's own locale");
    }

    #[test]
    fn unknown_locales_are_reported() {
        assert!(locale_names(Some("zz-INVALID-nonsense")).is_none());
    }
}
