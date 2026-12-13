//! Afinidad de CPU y prioridades de hilo portadas de unslot `slot/src/cpus.rs`.
//!
//! En la RG34XX (Allwinner H700, 4× Cortex-A53) el planificador por defecto
//! reparte hilos por todos los CPUs, y el hilo `emu` pierde contra ruido en
//! su CPU. Con 4 CPUs online dedicamos:
//! - el último CPU al hilo `emu` (emulación),
//! - el penúltimo al hilo principal (presentación/vídeo),
//! - los restantes a todo lo demás (audio, workers, hilos de sistema).
//!
//! Los hilos se reconocen por nombre; uno cuyo CPU o nice no se pueda fijar
//! se deja como estaba. `SLOT_CPUS=off` / `START_PLAYER_CPUS=off` lo desactiva.

/// Los CPUs de cada clase de hilo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub emu: usize,
    pub video: usize,
    pub rest: Vec<usize>,
}

/// A qué corresponde un hilo en el plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Emu,
    Video,
    Rest,
    /// Todos los CPUs online del plan (máscara ancha del hilo emu).
    All,
}

impl Plan {
    /// Plan para los CPUs online en orden; `None` si hay menos de 4 (no hay
    /// suficientes para reservar dos).
    pub fn for_cpus(online: &[usize]) -> Option<Plan> {
        let [rest @ .., video, emu] = online else {
            return None;
        };
        if rest.len() < 2 {
            return None;
        }
        Some(Plan {
            emu: *emu,
            video: *video,
            rest: rest.to_vec(),
        })
    }

    pub fn cpus(&self, place: Place) -> Vec<usize> {
        match place {
            Place::Emu => vec![self.emu],
            Place::Video => vec![self.video],
            Place::Rest => self.rest.clone(),
            Place::All => self.all(),
        }
    }

    pub fn all(&self) -> Vec<usize> {
        let mut all = self.rest.clone();
        all.extend([self.video, self.emu]);
        all
    }
}

/// Los CPUs que una lista como `/sys/devices/system/cpu/online` nombra:
/// `"0-3"`, `"0,2-3"`.
pub fn parse_cpu_list(text: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',').filter(|p| !p.is_empty()) {
        let (lo, hi) = part.split_once('-').unwrap_or((part, part));
        if let (Ok(lo), Ok(hi)) = (lo.trim().parse::<usize>(), hi.trim().parse::<usize>()) {
            cpus.extend(lo..=hi);
        }
    }
    cpus
}

/// Prioridad RT (SCHED_RR) del hilo `emu` cuando no es el principal.
pub const EMU_RT_PRIO: i32 = 10;

/// Dónde va un hilo del host y su nice (None deja el suyo). El hilo principal
/// corre los frames y los dibuja. El hilo `emu` no cede a nadie en su CPU.
/// El hilo real de emulación `start-emu` va con la máscara ANCHA de todos
/// los CPUs online (aplicada vía `place_current_on_all_cpus` al nacer, no
/// por escaneo de esta tabla): los hilos auxiliares que el core crea dentro
/// de `retro_run` (dynarec, GPU con `gpu_thread_rendering=auto`) heredan la
/// máscara del hilo que los crea, y confinados a un solo CPU se serializaban
/// entre sí mientras los demás núcleos quedaban vacíos (en NextUI/minarch
/// el hilo principal no tiene afinidad fijada en H700 y Linux los reparte).
/// Escritores de traza y el propio colocador ceden a todo.
pub fn host_thread(main: bool, comm: &str) -> (Place, Option<i32>) {
    match comm {
        _ if main => (Place::Emu, Some(-10)),
        // Hilo real de emulación (`Emu::spawn` en `emu.rs`): máscara ancha
        // sobre todos los CPUs online; sin SCHED_RR (ver `thread_policy`).
        "start-emu" => (Place::All, Some(-10)),
        "emu" => (Place::Emu, Some(-10)),
        // El hilo de audio real de Start-UI se llama "start-audio"
        // (`Sink::open` en `audio.rs`); los otros dos son nombres
        // históricos de slot que `slot_thread_nice` ya trataba igual.
        // Los tres comparten política: CPUs restantes, nice -10.
        "start-audio" | "slot-audio" | "start-player-audio" => (Place::Rest, Some(-10)),
        "chd" => (Place::Rest, Some(-5)),
        "nodo-ftrace"
        | "slot-ftrace"
        | "slot-cpus"
        | "start-player-ftrace"
        | "start-player-cpus" => (Place::Rest, Some(10)),
        _ => (Place::Rest, None),
    }
}

