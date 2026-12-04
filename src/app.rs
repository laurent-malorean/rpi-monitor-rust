//! État de l'application et mise en forme des indicateurs (pur : sans terminal).

use crate::collector::{History, Key, Uptime};
use crate::sensors::{DiskUsage, ProcessRam, Throttle};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub key: Key,
    pub title: &'static str,
    pub unit: &'static str,
    pub decimals: usize,
    pub fixed: Option<(f64, f64)>, // échelle fixe, sinon auto
    pub min_span: f64,             // amplitude minimale en échelle auto
    pub bars: bool,                // histogramme (ventilateur) plutôt que courbe
    pub step_s: f64,               // pas d'échantillonnage des valeurs stockées
    pub compact: bool,             // sans gros chiffre : ligne plus basse
}

/// Couleur d'un indicateur : `palette::indicator`, tirée de la page Web.
const fn spec(key: Key, title: &'static str, unit: &'static str) -> Spec {
    Spec { key, title, unit, decimals: 1, fixed: None, min_span: 10.0, bars: false, step_s: 1.0, compact: false }
}

/// Occupation d'un disque à partir de laquelle il passe en alerte, puis en critique (en %).
pub const DISK_WARN_PERCENT: f64 = 80.0;
pub const DISK_BAD_PERCENT: f64 = 90.0;

/// Arrondi au supérieur à `decimals` décimales : règle d'affichage commune du terminal et du Web.
/// Le léger retrait absorbe l'erreur de virgule flottante (40.1 × 10 = 401.000…06 ne doit pas donner 40.2).
pub fn round_up(v: f64, decimals: usize) -> f64 {
    let f = 10f64.powi(decimals as i32);
    let r = (v * f - 1e-9).ceil() / f;
    if r == 0.0 { 0.0 } else { r } // jamais « -0 »
}

/// Taille affichée : Mo sous 1 Go, Go sous 1 To, sinon To (arrondi au supérieur, comme les autres valeurs).
pub fn fmt_memory(mb: f64) -> String {
    if mb < 1024.0 {
        format!("{} Mo", round_up(mb, 0))
    } else if mb >= 1024.0 * 1024.0 {
        format!("{:.1} To", round_up(mb / 1024.0 / 1024.0, 1))
    } else {
        format!("{:.1} Go", round_up(mb / 1024.0, 1))
    }
}

/// Durée affichée avec ses deux plus grandes unités (j, h, min), tronquée : « 3 j 4 h », « 4 h 12 min ».
pub fn fmt_duration(s: f64) -> String {
    let min = (s.max(0.0) / 60.0) as u64;
    let (d, h, m) = (min / 1440, min / 60 % 24, min % 60);
    match (d, h) {
        (0, 0) if m == 0 => "moins d’1 min".into(),
        (0, 0) => format!("{m} min"),
        (0, _) if m == 0 => format!("{h} h"),
        (0, _) => format!("{h} h {m} min"),
        (_, 0) => format!("{d} j"),
        _ => format!("{d} j {h} h"),
    }
}

