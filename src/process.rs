//! Consommation du moniteur lui-même (et non de la machine) : lue dans `/proc/self`, sans commande externe.
//! Hors Linux (Mac, démo) tout est `None` : indisponible, jamais 0.

use std::path::PathBuf;

/// Ressources du processus rpi-monitor ; `None` = indisponible.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProcessUsage {
    /// Part de la capacité totale de la machine (tous cœurs réunis, 0–100), comme l'indicateur CPU.
    pub cpu_percent: Option<f64>,
    pub rss_bytes: Option<u64>,
    /// Mémoire résidente maximale atteinte depuis le lancement (noyau : `VmHWM`).
    pub peak_rss_bytes: Option<u64>,
    pub threads: Option<u64>,
    /// Descripteurs ouverts, y compris celui qui sert à les compter.
    pub open_files: Option<u64>,
}

/// Relevés successifs : la part de CPU se calcule sur l'écart entre deux relevés.
pub struct ProcessWatch {
    proc_root: PathBuf,
    prev: Option<(u64, u64)>, // tics du processus, tics de toute la machine
}

fn read(p: PathBuf) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

/// `utime + stime` (tics) de `/proc/self/stat`. Le nom du programme, entre parenthèses, peut contenir des espaces.
fn process_ticks(stat: &str) -> Option<u64> {
    let after = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = after.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// Somme des tics de la ligne `cpu` de `/proc/stat` (user, nice, system, idle, iowait, irq, softirq, steal).
fn machine_ticks(stat: &str) -> Option<u64> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let v: Option<Vec<u64>> = line.split_whitespace().skip(1).take(8).map(|x| x.parse().ok()).collect();
    let v = v?;
    (v.len() == 8).then(|| v.iter().sum())
}

/// Valeur d'une ligne `Nom:   123 kB` de `/proc/self/status`, en unités du fichier.
fn status_field(status: &str, name: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.split(':').next() == Some(name))?;
    line.split(':').nth(1)?.split_whitespace().next()?.parse().ok()
}

impl ProcessWatch {
    pub fn new(proc_root: impl Into<PathBuf>) -> Self {
        Self { proc_root: proc_root.into(), prev: None }
    }

    pub fn sample(&mut self) -> ProcessUsage {
        let me = self.proc_root.join("self");
        let status = read(me.join("status")).unwrap_or_default();
        let ticks = read(me.join("stat")).and_then(|s| process_ticks(&s)).zip(read(self.proc_root.join("stat")).and_then(|s| machine_ticks(&s)));
        let cpu_percent = match (self.prev, ticks) {
            (Some((p0, m0)), Some((p1, m1))) if m1 > m0 && p1 >= p0 => Some(100.0 * (p1 - p0) as f64 / (m1 - m0) as f64),
            _ => None, // premier relevé : point de départ seulement
        };
        self.prev = ticks;
        ProcessUsage {
            cpu_percent: cpu_percent.map(|c| c.min(100.0)),
            rss_bytes: status_field(&status, "VmRSS").map(|k| k * 1024),
            peak_rss_bytes: status_field(&status, "VmHWM").map(|k| k * 1024),
            threads: status_field(&status, "Threads"),
            open_files: std::fs::read_dir(me.join("fd")).ok().map(|d| d.count() as u64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn tree(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rpimon-proc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("self/fd")).unwrap();
        d
    }

    fn put(root: &Path, proc_ticks: (u64, u64), machine: u64) {
        // le nom du programme contient un espace et une parenthèse : seul le dernier `)` compte
        let stat = format!("4242 (rpi mon) x) S 1 1 1 0 -1 4194560 100 0 0 0 {} {} 0 0 20 0 5 0 100 1000 300", proc_ticks.0, proc_ticks.1);
        std::fs::write(root.join("self/stat"), stat).unwrap();
        let idle = machine - 100;
        std::fs::write(root.join("stat"), format!("cpu  50 0 50 {idle} 0 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8 0 0\n")).unwrap();
    }

    #[test]
    fn reads_memory_threads_and_open_files_of_the_process() {
        let d = tree("mem");
        std::fs::write(d.join("self/status"), "Name:\trpi-monitor\nVmHWM:\t   20480 kB\nVmRSS:\t   12800 kB\nThreads:\t5\n").unwrap();
        for f in ["0", "1", "2"] {
            std::fs::write(d.join("self/fd").join(f), "").unwrap();
        }
        let u = ProcessWatch::new(&d).sample();
        assert_eq!(u.rss_bytes, Some(12800 * 1024));
        assert_eq!(u.peak_rss_bytes, Some(20480 * 1024));
        assert_eq!((u.threads, u.open_files), (Some(5), Some(3)));
    }

    #[test]
    fn cpu_share_is_the_process_ticks_over_the_whole_machine_ticks_between_two_samples() {
        let d = tree("cpu");
        let mut w = ProcessWatch::new(&d);
        put(&d, (10, 5), 1000);
        assert_eq!(w.sample().cpu_percent, None, "premier relevé : pas encore d'écart");
        put(&d, (14, 7), 1200); // 6 tics du processus sur 200 tics de la machine (tous cœurs)
        assert_eq!(w.sample().cpu_percent, Some(3.0));
    }

    #[test]
    fn missing_or_garbled_files_are_unavailable_not_zero() {
        let d = std::env::temp_dir().join("rpimon-proc-absent");
        let u = ProcessWatch::new(&d).sample();
        assert_eq!(u, ProcessUsage::default());
        let d = tree("garbled");
        std::fs::write(d.join("self/status"), "VmRSS: beaucoup\nThreads:\n").unwrap();
        std::fs::write(d.join("self/stat"), "pas de parenthèse").unwrap();
        let mut w = ProcessWatch::new(&d);
        w.sample();
        let u = w.sample();
        assert_eq!((u.rss_bytes, u.threads, u.cpu_percent), (None, None, None));
    }

    #[test]
    fn a_counter_going_backwards_gives_no_value() {
        let d = tree("back");
        let mut w = ProcessWatch::new(&d);
        put(&d, (10, 5), 1000);
        w.sample();
        put(&d, (10, 5), 900);
        assert_eq!(w.sample().cpu_percent, None);
    }
}
