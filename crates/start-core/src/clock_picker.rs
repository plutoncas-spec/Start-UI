//! Date & Time picker: port of the `slot` clock screen logic
//! (`slot-ui/src/clock.rs`) onto Start-UI's sorted IANA zone list.
//!
//! The picker edits LOCAL wall-clock fields in a chosen zone and converts
//! them back to a UTC instant through the real zone offset at that date
//! (via libc `localtime_r`, with the zone's standard offset as fallback).
//! Confirming applies only the *delta* against the seed instant (see
//! [`ClockPicker::confirmed_utc_secs`]) so seconds keep running while the
//! user edits, exactly like slot.

use crate::settings::{
    civil_from_days, days_from_civil, days_in_month, ClockAdjustment, ClockSettings,
};
use crate::timezone::{timezone_offset_at, Timezone, TIMEZONES};

const DAY_MIN: i64 = 1440;
const YEAR_MIN: i64 = 2000;
const YEAR_MAX: i64 = 2099;
/// Cities visible at once in the picker list; Left/Right skip one page.
pub const CITY_PAGE: usize = 6;

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

pub fn month_abbr(month: i64) -> &'static str {
    MONTHS
        .get((month - 1) as usize)
        .copied()
        .unwrap_or_default()
}

fn twelve(hour: i64) -> i64 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

fn meridiem(hour: i64) -> &'static str {
    if hour < 12 {
        "AM"
    } else {
        "PM"
    }
}

fn wrap(v: i64, lo: i64, hi: i64) -> i64 {
    (v - lo).rem_euclid(hi - lo + 1) + lo
}

/// Standard (winter) offset of a zone in minutes.
fn std_offset_min(zone: &Timezone) -> i64 {
    i64::from(zone.offset) * 60
}

