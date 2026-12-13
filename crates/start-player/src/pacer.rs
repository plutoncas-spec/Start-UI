use std::time::{Duration, Instant};

const VBLANK_MARGIN: Duration = Duration::from_millis(5);
const WORK_WINDOW: usize = 32;

/// Modos de `Core Sync` de `Frontend` (`0`=Auto por defecto, `1`=Screen,
/// `2`=Native). Cualquier otro valor se trata como Auto.
pub const CORE_SYNC_AUTO: u8 = 0;
pub const CORE_SYNC_SCREEN: u8 = 1;
pub const CORE_SYNC_NATIVE: u8 = 2;

/// ¿`tag` corresponde a PlayStation? Único sistema con excepción de
/// cadencia: su fps nominal (~59,94 Hz) no encaja en el grid del panel
/// y NextUI lo corre a periodo nativo. Acepta cualquier capitalización.
pub(crate) fn is_ps_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("PS")
}

/// Periodo objetivo en microsegundos para `fps` del core, el modo
/// `core_sync` y el `tag` del sistema: Screen usa siempre el periodo del
/// panel RG34XX (`59,155 Hz`, ver `start_platform::PANEL_PERIOD_US` ≈
/// 16.905 µs); Native usa el periodo nominal del core; Auto usa el panel
/// si el core es NTSC (`fps > 55`) y el nominal si es PAL (~50 fps).
///
/// Excepción PS + Auto: se usa el periodo NOMINAL del core (≈16.683 µs a
/// 59,94 Hz) igual que NextUI. Forzar el grid del panel (59,155 Hz) le
/// costaba un 1,43 % de cadencia y, con `dt_scale < 1`, desafinaba el
/// audio. Es consciente del sistema (no global): el resto de cores NTSC
/// conserva el panel. Un `fps` inválido cae al periodo del panel
/// (seguro). Función pura, sin hardware.
pub fn target_period_us(fps: f64, core_sync: u8, tag: &str) -> f64 {
    let nominal_us = if fps.is_finite() && fps > 1.0 {
        1_000_000.0 / fps
    } else {
        return start_platform::PANEL_PERIOD_US;
    };
    match core_sync {
        CORE_SYNC_SCREEN => start_platform::PANEL_PERIOD_US,
        CORE_SYNC_NATIVE => nominal_us,
        _ if is_ps_tag(tag) => nominal_us,
        _ if fps > 55.0 => start_platform::PANEL_PERIOD_US,
        _ => nominal_us,
    }
}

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
    /// Último trabajo real medido durante el warmup. Durante los
    /// primeros `WORK_WINDOW` ciclos no se inserta en `works` (para no
    /// contaminar el máximo de la ventana), pero `plan()` sí lo
    /// descuenta desde el primer frame en vez de la siembra de 4 ms.
    /// Tras el warmup deja de usarse: manda el máximo de la ventana.
    last_work: Option<Duration>,
    works: [Duration; WORK_WINDOW],
    next: usize,
    /// Ciclos `record`/`swapped` ya grabados; durante los primeros
    /// `WORK_WINDOW` el Pacer está en warmup (ver `record`).
    cycles: usize,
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
            last_work: None,
            works: [Duration::from_millis(4); WORK_WINDOW],
            next: 0,
            cycles: 0,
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

    /// Trabajo que `plan()` descuenta del periodo. Durante el warmup
    /// es el último trabajo real medido (`last_work`), o la siembra de
    /// 4 ms si aún no se grabó ningún ciclo; tras el warmup es el
    /// máximo de la ventana `works`, como históricamente. La
    /// comparación es `cycles <= WORK_WINDOW` (no `<`): tras grabarse
    /// los 32 ciclos de warmup, el `plan()` del frame `WORK_WINDOW`
    /// aún debe descontar el último trabajo real, porque su inserción
    /// en la ventana no ocurre hasta grabarse ese mismo frame; solo
    /// entonces `cycles` pasa a 33 y manda el máximo de la ventana,
    /// sin que la siembra vuelva a mandar ni un frame.
    #[allow(dead_code)]
    pub fn work(&self) -> Duration {
        if self.cycles <= WORK_WINDOW {
            self.last_work.unwrap_or(self.work)
        } else {
            self.work
        }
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
                .saturating_sub(self.work())
                .saturating_sub(self.sleep_margin);
            return self.last_return.map(|last| last + delay);
        };
        let work = self.work();
        let mut earliest = now + work;
        if let Some(aimed) = self.aimed {
            earliest = earliest.max(aimed + self.period / 2);
        }
        let target = self.vblank_after(vblank, earliest);
        self.aimed = Some(target);
        Some((target - work - VBLANK_MARGIN).max(now))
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
        // Warmup de arranque (espejo acotado a nuestra ventana de 32
        // del warmup de ~100 frames de NextUI): los primeros
        // WORK_WINDOW ciclos no alimentan la EMA de periodo ni la
        // ventana de trabajo y nunca cuentan como missed, para que el
        // trabajo de arranque no contamine la media/max ni provoque
        // frameskip en la primera muestra. Pero el último trabajo real
        // sí se guarda en `last_work` y `plan()` lo descuenta desde el
        // primer frame: sin esto, el plan dormía siempre
        // `periodo - 4ms - margen` durante 32 ciclos aunque el trabajo
        // real fuese 11-19 ms, estirando cada ciclo a 22-34 ms hasta
        // que el frame 33 lo resolvía de golpe. En el primer ciclo no
        // warmup (el de índice WORK_WINDOW al grabar) el trabajo por
        // fin entra en la ventana y manda su máximo, como siempre.
        let warming_up = self.cycles < WORK_WINDOW;
        self.cycles = self.cycles.saturating_add(1);
        let mut missed = false;
        if let Some(seen) = seen {
            missed = !warming_up && seen > self.period.mul_f64(1.5);
            if !warming_up
                && self.learns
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
        if !warming_up {
            self.works[self.next] = work;
            self.next = (self.next + 1) % WORK_WINDOW;
            self.work = self.works.iter().copied().max().unwrap_or(work);
        } else {
            // Warmup: sin insertar en la ventana, pero el trabajo real
            // más reciente queda disponible para el siguiente `plan()`.
            self.last_work = Some(work);
        }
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
    fn target_period_us_follows_core_sync_rules() {
        // Panel 59,155 Hz -> ~16.905 us (tolerancia +-2 us).
        assert_eq!(start_platform::PANEL_REFRESH_HZ, 59.155);
        let panel = start_platform::PANEL_PERIOD_US;
        assert!((panel - 16_905.0).abs() <= 2.0, "panel={panel}");
        // (60,0988, Auto) NTSC -> panel; (60,0988, Screen) -> panel.
        for sync in [CORE_SYNC_AUTO, CORE_SYNC_SCREEN] {
            let us = target_period_us(60.0988, sync, "SNES");
            assert!((us - 16_905.0).abs() <= 2.0, "NTSC sync={sync}: {us}");
        }
        // (50, Screen) PAL elegido a mano -> panel también.
        let us = target_period_us(50.0, CORE_SYNC_SCREEN, "SNES");
        assert!((us - 16_905.0).abs() <= 2.0, "PAL Screen: {us}");
        // (50, Auto) PAL -> nominal del core (20.000 us).
        let us = target_period_us(50.0, CORE_SYNC_AUTO, "SNES");
        assert!((us - 20_000.0).abs() <= 2.0, "PAL Auto: {us}");
        // (60, Native) -> nominal del core (16.666,7 us), no panel.
        let us = target_period_us(60.0, CORE_SYNC_NATIVE, "SNES");
        assert!((us - 16_666.67).abs() <= 2.0, "Native 60: {us}");
        let us = target_period_us(60.0988, CORE_SYNC_NATIVE, "SNES");
        assert!(
            (us - 1_000_000.0 / 60.0988).abs() <= 2.0,
            "Native NTSC: {us}"
        );
        // Valor desconocido = Auto; fps inválido = panel (seguro).
        assert!((target_period_us(50.0, 99, "SNES") - 20_000.0).abs() <= 2.0);
        assert!((target_period_us(f64::NAN, CORE_SYNC_AUTO, "SNES") - panel).abs() < 1e-9);
        assert!((target_period_us(0.0, CORE_SYNC_NATIVE, "SNES") - panel).abs() < 1e-9);
        // Sin filtro por tag/core (salvo la excepción PS): la decisión
        // depende solo del fps del core. NTSC representativo de cada
        // sistema (GB ~59,7; GBA ~59,8; NES ~60,1; SNES 60,0988; SG ~60)
        // en Auto y en Screen cae al periodo de panel; PAL 50 en Auto y
        // Native siempre al nominal del core.
        let ntsc_por_sistema: [(&str, f64); 6] = [
            ("GB", 59.7),
            ("GBC", 59.7),
            ("GBA", 59.8),
            ("NES", 60.1),
            ("SNES", 60.0988),
            ("SG", 60.0),
        ];
        for (sistema, fps) in ntsc_por_sistema {
            for sync in [CORE_SYNC_AUTO, CORE_SYNC_SCREEN] {
                let us = target_period_us(fps, sync, sistema);
                assert!(
                    (us - panel).abs() <= 2.0,
                    "{sistema} NTSC fps={fps} sync={sync}: periodo de panel, got {us}"
                );
            }
            let us_native = target_period_us(fps, CORE_SYNC_NATIVE, sistema);
            assert!(
                (us_native - 1_000_000.0 / fps).abs() <= 2.0,
                "{sistema} Native fps={fps}: periodo nominal, got {us_native}"
            );
        }
        let us_pal_auto = target_period_us(50.0, CORE_SYNC_AUTO, "SNES");
        assert!(
            (us_pal_auto - 20_000.0).abs() <= 2.0,
            "PAL 50 Auto: periodo nominal del core, got {us_pal_auto}"
        );
        let us_pal_native = target_period_us(50.0, CORE_SYNC_NATIVE, "SNES");
        assert!(
            (us_pal_native - 20_000.0).abs() <= 2.0,
            "PAL 50 Native: periodo nominal del core, got {us_pal_native}"
        );
    }

    #[test]
    fn ps_auto_uses_nominal_period_while_screen_keeps_panel() {
        let panel = start_platform::PANEL_PERIOD_US;
        let nominal = 1_000_000.0 / 59.94;
        // PS + Auto (y cualquier capitalización) ⇒ periodo nominal del
        // core, no el grid de 59,155 Hz del panel.
        for tag in ["PS", "ps", "Ps"] {
            let us = target_period_us(59.94, CORE_SYNC_AUTO, tag);
            assert!(
                (us - nominal).abs() <= 2.0,
                "{tag} Auto: periodo nominal del core, got {us}"
            );
            assert!(
                (us - panel).abs() > 100.0,
                "{tag} Auto no debe caer al panel (got {us}, panel {panel})"
            );
            // Screen sigue siendo una elección explícita del panel.
            let screen = target_period_us(59.94, CORE_SYNC_SCREEN, tag);
            assert!(
                (screen - panel).abs() <= 2.0,
                "{tag} Screen: panel, got {screen}"
            );
            // Native también nominal (como cualquier core).
            let native = target_period_us(59.94, CORE_SYNC_NATIVE, tag);
            assert!(
                (native - nominal).abs() <= 2.0,
                "{tag} Native: nominal, got {native}"
            );
        }
        // La excepción es exclusiva de PS: otro tag con el mismo fps
        // conserva el panel.
        let other = target_period_us(59.94, CORE_SYNC_AUTO, "SNES");
        assert!(
            (other - panel).abs() <= 2.0,
            "SNES Auto conserva el panel, got {other}"
        );
        assert!(is_ps_tag("PS") && is_ps_tag("ps") && !is_ps_tag("SNES"));
    }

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
    fn warmup_uses_last_real_work_but_ignores_window_and_ema() {
        // Arranque contaminado (seen y work de ~40 ms) durante los
        // primeros WORK_WINDOW ciclos, seguido de régimen a 16,9 ms.
        let nominal = Duration::from_micros(16_900);
        let mut pacer = Pacer::new(nominal);
        // Sin ningún ciclo grabado aún manda la siembra de 4 ms.
        assert_eq!(pacer.work(), Duration::from_millis(4));
        for i in 0..WORK_WINDOW {
            let missed =
                pacer.swapped_after(Duration::from_millis(40), true, Duration::from_millis(40));
            assert!(!missed, "warmup ciclo {i}: missed debe ser false");
            // El trabajo real del último ciclo ya manda para el
            // siguiente `plan()`, sin esperar al fin del warmup.
            assert_eq!(
                pacer.work(),
                Duration::from_millis(40),
                "warmup ciclo {i}: work() debe ser el último trabajo real"
            );
            // Ni la EMA ni la ventana se alimentan en warmup.
            assert_eq!(pacer.period(), nominal, "warmup ciclo {i}: periodo intacto");
        }
        assert_eq!(pacer.cycles, WORK_WINDOW);
        // Tras grabarse el warmup completo, el `plan()` del frame
        // WORK_WINDOW sigue descontando el último trabajo real (la
        // siembra no vuelve a mandar ni un frame) y el periodo sigue
        // en el objetivo sembrado.
        assert_eq!(pacer.period(), nominal);
        assert_eq!(pacer.work(), Duration::from_millis(40));
        // Régimen normal: a 16,9 ms no hay missed y el periodo se
        // mantiene en el objetivo (± tolerancia de la EMA).
        for _ in 0..32 {
            let missed = pacer.swapped_after(
                Duration::from_millis(4),
                true,
                Duration::from_micros(16_900),
            );
            assert!(!missed);
        }
        let period = pacer.period();
        assert!(
            period >= nominal.mul_f64(0.98) && period <= nominal.mul_f64(1.02),
            "periodo tras el warmup en ±2 % del objetivo: {period:?}"
        );
        // Tras el warmup el trabajo vuelve a insertarse en la ventana.
        pacer.swapped_after(
            Duration::from_millis(7),
            true,
            Duration::from_micros(16_900),
        );
        assert_eq!(pacer.work(), Duration::from_millis(7));
        // Y un seen muy superior al periodo vuelve a contar missed.
        let missed = pacer.swapped_after(Duration::from_millis(4), true, Duration::from_millis(40));
        assert!(missed, "tras el warmup seen > periodo*1,5 es missed");
    }

    #[test]
    fn cadence_from_frame_zero_discounts_real_work_during_warmup() {
        // Trabajo constante de ~11 ms con el periodo objetivo de panel
        // (16,905 ms) en régimen sin bloqueo (margen 0, como el test
        // PAL): si el warmup descontara la siembra de 4 ms, cada
        // intervalo de los frames 1..32 saldría en ~periodo+7 ms
        // (22-34 ms según el trabajo real) y se resolvería de golpe
        // en el frame 33. Con `last_work`, el plan del frame siguiente
        // ya descuenta los 11 ms reales desde el primer swapped.
        let period = Duration::from_micros(16_905);
        let work = Duration::from_millis(11);
        let mut pacer = Pacer::new(period);
        pacer.set_sleep_margin(Duration::ZERO);
        let base = Instant::now();
        // El frame 0 sigue sin dormir: sin retorno previo no hay plan.
        assert_eq!(
            pacer.plan(base),
            None,
            "frame 0 sin dormir (last_return=None)"
        );
        let mut t = base;
        let mut last_present = base;
        let mut presents = Vec::new();
        for _ in 0..96 {
            if let Some(at) = pacer.plan(t) {
                t = at;
            }
            t += work;
            let seen = t.duration_since(last_present);
            pacer.record(work, false, Some(seen), t);
            last_present = t;
            presents.push(t);
        }
        let lo = period.mul_f64(0.98);
        let hi = period.mul_f64(1.02);
        for (i, pair) in presents.windows(2).enumerate() {
            let interval = pair[1].duration_since(pair[0]);
            assert!(
                interval >= lo && interval <= hi,
                "intervalo {i} fuera del ±2 % del periodo desde el frame 0: {interval:?} (periodo {:?})",
                pacer.period()
            );
        }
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
