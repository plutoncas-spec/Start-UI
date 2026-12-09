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
    /// Margen de fase antes de la frontera de vsync (solo modo
    /// bloqueante, swap interval 1): 1,5 ms para aterrizar el present
    /// antes del borde y absorber picos de trabajo altos (hires).
    /// Con interval 0 la sesión lo pone a cero para no comer cadencia.
    sleep_margin: Duration,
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
            sleep_margin: Duration::from_micros(1500),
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

    /// Margen de fase previo al vsync (ver `sleep_margin`): la sesión
    /// lo pone a 1,5 ms con swap interval 1 y a cero con intervalo 0.
    pub fn set_sleep_margin(&mut self, margin: Duration) {
        self.sleep_margin = margin;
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
            // `period - work - sleep_margin` después del último present.
            // El margen (1,5 ms con swap bloqueante) hace aterrizar el
            // present justo antes de la frontera del panel y absorbe
            // picos de trabajo (frames hires); con interval 0 la sesión
            // pone el margen a cero y el sleep cubre el periodo exacto.
            let delay = self
                .period
                .saturating_sub(self.work)
                .saturating_sub(self.sleep_margin);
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

/// Acumulador de deadline para cores sub-60 Hz (PAL 50 Hz): el ritmo
/// de `retro_run` lo marca exclusivamente `period` nominal, no el grid
/// de vsync del panel. Cada iteración duerme hasta el deadline
/// vigente y luego lo avanza en pasos exactos de `period` (ajustados
/// solo por el factor DRC de audio, ±0,5 %), así un present bloqueado
/// a 16,7 ms jamás arrastra la cadencia de emulación: la media se
/// mantiene en el periodo nominal aunque haya frames que terminen
/// tarde (el siguiente sleep se acorta, sin espiral).
pub struct EmuDeadline {
    period: Duration,
    next: Option<Instant>,
}

impl EmuDeadline {
    pub fn new(period: Duration) -> Self {
        Self { period, next: None }
    }

    pub fn set_period(&mut self, period: Duration) {
        self.period = period;
    }

    /// Espera restante hasta el deadline vigente (0 si ya pasó). La
    /// primera llamada siembra el deadline en `now` (sin espera).
    pub fn sleep_duration(&mut self, now: Instant) -> Duration {
        self.next.get_or_insert(now).saturating_duration_since(now)
    }

    /// Avanza el deadline `steps` periodos (× factor DRC clampado a
    /// ±0,5 %). Si el acumulado quedó >100 ms por detrás de `now`
    /// (pausa del SO, menú, suspensión), se re-ancla a `now + period`
    /// en vez de entrar en espiral de frames encadenados.
    pub fn advance(&mut self, now: Instant, steps: u32, factor: f64) {
        let factor = if factor.is_finite() {
            factor.clamp(0.995, 1.005)
        } else {
            1.0
        };
        let step = self.period.mul_f64(factor * steps.max(1) as f64);
        match self.next {
            None => self.next = Some(now + self.period),
            Some(next) => {
                let advanced = next + step;
                self.next = Some(if advanced + Duration::from_millis(100) <= now {
                    now + self.period
                } else {
                    advanced
                });
            }
        }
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
        // Régimen interval 0 (PAL): sin margen de fase, el sleep cubre
        // el periodo exacto menos el trabajo.
        pacer.set_sleep_margin(Duration::ZERO);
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
    #[test]
    fn ntsc_cadence_holds_vsync_grid_despite_hires_work_spikes() {
        // Régimen bloqueante (interval 1, margen 1,5 ms por defecto):
        // frames alternos de trabajo normal (3 ms) y pico hires (12 ms)
        // deben seguir aterrizando en la frontera de 60 Hz sin perder
        // el ritmo a 33 ms.
        let grid = Duration::from_secs_f64(1.0 / 60.0);
        let mut pacer = Pacer::new(Duration::from_secs_f64(1.0 / 60.09));
        let base = Instant::now();
        let mut t = base;
        let mut last_present = base;
        let mut presents = Vec::new();
        for i in 0..300 {
            if let Some(at) = pacer.plan(t) {
                t = at;
            }
            let work = if i % 2 == 0 {
                Duration::from_millis(3)
            } else {
                Duration::from_millis(12)
            };
            t += work;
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
            "NTSC cadence with hires spikes must stay ~16.67ms, got {avg:?}"
        );
        let slow = intervals[intervals.len() - 200..]
            .iter()
            .filter(|interval| **interval > Duration::from_millis(20))
            .count();
        assert_eq!(slow, 0, "no frame may slip to the next vsync boundary");
    }
    #[test]
    fn pal_deadline_cadence_stays_at_20ms_despite_vsync_presents() {
        // Core PAL 50 Hz; el present siempre termina en la siguiente
        // frontera de 60 Hz (16,7 ms) aunque el swap sea no bloqueante
        // en la práctica (cola de flips del driver). Con el deadline,
        // los arranques de retro_run quedan clavados a 20,0 ms.
        let period = Duration::from_millis(20);
        let grid = Duration::from_secs_f64(1.0 / 60.0);
        let work = Duration::from_millis(8);
        let mut deadline = EmuDeadline::new(period);
        let base = Instant::now();
        let mut t = base;
        let mut starts = Vec::new();
        for _ in 0..300 {
            let nap = deadline.sleep_duration(t);
            t += nap;
            starts.push(t);
            t += work;
            // Present bloqueado hasta la siguiente frontera de vsync.
            let since = t.duration_since(base);
            let n = since.as_nanos() / grid.as_nanos() + 1;
            let done = base + Duration::from_nanos((n * grid.as_nanos()) as u64);
            deadline.advance(done, 1, 1.0);
            t = done;
        }
        let intervals: Vec<Duration> = starts
            .windows(2)
            .map(|pair| pair[1].duration_since(pair[0]))
            .collect();
        let avg = intervals[intervals.len() - 200..]
            .iter()
            .sum::<Duration>()
            .div_f64(200.0);
        assert!(
            avg >= Duration::from_micros(19_500) && avg <= Duration::from_micros(20_500),
            "PAL run cadence must stay ~20.0ms, got {avg:?}"
        );
    }

    #[test]
    fn emu_deadline_antispiral_resets_after_long_pause() {
        let period = Duration::from_millis(20);
        let base = Instant::now();
        let mut deadline = EmuDeadline::new(period);
        assert_eq!(deadline.sleep_duration(base), Duration::ZERO);
        deadline.advance(base, 1, 1.0);
        // Pausa larga (>100 ms por detrás): se re-ancla a ahora+periodo.
        let later = base + Duration::from_millis(500);
        deadline.advance(later, 1, 1.0);
        assert_eq!(deadline.sleep_duration(later), period);
    }

    #[test]
    fn emu_deadline_factor_is_clamped_to_half_percent() {
        let period = Duration::from_millis(20);
        let base = Instant::now();
        let mut deadline = EmuDeadline::new(period);
        assert_eq!(deadline.sleep_duration(base), Duration::ZERO);
        deadline.advance(base, 1, 1.2);
        // Paso clampado a x1,005: quedan 20,1 ms exactos hasta el deadline.
        assert_eq!(deadline.sleep_duration(base), period.mul_f64(1.005));
    }
    #[test]
    fn ntsc_full_cycle_work_holds_16_67ms_cadence() {
        // Régimen NTSC (Top Gear 2: run≈7,7ms + present≈3,7ms, periodo
        // nominal 16,639ms): con el trabajo de ciclo completo
        // (`complete - wake`, bloqueo incluido) y margen de 1,5 ms, el
        // present aterriza siempre antes de la frontera de 16,67 ms y
        // la cadencia se clava en el grid del panel, sin derivar a
        // 18,4 ms ni perder vsync.
        let grid = Duration::from_secs_f64(1.0 / 60.0);
        let nominal = Duration::from_secs_f64(1.0 / 60.0988);
        let mut pacer = Pacer::new(nominal);
        let base = Instant::now();
        let mut t = base;
        let mut last_present = base;
        let mut presents = Vec::new();
        for _ in 0..300 {
            if let Some(at) = pacer.plan(t) {
                t = at;
            }
            let wake = t;
            // retro_run + conversión + pump (run≈7,7ms medido en log).
            t += Duration::from_micros(7_693);
            // Upload+draw hasta la llamada al swap (present≈3,2ms).
            t += Duration::from_micros(3_245);
            // Swap bloqueante: completa en la siguiente frontera.
            let since = t.duration_since(base);
            let n = since.as_nanos() / grid.as_nanos() + 1;
            let done = base + Duration::from_nanos((n * grid.as_nanos()) as u64);
            let seen = done.duration_since(last_present);
            let work = done.duration_since(wake);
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
            "NTSC full-cycle cadence must stay ~16.67ms, got {avg:?} (period {:?})",
            pacer.period()
        );
        let slow = intervals[intervals.len() - 200..]
            .iter()
            .filter(|interval| **interval > Duration::from_millis(20))
            .count();
        assert_eq!(slow, 0, "no frame may slip past the vsync boundary");
    }
}
