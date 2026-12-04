//! Thread de collecte + historiques. Indépendant de l'affichage.
//! (Les capteurs eux-mêmes sont dans `sensors/` ; ici : planification et stockage.)

use crate::archive::{Point, Series};
use crate::history::{BucketSeries, RingBuffer, Stats};
use crate::journal::{self, Event, Incident, Level};
use crate::process::{ProcessUsage, ProcessWatch};
use crate::sensors::{parse_throttled, DiskUsage, FanReading, ProcessRam, Sensors, Throttle};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const HISTORY_S: usize = 30 * 60;
const BUCKET_S: f64 = 10.0;
const FAST: Duration = Duration::from_millis(500); // ventilateur
const SLOW_EVERY: u32 = 2; // autres métriques : 1 s
const TOP_EVERY: u32 = 10; // applications gourmandes en RAM, démarrage et charge moyenne : 5 s
const TOP_N: usize = 5;
const DISK_EVERY: u32 = 60; // points de montage : 30 s
const PROCESS_EVERY: u32 = 20; // consommation du moniteur lui-même : 10 s
pub const ARCHIVE_S: f64 = 48.0 * 3600.0; // historique long
const ARCHIVE_STEP_S: f64 = 10.0;
pub const MAX_CORES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Cpu,
    Freq,
    Power,
    Ram,
    Swap,
    Temp,
    Fan,
    Throttle,
}

impl Key {
    pub const ALL: [Key; 8] = [Key::Cpu, Key::Ram, Key::Swap, Key::Freq, Key::Power, Key::Temp, Key::Fan, Key::Throttle];

    /// Identifiant stable (API, fichier de sauvegarde).
    pub fn id(self) -> &'static str {
        match self {
            Key::Cpu => "cpu",
            Key::Freq => "freq",
            Key::Power => "power",
            Key::Ram => "ram",
            Key::Swap => "swap",
            Key::Temp => "temp",
            Key::Fan => "fan",
            Key::Throttle => "throttle",
        }
    }

    fn index(self) -> usize {
        Key::ALL.iter().position(|&k| k == self).unwrap_or(0)
    }
}

/// Copie des données d'un indicateur, prise sous verrou.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub values: Vec<f64>,
    pub last: Option<f64>,
    pub stats: Option<Stats>,
}

/// Mesures lentes (1 s) d'un relevé.
#[derive(Debug, Clone, Default)]
pub struct Readings {
    pub cpu: Option<f64>,
    pub freq: Option<f64>,
    pub power: Option<f64>,
    pub ram: Option<f64>,
    pub swap: Option<f64>,
    pub temp: Option<f64>,
    pub throttle: Option<Throttle>,
    pub cores: Vec<Option<f64>>, // charge de chaque cœur ; vide = indisponible
}

/// Historiques de tous les indicateurs (30 min) + dernières lectures détaillées.
pub struct History {
    rings: [RingBuffer; 6], // cpu, freq, power, ram, temp, swap
    core_rings: Vec<RingBuffer>, // 30 min par cœur de CPU (TUI)
    fan: BucketSeries,
    throttle: BucketSeries,
    fan_last: Option<FanReading>,
    throttle_last: Option<Throttle>,
    cores_last: Vec<Option<f64>>,
    top_ram: Vec<ProcessRam>, // dernier relevé, sans historique
    disks: Vec<DiskUsage>,    // idem
    archive: [Series; 8], // 48 h horodatées, indexées comme `Key::ALL`
    cores: Vec<Series>,   // 48 h par cœur de CPU, créées au fur et à mesure
    seen: [Option<f64>; 8], // heure de la dernière mesure de chaque indicateur, indexée comme `Key::ALL`
    save: Option<SaveStatus>, // aucune sauvegarde configurée tant qu'aucune n'a été tentée
    boot_ts: Option<f64>,
    load: Option<[f64; 3]>,
    started_ts: Option<f64>,
    process: ProcessUsage,
}

/// Disponibilité : démarrage de la machine, lancement du service, charge moyenne (1, 5, 15 min)
/// et début de l'historique conservé ; `None` = indisponible.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Uptime {
    pub boot_ts: Option<f64>,
    pub started_ts: Option<f64>,
    pub load: Option<[f64; 3]>,
    pub history_since_ts: Option<f64>,
}

/// Issue des sauvegardes de l'historique : dernière réussite, dernier échec (heure, message).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SaveStatus {
    pub last_ok: Option<f64>,
    pub last_error: Option<(f64, String)>,
}