/// Política completa de un hilo del host: `(place, nice, rt_prio)`.
/// Decisión PR-4: el hilo PRINCIPAL conserva afinidad (CPU de `Emu`) y
/// `nice = -10`, pero NUNCA recibe SCHED_RR —es el hilo que también
/// atiende menú, guardado diferido y apagado; en RT estricto puede
/// ahogar a los demás en la H700—. Solo el hilo `emu` dedicado (el que
/// ejecuta `retro_run` en su propio hilo) conserva SCHED_RR.
pub fn thread_policy(is_main: bool, comm: &str) -> (Place, Option<i32>, Option<i32>) {
    let (place, nice) = host_thread(is_main, comm);
    let rt_prio = if place == Place::Emu && !is_main {
        Some(EMU_RT_PRIO)
    } else {
        None
    };
    (place, nice, rt_prio)
}

/// El nice que toma un hilo propio de start-player mientras corre el juego;
/// todos se quedan en los CPUs restantes. La salida de sonido pide poco CPU
/// y nunca debe esperar.
pub fn slot_thread_nice(comm: &str) -> Option<i32> {
    match comm {
        "slot-audio" | "start-player-audio" | "start-audio" => Some(-10),
        "slot-ftrace" | "start-player-ftrace" => Some(10),
        _ => None,
    }
}

/// ¿Un `comm` leído de `/proc/self/task/<tid>/comm` corresponde
/// exactamente al nombre buscado? La comparación es exacta tras quitar
/// el salto de línea final: un prefijo coincidente no basta. El
/// kernel trunca `comm` a 15 caracteres, y `"start-audio"` (11) cabe
/// sin truncar, así que la igualdad exacta es la vía correcta aquí.
pub fn comm_matches(comm: &str, wanted: &str) -> bool {
    comm.trim_end() == wanted.trim_end()
}

/// Plan si el entorno lo permite; `None` con <4 CPUs o si está desactivado.
pub fn plan() -> Option<Plan> {
    if std::env::var_os("SLOT_CPUS").is_some_and(|v| v == "off")
        || std::env::var_os("START_PLAYER_CPUS").is_some_and(|v| v == "off")
    {
        return None;
    }
    let online = std::fs::read_to_string("/sys/devices/system/cpu/online").ok()?;
    Plan::for_cpus(&parse_cpu_list(&online))
}

#[cfg(target_os = "linux")]
pub use os::{confine_slot, place_current_on_all_cpus, place_host, place_named_thread, Confined};

#[cfg(target_os = "linux")]
mod os {
    use std::io;
    use std::sync::Mutex;

    use super::{comm_matches, slot_thread_nice, thread_policy, Plan};

    /// Cuántos juegos tienen confinados los hilos de start-player, y sus
    /// nices previos, para que el último en terminar los restaure.
    static CONFINED: Mutex<(usize, Vec<(i32, i32)>)> = Mutex::new((0, Vec::new()));

