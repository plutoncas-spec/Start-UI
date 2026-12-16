/// Integer rectangle. Coordinates are in pixels, `w`/`h` may be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn inset(&self, amount: i32) -> Self {
        Self::new(
            self.x + amount,
            self.y + amount,
            self.w - amount * 2,
            self.h - amount * 2,
        )
    }

    pub fn intersect(&self, other: Rect) -> Rect {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Largest centred rectangle with aspect `aspect` that fits inside
    /// `out_w × out_h` (the single fit algorithm for the software blit,
    /// the fbdev presenter and the GPU frontend scaler). An invalid
    /// aspect (non-finite or ≤ 0) falls back to 4:3.
    pub fn fit_aspect(aspect: f32, out_w: u32, out_h: u32) -> Rect {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect
        } else {
            4.0 / 3.0
        };
        let mut w = (f64::from(out_h) * f64::from(aspect)).round().max(1.0);
        let mut h = f64::from(out_h);
        if w > f64::from(out_w) {
            w = f64::from(out_w);
            h = (w / f64::from(aspect)).round().max(1.0);
        }
        let x = ((f64::from(out_w) - w) * 0.5).round() as i32;
        let y = ((f64::from(out_h) - h) * 0.5).round() as i32;
        Rect::new(x, y, w as i32, h as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersect_clips_both_axes() {
        let a = Rect::new(0, 0, 100, 100);
        let b = Rect::new(80, -20, 50, 50);
        assert_eq!(a.intersect(b), Rect::new(80, 0, 20, 30));
    }

    #[test]
    fn fit_aspect_centres_and_falls_back_to_four_by_three() {
        assert_eq!(
            Rect::fit_aspect(4.0 / 3.0, 720, 480),
            Rect::new(40, 0, 640, 480)
        );
        assert_eq!(Rect::fit_aspect(1.5, 720, 480), Rect::new(0, 0, 720, 480));
        assert_eq!(Rect::fit_aspect(0.5, 720, 480), Rect::new(240, 0, 240, 480));
        assert_eq!(Rect::fit_aspect(0.0, 720, 480), Rect::new(40, 0, 640, 480));
        assert_eq!(Rect::fit_aspect(-1.0, 720, 480), Rect::new(40, 0, 640, 480));
        assert_eq!(
            Rect::fit_aspect(f32::NAN, 720, 480),
            Rect::new(40, 0, 640, 480)
        );
    }

    #[test]
    fn empty_intersection_is_zero_sized() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(20, 20, 10, 10);
        assert!(a.intersect(b).is_empty());
    }
}