impl SaveStatus {
    /// Vrai tant que le dernier essai de sauvegarde a échoué.
    pub fn failing(&self) -> bool {
        self.last_error.as_ref().is_some_and(|(t, _)| self.last_ok.is_none_or(|ok| *t > ok))
    }
}

fn ring_index(key: Key) -> Option<usize> {
    match key {
        Key::Cpu => Some(0),
        Key::Freq => Some(1),
        Key::Power => Some(2),
        Key::Ram => Some(3),
        Key::Temp => Some(4),
        Key::Swap => Some(5),
        Key::Fan | Key::Throttle => None,
    }
}

impl History {
    pub fn new() -> Self {
        Self {
            rings: std::array::from_fn(|_| RingBuffer::new(HISTORY_S)),
            core_rings: vec![],
            fan: BucketSeries::new(BUCKET_S, HISTORY_S / BUCKET_S as usize),
            throttle: BucketSeries::new(BUCKET_S, HISTORY_S / BUCKET_S as usize),
            fan_last: None,
            throttle_last: None,
            cores_last: vec![],
            top_ram: vec![],
            disks: vec![],
            archive: std::array::from_fn(|_| Series::new(ARCHIVE_STEP_S, ARCHIVE_S)),
            cores: vec![],
            seen: [None; 8],
            save: None,
            boot_ts: None,
            load: None,
            started_ts: None,
            process: ProcessUsage::default(),
        }
    }

    /// Heure (s, epoch) de la dernière mesure réussie d'un indicateur ; `None` s'il n'a jamais été mesuré.
    pub fn last_seen(&self, key: Key) -> Option<f64> {
        self.seen[key.index()]
    }

    fn mark_seen(&mut self, key: Key, ts: f64, measured: bool) {
        if measured {
            self.seen[key.index()] = Some(ts);
        }
    }

    pub fn record_save(&mut self, ts: f64, outcome: Result<(), String>) {
        let s = self.save.get_or_insert_with(SaveStatus::default);
        match outcome {
            Ok(()) => s.last_ok = Some(ts),
            Err(e) => s.last_error = Some((ts, e)),
        }
    }

    pub fn record_uptime(&mut self, boot_ts: Option<f64>, load: Option<[f64; 3]>) {
        self.boot_ts = boot_ts;
        self.load = load;
    }

    /// Heure de lancement du service (s, epoch).
    pub fn record_started(&mut self, ts: f64) {
        self.started_ts = Some(ts);
    }

    pub fn uptime(&self) -> Uptime {
        let history_since_ts = self
            .archive
            .iter()
            .filter_map(|s| s.points(None).first().map(|p| p.ts))
            .min_by(f64::total_cmp);
        Uptime { boot_ts: self.boot_ts, started_ts: self.started_ts, load: self.load, history_since_ts }
    }

    pub fn record_process(&mut self, usage: ProcessUsage) {
        self.process = usage;
    }

    /// Dernier relevé de la consommation du moniteur lui-même.
    pub fn process(&self) -> ProcessUsage {
        self.process
    }

    pub fn save_status(&self) -> Option<&SaveStatus> {
        self.save.as_ref()
    }

    pub fn record_fast(&mut self, ts: f64, fan: Option<FanReading>) {
        let active = fan.and_then(|f| f.active());
        self.fan.add(ts, active);
        self.archive[Key::Fan.index()].add(ts, active.map(f64::from));
        self.mark_seen(Key::Fan, ts, active.is_some());
        self.fan_last = fan;
    }

    pub fn record_top(&mut self, top: Vec<ProcessRam>) {
        self.top_ram = top;
    }

    pub fn record_disks(&mut self, disks: Vec<DiskUsage>) {
        self.disks = disks;
    }

    pub fn disks(&self) -> &[DiskUsage] {
        &self.disks
    }

    pub fn top_ram(&self) -> &[ProcessRam] {
        &self.top_ram
    }