    fn set_affinity(tid: i32, cpus: &[usize]) -> io::Result<()> {
        // SAFETY: `set` es un bitmask plano, puesto a cero y rellenado aquí; su tamaño se pasa.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for &cpu in cpus {
                libc::CPU_SET(cpu, &mut set);
            }
            if libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &set) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn nice(tid: i32) -> io::Result<i32> {
        // getpriority devuelve -1 también para nice -1; errno decide.
        // SAFETY: errno es por hilo, y getpriority solo lee.
        unsafe {
            *libc::__errno_location() = 0;
            let n = libc::getpriority(libc::PRIO_PROCESS, tid as libc::id_t);
            match io::Error::last_os_error() {
                e if e.raw_os_error().unwrap_or(0) != 0 => Err(e),
                _ => Ok(n),
            }
        }
    }

    /// Da al hilo `tid` el planificador round-robin en tiempo real a `prio`.
    fn set_rt(tid: i32, prio: i32) -> io::Result<()> {
        // SAFETY: sched_param plano, solo su campo `sched_priority`.
        unsafe {
            let param = libc::sched_param {
                sched_priority: prio,
            };
            match libc::sched_setscheduler(tid, libc::SCHED_RR, &param) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    fn set_nice(tid: i32, nice: i32) -> io::Result<()> {
        // SAFETY: llamada plana; Linux guarda un nice por hilo, por id.
        match unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Hilos de este proceso, por id y nombre.
    fn threads() -> Vec<(i32, String)> {
        let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| {
                let tid = e.file_name().to_str()?.parse().ok()?;
                let comm = std::fs::read_to_string(e.path().join("comm")).ok()?;
                Some((tid, comm.trim_end().to_string()))
            })
            .collect()
    }

    fn place(
        tid: i32,
        comm: &str,
        cpus: &[usize],
        nice_to: Option<i32>,
        niced: &mut Vec<(i32, i32)>,
    ) {
        if let Err(e) = set_affinity(tid, cpus) {
            eprintln!("start-player: cpus: {comm} ({tid}) stays where it was: {e}");
        }
        let Some(to) = nice_to else {
            return;
        };
        let was = nice(tid).unwrap_or(0);
        match set_nice(tid, to) {
            Ok(()) => niced.push((tid, was)),
            Err(e) => eprintln!("start-player: cpus: {comm} ({tid}) keeps its nice: {e}"),
        }
    }

    fn list(cpus: &[usize]) -> String {
        match (cpus.first(), cpus.last()) {
            (Some(a), Some(b)) if cpus.len() > 1 && b - a + 1 == cpus.len() => format!("{a}-{b}"),
            _ => cpus
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(","),
        }
    }

    /// Hilos de start-player en los CPUs restantes hasta que se suelta.
    pub struct Confined {
        all: Vec<usize>,
    }

    /// Confina todo hilo de start-player (y los que empiecen) a los CPUs
    /// restantes del plan, incluido el host que empieza después, hasta que
    /// el juego termine y se suelte esto.
    pub fn confine_slot(plan: &Plan) -> Confined {
        let mut confined = CONFINED.lock().unwrap_or_else(|e| e.into_inner());
        let (games, niced) = &mut *confined;
        if *games == 0 {
            eprintln!(
                "start-player: cpus: emu thread on CPU {}, frames on {}, rest on {}",
                plan.emu,
                plan.video,
                list(&plan.rest)
            );
        }
        for (tid, comm) in threads() {
            let nice_to = slot_thread_nice(&comm).filter(|_| *games == 0);
            place(tid, &comm, &plan.rest, nice_to, niced);
        }
        *games += 1;
        Confined { all: plan.all() }
    }

    impl Drop for Confined {
        fn drop(&mut self) {
            let mut confined = CONFINED.lock().unwrap_or_else(|e| e.into_inner());
            let (games, niced) = &mut *confined;
            *games -= 1;
            if *games > 0 {
                return;
            }
            for (tid, _) in threads() {
                let _ = set_affinity(tid, &self.all);
            }
            for (tid, was) in niced.drain(..) {
                let _ = set_nice(tid, was);
            }
        }
    }

    /// Coloca los hilos del host según el plan UNA sola vez, al entrar
    /// en sesión. Sin bucle periódico: no se relee `/proc/self/task` en
    /// segundo plano ni se migran hilos después; los hilos creados más
    /// tarde quedan donde los deje el planificador (o donde los ponga
    /// `confine_slot` si la sesión los crea antes de confinar). El hilo
    /// principal recibe afinidad + `nice -10` pero nunca SCHED_RR (ver
    /// `thread_policy`); el hilo `emu` dedicado conserva su RT.
    pub fn place_host(plan: Plan) {
        let pid = std::process::id() as i32;
        for (tid, comm) in threads() {
            let (at, nice_to, rt_prio) = thread_policy(tid == pid, &comm);
            place(tid, &comm, &plan.cpus(at), nice_to, &mut Vec::new());
            if let Some(prio) = rt_prio {
                // Solo el `emu` dedicado (nunca el principal).
                if let Err(e) = set_rt(tid, prio) {
                    eprintln!("start-player: cpus: {comm} ({tid}) keeps scheduling: {e}");
                }
            }
        }
    }

    /// Ensancha la afinidad del hilo ACTUAL a todos los CPUs online del
    /// plan y le fija nice -10 (`comm` solo etiqueta los fallos en el log).
    /// Lo llaman el hilo que va a ejecutar `retro_run` antes de abrir el
    /// core: `Emu::spawn` en su propio hilo `start-emu`, y el bucle de
    /// sesión en el hilo principal (que es quien realmente corre
    /// `run_frame` en `session.rs`). Nace heredando la máscara confinada
    /// (un solo CPU) de `place_host`/`confine_slot`, y desde dentro se
    /// recoloca antes del primer `retro_run`. Así, todos los hilos que el
    /// core crea después (dynarec, cdrom, GPU con
    /// `gpu_thread_rendering=auto`) heredan la máscara ancha y Linux los
    /// reparte entre los 4 núcleos, igual que en NextUI/minarch, en lugar
    /// de serializarlos en el CPU del emu (verificado en device:
    /// pcsxr-drc/-cdrom/-gpu todos en CPU 3 antes de este ensanche). Sin
    /// SCHED_RR (los hijos del core heredarían su política) y sin tocar a
    /// ningún otro hilo. Sin plan (<4 CPUs o `*_CPUS=off`) no hace nada;
    /// los errores de afinidad/nice se loguean dentro de `place` (tid 0 =
    /// hilo actual) y nunca se propagan.
    pub fn place_current_on_all_cpus(comm: &str) {
        let Some(plan) = super::plan() else {
            return;
        };
        place(0, comm, &plan.all(), Some(-10), &mut Vec::new());
    }

    /// Aplica la política de [`thread_policy`] (hilo no principal) a
    /// todo hilo cuyo `comm` coincida exactamente con `comm`, buscando
    /// una sola vez en `/proc/self/task`. Pensado para hilos que nacen
    /// DESPUÉS de [`place_host`]/[`confine_slot`] en la sesión (el
    /// `start-audio` de `Sink::open`): sin bucle periódico ni
    /// reaplicación por frame. Para `start-audio` la política vigente
    /// es `(Rest, Some(-10), None)`: CPUs restantes del plan (0-1 en
    /// la RG34XX de 4 CPUs) y nice -10, sin SCHED_RR. Si el plan no
    /// existe (<4 CPUs o `*_CPUS=off`) no hace nada. Los errores de
    /// afinidad/nice/RT se loguean como en [`place_host`] y nunca se
    /// propagan: colocar un hilo es un refinamiento, no un requisito.
    /// Quien llama debe garantizar que el `comm` ya está fijado; en
    /// `Sink::open` se invoca tras el handshake del hilo, que sólo
    /// envía `Ok` cuando ya corre con su nombre puesto.
    pub fn place_named_thread(comm: &str) {
        let Some(plan) = super::plan() else {
            return;
        };
        let (at, nice_to, rt_prio) = thread_policy(false, comm);
        let cpus = plan.cpus(at);
        for (tid, thread_comm) in threads() {
            if !comm_matches(&thread_comm, comm) {
                continue;
            }
            place(tid, &thread_comm, &cpus, nice_to, &mut Vec::new());
            if let Some(prio) = rt_prio {
                if let Err(e) = set_rt(tid, prio) {
                    eprintln!("start-player: cpus: {comm} ({tid}) keeps scheduling: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_lists_read_as_sysfs_writes_them() {
        assert_eq!(parse_cpu_list("0-3\n"), vec![0, 1, 2, 3]);
        assert_eq!(parse_cpu_list("0,2-3"), vec![0, 2, 3]);
        assert_eq!(parse_cpu_list("0"), vec![0]);
        assert_eq!(parse_cpu_list(""), Vec::<usize>::new());
    }

    #[test]
    fn four_cpus_give_the_emu_the_last_and_the_frames_the_one_before() {
        let plan = Plan::for_cpus(&[0, 1, 2, 3]).unwrap();
        assert_eq!(plan.emu, 3);
        assert_eq!(plan.video, 2);
        assert_eq!(plan.rest, vec![0, 1]);
        assert_eq!(plan.cpus(Place::Rest), vec![0, 1]);
        assert_eq!(plan.all(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fewer_than_four_cpus_have_no_plan() {
        assert_eq!(Plan::for_cpus(&[0, 1, 2]), None);
        assert_eq!(Plan::for_cpus(&[0]), None);
        assert_eq!(Plan::for_cpus(&[]), None);
    }

    #[test]
    fn a_cpu_taken_offline_moves_the_plan_to_those_left() {
        let plan = Plan::for_cpus(&[0, 1, 3, 4]).unwrap();
        assert_eq!((plan.emu, plan.video, plan.rest), (4, 3, vec![0, 1]));
    }

    #[test]
    fn host_threads_are_told_apart_by_name() {
        assert_eq!(host_thread(true, "start-player"), (Place::Emu, Some(-10)));
        assert_eq!(host_thread(false, "emu"), (Place::Emu, Some(-10)));
        // Audio real ("start-audio") e históricos: Rest con nice -10,
        // alineado con `slot_thread_nice` (antes `host_thread` dejaba
        // `None` y un `start-audio` nacido tras `place_host` se quedaba
        // sin política alguna).
        assert_eq!(host_thread(false, "start-audio"), (Place::Rest, Some(-10)));
        assert_eq!(
            host_thread(false, "start-player-audio"),
            (Place::Rest, Some(-10))
        );
        assert_eq!(
            host_thread(false, "start-player-cpus"),
            (Place::Rest, Some(10))
        );
        assert_eq!(host_thread(false, "worker"), (Place::Rest, None));
        // El hilo real de emulación (`Emu::spawn`) va con máscara ancha.
        assert_eq!(host_thread(false, "start-emu"), (Place::All, Some(-10)));
    }

    #[test]
    fn start_emu_gets_every_online_cpu_while_frames_and_audio_keep_their_place() {
        let plan = Plan::for_cpus(&[0, 1, 2, 3]).unwrap();
        // start-emu: todos los CPUs online del plan (0..=3 en la H700),
        // para que los hilos auxiliares del core creados dentro de
        // `retro_run` hereden la máscara ancha y Linux los reparta.
        let (place, nice) = host_thread(false, "start-emu");
        assert_eq!((place, nice), (Place::All, Some(-10)));
        assert_eq!(plan.cpus(place), vec![0, 1, 2, 3]);
        assert_eq!(plan.cpus(place), plan.all());
        // Sin SCHED_RR: un emu en RT con máscara ancha (y los hijos del
        // core heredando su política) ahogaría al resto de hilos.
        assert_eq!(
            thread_policy(false, "start-emu"),
            (Place::All, Some(-10), None)
        );
        // Frames y audio conservan su colocación de siempre.
        assert_eq!(plan.cpus(Place::Video), vec![2]);
        assert_eq!(host_thread(false, "start-audio"), (Place::Rest, Some(-10)));
        assert_eq!(plan.cpus(host_thread(false, "start-audio").0), vec![0, 1]);
    }

    #[test]
    fn main_thread_never_gets_sched_rr_but_emu_does() {
        // PR-4: principal con afinidad Emu + nice -10, SIN SCHED_RR.
        let (place, nice, rt) = thread_policy(true, "start-player");
        assert_eq!(place, Place::Emu);
        assert_eq!(nice, Some(-10));
        assert_eq!(rt, None);
        // Aunque el principal se llame "emu", manda `is_main`.
        assert_eq!(thread_policy(true, "emu").2, None);
        // El hilo emu dedicado conserva SCHED_RR prio 10.
        let (place, nice, rt) = thread_policy(false, "emu");
        assert_eq!(place, Place::Emu);
        assert_eq!(nice, Some(-10));
        assert_eq!(rt, Some(EMU_RT_PRIO));
        assert_eq!(EMU_RT_PRIO, 10);
        // El resto nunca recibe RT.
        for comm in [
            "start-audio",
            "start-player-audio",
            "worker",
            "chd",
            "start-player-cpus",
        ] {
            assert_eq!(thread_policy(false, comm).2, None, "{comm} sin RT");
        }
        // chd conserva su nice propio sin RT.
        assert_eq!(thread_policy(false, "chd").1, Some(-5));
    }

    #[test]
    fn audio_thread_gets_the_cpu_first() {
        assert_eq!(slot_thread_nice("start-audio"), Some(-10));
        assert_eq!(slot_thread_nice("start-player-audio"), Some(-10));
        assert_eq!(slot_thread_nice("slot-audio"), Some(-10));
        assert_eq!(slot_thread_nice("start-player-cpus"), None);
    }

    #[test]
    fn start_audio_thread_policy_is_rest_nice_minus_10_and_no_rt() {
        // Política pura del hilo real de `Sink::open`: clase Rest
        // (CPUs 0-1 en el plan de 4 CPUs), nice -10 y NUNCA SCHED_RR.
        assert_eq!(
            thread_policy(false, "start-audio"),
            (Place::Rest, Some(-10), None)
        );
        let plan = Plan::for_cpus(&[0, 1, 2, 3]).unwrap();
        let (place, _, rt) = thread_policy(false, "start-audio");
        assert_eq!(plan.cpus(place), vec![0, 1]);
        assert_eq!(rt, None);
    }

    #[test]
    fn comm_matching_is_exact_after_trimming_the_newline() {
        // `/proc/.../comm` llega con `\n` final; el nombre Rust del
        // hilo es "start-audio". Prefijos o sufijos coincidentes no
        // deben contar como el hilo de audio.
        assert!(comm_matches("start-audio\n", "start-audio"));
        assert!(comm_matches("start-audio", "start-audio"));
        assert!(!comm_matches("start-audio2", "start-audio"));
        assert!(!comm_matches("start-aud", "start-audio"));
        assert!(!comm_matches("emu", "start-audio"));
        assert!(!comm_matches("", "start-audio"));
    }
}
