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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Osd {
    pub kind: OsdKind,
    /// 0..=100 percentage shown by the level bar.
    pub value: u8,
    until: Option<Instant>,
    /// Short status line (Wi-Fi toggles) drawn as a floating toast. Unlike the
    /// level bar it carries arbitrary text, so `Osd` is no longer `Copy`.
    message: Option<String>,
}

impl Osd {
    /// Restart the three-second window on every adjustment.
    pub fn show(&mut self, kind: OsdKind, value: u8, now: Instant) {
        self.kind = kind;
        self.value = value.min(100);
        self.message = None;
        self.until = Some(now + OSD_DURATION);
    }

    /// Floating text message. A new message replaces the previous one and
    /// re-arms the same three-second window.
    pub fn show_message(&mut self, message: impl Into<String>, now: Instant) {
        self.message = Some(message.into());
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

    /// The active text message, if any. Messages take precedence over the
    /// level bar in `render_overlays`.
    pub fn message(&self, now: Instant) -> Option<&str> {
        if !self.until.is_some_and(|until| now < until) {
            return None;
        }
        self.message.as_deref()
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
        assert_eq!(
            osd.visible(now + OSD_DURATION - Duration::from_millis(1)),
            Some((OsdKind::Volume, 20))
        );
        assert_eq!(osd.visible(now + OSD_DURATION), None);

        osd.show(OsdKind::Brightness, 7, now + OSD_DURATION);
        assert_eq!(
            osd.visible(now + OSD_DURATION),
            Some((OsdKind::Brightness, 7))
        );
        osd.clear();
        assert_eq!(osd.visible(now + OSD_DURATION), None);
    }

    #[test]
    fn wifi_messages_override_the_level_bar_and_expire() {
        let now = Instant::now();
        let mut osd = Osd::default();
        osd.show(OsdKind::Volume, 10, now);
        osd.show_message("Enabling WiFi...", now);
        assert_eq!(osd.message(now), Some("Enabling WiFi..."));
        assert_eq!(osd.visible(now), Some((OsdKind::Volume, 10)));
        osd.show_message("WiFi failed: timeout", now + Duration::from_millis(10));
        assert_eq!(
            osd.message(now + Duration::from_millis(10)),
            Some("WiFi failed: timeout")
        );
        assert_eq!(
            osd.message(now + OSD_DURATION + Duration::from_millis(10)),
            None
        );
        // A normal adjustment clears the message so the bar can be drawn again.
        let later = now + OSD_DURATION;
        osd.show(OsdKind::Brightness, 50, later);
        assert_eq!(osd.message(later), None);
        assert_eq!(osd.visible(later), Some((OsdKind::Brightness, 50)));
    }
}