    pub fn record_slow(&mut self, ts: f64, r: &Readings) {
        for (ring, v) in self.rings.iter_mut().zip([r.cpu, r.freq, r.power, r.ram, r.temp, r.swap]) {
            ring.add(v);
        }
        for (key, v) in [Key::Cpu, Key::Freq, Key::Power, Key::Ram, Key::Temp, Key::Swap]
            .into_iter()
            .zip([r.cpu, r.freq, r.power, r.ram, r.temp, r.swap]) {
            self.archive[key.index()].add(ts, v);
            self.mark_seen(key, ts, v.is_some());
        }
        for (i, v) in r.cores.iter().take(MAX_CORES).enumerate() {
            if self.core_rings.len() <= i {
                self.core_rings.push(RingBuffer::new(HISTORY_S));
            }
            self.core_rings[i].add(*v);
            if self.cores.len() <= i {
                self.cores.push(Series::new(ARCHIVE_STEP_S, ARCHIVE_S));
            }
            self.cores[i].add(ts, *v);
        }
        let throttling = r.throttle.as_ref().map(Throttle::active);
        self.throttle.add(ts, throttling);
        self.archive[Key::Throttle.index()].add(ts, throttling.map(f64::from));
        self.mark_seen(Key::Throttle, ts, throttling.is_some());
        self.throttle_last = r.throttle.clone();
        self.cores_last = r.cores.clone();
    }

    pub fn snapshot(&self, key: Key) -> Snapshot {
        match (ring_index(key), key) {
            (Some(i), _) => {
                let r = &self.rings[i];
                Snapshot { values: r.values(), last: r.last(), stats: r.stats() }
            }
            (None, Key::Fan) => bucket_snapshot(&self.fan),
            _ => bucket_snapshot(&self.throttle),
        }
    }

    /// Historique long (48 h) d'un indicateur, à partir de `since` (s, epoch).
    pub fn archive_points(&self, key: Key, since: Option<f64>) -> Vec<Point> {
        self.archive[key.index()].points(since)
    }

    /// Périodes terminées de chaque indicateur, pour la sauvegarde.
    pub fn archive_export(&self) -> Vec<(Key, Vec<Point>)> {
        Key::ALL.into_iter().map(|k| (k, self.archive[k.index()].completed())).collect()
    }

    pub fn archive_import(&mut self, data: Vec<(Key, Vec<Point>)>) {
        for (key, points) in data {
            self.archive[key.index()].restore(points);
        }
    }

    /// Historique long de chaque cœur de CPU (une série par cœur, dans l'ordre).
    pub fn archive_cores(&self, since: Option<f64>) -> Vec<Vec<Point>> {
        self.cores.iter().map(|c| c.points(since)).collect()
    }

    pub fn cores_export(&self) -> Vec<Vec<Point>> {
        self.cores.iter().map(Series::completed).collect()
    }

    pub fn cores_import(&mut self, data: Vec<Vec<Point>>) {
        self.cores = data
            .into_iter()
            .take(MAX_CORES)
            .map(|points| {
                let mut s = Series::new(ARCHIVE_STEP_S, ARCHIVE_S);
                s.restore(points);
                s
            })
            .collect();
    }

    pub fn archive_stats(&self, key: Key, since: Option<f64>) -> Option<Stats> {
        self.archive[key.index()].stats(since)
    }

    /// Dernière charge de chaque cœur (vide si indisponible).
    pub fn cores_last(&self) -> Vec<Option<f64>> {
        self.cores_last.clone()
    }

    pub fn fan_last(&self) -> Option<FanReading> {
        self.fan_last
    }

    pub fn throttle_last(&self) -> Option<Throttle> {
        self.throttle_last.clone()
    }

    /// Valeurs des 30 dernières minutes de chaque cœur (NaN = indisponible), pour la TUI.
    pub fn cores_snapshot(&self) -> Vec<Vec<f64>> {
        self.core_rings.iter().map(RingBuffer::values).collect()
    }