/// Offset actually in force for `zone` at `utc_secs`.
fn offset_at(zone: &Timezone, utc_secs: i64) -> i16 {
    timezone_offset_at(zone.id, utc_secs.div_euclid(60)).unwrap_or_else(|| zone.offset as i16 * 60)
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ClockRow {
    NetworkTime,
    Date,
    Time,
    Zone,
    Clock,
}

impl ClockRow {
    pub const ALL: [ClockRow; 5] = [
        ClockRow::NetworkTime,
        ClockRow::Date,
        ClockRow::Time,
        ClockRow::Zone,
        ClockRow::Clock,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ClockRow::NetworkTime => "Set Automatically",
            ClockRow::Date => "Date",
            ClockRow::Time => "Time",
            ClockRow::Zone => "City",
            ClockRow::Clock => "Clock",
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Part {
    Month,
    Day,
    Year,
    Hour,
    Minute,
    Meridiem,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClockPicker {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    zone: &'static Timezone,
    clock_24h: bool,
    network_time: Option<bool>,
    row: usize,
    part: Option<usize>,
    choosing: Option<usize>,
    seed_secs: i64,
}

impl ClockPicker {
    /// Seed the picker from a UTC instant, expressed in `zone`.
    pub fn new(utc_secs: i64, zone: &'static Timezone, clock_24h: bool) -> Self {
        let offset = i64::from(offset_at(zone, utc_secs));
        let local_min = utc_secs.div_euclid(60) + offset;
        let (year, month, day) = civil_from_days(local_min.div_euclid(DAY_MIN));
        let rem = local_min.rem_euclid(DAY_MIN);
        Self {
            year: i64::from(year).clamp(YEAR_MIN, YEAR_MAX),
            month: i64::from(month),
            day: i64::from(day),
            hour: rem / 60,
            minute: rem % 60,
            zone,
            clock_24h,
            network_time: None,
            row: 0,
            part: None,
            choosing: None,
            seed_secs: utc_secs - utc_secs.rem_euclid(60),
        }
    }

    /// Only offer the `Set Automatically` row when `network_time` is
    /// `Some` (i.e. a Wi-Fi network is saved/configured).
    pub fn with_network_time(mut self, network_time: Option<bool>) -> Self {
        self.network_time = network_time;
        self
    }

    pub fn from_ymd(year: i64, month: i64, day: i64) -> Self {
        let zone = crate::timezone::timezone_by_name("Etc/UTC").unwrap_or(&TIMEZONES[0]);
        Self {
            year: year.clamp(YEAR_MIN, YEAR_MAX),
            month,
            day,
            hour: 0,
            minute: 0,
            zone,
            clock_24h: true,
            network_time: None,
            row: 0,
            part: None,
            choosing: None,
            seed_secs: 0,
        }
    }

    /// UTC epoch seconds the edited local fields represent in `zone`.
    pub fn secs(&self) -> i64 {
        let local_min = days_from_civil(self.year as u16, self.month as u8, self.day as u8)
            * DAY_MIN
            + self.hour * 60
            + self.minute;
        // Two-step guess so the DST offset is evaluated at the right
        // instant even when the edit crosses a DST boundary (as in slot).
        let guess = (local_min - std_offset_min(self.zone)) * 60;
        local_min * 60 - i64::from(offset_at(self.zone, guess)) * 60
    }

    /// Seed instant (truncated to the minute) captured at `new`.
    pub fn seed_secs(&self) -> i64 {
        self.seed_secs
    }

    /// Instant to apply on confirm: `now` plus however much the user moved
    /// the clock away from the seed. With automatic network time the
    /// manual edit is dropped entirely (slot semantics).
    pub fn confirmed_utc_secs(&self, now_secs: i64) -> i64 {
        match self.network_time {
            Some(true) => now_secs,
            _ => now_secs + (self.secs() - self.seed_secs),
        }
    }

    /// The full adjustment handed to the HAL on confirm.
    pub fn adjustment(&self, now_secs: i64) -> ClockAdjustment {
        ClockAdjustment {
            clock: ClockSettings::from_utc_secs(self.confirmed_utc_secs(now_secs), self.zone),
            clock_24h: self.clock_24h,
            network_time: self.network_time,
        }
    }

    pub fn zone(&self) -> &'static Timezone {
        self.zone
    }

    pub fn clock_24h(&self) -> bool {
        self.clock_24h
    }

    pub fn year(&self) -> i64 {
        self.year
    }

    pub fn month(&self) -> i64 {
        self.month
    }

    pub fn hour(&self) -> i64 {
        self.hour
    }

    pub fn minute(&self) -> i64 {
        self.minute
    }

    pub fn day(&self) -> i64 {
        self.day
    }

    pub fn network_time(&self) -> Option<bool> {
        self.network_time
    }

    pub fn rows(&self) -> &'static [ClockRow] {
        match self.network_time {
            None => &[
                ClockRow::Date,
                ClockRow::Time,
                ClockRow::Zone,
                ClockRow::Clock,
            ],
            Some(false) => &ClockRow::ALL,
            Some(true) => &[ClockRow::NetworkTime, ClockRow::Zone, ClockRow::Clock],
        }
    }

    pub fn row(&self) -> ClockRow {
        self.rows()[self.row.min(self.rows().len() - 1)]
    }

    fn flip_network_time(&mut self) {
        self.network_time = self.network_time.map(|on| !on);
    }

    pub fn part(&self) -> Option<Part> {
        self.part.and_then(|i| self.parts().get(i).copied())
    }

    fn parts(&self) -> &'static [Part] {
        match (self.row(), self.clock_24h) {
            (ClockRow::Date, _) => &[Part::Month, Part::Day, Part::Year],
            (ClockRow::Time, true) => &[Part::Hour, Part::Minute],
            (ClockRow::Time, false) => &[Part::Hour, Part::Minute, Part::Meridiem],
            _ => &[],
        }
    }

    pub fn highlighted(&self) -> Option<&'static Timezone> {
        self.choosing.map(|i| &TIMEZONES[i])
    }

    pub fn highlighted_index(&self) -> Option<usize> {
        self.choosing
    }

    pub fn choosing(&self) -> bool {
        self.choosing.is_some()
    }

    pub fn editing(&self) -> bool {
        self.part.is_some()
    }

    pub fn up(&mut self) {
        let cities = TIMEZONES.len();
        match (self.choosing, self.part) {
            (Some(i), _) => self.choosing = Some((i + cities - 1) % cities),
            (None, Some(_)) => self.step(1),
            (None, None) => {
                self.row = (self.row + self.rows().len() - 1) % self.rows().len();
                self.part = None;
            }
        }
    }

    pub fn down(&mut self) {
        match (self.choosing, self.part) {
            (Some(i), _) => self.choosing = Some((i + 1) % TIMEZONES.len()),
            (None, Some(_)) => self.step(-1),
            (None, None) => {
                self.row = (self.row + 1) % self.rows().len();
                self.part = None;
            }
        }
    }

    pub fn left(&mut self) {
        match (self.choosing, self.part, self.row()) {
            (Some(i), _, _) => self.choosing = Some(i.saturating_sub(CITY_PAGE)),
            (None, Some(i), _) => self.part = Some(i.saturating_sub(1)),
            (None, None, ClockRow::Clock) => self.clock_24h = !self.clock_24h,
            (None, None, ClockRow::NetworkTime) => self.flip_network_time(),
            _ => {}
        }
    }

    pub fn right(&mut self) {
        match (self.choosing, self.part, self.row()) {
            (Some(i), _, _) => {
                self.choosing = Some((i + CITY_PAGE).min(TIMEZONES.len() - 1));
            }
            (None, Some(i), _) => self.part = Some((i + 1).min(self.parts().len() - 1)),
            (None, None, ClockRow::Clock) => self.clock_24h = !self.clock_24h,
            (None, None, ClockRow::NetworkTime) => self.flip_network_time(),
            _ => {}
        }
    }

    pub fn a(&mut self) {
        if self.b() {
            return;
        }
        if self.row() == ClockRow::NetworkTime {
            return self.flip_network_time();
        }
        if self.row() == ClockRow::Zone {
            self.choosing = TIMEZONES.iter().position(|z| z.id == self.zone.id);
            return;
        }
        self.part = match self.part {
            Some(_) => None,
            None => self.row_opens().then_some(0),
        };
    }

    /// `B` inside the city list picks the highlighted city (like `A`) and
    /// reports `true`; outside the list it reports `false` so the caller
    /// can treat `B` as confirm-and-exit, exactly as slot's app does.
    pub fn b(&mut self) -> bool {
        match self.choosing.take() {
            Some(i) => {
                // Cambiar de ciudad no mueve el instante: se reexpresan los
                // campos en la zona nueva (como `localtime()` tras setear la
                // zona), no se reinterpretan los mismos campos pared en el
                // offset nuevo — eso desplazaría el epoch tantas horas como
                // el offset (p. ej. +5 h al pasar de UTC a Bogotá).
                let instant = self.secs();
                self.zone = &TIMEZONES[i];
                let offset = i64::from(offset_at(self.zone, instant));
                let local_min = instant.div_euclid(60) + offset;
                let (year, month, day) = civil_from_days(local_min.div_euclid(DAY_MIN));
                let rem = local_min.rem_euclid(DAY_MIN);
                self.year = i64::from(year).clamp(YEAR_MIN, YEAR_MAX);
                self.month = i64::from(month);
                self.day = i64::from(day);
                self.hour = rem / 60;
                self.minute = rem % 60;
                true
            }
            None => false,
        }
    }

    fn row_opens(&self) -> bool {
        !self.parts().is_empty() || self.row() == ClockRow::Zone
    }

    /// `(start, len, selected)` window: fixed rows, or the sliding
    /// 6-city page around the highlighted zone while choosing.
    pub fn window(&self) -> (usize, usize, usize) {
        match self.choosing {
            Some(i) => {
                let len = CITY_PAGE.min(TIMEZONES.len());
                let start = i.saturating_sub(len / 2).min(TIMEZONES.len() - len);
                (start, len, i - start)
            }
            None => (0, self.rows().len(), self.row),
        }
    }

    /// Cities currently visible in the picker list.
    pub fn visible_cities(&self) -> &'static [Timezone] {
        let (start, len, _) = self.window();
        &TIMEZONES[start..start + len]
    }

    /// Offset (minutes) in force for `zone` at the edited instant; used for
    /// the `UTC±HH:MM` column of the city list.
    pub fn offset_at(&self, zone: &Timezone) -> i16 {
        offset_at(zone, self.secs())
    }

    fn step(&mut self, by: i64) {
        match self.part() {
            Some(Part::Year) => self.year = wrap(self.year + by, YEAR_MIN, YEAR_MAX),
            Some(Part::Month) => self.month = wrap(self.month + by, 1, 12),
            Some(Part::Day) => {
                let max = i64::from(days_in_month(self.year as u16, self.month as u8));
                self.day = wrap(self.day + by, 1, max);
            }
            Some(Part::Hour) if self.clock_24h => {
                self.hour = wrap(self.hour + by, 0, 23);
            }
            Some(Part::Hour) => {
                self.hour = wrap(self.hour % 12 + by, 0, 11) + self.hour / 12 * 12;
            }
            Some(Part::Minute) => self.minute = wrap(self.minute + by, 0, 59),
            Some(Part::Meridiem) => self.hour = (self.hour + 12) % 24,
            None => {}
        }
        let max = i64::from(days_in_month(self.year as u16, self.month as u8));
        self.day = self.day.min(max);
    }

    /// Value split into `(segment, text)` pieces; separators carry `None`
    /// so the renderer can underline/caret only the active segment.
    pub fn pieces(&self, row: ClockRow) -> Vec<(Option<Part>, String)> {
        match row {
            ClockRow::NetworkTime => vec![(
                None,
                match self.network_time {
                    Some(true) => "On",
                    _ => "Off",
                }
                .into(),
            )],
            ClockRow::Date => vec![
                (Some(Part::Month), month_abbr(self.month).into()),
                (None, " ".into()),
                (Some(Part::Day), format!("{}", self.day)),
                (None, " ".into()),
                (Some(Part::Year), format!("{}", self.year)),
            ],
            ClockRow::Time => {
                let hour = match self.clock_24h {
                    true => format!("{:02}", self.hour),
                    false => format!("{}", twelve(self.hour)),
                };
                let mut v = vec![
                    (Some(Part::Hour), hour),
                    (None, ":".into()),
                    (Some(Part::Minute), format!("{:02}", self.minute)),
                ];
                if !self.clock_24h {
                    v.push((None, " ".into()));
                    v.push((Some(Part::Meridiem), meridiem(self.hour).into()));
                }
                v
            }
            ClockRow::Zone => vec![(None, self.zone.city.into())],
            ClockRow::Clock => vec![(
                None,
                match self.clock_24h {
                    true => "24-Hour",
                    false => "12-Hour",
                }
                .into(),
            )],
        }
    }

    pub fn value_text(&self, row: ClockRow) -> String {
        self.pieces(row).into_iter().map(|(_, s)| s).collect()
    }

    /// `UTC±HH:MM` for the picker's zone at the edited instant.
    pub fn offset_text(&self) -> String {
        utc_offset_text(i64::from(offset_at(self.zone, self.secs())))
    }
}

