//! The time and date as text, the way Windows formats them for this user. The desktop clock
//! and date widgets and their preview in the manager both use these, so they always agree.

use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SMONTHDAY, TIME_NOSECONDS, TIME_NOTIMEMARKER,
};
use windows::core::{PCWSTR, w};

/// Text from one of Windows' formatting functions, which return its length with the final NUL.
fn formatted(format: impl FnOnce(&mut [u16]) -> i32) -> String {
    let mut buf = [0u16; 128];
    let n = format(&mut buf);
    String::from_utf16_lossy(&buf[..(n - 1).max(0) as usize])
}

/// Today's date formatted with `pattern`, which must be NUL-terminated.
fn date(pattern: PCWSTR) -> String {
    let none = ENUM_DATE_FORMATS_FLAGS(0);
    // SAFETY: formats today's date into a local buffer; `pattern` is terminated and outlives the call.
    formatted(|buf| unsafe { GetDateFormatEx(PCWSTR::null(), none, None, pattern, Some(buf), PCWSTR::null()) })
}

/// The time now, digits only (no seconds, no AM / PM): a clock widget's box has no room for more.
pub fn time_text() -> String {
    let flags = TIME_NOSECONDS | TIME_NOTIMEMARKER;
    // SAFETY: formats the current local time into a local buffer.
    formatted(|buf| unsafe { GetTimeFormatEx(PCWSTR::null(), flags, None, PCWSTR::null(), Some(buf)) })
}

/// Today's weekday, then day and month in this user's order, without the year.
pub fn date_text() -> String {
    // The pattern `DATE_MONTHDAY` stands for: GetDateFormatEx itself refuses that flag.
    let mut month_day = [0u16; 80];
    // SAFETY: reads a pattern into a local buffer, which stays terminated when nothing is written.
    unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SMONTHDAY, Some(&mut month_day)) };
    format!("{} {}", date(w!("dddd")), date(PCWSTR(month_day.as_ptr())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_date_is_weekday_day_and_month_without_a_year() {
        let text = date_text();
        assert!(text.starts_with(&date(w!("dddd"))) && text.contains(&date(w!("d"))), "{text}");
        assert!(!text.contains(&date(w!("yyyy"))), "{text}");
    }

    #[test]
    fn the_time_is_digits_without_a_marker() {
        let text = time_text();
        assert!(text.chars().any(|c| c.is_ascii_digit()) && !text.contains(' '), "{text}");
        assert!(!text.chars().any(char::is_alphabetic), "{text}");
    }
}