    pub fn reset(&mut self) {
        self.rings.iter_mut().for_each(RingBuffer::clear);
        self.core_rings.iter_mut().for_each(RingBuffer::clear);
        self.fan.clear();
        self.throttle.clear();
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

fn bucket_snapshot(b: &BucketSeries) -> Snapshot {
    Snapshot { values: b.values(), last: b.last(), stats: b.stats() }
}

/// Un capteur en échec ou qui panique donne `None` : la collecte ne s'arrête jamais.
fn safe<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok().flatten()
}

fn now_s() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Échecs consécutifs avant de déclarer un capteur indisponible (une lecture ratée isolée n'est pas un incident).
const SENSOR_FAILURES: u64 = 3;

/// Surveille la disponibilité des capteurs pour le journal. Un capteur jamais mesuré depuis le lancement
/// est du matériel absent (pas d'incident) ; un capteur déjà mesuré qui ne répond plus en est un.
pub struct SensorWatch {
    seen: [bool; 8],
    incidents: [Incident; 8],
}

impl Default for SensorWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl SensorWatch {
    pub fn new() -> Self {
        Self { seen: [false; 8], incidents: std::array::from_fn(|_| Incident::new(SENSOR_FAILURES)) }
    }

    fn observe(&mut self, key: Key, measured: bool, now: Instant) -> Option<Event> {
        let i = key.index();
        let step = if measured {
            self.seen[i] = true;
            self.incidents[i].success(now)
        } else if self.seen[i] {
            self.incidents[i].failure(now)
        } else {
            None
        }?;
        Some(step.event(Level::Warn, "collecteur", "capteur_indisponible", "capteur_retabli").with("capteur", key.id()))
    }

    pub fn slow(&mut self, r: &Readings, now: Instant) -> Vec<Event> {
        [
            (Key::Cpu, r.cpu.is_some()),
            (Key::Freq, r.freq.is_some()),
            (Key::Power, r.power.is_some()),
            (Key::Ram, r.ram.is_some()),
            (Key::Swap, r.swap.is_some()),
            (Key::Temp, r.temp.is_some()),
            (Key::Throttle, r.throttle.is_some()),
        ]
        .into_iter()
        .filter_map(|(k, m)| self.observe(k, m, now))
        .collect()
    }

    pub fn fast(&mut self, fan: Option<FanReading>, now: Instant) -> Vec<Event> {
        self.observe(Key::Fan, fan.and_then(|f| f.active()).is_some(), now).into_iter().collect()
    }
}

fn run(mut sensors: Box<dyn Sensors>, history: Arc<Mutex<History>>, stop: Receiver<()>) {
    let start = Instant::now();
    let mut tick: u32 = 0;
    let mut watch = SensorWatch::new();
    let mut process = ProcessWatch::new("/proc");
    loop {
        let ts = now_s();
        let fan = safe(|| sensors.fan());
        watch.fast(fan, Instant::now()).into_iter().for_each(journal::emit);
        lock(&history).record_fast(ts, fan);
        if tick.is_multiple_of(SLOW_EVERY) {
            let r = Readings {
                cpu: safe(|| sensors.cpu_percent()),
                freq: safe(|| sensors.cpu_freq_mhz()),
                power: safe(|| sensors.power_w()),
                ram: safe(|| sensors.ram_percent()),
                swap: safe(|| sensors.swap_percent()),
                temp: safe(|| sensors.temperature_c()),
                throttle: safe(|| sensors.throttled()).map(parse_throttled),
                cores: catch_unwind(AssertUnwindSafe(|| sensors.cpu_cores_percent())).unwrap_or_default(),
            };
            watch.slow(&r, Instant::now()).into_iter().for_each(journal::emit);
            lock(&history).record_slow(ts, &r);
        }
        if tick.is_multiple_of(TOP_EVERY) {
            let top = catch_unwind(AssertUnwindSafe(|| sensors.top_ram(TOP_N))).unwrap_or_default();
            lock(&history).record_top(top);
            let (boot, load) = (safe(|| sensors.boot_time()), safe(|| sensors.load_avg()));
            lock(&history).record_uptime(boot, load);
        }
        if tick.is_multiple_of(PROCESS_EVERY) {
            let usage = process.sample();
            lock(&history).record_process(usage);
        }
        if tick.is_multiple_of(DISK_EVERY) {
            let disks = catch_unwind(AssertUnwindSafe(|| sensors.disks())).unwrap_or_default();
            lock(&history).record_disks(disks);
        }
        tick += 1;
        // horloge monotone : pas de dérive cumulée
        let wait = (start + FAST * tick).saturating_duration_since(Instant::now());
        if !matches!(stop.recv_timeout(wait), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }
}

fn lock(h: &Mutex<History>) -> MutexGuard<'_, History> {
    h.lock().unwrap_or_else(|e| e.into_inner())
}

/// Thread de collecte : ventilateur toutes les 500 ms, le reste toutes les secondes.
pub struct Monitor {
    history: Arc<Mutex<History>>,
    stop_tx: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn start(sensors: Box<dyn Sensors>) -> Self {
        Self::start_with(sensors, History::new())
    }

    /// Démarre la collecte sur un historique existant (ex. restauré d'une sauvegarde).
    pub fn start_with(sensors: Box<dyn Sensors>, mut history: History) -> Self {
        history.record_started(now_s());
        let history = Arc::new(Mutex::new(history));
        let (stop_tx, stop_rx) = mpsc::channel();
        let h = history.clone();
        let handle = std::thread::Builder::new()
            .name("collector".into())
            .spawn(move || run(sensors, h, stop_rx))
            .expect("démarrage du thread de collecte");
        Self { history, stop_tx: Some(stop_tx), handle: Some(handle) }
    }

    pub fn history(&self) -> Arc<Mutex<History>> {
        self.history.clone()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop_tx.take(); // l'émetteur détruit réveille le thread
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn slow(cpu: Option<f64>, throttle: Option<Throttle>) -> Readings {
        Readings { cpu, throttle, ..Default::default() }
    }

    #[test]
    fn last_measurement_time_is_kept_per_sensor() {
        // (tests de mutation) fenêtre de 30 min : 1800 valeurs au plus
        let mut full = History::new();
        for t in 0..2000 {
            full.record_slow(t as f64, &slow(Some(1.0), None));
        }
        assert_eq!(full.snapshot(Key::Cpu).values.len(), 1800);

        let mut h = History::new();
        assert_eq!(h.last_seen(Key::Cpu), None, "jamais mesuré");
        h.record_slow(100.0, &slow(Some(5.0), None));
        h.record_slow(102.0, &slow(None, None)); // lecture en échec : ce n'est pas une mesure
        h.record_fast(103.0, Some(FanReading { state: Some(0), pwm: None, rpm: None }));
        assert_eq!(h.last_seen(Key::Cpu), Some(100.0));
        assert_eq!(h.last_seen(Key::Fan), Some(103.0));
        assert_eq!(h.last_seen(Key::Throttle), None);
    }

    #[test]
    fn save_outcome_keeps_the_last_success_and_the_last_failure() {
        let mut h = History::new();
        assert!(h.save_status().is_none(), "aucune sauvegarde configurée");
        h.record_save(10.0, Err("disque plein".into()));
        h.record_save(20.0, Ok(()));
        let s = h.save_status().unwrap();
        assert_eq!((s.last_ok, s.last_error.clone()), (Some(20.0), Some((10.0, "disque plein".to_string()))));
    }

    #[test]
    fn slow_readings_are_stored_per_indicator() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cpu: Some(12.0), temp: Some(40.0), ..Default::default() });
        assert_eq!(h.snapshot(Key::Cpu).last, Some(12.0));
        assert_eq!(h.snapshot(Key::Temp).last, Some(40.0));
        assert_eq!(h.snapshot(Key::Ram).last, None);
    }

