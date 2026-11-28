//! Short-lived on-screen display shared by the launcher and the in-game menu.
//!
//! The OSD is state-only: the graphics crate owns its pixel art, and the app
//! layer decides which adjustment (volume, brightness, colour temperature)
//! just happened.

use std::time::{Duration, Instant};

/// How long the last adjustment stays visible.
pub const OSD_DURATION: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OsdKind {
    #[default]
    Volume,
    Brightness,
    ColorTemperature,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Osd {
    pub kind: OsdKind,
    /// 0..=100 percentage shown by the level bar.
    pub value: u8,
    until: Option<Instant>,
}

impl Osd {
    /// Restart the three-second window on every adjustment.
    pub fn show(&mut self, kind: OsdKind, value: u8, now: Instant) {
        self.kind = kind;
        self.value = value.min(100);
        self.until = Some(now + OSD_DURATION);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn visible(&self, now: Instant) -> Option<(OsdKind, u8)> {
        self.until
            .is_some_and(|until| now < until)
            .then_some((self.kind, self.value))
    }

    /// True once a previously shown OSD has just reached its 3 s deadline.
    pub fn expired(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now >= until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osd_stays_three_seconds_after_the_last_adjustment() {
        let now = Instant::now();
        let mut osd = Osd::default();
        assert_eq!(osd.visible(now), None);

        osd.show(OsdKind::Volume, 20, now);
        assert_eq!(osd.visible(now), Some((OsdKind::Volume, 20)));
        assert_eq!(osd.visible(now + OSD_DURATION - Duration::from_millis(1)), Some((OsdKind::Volume, 20)));
        assert_eq!(osd.visible(now + OSD_DURATION), None);

        osd.show(OsdKind::Brightness, 7, now + OSD_DURATION);
        assert_eq!(osd.visible(now + OSD_DURATION), Some((OsdKind::Brightness, 7)));
        osd.clear();
        assert_eq!(osd.visible(now + OSD_DURATION), None);
    }
}
