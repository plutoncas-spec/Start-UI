use start_core::{civil_from_days, timezone_offset_at, Timezone};

/// Wall-clock time without pulling in `chrono`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    /// Minutes east of UTC, from the zone's arithmetic offset (no tzset).
    pub tz_offset: i16,
    pub valid: bool,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Local time for `zone` computed arithmetically from the cached TZif
/// transitions (start-core): no `tzset()`, no `TZ_LOCK`, no env mutation,
/// safe to call on the 1 Hz snapshot path and from the picker render.
pub fn local_now_in(zone: &Timezone) -> LocalTime {
    let secs = now_secs();
    if secs < 0 {
        return LocalTime::default();
    }
    let offset =
        timezone_offset_at(zone.id, secs.div_euclid(60)).unwrap_or(zone.offset as i16 * 60);
    let local = secs + i64::from(offset) * 60;
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    if !(1970..=2100).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return LocalTime::default();
    }
    LocalTime {
        year,
        month,
        day,
        hour: (rem / 3600) as u8,
        minute: (rem / 60 % 60) as u8,
        tz_offset: offset,
        valid: true,
    }
}

/// Current process-zone offset in minutes, from the `TZ` environment
/// name resolved arithmetically; `0` when no usable zone name is set.
pub fn system_tz_offset_minutes() -> i16 {
    let secs = now_secs();
    if let Ok(tz) = std::env::var("TZ") {
        let name = tz.trim_start_matches(':');
        if let Some(offset) = timezone_offset_at(name, secs.div_euclid(60)) {
            return offset;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_valid_on_linux() {
        let zone = start_core::timezone_by_name("Etc/UTC").expect("UTC zone");
        let time = local_now_in(zone);
        assert!(time.valid);
        assert!(time.year >= 1970);
        assert!((1..=12).contains(&time.month));
        assert!((1..=31).contains(&time.day));
        assert!(time.hour < 24);
        assert!(time.minute < 60);
        assert_eq!(time.tz_offset, 0);
    }
}