    #[test]
    fn unavailable_reading_is_nan_in_series_not_zero() {
        let mut h = History::new();
        h.record_slow(100.0, &slow(Some(10.0), None));
        h.record_slow(101.0, &slow(None, None));
        let s = h.snapshot(Key::Cpu);
        assert_eq!(s.last, None);
        assert_eq!(s.values[0], 10.0);
        assert!(s.values[1].is_nan());
        assert_eq!(s.stats.unwrap().mean, 10.0);
    }

    #[test]
    fn fan_activation_on_a_single_measure_stays_visible_in_its_bucket() {
        let mut h = History::new();
        let fan = |on| Some(FanReading { state: Some(on), pwm: Some(0), rpm: Some(0) });
        for i in 0..20 {
            h.record_fast(100.0 + i as f64 * 0.5, fan(i64::from(i == 7)));
        }
        let s = h.snapshot(Key::Fan);
        assert_eq!(s.values.len(), 1);
        assert!(s.values[0] > 0.0);
        assert_eq!(h.fan_last().unwrap().state, Some(0));
    }

    #[test]
    fn throttle_activity_is_bucketed_and_distinguishes_now_from_since_boot() {
        let mut h = History::new();
        let past_only = crate::sensors::parse_throttled(0x80000);
        h.record_slow(100.0, &slow(None, Some(past_only.clone())));
        assert_eq!(h.snapshot(Key::Throttle).values, vec![0.0]); // survenu avant : pas en cours
        assert_eq!(h.throttle_last().unwrap().since_boot, ["limite temp"]);
        h.record_slow(101.0, &slow(None, Some(crate::sensors::parse_throttled(0x4))));
        assert!(h.snapshot(Key::Throttle).values[0] > 0.0);
    }