/// `UTC-05:00` / `UTC+05:45` formatting for a minute offset.
pub fn utc_offset_text(offset_min: i64) -> String {
    let sign = if offset_min < 0 { '-' } else { '+' };
    let abs = offset_min.abs();
    format!("UTC{sign}{:02}:{:02}", abs / 60, abs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timezone::timezone_by_name;

    fn zone(id: &str) -> &'static Timezone {
        timezone_by_name(id).expect("zone in list")
    }

    /// 2026-12-06 14:05:00 UTC.
    const AT: i64 = 1_796_565_900;

    fn on_row(c: &mut ClockPicker, row: ClockRow) {
        while c.row() != row {
            c.down();
        }
    }

    fn open(c: &mut ClockPicker, row: ClockRow, part: Part) {
        on_row(c, row);
        c.a();
        while c.part() != Some(part) {
            c.right();
        }
    }

    #[test]
    fn the_rows_read_as_a_date_a_time_a_city_and_the_clock() {
        // 18:05 UTC en Bogotá (UTC-5) = 13:05 local.
        let c = ClockPicker::new(AT + 4 * 3600, zone("America/Bogota"), false);
        assert_eq!(c.value_text(ClockRow::Date), "DEC 6 2026");
        assert_eq!(c.value_text(ClockRow::Time), "1:05 PM");
        assert_eq!(c.value_text(ClockRow::Zone), "Bogota");
        assert_eq!(c.offset_text(), "UTC-05:00");
        assert_eq!(c.value_text(ClockRow::Clock), "12-Hour");
        let c = ClockPicker::new(AT + 4 * 3600, zone("America/Bogota"), true);
        assert_eq!(c.value_text(ClockRow::Time), "13:05");
        assert_eq!(c.value_text(ClockRow::Clock), "24-Hour");
    }

    #[test]
    fn a_opens_segments_and_arrows_step_them() {
        let mut c = ClockPicker::from_ymd(2026, 8, 12);
        c.a();
        assert_eq!(c.part(), Some(Part::Month));
        c.right();
        c.right();
        c.up();
        assert_eq!(c.value_text(ClockRow::Date), "AUG 12 2027");
        c.left();
        c.left();
        assert_eq!(c.part(), Some(Part::Month));
    }

    #[test]
    fn february_29_is_reachable_in_a_leap_year_and_not_otherwise() {
        let mut c = ClockPicker::from_ymd(2028, 2, 28);
        open(&mut c, ClockRow::Date, Part::Day);
        c.up();
        assert_eq!(c.day(), 29);
        let mut c = ClockPicker::from_ymd(2027, 2, 28);
        open(&mut c, ClockRow::Date, Part::Day);
        c.up();
        assert_eq!(c.day(), 1, "2027 has no 29th of February");
    }

    #[test]
    fn a_day_the_new_month_does_not_have_is_pulled_back() {
        let mut c = ClockPicker::from_ymd(2026, 1, 31);
        open(&mut c, ClockRow::Date, Part::Month);
        c.up();
        assert_eq!((c.month(), c.day()), (2, 28));
    }

    #[test]
    fn year_wraps_between_2000_and_2099() {
        let mut c = ClockPicker::from_ymd(2099, 6, 15);
        open(&mut c, ClockRow::Date, Part::Year);
        c.up();
        assert_eq!(c.value_text(ClockRow::Date), "JUN 15 2000");
    }

    #[test]
    fn meridiem_segment_flips_am_pm() {
        // 14:05 UTC en UTC = 2:05 PM; subir PM -> AM.
        let mut c = ClockPicker::new(AT, zone("Etc/UTC"), false);
        open(&mut c, ClockRow::Time, Part::Meridiem);
        assert_eq!(c.value_text(ClockRow::Time), "2:05 PM");
        c.up();
        assert_eq!(c.value_text(ClockRow::Time), "2:05 AM");
    }

    #[test]
    fn network_time_hidden_without_saved_network_on_top_when_offered() {
        let p = ClockPicker::new(AT, zone("Etc/UTC"), true);
        assert_eq!(p.network_time(), None);
        assert_eq!(p.rows(), &ClockRow::ALL[1..]);
        let p = ClockPicker::new(AT, zone("Etc/UTC"), true).with_network_time(Some(false));
        assert_eq!(p.rows(), &ClockRow::ALL);
        assert_eq!(p.row(), ClockRow::NetworkTime);
        assert_eq!(ClockRow::NetworkTime.label(), "Set Automatically");
    }

    #[test]
    fn turning_network_time_on_hides_date_and_time() {
        let mut p = ClockPicker::new(AT, zone("Etc/UTC"), true).with_network_time(Some(false));
        p.a();
        assert_eq!(p.network_time(), Some(true));
        assert_eq!(
            p.rows(),
            &[ClockRow::NetworkTime, ClockRow::Zone, ClockRow::Clock]
        );
        p.down();
        assert_eq!(p.row(), ClockRow::Zone);
    }

    #[test]
    fn confirming_applies_the_delta_against_the_seed() {
        // Abrir en AT, adelantar el día editado en 1 y confirmar 10 min
        // después: el instante aplicado es AT + 10 min + 1 día, no la
        // hora tecleada a secas (los segundos transcurridos se conservan).
        let mut c = ClockPicker::new(AT, zone("Etc/UTC"), true);
        open(&mut c, ClockRow::Date, Part::Day);
        c.up();
        let confirmed = c.confirmed_utc_secs(AT + 600);
        assert_eq!(confirmed, AT + 600 + 86_400);
        let adj = c.adjustment(AT + 600);
        assert_eq!(adj.clock.utc_secs(), AT + 600 + 86_400);
        assert_eq!(adj.clock.zone, "Etc/UTC");
    }

    #[test]
    fn confirming_with_network_time_on_drops_manual_edits() {
        let c = ClockPicker::new(AT, zone("Etc/UTC"), true).with_network_time(Some(true));
        let confirmed = c.confirmed_utc_secs(AT + 600);
        assert_eq!(confirmed, AT + 600);
    }

    #[test]
    fn city_list_pages_and_picks_with_a_and_b() {
        let mut c = ClockPicker::new(AT, zone("America/Bogota"), true);
        on_row(&mut c, ClockRow::Zone);
        c.a();
        assert_eq!(c.highlighted().map(|z| z.id), Some("America/Bogota"));
        let before = c.highlighted_index().unwrap();
        c.right();
        assert_eq!(c.highlighted_index(), Some(before + CITY_PAGE));
        c.left();
        assert_eq!(c.highlighted_index(), Some(before));
        c.down();
        let picked = c.highlighted().map(|z| z.id).unwrap().to_string();
        assert!(c.b(), "B inside the list picks the city");
        assert_eq!(c.zone().id, picked);
        assert!(!c.b(), "B outside the list means confirm-and-exit");
    }

    fn pick_zone(c: &mut ClockPicker, id: &str) {
        on_row(c, ClockRow::Zone);
        c.a();
        c.choosing = Some(
            TIMEZONES
                .iter()
                .position(|z| z.id == id)
                .expect("zone in list"),
        );
        assert!(c.b(), "B inside the list picks the city");
    }

    #[test]
    fn changing_city_preserves_the_instant_in_both_directions() {
        // AT = 14:05 UTC. Solo cambiar de ciudad (sin tocar la hora) no debe
        // desplazar el epoch: los campos se reexpresan en la zona nueva.
        let mut bogota = ClockPicker::new(AT, zone("Etc/UTC"), true);
        pick_zone(&mut bogota, "America/Bogota");
        assert_eq!(bogota.secs(), AT);
        assert_eq!(bogota.confirmed_utc_secs(AT + 600), AT + 600);
        assert_eq!((bogota.day(), bogota.hour(), bogota.minute()), (6, 9, 5));

        let mut tokyo = ClockPicker::new(AT, zone("Etc/UTC"), true);
        pick_zone(&mut tokyo, "Asia/Tokyo");
        assert_eq!(tokyo.secs(), AT);
        assert_eq!(tokyo.confirmed_utc_secs(AT + 600), AT + 600);
        assert_eq!((tokyo.day(), tokyo.hour(), tokyo.minute()), (6, 23, 5));
    }

    #[test]
    fn changing_city_preserves_the_instant_across_midnight() {
        // 02:05 UTC ya es el día anterior en Bogotá (UTC-5)...
        let early_utc = AT - 12 * 3600;
        let mut bogota = ClockPicker::new(early_utc, zone("Etc/UTC"), true);
        pick_zone(&mut bogota, "America/Bogota");
        assert_eq!(bogota.secs(), early_utc);
        assert_eq!((bogota.day(), bogota.hour(), bogota.minute()), (5, 21, 5));

        // ...y 23:05 UTC ya es el día siguiente en Tokio (UTC+9).
        let late_utc = AT + 9 * 3600;
        let mut tokyo = ClockPicker::new(late_utc, zone("Etc/UTC"), true);
        pick_zone(&mut tokyo, "Asia/Tokyo");
        assert_eq!(tokyo.secs(), late_utc);
        assert_eq!((tokyo.day(), tokyo.hour(), tokyo.minute()), (7, 8, 5));
    }

    #[test]
    fn utc_offset_text_formats_half_and_quarter_hours() {
        assert_eq!(utc_offset_text(345), "UTC+05:45");
        assert_eq!(utc_offset_text(-210), "UTC-03:30");
        assert_eq!(utc_offset_text(0), "UTC+00:00");
        assert_eq!(utc_offset_text(-300), "UTC-05:00");
    }

    #[test]
    fn clock_row_flips_between_12_and_24_hours() {
        let mut c = ClockPicker::new(AT, zone("Etc/UTC"), true);
        on_row(&mut c, ClockRow::Clock);
        assert!(c.clock_24h());
        c.right();
        assert!(!c.clock_24h());
        c.left();
        assert!(c.clock_24h());
    }
}
