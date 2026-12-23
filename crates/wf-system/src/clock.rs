//! The time and date as text, the way Windows formats them for this user. The desktop clock
//! and date widgets and their preview in the manager both use these, so they always agree.

use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SMONTHDAY, TIME_FORCE24HOURFORMAT, TIME_FORMAT_FLAGS,
    TIME_NOSECONDS, TIME_NOTIMEMARKER,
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
/// `hour24` picks 24-hour (`Some(true)`) or 12-hour (`Some(false)`) time; `None` follows Windows.
pub fn time_text(hour24: Option<bool>) -> String {
    let (flags, picture) = match hour24 {
        None => (TIME_NOSECONDS | TIME_NOTIMEMARKER, PCWSTR::null()),
        Some(true) => (TIME_NOSECONDS | TIME_NOTIMEMARKER | TIME_FORCE24HOURFORMAT, PCWSTR::null()),
        // A picture can't be combined with the flags above; it names what to show itself.
        Some(false) => (TIME_FORMAT_FLAGS(0), w!("h:mm")),
    };
    // SAFETY: formats the current local time into a local buffer; `picture` is null or a constant.
    formatted(|buf| unsafe { GetTimeFormatEx(PCWSTR::null(), flags, None, picture, Some(buf)) })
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
        for hour24 in [None, Some(false), Some(true)] {
            let text = time_text(hour24);
            assert!(text.chars().any(|c| c.is_ascii_digit()) && !text.contains(' '), "{text}");
            assert!(!text.chars().any(char::is_alphabetic), "{text}");
        }
    }

    #[test]
    fn the_hour_follows_the_chosen_format() {
        let hour = |text: String| text.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().unwrap();
        let (twelve, twenty_four) = (hour(time_text(Some(false))), hour(time_text(Some(true))));
        assert!((1..=12).contains(&twelve) && twenty_four < 24, "{twelve} {twenty_four}");
        // the same hour, unless it turned between the two calls
        assert!(twenty_four % 12 == twelve % 12 || (twenty_four + 1) % 12 == twelve % 12, "{twelve} {twenty_four}");
    }
}
