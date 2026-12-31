//! Local calendar dates in the library and history. Input is Unix seconds.
use std::ffi::CStr;

pub(crate) enum Date {
    Clock,
    MonthDay,
    FullDay,
    Day,
    ShortTime,
    DateTime,
    RelativeDay,
    RelativeTime,
    InSentence,
    Take,
}

fn local(seconds: i64) -> Option<libc::tm> {
    let seconds: libc::time_t = seconds.try_into().ok()?;
    let mut out = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes the caller's buffer on success.
    unsafe {
        if libc::localtime_r(&seconds, out.as_mut_ptr()).is_null() {
            return None;
        }
        Some(out.assume_init())
    }
}

pub(crate) fn date(kind: Date, seconds: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format_at(kind, seconds, now.as_secs() as i64)
}

fn format_at(kind: Date, seconds: i64, now: i64) -> String {
    let (Some(at), Some(today)) = (local(seconds), local(now)) else {
        return String::new();
    };
    let write = |format: &CStr| {
        let mut buf = [0u8; 128];
        // SAFETY: the format is terminated, the local calendar time initialized,
        // and the length supplied to strftime is the whole writable buffer.
        let n = unsafe { libc::strftime(buf.as_mut_ptr().cast(), buf.len(), format.as_ptr(), &at) };
        String::from_utf8_lossy(&buf[..n]).into_owned()
    };
    let same_day = at.tm_year == today.tm_year && at.tm_yday == today.tm_yday;
    let relative = || {
        if same_day {
            return Some("Today");
        }
        let mut yesterday = today;
        yesterday.tm_mday -= 1;
        yesterday.tm_isdst = -1;
        // SAFETY: normalize a local calendar date, including across DST changes.
        unsafe { libc::mktime(&mut yesterday) };
        (at.tm_year == yesterday.tm_year && at.tm_yday == yesterday.tm_yday).then_some("Yesterday")
    };
    match kind {
        Date::Clock => write(c"%H:%M"),
        Date::MonthDay => write(c"%b %-d"),
        Date::Day => write(c"%b %-d, %Y"),
        Date::FullDay => write(c"%B %-d, %Y"),
        Date::ShortTime => write(c"%b %-d, %H:%M"),
        Date::DateTime => write(c"%b %-d, %Y, %H:%M"),
        Date::RelativeDay => relative()
            .map(str::to_owned)
            .unwrap_or_else(|| write(c"%b %-d, %Y")),
        Date::RelativeTime => relative()
            .map(|d| format!("{d} at {}", write(c"%H:%M")))
            .unwrap_or_else(|| write(c"%b %-d, %Y, %H:%M")),
        Date::InSentence => relative()
            .map(|d| format!("{} at {}", d.to_lowercase(), write(c"%H:%M")))
            .unwrap_or_else(|| {
                if today.tm_year == at.tm_year {
                    write(c"%b %-d")
                } else {
                    write(c"%b %-d, %Y")
                }
            }),
        Date::Take => {
            if same_day {
                write(c"%H:%M")
            } else {
                write(c"%b %-d")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relative_dates_use_local_days() {
        let mut noon = local(1_700_000_000).unwrap();
        noon.tm_hour = 12;
        // SAFETY: normalize a valid local time.
        let now = unsafe { libc::mktime(&mut noon) };
        assert_eq!(format_at(Date::RelativeDay, now, now), "Today");
        assert_eq!(format_at(Date::RelativeDay, now - 86400, now), "Yesterday");
        assert_eq!(
            format_at(Date::Take, now, now),
            format_at(Date::Clock, now, now)
        );
        assert!(!format_at(Date::Day, -1, now).is_empty());
    }
}
