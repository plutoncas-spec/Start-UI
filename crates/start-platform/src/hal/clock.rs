use start_core::with_timezone_lock;

/// Wall-clock time without pulling in `chrono`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    /// Minutes east of UTC, taken from the active `TZ` rule.
    pub tz_offset: i16,
    pub valid: bool,
}

pub fn local_now() -> LocalTime {
    with_timezone_lock(|| {
        // SAFETY: `time` and `localtime_r` are thread-safe here (we pass our own
        // `tm`), and the pointers are valid for the duration of the calls.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            if now == -1 {
                return LocalTime::default();
            }
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&now, &mut tm).is_null() {
                return LocalTime::default();
            }
            if !(0..=23).contains(&tm.tm_hour) || !(0..=59).contains(&tm.tm_min) {
                return LocalTime::default();
            }
            let year = (tm.tm_year + 1900) as u16;
            let month = (tm.tm_mon + 1) as u8;
            let day = tm.tm_mday as u8;
            if !(1970..=2100).contains(&year)
                || !(1..=12).contains(&month)
                || !(1..=31).contains(&day)
            {
                return LocalTime::default();
            }
            let tz_offset = (tm.tm_gmtoff / 60).clamp(-720, 840) as i16;
            LocalTime {
                year,
                month,
                day,
                hour: tm.tm_hour as u8,
                minute: tm.tm_min as u8,
                tz_offset,
                valid: true,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_valid_on_linux() {
        let time = local_now();
        assert!(time.valid);
        assert!(time.year >= 1970);
        assert!((1..=12).contains(&time.month));
        assert!((1..=31).contains(&time.day));
        assert!(time.hour < 24);
        assert!(time.minute < 60);
        assert!((-720..=840).contains(&time.tz_offset));
    }
}