    #[test]
    fn reset_clears_every_indicator() {
        let mut h = History::new();
        h.record_slow(100.0, &slow(Some(1.0), Some(crate::sensors::parse_throttled(0))));
        h.record_fast(100.0, Some(FanReading { state: Some(1), pwm: None, rpm: None }));
        h.reset();
        for k in [Key::Cpu, Key::Fan, Key::Throttle] {
            assert!(h.snapshot(k).values.is_empty());
        }
    }


    #[test]
    fn archive_receives_slow_and_fast_readings_with_timestamps() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cpu: Some(12.0), ..Default::default() });
        let p = h.archive_points(Key::Cpu, None);
        assert_eq!((p[0].ts, p[0].mean), (100.0, 12.0));
        assert!(h.archive_points(Key::Ram, None).is_empty()); // indisponible : pas de point
        let fan = |on| Some(FanReading { state: Some(on), pwm: None, rpm: None });
        h.record_fast(100.0, fan(1));
        h.record_fast(100.5, fan(0));
        assert_eq!(h.archive_points(Key::Fan, None)[0].mean, 0.5);
        h.record_slow(101.0, &slow(None, Some(crate::sensors::parse_throttled(0x4))));
        assert_eq!(h.archive_points(Key::Throttle, None)[0].mean, 1.0);
    }

    #[test]
    fn top_ram_keeps_the_latest_list_and_survives_reset() {
        let mut h = History::new();
        assert!(h.top_ram().is_empty());
        let p = |n: &str| crate::sensors::ProcessRam { name: n.into(), mb: 10.0, percent: 1.0 };
        h.record_top(vec![p("a")]);
        h.record_top(vec![p("b"), p("c")]);
        h.reset();
        assert_eq!(h.top_ram().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["b", "c"]);
    }

    #[test]
    fn disks_keep_the_latest_list() {
        let mut h = History::new();
        assert!(h.disks().is_empty());
        h.record_disks(vec![crate::sensors::DiskUsage { mount: "/".into(), total_mb: 100.0, used_mb: 25.0 }]);
        assert_eq!(h.disks()[0].mount, "/");
        assert_eq!(h.disks()[0].percent(), 25.0);
    }

    #[test]
    fn reset_does_not_touch_the_archive() {
        let mut h = History::new();
        h.record_slow(100.0, &slow(Some(1.0), None));
        h.reset();
        assert_eq!(h.archive_points(Key::Cpu, None).len(), 1);
        assert!(h.snapshot(Key::Cpu).values.is_empty());
    }

    #[test]
    fn archive_keeps_48_hours() {
        let mut h = History::new();
        h.record_slow(0.0, &slow(Some(1.0), None));
        h.record_slow(49.0 * 3600.0, &slow(Some(2.0), None));
        let p = h.archive_points(Key::Cpu, None);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].mean, 2.0);
    }

    struct Fake;
    impl Sensors for Fake {
        fn cpu_percent(&mut self) -> Option<f64> { Some(1.0) }
        fn cpu_freq_mhz(&mut self) -> Option<f64> { Some(1500.0) }
        fn ram_percent(&mut self) -> Option<f64> { Some(10.0) }
        fn temperature_c(&mut self) -> Option<f64> { Some(40.0) }
        fn power_w(&mut self) -> Option<f64> { Some(3.5) }
        fn fan(&mut self) -> Option<FanReading> { None }
        fn boot_time(&mut self) -> Option<f64> { Some(1_000.0) }
        fn load_avg(&mut self) -> Option<[f64; 3]> { Some([0.5, 0.4, 0.3]) }
    }

    #[test]
    fn uptime_starts_unknown_then_keeps_the_latest_readings() {
        let mut h = History::new();
        assert_eq!(h.uptime(), Uptime::default(), "rien de mesuré : tout indisponible");
        h.record_uptime(Some(1_000.0), Some([0.5, 0.4, 0.3]));
        h.record_uptime(Some(1_000.0), None);
        assert_eq!(h.uptime().boot_ts, Some(1_000.0));
        assert_eq!(h.uptime().load, None, "charge illisible : indisponible, pas l'ancienne valeur");
    }

    #[test]
    fn history_is_available_from_its_oldest_measure_across_indicators() {
        let mut h = History::new();
        assert_eq!(h.uptime().history_since_ts, None);
        h.record_fast(105.0, Some(FanReading { state: Some(1), pwm: None, rpm: None }));
        h.record_slow(112.0, &slow(Some(5.0), None));
        assert_eq!(h.uptime().history_since_ts, Some(100.0), "début de la plus ancienne période de 10 s");
        h.archive_import(vec![(Key::Temp, vec![Point { ts: 40.0, mean: 1.0, min: 1.0, max: 1.0 }])]);
        assert_eq!(h.uptime().history_since_ts, Some(40.0), "mesures rechargées d'une sauvegarde comprises");
    }

    #[test]
    fn monitor_records_in_background() {
        let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();

        let m = Monitor::start(Box::new(Fake));
        std::thread::sleep(Duration::from_millis(700));
        let h = m.history();
        assert_eq!(h.lock().unwrap().snapshot(Key::Power).last, Some(3.5));
        assert_eq!(h.lock().unwrap().snapshot(Key::Temp).last, Some(40.0));
        let ts = h.lock().unwrap().last_seen(Key::Temp).unwrap();
        assert!(ts >= before - 1.0 && ts <= before + 5.0, "mesures horodatées à l'heure réelle : {ts}");
        let up = h.lock().unwrap().uptime();
        assert_eq!((up.boot_ts, up.load), (Some(1_000.0), Some([0.5, 0.4, 0.3])));
        let started = up.started_ts.expect("heure de lancement du service");
        assert!(started >= before - 1.0 && started <= before + 5.0, "{started}");
        m.stop();
    }

    struct Broken;
    impl Sensors for Broken {
        fn cpu_percent(&mut self) -> Option<f64> { panic!("capteur en panne") }
        fn cpu_freq_mhz(&mut self) -> Option<f64> { None }
        fn ram_percent(&mut self) -> Option<f64> { Some(10.0) }
        fn temperature_c(&mut self) -> Option<f64> { Some(40.0) }
        fn fan(&mut self) -> Option<FanReading> { panic!("capteur en panne") }
    }

    #[test]
    fn monitor_survives_failing_and_panicking_sensors() {
        let m = Monitor::start(Box::new(Broken));
        std::thread::sleep(Duration::from_millis(1200));
        let h = m.history();
        assert_eq!(h.lock().unwrap().snapshot(Key::Temp).last, Some(40.0));
        assert_eq!(h.lock().unwrap().snapshot(Key::Cpu).last, None);
        assert!(h.lock().unwrap().snapshot(Key::Temp).values.len() >= 2); // la collecte continue
        m.stop();
    }

    #[test]
    fn stop_is_prompt_and_halts_collection() {
        let m = Monitor::start(Box::new(Fake));
        let h = m.history();
        let t = Instant::now();
        m.stop();
        assert!(t.elapsed() < Duration::from_millis(400), "arrêt trop lent");
        let n = h.lock().unwrap().snapshot(Key::Temp).values.len();
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(h.lock().unwrap().snapshot(Key::Temp).values.len(), n);
    }

    #[test]
    fn per_core_load_is_archived_one_series_per_core() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cores: vec![Some(10.0), Some(90.0), None, Some(40.0)], ..Default::default() });
        h.record_slow(101.0, &Readings { cores: vec![Some(20.0), Some(80.0), None, Some(60.0)], ..Default::default() });
        let cores = h.archive_cores(None);
        assert_eq!(cores.len(), 4);
        assert_eq!(cores[0][0].mean, 15.0);
        assert_eq!(cores[1][0].max, 90.0);
        assert!(cores[2].is_empty(), "un cœur sans mesure n'a pas de point, jamais 0");
        assert_eq!(cores[3][0].ts, 100.0);
    }

    #[test]
    fn readings_without_cores_leave_the_core_archive_empty() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cpu: Some(5.0), ..Default::default() });
        assert!(h.archive_cores(None).is_empty());
    }

    #[test]
    fn core_archive_is_bounded_and_not_touched_by_reset() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cores: vec![Some(1.0); 500], ..Default::default() });
        assert_eq!(h.archive_cores(None).len(), MAX_CORES);
        h.reset();
        assert_eq!(h.archive_cores(None).len(), MAX_CORES);
    }

    #[test]
    fn core_archive_exports_and_imports_completed_periods() {
        let mut h = History::new();
        h.record_slow(100.0, &Readings { cores: vec![Some(10.0), Some(20.0)], ..Default::default() });
        h.record_slow(110.0, &Readings { cores: vec![Some(30.0), Some(40.0)], ..Default::default() });
        let exported = h.cores_export();
        assert_eq!(exported.len(), 2);
        assert_eq!(exported[0].len(), 1); // la période en cours n'est pas figée
        let mut fresh = History::new();
        fresh.cores_import(exported);
        assert_eq!(fresh.archive_cores(None)[1][0].mean, 20.0);
    }

    struct FourCores;
    impl Sensors for FourCores {
        fn cpu_percent(&mut self) -> Option<f64> { Some(50.0) }
        fn cpu_freq_mhz(&mut self) -> Option<f64> { None }
        fn ram_percent(&mut self) -> Option<f64> { None }
        fn temperature_c(&mut self) -> Option<f64> { None }
        fn cpu_cores_percent(&mut self) -> Vec<Option<f64>> { vec![Some(10.0), Some(20.0), Some(30.0), Some(40.0)] }
        fn fan(&mut self) -> Option<FanReading> { None }
    }

    #[test]
    fn monitor_collects_cores_and_survives_a_panicking_core_reader() {
        let m = Monitor::start(Box::new(FourCores));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(m.history().lock().unwrap().archive_cores(None).len(), 4);
        m.stop();
    }

    #[test]
    fn core_ring_buffers_keep_values_for_the_tui_with_nan_for_missing() {
        let mut h = History::new();
        h.record_slow(1.0, &Readings { cores: vec![Some(1.0), None], ..Default::default() });
        let c = h.cores_snapshot();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0], vec![1.0]);
        assert!(c[1][0].is_nan(), "un cœur sans mesure : NaN (indisponible), jamais 0");
    }

    #[test]
    fn core_ring_buffers_are_bounded_and_cleared_by_reset() {
        let mut h = History::new();
        for t in 0..(HISTORY_S + 10) {
            h.record_slow(t as f64, &Readings { cores: vec![Some(5.0)], ..Default::default() });
        }
        assert_eq!(h.cores_snapshot()[0].len(), HISTORY_S);
        h.reset();
        assert!(h.cores_snapshot().iter().all(Vec::is_empty));
    }

    #[test]
    fn a_sensor_that_stops_answering_is_logged_once_then_its_recovery() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let mut w = SensorWatch::new();
        let cpu = |v: Option<f64>| Readings { cpu: v, ..Default::default() };
        assert!(w.slow(&cpu(Some(5.0)), at(0)).is_empty());
        assert!(w.slow(&cpu(None), at(1)).is_empty());
        assert!(w.slow(&cpu(None), at(2)).is_empty());
        let started = w.slow(&cpu(None), at(3));
        assert_eq!(started.iter().map(Event::line).collect::<Vec<_>>(), ["WARN collecteur capteur_indisponible echecs=3 capteur=cpu"]);
        assert!(w.slow(&cpu(None), at(4)).is_empty(), "pas de répétition");
        let back = w.slow(&cpu(Some(6.0)), at(9));
        assert_eq!(back.iter().map(Event::line).collect::<Vec<_>>(), ["INFO collecteur capteur_retabli echecs=4 duree_s=8 capteur=cpu"]);
    }

    #[test]
    fn a_sensor_never_measured_is_absent_hardware_not_an_incident() {
        let t = Instant::now();
        let mut w = SensorWatch::new();
        for s in 0..10 {
            assert!(w.slow(&Readings::default(), t + Duration::from_secs(s)).is_empty());
            assert!(w.fast(None, t + Duration::from_secs(s)).is_empty());
        }
    }

    #[test]
    fn the_fan_is_watched_too() {
        let t = Instant::now();
        let mut w = SensorWatch::new();
        let on = Some(FanReading { state: Some(1), pwm: None, rpm: None });
        assert!(w.fast(on, t).is_empty());
        let evs: Vec<Event> = (1..=3).flat_map(|s| w.fast(None, t + Duration::from_secs(s))).collect();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].field("capteur"), Some(&crate::journal::Value::Id("fan")));
    }

    #[test]
    fn the_monitor_own_usage_is_kept_apart_from_the_machine_indicators() {
        let mut h = History::new();
        assert_eq!(h.process(), ProcessUsage::default(), "indisponible tant que rien n'est relevé");
        let u = ProcessUsage { cpu_percent: Some(0.4), rss_bytes: Some(13_000_000), ..Default::default() };
        h.record_process(u);
        assert_eq!(h.process(), u);
        assert_eq!(h.last_seen(Key::Cpu), None, "n'est pas une mesure de la machine");
    }
}
