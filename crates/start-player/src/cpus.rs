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

/// Dónde va un hilo del host y su nice (None deja el suyo). El hilo principal
/// corre los frames y los dibuja. El hilo `emu` no cede a nadie en su CPU.
/// Escritores de traza y el propio colocador ceden a todo.
pub fn host_thread(main: bool, comm: &str) -> (Place, Option<i32>) {
    match comm {
        _ if main => (Place::Emu, Some(-10)),
        "emu" => (Place::Emu, Some(-10)),
        "chd" => (Place::Rest, Some(-5)),
        "nodo-ftrace"
        | "slot-ftrace"
        | "slot-cpus"
        | "start-player-ftrace"
        | "start-player-cpus" => (Place::Rest, Some(10)),
        _ => (Place::Rest, None),
    }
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
pub use os::{confine_slot, place_host, Confined};

#[cfg(target_os = "linux")]
mod os {
    use std::collections::HashMap;
    use std::io;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::{host_thread, slot_thread_nice, Place, Plan};

    /// Prioridad RT del hilo `emu`.
    const RT_PRIO: i32 = 10;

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

    /// Coloca los hilos del host según el plan cuando empieza el core.
    /// Un único hilo por proceso (guardia `Once`): el bucle es infinito a
    /// propósito (recoloca hilos nuevos), pero lanzarlo en cada partida
    /// acumularía un hilo huérfano por sesión.
    pub fn place_host(plan: Plan) {
        static PLACED: std::sync::Once = std::sync::Once::new();
        PLACED.call_once(|| {
            let spawned = std::thread::Builder::new()
                .name("start-player-cpus".into())
                .spawn(move || {
                    let pid = std::process::id() as i32;
                    let start = Instant::now();
                    let mut placed: HashMap<i32, String> = HashMap::new();
                    loop {
                        let now = threads();
                        for (tid, comm) in &now {
                            if placed.get(tid) == Some(comm) {
                                continue;
                            }
                            let (at, nice_to) = host_thread(*tid == pid, comm);
                            place(*tid, comm, &plan.cpus(at), nice_to, &mut Vec::new());
                            if at == Place::Emu {
                                // Preferir el emulador frente al trabajo normal-policy en su CPU.
                                if let Err(e) = set_rt(*tid, RT_PRIO) {
                                    eprintln!(
                                        "start-player: cpus: {comm} ({tid}) keeps scheduling: {e}"
                                    );
                                }
                            }
                            placed.insert(*tid, comm.clone());
                        }
                        placed.retain(|tid, _| now.iter().any(|(t, _)| t == tid));
                        let wait = if start.elapsed() < Duration::from_secs(30) {
                            500
                        } else {
                            5000
                        };
                        std::thread::sleep(Duration::from_millis(wait));
                    }
                });
            if let Err(e) = spawned {
                eprintln!("start-player: cpus: threads left to scheduler: {e}");
            }
        });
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
        assert_eq!(
            host_thread(false, "start-player-audio"),
            (Place::Rest, None)
        );
        assert_eq!(
            host_thread(false, "start-player-cpus"),
            (Place::Rest, Some(10))
        );
        assert_eq!(host_thread(false, "worker"), (Place::Rest, None));
    }

    #[test]
    fn audio_thread_gets_the_cpu_first() {
        assert_eq!(slot_thread_nice("start-player-audio"), Some(-10));
        assert_eq!(slot_thread_nice("slot-audio"), Some(-10));
        assert_eq!(slot_thread_nice("start-player-cpus"), None);
    }
}
