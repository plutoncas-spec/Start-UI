use std::time::{Duration, Instant};

const VBLANK_MARGIN: Duration = Duration::from_millis(5);
const WORK_WINDOW: usize = 32;

pub struct Pacer {
    last_return: Option<Instant>,
    /// Periodo nominal del core (p. ej. 20 ms en PAL 50 Hz): el
    /// aprendizaje nunca puede derivar más allá de ±2 % de este valor,
    /// para que el grid de vsync del panel (60 Hz) no acelere juegos
    /// sub-60 Hz hacia la cadencia del panel.
    nominal_period: Duration,
    period: Duration,
    work: Duration,
    works: [Duration; WORK_WINDOW],
    next: usize,
    learns: bool,
    vblank: Option<Instant>,
    aimed: Option<Instant>,
}

impl Default for Pacer {
    fn default() -> Self {
        Self::new(Duration::from_micros(16_667))
    }
}

impl Pacer {
    pub fn new(nominal_period: Duration) -> Self {
        Pacer {
            last_return: None,
            nominal_period,
            period: nominal_period,
            work: Duration::from_millis(4),
            works: [Duration::from_millis(4); WORK_WINDOW],
            next: 0,
            learns: true,
            vblank: None,
            aimed: None,
        }
    }

    pub fn fixed(period: Duration) -> Self {
        Pacer {
            nominal_period: period,
            period,
            learns: false,
            ..Default::default()
        }
    }

    /// Actualiza el periodo nominal (el core cambió de fps en vivo,
    /// p. ej. autodetección de región) y re-acota el periodo aprendido.
    pub fn set_nominal_period(&mut self, nominal: Duration) {
        self.nominal_period = nominal;
        let lo = nominal.mul_f64(0.98);
        let hi = nominal.mul_f64(1.02);
        self.period = self.period.clamp(lo, hi);
    }