/// Date et heure « JJ/MM/AAAA hh:mm » ; `utc_offset_s` = décalage du fuseau local.
pub fn fmt_datetime(ts: f64, utc_offset_s: f64) -> String {
    let t = (ts + utc_offset_s).floor() as i64;
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // jours depuis 1970 -> date civile (algorithme de H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{day:02}/{month:02}/{year} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

/// Décalage du fuseau local (s), lu une fois avec `date +%z` ; UTC s'il est illisible.
pub fn local_utc_offset() -> f64 {
    let out = std::process::Command::new("date").arg("+%z").output().ok();
    out.and_then(|o| parse_utc_offset(&String::from_utf8_lossy(&o.stdout))).unwrap_or(0.0)
}

fn parse_utc_offset(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let (sign, digits) = match raw.as_bytes().first()? {
        b'+' => (1.0, &raw[1..]),
        b'-' => (-1.0, &raw[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m): (f64, f64) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
    Some(sign * (h * 3600.0 + m * 60.0))
}

/// Tuile « Disponibilité » : (libellé, valeur) dans l'ordre d'affichage ; « indisponible » sans mesure.
pub fn uptime_lines(up: &Uptime, now: f64, utc_offset_s: f64) -> Vec<(&'static str, String)> {
    let na = || "indisponible".to_string();
    vec![
        ("Allumé depuis", up.boot_ts.map_or_else(na, |b| {
            let date = fmt_datetime(b, utc_offset_s);
            let (day, time) = date.split_once(' ').unwrap_or((&date, ""));
            format!("{} · le {day} à {time}", fmt_duration(now - b))
        })),
        ("Service actif depuis", up.started_ts.map_or_else(na, |t| fmt_duration(now - t))),
        ("Charge moyenne", up.load.map_or_else(na, |[a, b, c]| format!("{a:.2} · {b:.2} · {c:.2} (1, 5, 15 min)"))),
        ("Historique disponible depuis", up.history_since_ts.map_or_else(na, |t| fmt_datetime(t, utc_offset_s))),
    ]
}

pub const SPECS: [Spec; 8] = [
    Spec { decimals: 0, fixed: Some((0.0, 100.0)), ..spec(Key::Cpu, "CPU", "%") },
    Spec { decimals: 0, fixed: Some((0.0, 100.0)), ..spec(Key::Ram, "RAM", "%") },
    Spec { decimals: 0, fixed: Some((0.0, 100.0)), ..spec(Key::Swap, "Swap", "%") },
    Spec { decimals: 0, min_span: 400.0, ..spec(Key::Freq, "Fréquence", "MHz") },
    Spec { decimals: 0, min_span: 2.0, ..spec(Key::Power, "Consommation", "W") },
    Spec { decimals: 1, min_span: 10.0, ..spec(Key::Temp, "Température", "°C") },
    Spec { bars: true, fixed: Some((0.0, 1.0)), step_s: 10.0, ..spec(Key::Fan, "Ventilateur", "tr/min") },
    Spec {
        bars: true,
        fixed: Some((0.0, 1.0)),
        step_s: 10.0,
        compact: true,
        ..spec(Key::Throttle, "Throttling", "flags")
    },
];

/// Durées d'affichage : 1, 5 puis 30 minutes.
pub const WINDOWS: [f64; 3] = [60.0, 300.0, 1800.0];
const INITIAL_WINDOW: usize = 1; // 5 min

#[derive(Debug, Clone, PartialEq)]
pub struct LaneView {
    pub big: String,
    pub stats: String,
    pub values: Vec<f64>,
    pub cores: Vec<Vec<f64>>, // CPU seulement : une série par cœur (vide sinon ou si indisponible)
    pub window_s: f64,
}

fn fmt(v: Option<f64>, decimals: usize) -> String {
    v.map_or_else(|| "--".to_string(), |v| format!("{:.decimals$}", round_up(v, decimals)))
}

fn throttle_summary(thr: Option<&Throttle>) -> String {
    match thr {
        None => "N/A".into(),
        Some(t) if !t.now.is_empty() => t.now.join("+"),
        Some(t) if !t.since_boot.is_empty() => format!("OK (déjà: {})", t.since_boot.join("+")),
        Some(_) => "OK".into(),
    }
}

pub fn lane_view(spec: &Spec, history: &History, window_s: f64) -> LaneView {
    let snap = history.snapshot(spec.key);
    let (big, stats) = match spec.key {
        Key::Throttle => {
            let thr = history.throttle_last();
            let big = thr.as_ref().map_or_else(|| "--".to_string(), |t| t.now.len().to_string());
            (big, throttle_summary(thr.as_ref()))
        }
        Key::Fan => {
            let fan = history.fan_last();
            let state = match fan.and_then(|f| f.active()) {
                Some(true) => "ON",
                Some(false) => "OFF",
                None => "N/A",
            };
            let mut stats = format!(
                "{state} état {} pwm {}",
                fmt(fan.and_then(|f| f.state).map(|v| v as f64), 0),
                fmt(fan.and_then(|f| f.pwm).map(|v| v as f64), 0)
            );
            if let Some(st) = snap.stats {
                stats.push_str(&format!(" · actif {:.0}%", st.mean * 100.0));
            }
            (fmt(fan.and_then(|f| f.rpm).map(|v| v as f64), 0), stats)
        }
        _ => {
            let d = spec.decimals;
            let stats = snap.stats.map_or_else(
                || "N/A".to_string(),
                |s| format!("min {} max {} moy {}", fmt(Some(s.minimum), d), fmt(Some(s.maximum), d), fmt(Some(s.mean), d)),
            );
            (fmt(snap.last, d), stats)
        }
    };
    let cores = if spec.key == Key::Cpu { history.cores_snapshot() } else { vec![] };
    LaneView { big, stats, values: snap.values, cores, window_s }
}

pub struct App {
    history: Arc<Mutex<History>>,
    demo: bool,
    paused: bool,
    window_idx: usize,
    quit: bool,
    views: Vec<LaneView>,
    top_ram: Vec<ProcessRam>,
    disks: Vec<DiskUsage>,
    uptime: Vec<(&'static str, String)>,
    utc_offset_s: f64, // fuseau local, lu au lancement
}

impl App {
    pub fn new(history: Arc<Mutex<History>>, demo: bool) -> Self {
        let mut app = Self { history, demo, paused: false, window_idx: INITIAL_WINDOW, quit: false, views: vec![], top_ram: vec![], disks: vec![], uptime: vec![], utc_offset_s: local_utc_offset() };
        app.rebuild();
        app
    }

    /// Touches : q quitter · p pause de l'affichage · r reset historique · w fenêtre.
    pub fn on_key(&mut self, c: char) {
        match c {
            'q' => self.quit = true,
            'p' => {
                self.paused = !self.paused;
                self.refresh();
            }
            'r' => {
                self.history.lock().unwrap_or_else(|e| e.into_inner()).reset();
                self.refresh();
            }
            'w' => {
                self.window_idx = (self.window_idx + 1) % WINDOWS.len();
                self.rebuild(); // appliqué même en pause
            }
            _ => {}
        }
    }

    /// Rafraîchit l'affichage ; sans effet en pause (la collecte, elle, continue).
    pub fn refresh(&mut self) {
        if !self.paused {
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        let w = self.window_s();
        let h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        self.views = SPECS.iter().map(|s| lane_view(s, &h, w)).collect();
        self.top_ram = h.top_ram().to_vec();
        self.disks = h.disks().to_vec();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        self.uptime = uptime_lines(&h.uptime(), now, self.utc_offset_s);
    }

    /// Tuile « Disponibilité » : (libellé, valeur).
    pub fn uptime(&self) -> &[(&'static str, String)] {
        &self.uptime
    }

    pub fn views(&self) -> &[LaneView] {
        &self.views
    }

    pub fn disks(&self) -> &[DiskUsage] {
        &self.disks
    }

    pub fn top_ram(&self) -> &[ProcessRam] {
        &self.top_ram
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn window_s(&self) -> f64 {
        WINDOWS[self.window_idx]
    }

    pub fn subtitle(&self) -> String {
        let mut parts = vec![];
        if self.demo {
            parts.push("DEMO".to_string());
        }
        parts.push(format!("fenêtre {} min", self.window_s() as u32 / 60));
        if self.paused {
            parts.push("PAUSE (collecte active)".to_string());
        }
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::Readings;
    use crate::sensors::{parse_throttled, FanReading};

    fn app() -> (App, Arc<Mutex<History>>) {
        let h = Arc::new(Mutex::new(History::new()));
        (App::new(h.clone(), false), h)
    }

    fn cpu(h: &Arc<Mutex<History>>, ts: f64, v: f64) {
        h.lock().unwrap().record_slow(ts, &Readings { cpu: Some(v), ..Default::default() });
    }

    #[test]
    fn the_web_page_keeps_no_copy_of_the_indicator_list() {
        // la page lit la description servie par l'API (`/api/v1/metrics`), seule source avec `SPECS`
        let js = include_str!("../web/app.js");
        assert!(!js.contains("decimals: 0") && !js.contains("const METRICS"), "liste d'indicateurs écrite en dur dans web/app.js");
    }

    #[test]
    fn ram_swap_and_power_are_shown_without_decimals() {
        for k in [Key::Ram, Key::Swap, Key::Power] {
            assert_eq!(SPECS.iter().find(|s| s.key == k).map(|s| s.decimals), Some(0), "{}", k.id());
        }
    }

    #[test]
    fn values_are_rounded_up() {
        assert_eq!(fmt(Some(14.2), 0), "15");
        assert_eq!(fmt(Some(12.0), 0), "12", "une valeur entière ne monte pas");
        assert_eq!(fmt(Some(46.34), 1), "46.4");
        assert_eq!(fmt(Some(40.1), 1), "40.1", "pas de dixième en trop dû au calcul en virgule flottante");
        assert_eq!(fmt(Some(-0.04), 1), "0.0");
        assert_eq!(fmt(None, 1), "--");
        assert_eq!(fmt_memory(1030.0), "1.1 Go");
    }

    #[test]
    fn sizes_switch_to_to_from_1024_go() {
        assert_eq!(fmt_memory(1536.0 * 1024.0), "1.5 To");
    }

    #[test]
    fn memory_is_shown_in_mo_below_one_go() {
        assert_eq!((fmt_memory(511.2).as_str(), fmt_memory(1536.0).as_str()), ("512 Mo", "1.5 Go"));
    }

    #[test]
    fn indicators_display_order() {
        let keys: Vec<Key> = SPECS.iter().map(|s| s.key).collect();
        assert_eq!(
            keys,
            [Key::Cpu, Key::Ram, Key::Swap, Key::Freq, Key::Power, Key::Temp, Key::Fan, Key::Throttle]
        );
        assert!(SPECS[7].compact && SPECS[6].bars && SPECS[7].bars);
    }

    #[test]
    fn initial_window_is_five_minutes_and_cycles_1_5_30() {
        let (mut a, _) = app();
        assert_eq!(a.window_s(), 300.0);
        a.on_key('w');
        assert_eq!(a.window_s(), 1800.0);
        a.on_key('w');
        assert_eq!(a.window_s(), 60.0);
        a.on_key('w');
        assert_eq!(a.window_s(), 300.0);
    }

    #[test]
    fn subtitle_shows_demo_window_and_pause() {
        let h = Arc::new(Mutex::new(History::new()));
        let mut a = App::new(h, true);
        assert_eq!(a.subtitle(), "DEMO · fenêtre 5 min");
        a.on_key('p');
        assert_eq!(a.subtitle(), "DEMO · fenêtre 5 min · PAUSE (collecte active)");
        let (a2, _) = app();
        assert_eq!(a2.subtitle(), "fenêtre 5 min");
    }

    #[test]
    fn q_quits_other_keys_do_not() {
        let (mut a, _) = app();
        a.on_key('x');
        assert!(!a.should_quit());
        a.on_key('q');
        assert!(a.should_quit());
    }

    #[test]
    fn pause_freezes_display_but_history_keeps_growing() {
        let (mut a, h) = app();
        cpu(&h, 100.0, 10.0);
        a.refresh();
        assert_eq!(a.views()[0].big, "10");
        a.on_key('p');
        assert!(a.paused());
        cpu(&h, 101.0, 90.0);
        a.refresh();
        assert_eq!(a.views()[0].big, "10"); // affichage figé
        assert_eq!(h.lock().unwrap().snapshot(Key::Cpu).values.len(), 2); // collecte continue
        a.on_key('p');
        a.refresh();
        assert_eq!(a.views()[0].big, "90");
    }

    #[test]
    fn reset_clears_history() {
        let (mut a, h) = app();
        cpu(&h, 100.0, 10.0);
        a.refresh();
        a.on_key('r');
        assert!(h.lock().unwrap().snapshot(Key::Cpu).values.is_empty());
        assert_eq!(a.views()[0].big, "--");
    }

    #[test]
    fn window_change_applies_even_while_paused_and_stays_paused() {
        let (mut a, _) = app();
        a.refresh();
        a.on_key('p');
        a.on_key('w');
        assert!(a.paused());
        assert_eq!(a.views()[0].window_s, 1800.0);
    }

    #[test]
    fn numeric_lane_shows_value_and_min_max_mean() {
        let mut h = History::new();
        for (i, v) in [10.0, 30.0, 20.0].into_iter().enumerate() {
            h.record_slow(100.0 + i as f64, &Readings { cpu: Some(v), ..Default::default() });
        }
        let v = lane_view(&SPECS[0], &h, 300.0);
        assert_eq!((v.big.as_str(), v.stats.as_str()), ("20", "min 10 max 30 moy 20"));
        let p = lane_view(&SPECS[2], &h, 300.0);
        assert_eq!((p.big.as_str(), p.stats.as_str()), ("--", "N/A"));
    }

    #[test]
    fn fan_lane_shows_rpm_state_pwm_and_active_share() {
        let mut h = History::new();
        h.record_fast(100.0, Some(FanReading { state: Some(1), pwm: Some(75), rpm: Some(1700) }));
        let v = lane_view(&SPECS[6], &h, 300.0);
        assert_eq!(v.big, "1700");
        assert_eq!(v.stats, "ON état 1 pwm 75 · actif 100%");
        let none = lane_view(&SPECS[6], &History::new(), 300.0);
        assert_eq!((none.big.as_str(), none.stats.as_str()), ("--", "N/A état -- pwm --"));
    }

    #[test]
    fn throttle_lane_distinguishes_now_from_since_boot() {
        let at = |raw| {
            let mut h = History::new();
            h.record_slow(100.0, &Readings { throttle: Some(parse_throttled(raw)), ..Default::default() });
            lane_view(&SPECS[7], &h, 300.0)
        };
        assert_eq!((at(0).big.as_str(), at(0).stats.as_str()), ("0", "OK"));
        assert_eq!(at(0x80000).stats, "OK (déjà: limite temp)");
        let now = at(0x5);
        assert_eq!((now.big.as_str(), now.stats.as_str()), ("2", "sous-tension+throttle"));
        let unknown = lane_view(&SPECS[7], &History::new(), 300.0);
        assert_eq!((unknown.big.as_str(), unknown.stats.as_str()), ("--", "N/A"));
    }

    #[test]
    fn cpu_lane_carries_the_per_core_series_and_other_lanes_do_not() {
        let h = Arc::new(Mutex::new(History::new()));
        h.lock().unwrap().record_slow(1.0, &Readings { cpu: Some(50.0), ram: Some(20.0), cores: vec![Some(10.0), Some(90.0)], ..Default::default() });
        let g = h.lock().unwrap();
        let cpu = lane_view(&SPECS[0], &g, 60.0);
        assert_eq!(cpu.cores, vec![vec![10.0], vec![90.0]]);
        assert_eq!(cpu.big, "50", "le gros chiffre reste la moyenne");
        assert!(lane_view(&SPECS[3], &g, 60.0).cores.is_empty());
    }

    #[test]
    fn utc_offset_is_read_from_the_date_command_format() {
        assert_eq!(parse_utc_offset("+0100\n"), Some(3600.0));
        assert_eq!(parse_utc_offset("-0930"), Some(-34_200.0));
        assert_eq!(parse_utc_offset("CET"), None);
        assert_eq!(parse_utc_offset(""), None);
    }

    #[test]
    fn durations_keep_the_two_largest_units() {
        assert_eq!(fmt_duration(0.0), "moins d’1 min");
        assert_eq!(fmt_duration(59.9), "moins d’1 min");
        assert_eq!(fmt_duration(12.0 * 60.0 + 30.0), "12 min");
        assert_eq!(fmt_duration(4.0 * 3600.0 + 12.0 * 60.0), "4 h 12 min");
        assert_eq!(fmt_duration(3.0 * 86_400.0 + 4.0 * 3600.0 + 12.0 * 60.0), "3 j 4 h");
        assert_eq!(fmt_duration(3600.0 + 30.0), "1 h", "jamais « 0 min »");
        assert_eq!(fmt_duration(2.0 * 86_400.0 + 59.0 * 60.0), "2 j", "jamais « 0 h »");
        assert_eq!(fmt_duration(-5.0), "moins d’1 min", "horloge reculée : jamais négatif");
    }

    #[test]
    fn dates_are_shown_in_local_time() {
        assert_eq!(fmt_datetime(0.0, 0.0), "01/01/1970 00:00");
        assert_eq!(fmt_datetime(1_700_000_000.0, 0.0), "14/11/2023 22:13");
        assert_eq!(fmt_datetime(1_700_000_000.0, 3600.0), "14/11/2023 23:13");
        assert_eq!(fmt_datetime(1_709_210_000.0, 0.0), "29/02/2024 12:33", "année bissextile");
    }

    #[test]
    fn uptime_lines_show_durations_dates_and_load() {
        let up = crate::collector::Uptime {
            boot_ts: Some(1_700_000_000.0 - 266_000.0),
            started_ts: Some(1_700_000_000.0 - 720.0),
            load: Some([0.52, 0.48, 0.4]),
            history_since_ts: Some(1_700_000_000.0 - 7200.0),
        };
        assert_eq!(uptime_lines(&up, 1_700_000_000.0, 0.0), vec![
            ("Allumé depuis", "3 j 1 h · le 11/11/2023 à 20:20".to_string()),
            ("Service actif depuis", "12 min".to_string()),
            ("Charge moyenne", "0.52 · 0.48 · 0.40 (1, 5, 15 min)".to_string()),
            ("Historique disponible depuis", "14/11/2023 20:13".to_string()),
        ]);
    }

    #[test]
    fn unknown_uptime_values_are_unavailable_never_zero() {
        let lines = uptime_lines(&crate::collector::Uptime::default(), 1_700_000_000.0, 0.0);
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().all(|(_, v)| v == "indisponible"), "{lines:?}");
    }
}