    #[allow(dead_code)]
    pub fn from_fps(fps: f64) -> Self {
        let period = if fps.is_finite() && fps > 1.0 && fps < 240.0 {
            Duration::from_secs_f64(1.0 / fps)
        } else {
            Duration::from_micros(16_667)
        };
        Self::new(period)
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    #[allow(dead_code)]
    pub fn work(&self) -> Duration {
        self.work
    }

    #[allow(dead_code)]
    pub fn lock_to(&mut self, vblank: Instant) {
        self.vblank = Some(vblank);
    }

    pub fn wait(&mut self) {
        let now = Instant::now();
        if let Some(left) = self.plan(now).and_then(|at| at.checked_duration_since(now)) {
            std::thread::sleep(left);
        }
    }

    pub fn plan(&mut self, now: Instant) -> Option<Instant> {
        let Some(vblank) = self.vblank else {
            // Sin lock de vsync la cadencia la manda el sleep: despertar
            // exactamente `period - work` después del último present.
            // Restar además el margen de vsync comía ~1,5 ms por frame
            // con swap no bloqueante (interval 0 en cores PAL), que es
            // justo lo que se corrige aquí; con bloqueo, el propio swap
            // absorbe el margen hasta la frontera del panel.
            let delay = self.period.saturating_sub(self.work);
            return self.last_return.map(|last| last + delay);
        };
        let mut earliest = now + self.work;
        if let Some(aimed) = self.aimed {
            earliest = earliest.max(aimed + self.period / 2);
        }
        let target = self.vblank_after(vblank, earliest);
        self.aimed = Some(target);
        Some((target - self.work - VBLANK_MARGIN).max(now))
    }

    fn vblank_after(&self, vblank: Instant, t: Instant) -> Instant {
        let period = self.period.as_nanos().max(1);
        match t.checked_duration_since(vblank) {
            Some(since) => {
                let n = since.as_nanos() / period + 1;
                vblank + Duration::from_nanos((n * period) as u64)
            }
            None => {
                let before = (vblank - t).as_nanos() / period;
                vblank - Duration::from_nanos((before * period) as u64)
            }
        }
    }

    pub fn swapped(&mut self, work: Duration, blocked: bool) -> bool {
        let now = Instant::now();
        let seen = self.last_return.map(|last| now - last);
        self.record(work, blocked, seen, now)
    }

    #[allow(dead_code)]
    pub fn swapped_after(&mut self, work: Duration, blocked: bool, seen: Duration) -> bool {
        self.record(work, blocked, Some(seen), Instant::now())
    }

    fn record(
        &mut self,
        work: Duration,
        blocked: bool,
        seen: Option<Duration>,
        now: Instant,
    ) -> bool {
        let mut missed = false;
        if let Some(seen) = seen {
            missed = seen > self.period.mul_f64(1.5);
            if self.learns
                && blocked
                && seen > Duration::from_millis(12)
                && seen < Duration::from_millis(22)
            {
                // Aprendizaje EMA acotado a ±2 % del nominal: un core
                // PAL de 50 Hz jamás deriva a los 16,67 ms del panel.
                let lo = self.nominal_period.mul_f64(0.98);
                let hi = self.nominal_period.mul_f64(1.02);
                self.period = (self.period.mul_f64(0.95) + seen.mul_f64(0.05)).clamp(lo, hi);
            }
        }
        self.works[self.next] = work;
        self.next = (self.next + 1) % WORK_WINDOW;
        self.work = self.works.iter().copied().max().unwrap_or(work);
        self.last_return = Some(now);
        missed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal_pacer_never_drifts_to_panel_vsync() {
        // Core PAL 50 Hz (20 ms) con swaps bloqueados al grid de 60 Hz.
        let mut pacer = Pacer::new(Duration::from_millis(20));
        for _ in 0..600 {
            pacer.swapped_after(
                Duration::from_millis(4),
                true,
                Duration::from_micros(16_667),
            );
        }
        let period = pacer.period();
        assert!(
            period >= Duration::from_millis(20).mul_f64(0.98),
            "PAL period must stay >= 19.6ms, got {period:?}"
        );
        assert!(
            period <= Duration::from_millis(20).mul_f64(1.02),
            "PAL period must stay <= 20.4ms, got {period:?}"
        );
    }

    #[test]
    fn ntsc_pacer_couples_smoothly_to_panel_vsync() {
        // Core NTSC 60,09 Hz (≈16,64 ms): el aprendizaje sí puede
        // llegar al vsync de 16,67 ms dentro del clamp ±2 %.
        let nominal = Duration::from_secs_f64(1.0 / 60.09);
        let mut pacer = Pacer::new(nominal);
        for _ in 0..600 {
            pacer.swapped_after(
                Duration::from_millis(4),
                true,
                Duration::from_micros(16_667),
            );
        }
        let period = pacer.period();
        assert!(
            period >= nominal.mul_f64(0.98) && period <= nominal.mul_f64(1.02),
            "NTSC period must stay within ±2% of nominal, got {period:?} vs {nominal:?}"
        );
        assert!(
            (period.as_secs_f64() - 1.0 / 60.0).abs() < 0.0005,
            "NTSC period should settle near panel 16.67ms, got {period:?}"
        );
    }

    #[test]
    fn set_nominal_period_reclamps_learned_period() {
        let mut pacer = Pacer::new(Duration::from_micros(16_667));
        pacer.period = Duration::from_millis(17);
        pacer.set_nominal_period(Duration::from_millis(20));
        assert_eq!(pacer.period, Duration::from_millis(20).mul_f64(0.98));
    }
    #[test]
    fn pal_cadence_stays_at_20ms_with_nonblocking_swaps() {
        // Simulación del bucle real con swap interval 0: se duerme hasta
        // el plan, se trabaja `work` y se presenta al instante.
        let work = Duration::from_millis(3);
        let mut pacer = Pacer::new(Duration::from_millis(20));
        let base = Instant::now();
        let mut t = base;
        let mut last_present = base;
        let mut presents = Vec::new();
        for _ in 0..300 {
            if let Some(at) = pacer.plan(t) {
                t = at;
            }
            t += work;
            let seen = t.duration_since(last_present);
            pacer.record(work, false, Some(seen), t);
            last_present = t;
            presents.push(t);
        }
        let intervals: Vec<Duration> = presents
            .windows(2)
            .map(|pair| pair[1].duration_since(pair[0]))
            .collect();
        let avg = intervals[intervals.len() - 200..]
            .iter()
            .sum::<Duration>()
            .div_f64(200.0);
        assert!(
            avg >= Duration::from_millis(20) * 98 / 100
                && avg <= Duration::from_millis(20) * 102 / 100,
            "PAL cadence must stay ~20ms, got {avg:?} (period {:?})",
            pacer.period()
        );
    }

    #[test]
    fn ntsc_cadence_locks_to_vsync_grid() {
        // Swap interval 1: el present termina en la siguiente frontera
        // del panel (60 Hz); la cadencia media debe ser la del panel.
        let grid = Duration::from_secs_f64(1.0 / 60.0);
        let work = Duration::from_millis(3);
        let mut pacer = Pacer::new(Duration::from_secs_f64(1.0 / 60.09));
        let base = Instant::now();
        let mut t = base;
        let mut last_present = base;
        let mut presents = Vec::new();
        for _ in 0..300 {
            if let Some(at) = pacer.plan(t) {
                t = at;
            }
            t += work;
            // El swap termina en la siguiente frontera de vsync.
            let since = t.duration_since(base);
            let n = since.as_nanos() / grid.as_nanos() + 1;
            let done = base + Duration::from_nanos((n * grid.as_nanos()) as u64);
            let seen = done.duration_since(last_present);
            pacer.record(work, true, Some(seen), done);
            t = done;
            last_present = done;
            presents.push(done);
        }
        let intervals: Vec<Duration> = presents
            .windows(2)
            .map(|pair| pair[1].duration_since(pair[0]))
            .collect();
        let avg = intervals[intervals.len() - 200..]
            .iter()
            .sum::<Duration>()
            .div_f64(200.0);
        assert!(
            avg >= Duration::from_micros(16_400) && avg <= Duration::from_micros(16_900),
            "NTSC cadence must lock to panel ~16.67ms, got {avg:?}"
        );
    }
}
