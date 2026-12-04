//! API JSON v1, en lecture seule. Fonction pure : testable sans socket.

use crate::archive::{round2, Point};
use crate::collector::{History, Key, ARCHIVE_S};
use serde_json::{json, Map, Value};
use super::http::{HttpCounters, MAX_CONNECTIONS};
use std::sync::Mutex;

/// Version et commit du binaire en cours (affichés dans l'interface pour savoir ce qui tourne).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " ", env!("RPI_MONITOR_BUILD"));

const STEP_S: f64 = 10.0;
const DEFAULT_PERIOD_S: f64 = 3600.0;
const DEFAULT_MAX_POINTS: usize = 600;

/// Contexte constant du service.
pub struct Info {
    pub demo: bool,
    pub started_at: f64,
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub set_cookie: Option<String>,
    pub script_nonce: Option<String>, // page d'accueil : nonce du script en ligne, repris dans la CSP
}

fn json_response(status: u16, v: Value) -> Response {
    Response { status, content_type: "application/json", body: v.to_string().into_bytes(), set_cookie: None, script_nonce: None }
}

fn error(status: u16, msg: impl Into<String>) -> Response {
    json_response(status, json!({ "error": msg.into() }))
}

/// (identifiant JSON, libellé, unité de `value`) tirés de la description unique des indicateurs.
/// Ventilateur et throttling : `value` est une part du temps, donc sans unité.
fn meta(key: Key) -> (&'static str, &'static str, &'static str) {
    let s = crate::app::SPECS.iter().find(|s| s.key == key).expect("chaque indicateur a sa description");
    (key.id(), s.title, if s.bars { "" } else { s.unit })
}

/// Description des indicateurs, dans l'ordre d'affichage, et seuils d'alerte des disques :
/// la page Web la lit au lieu d'en garder sa propre copie.
fn description() -> Value {
    let metrics: Vec<Value> = crate::app::SPECS
        .iter()
        .map(|s| {
            let (id, label, unit) = meta(s.key);
            json!({
                "id": id,
                "label": label,
                "unit": unit,
                "decimals": s.decimals,
                "kind": if s.bars { "bar" } else { "line" },
                "range": s.fixed.map(|(lo, hi)| [lo, hi]),
            })
        })
        .collect();
    json!({
        "metrics": metrics,
        "disk_levels": { "warn": crate::app::DISK_WARN_PERCENT, "bad": crate::app::DISK_BAD_PERCENT },
    })
}

fn lock(h: &Mutex<History>) -> std::sync::MutexGuard<'_, History> {
    h.lock().unwrap_or_else(|e| e.into_inner())
}

fn split_url(url: &str) -> (&str, Vec<(&str, &str)>) {
    let (path, q) = url.split_once('?').unwrap_or((url, ""));
    (path, q.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).collect())
}

fn param<'a>(q: &[(&'a str, &'a str)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

fn period(q: &[(&str, &str)]) -> Result<f64, String> {
    match param(q, "period") {
        None => Ok(DEFAULT_PERIOD_S),
        Some(v) => match v.parse::<f64>() {
            Ok(p) if p.is_finite() && p > 0.0 => Ok(p.min(ARCHIVE_S)),
            _ => Err(format!("period invalide : « {v} » ; attendu un nombre de secondes > 0")),
        },
    }
}

fn max_points(q: &[(&str, &str)]) -> Result<usize, String> {
    match param(q, "max_points") {
        None => Ok(DEFAULT_MAX_POINTS),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (10..=5000).contains(&n) => Ok(n),
            _ => Err(format!("max_points invalide : « {v} » ; attendu un entier de 10 à 5000")),
        },
    }
}

/// Regroupe les périodes de 10 s par pas multiples de 10 s (moyenne des moyennes, vrais min/max).
fn resample(points: &[Point], step: f64) -> Vec<Point> {
    let mut out: Vec<(Point, u32)> = vec![];
    for p in points {
        let ts = (p.ts / step).floor() * step;
        match out.last_mut() {
            Some((o, n)) if o.ts == ts => {
                o.mean += p.mean;
                o.min = o.min.min(p.min);
                o.max = o.max.max(p.max);
                *n += 1;
            }
            _ => out.push((Point { ts, ..*p }, 1)),
        }
    }
    out.into_iter().map(|(p, n)| Point { mean: p.mean / n as f64, ..p }).collect()
}

fn keys(q: &[(&str, &str)]) -> Result<Vec<Key>, String> {
    match param(q, "key") {
        None => Ok(Key::ALL.to_vec()),
        Some(name) => Key::ALL
            .into_iter()
            .find(|&k| meta(k).0 == name)
            .map(|k| vec![k])
            .ok_or_else(|| format!("key inconnue : « {name} »")),
    }
}

fn current(h: &History, info: &Info, now: f64) -> Value {
    let mut metrics = Map::new();
    for key in Key::ALL {
        let (id, label, unit) = meta(key);
        let mut m = json!({ "label": label, "unit": unit, "value": h.snapshot(key).last.map(round2) });
        match key {
            Key::Fan => {
                let f = h.fan_last();
                m["active"] = json!(f.and_then(|f| f.active()));
                m["state"] = json!(f.and_then(|f| f.state));
                m["pwm"] = json!(f.and_then(|f| f.pwm));
                m["rpm"] = json!(f.and_then(|f| f.rpm));
            }
            Key::Throttle => {
                let t = h.throttle_last();
                m["active"] = json!(t.as_ref().map(|t| t.active()));
                m["now"] = json!(t.as_ref().map(|t| t.now.clone()));
                m["since_boot"] = json!(t.as_ref().map(|t| t.since_boot.clone()));
            }
            Key::Cpu => m["cores"] = json!(h.cores_last().into_iter().map(|c| c.map(round2)).collect::<Vec<_>>()),
            _ => {}
        }
        metrics.insert(id.into(), m);
    }
    let top_ram: Vec<Value> = h
        .top_ram()
        .iter()
        .map(|p| json!({ "name": p.name, "mb": round2(p.mb), "percent": round2(p.percent) }))
        .collect();
    let disks: Vec<Value> = h
        .disks()
        .iter()
        .map(|d| json!({ "mount": d.mount, "total_mb": round2(d.total_mb), "used_mb": round2(d.used_mb), "percent": round2(d.percent()) }))
        .collect();
    let up = h.uptime();
    let uptime = json!({
        "boot_ts": up.boot_ts,
        "started_ts": up.started_ts,
        "load": up.load.map(|l| l.map(round2)),
        "history_since_ts": up.history_since_ts,
    });
    json!({ "ts": now, "demo": info.demo, "metrics": metrics, "top_ram": top_ram, "disks": disks, "uptime": uptime })
}

fn history(h: &History, ks: &[Key], period_s: f64, max_points: usize, now: f64) -> Value {
    let step = ((period_s / max_points as f64 / STEP_S).ceil() * STEP_S).max(STEP_S);
    let mut series = Map::new();
    for &key in ks {
        let raw = h.archive_points(key, Some(now - period_s));
        let pts: Vec<Value> = resample(&raw, step).iter().map(|p| json!([p.ts, round2(p.mean), round2(p.min), round2(p.max)])).collect();
        series.insert(meta(key).0.into(), Value::Array(pts));
    }
    let mut out = json!({ "period_s": period_s, "step_s": step, "series": series });
    if ks.contains(&Key::Cpu) {
        let cores: Vec<Value> = h
            .archive_cores(Some(now - period_s))
            .iter()
            .map(|c| Value::Array(resample(c, step).iter().map(|p| json!([p.ts, round2(p.mean), round2(p.min), round2(p.max)])).collect()))
            .collect();
        out["cpu_cores"] = Value::Array(cores);
    }
    out
}

fn stats(h: &History, ks: &[Key], period_s: f64, now: f64) -> Value {
    let mut out = Map::new();
    for &key in ks {
        let s = h.archive_stats(key, Some(now - period_s));
        out.insert(meta(key).0.into(), json!(s.map(|s| json!({ "min": round2(s.minimum), "max": round2(s.maximum), "mean": round2(s.mean) }))));
    }
    json!({ "period_s": period_s, "stats": out })
}

/// Périodes actives consécutives fusionnées en intervalles.
fn intervals(points: &[Point]) -> Vec<Value> {
    let mut out: Vec<(f64, f64, f64)> = vec![]; // début, fin, pic
    for p in points.iter().filter(|p| p.mean > 0.0) {
        match out.last_mut() {
            Some(last) if (last.1 - p.ts).abs() < 1e-6 => {
                last.1 = p.ts + STEP_S;
                last.2 = last.2.max(p.mean);
            }
            _ => out.push((p.ts, p.ts + STEP_S, p.mean)),
        }
    }
    out.into_iter().map(|(start, end, peak)| json!({ "start": start, "end": end, "peak": round2(peak) })).collect()
}

fn events(h: &History, period_s: f64, now: f64) -> Value {
    let ev = |key| Value::Array(intervals(&h.archive_points(key, Some(now - period_s))));
    json!({ "period_s": period_s, "events": { "fan": ev(Key::Fan), "throttle": ev(Key::Throttle) } })
}

/// Délai sans nouvelle mesure au-delà duquel un capteur est considéré comme figé (relevés toutes les secondes).
pub const STALE_AFTER_S: f64 = 60.0;

/// Santé réelle du service : opérationnel, dégradé (capteur figé ou dernière sauvegarde en échec) ou inconnu
/// (aucune mesure encore). Les compteurs du serveur (`http`, session ouverte) ajoutent le détail : état de
/// chaque capteur, des sauvegardes, du serveur et consommation du moniteur lui-même.
pub fn health(h: &History, info: &Info, now: f64, http: Option<HttpCounters>) -> Value {
    let frozen = |t: Option<f64>| t.is_some_and(|t| now - t > STALE_AFTER_S);
    let seen = Key::ALL.map(|k| h.last_seen(k));
    let state = if seen.iter().all(Option::is_none) {
        "inconnu"
    } else if seen.iter().any(|t| frozen(*t)) || h.save_status().is_some_and(|s| s.failing()) {
        "degrade"
    } else {
        "operationnel"
    };
    let mut v = json!({ "status": "ok", "state": state, "version": VERSION, "uptime_s": now - info.started_at, "demo": info.demo });
    if let Some(c) = http {
        let sensors: Map<String, Value> = Key::ALL
            .into_iter()
            .zip(seen)
            .map(|(k, t)| (k.id().to_string(), json!({ "last_ts": t, "frozen": frozen(t) })))
            .collect();
        v["sensors"] = Value::Object(sensors);
        v["save"] = h.save_status().map_or(Value::Null, |s| {
            json!({ "last_ok_ts": s.last_ok, "last_error_ts": s.last_error.as_ref().map(|e| e.0), "last_error": s.last_error.as_ref().map(|e| &e.1) })
        });
        v["http"] = json!({
            "max_connections": MAX_CONNECTIONS, "active": c.active, "max_active": c.max_active, "accepted": c.accepted,
            "refused": c.refused, "incomplete": c.incomplete, "invalid": c.invalid, "write_errors": c.write_errors,
            "client_errors": c.client_errors, "server_errors": c.server_errors,
        });
        let p = h.process();
        v["process"] = json!({
            "cpu_percent": p.cpu_percent.map(round2), "rss_bytes": p.rss_bytes, "peak_rss_bytes": p.peak_rss_bytes,
            "threads": p.threads, "open_files": p.open_files,
        });
    }
    v
}

/// Traite une requête de l'API ; `now` en secondes epoch.
pub fn handle(method: &str, url: &str, history_lock: &Mutex<History>, info: &Info, now: f64) -> Response {
    if method != "GET" {
        return error(405, "lecture seule : seule la méthode GET est acceptée");
    }
    let (path, q) = split_url(url);
    let parsed = || -> Result<(Vec<Key>, f64), String> { Ok((keys(&q)?, period(&q)?)) };
    match path {
        "/api/v1/health" => json_response(200, health(&lock(history_lock), info, now, None)),
        "/api/v1/metrics" => json_response(200, description()),
        "/api/v1/metrics/current" => json_response(200, current(&lock(history_lock), info, now)),
        "/api/v1/metrics/history" => match parsed().and_then(|(ks, p)| Ok((ks, p, max_points(&q)?))) {
            Ok((ks, p, m)) => json_response(200, history(&lock(history_lock), &ks, p, m, now)),
            Err(e) => error(400, e),
        },
        "/api/v1/metrics/stats" => match parsed() {
            Ok((ks, p)) => json_response(200, stats(&lock(history_lock), &ks, p, now)),
            Err(e) => error(400, e),
        },
        "/api/v1/metrics/events" => match period(&q) {
            Ok(p) => json_response(200, events(&lock(history_lock), p, now)),
            Err(e) => error(400, e),
        },
        _ => error(404, "route inconnue"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::Readings;
    use crate::sensors::{parse_throttled, FanReading};
    use serde_json::Value;

    fn info() -> Info {
        Info { demo: true, started_at: 1000.0 }
    }

    fn get(h: &Mutex<History>, url: &str, now: f64) -> (u16, Value) {
        let r = handle("GET", url, h, &info(), now);
        (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
    }

    fn filled() -> Mutex<History> {
        let mut h = History::new();
        for t in 0..30 {
            h.record_slow(1000.0 + t as f64, &Readings { cpu: Some(10.0 + t as f64), temp: Some(40.0), ..Default::default() });
        }
        Mutex::new(h)
    }

    #[test]
    fn health_reports_uptime_and_mode() {
        let (s, v) = get(&Mutex::new(History::new()), "/api/v1/health", 1060.0);
        assert_eq!(s, 200);
        assert_eq!((v["status"].as_str(), v["uptime_s"].as_f64(), v["demo"].as_bool()), (Some("ok"), Some(60.0), Some(true)));
    }

    #[test]
    fn current_gives_label_unit_value_and_null_when_unavailable() {
        let (s, v) = get(&filled(), "/api/v1/metrics/current", 1030.0);
        assert_eq!(s, 200);
        assert_eq!(v["ts"].as_f64(), Some(1030.0));
        let cpu = &v["metrics"]["cpu"];
        assert_eq!((cpu["label"].as_str(), cpu["unit"].as_str(), cpu["value"].as_f64()), (Some("CPU"), Some("%"), Some(39.0)));
        assert!(v["metrics"]["ram"]["value"].is_null()); // jamais 0
        assert_eq!(v["metrics"].as_object().unwrap().len(), 8);
    }

    #[test]
    fn labels_and_units_come_from_the_single_indicator_description() {
        let (_, v) = get(&filled(), "/api/v1/metrics/current", 1030.0);
        for s in crate::app::SPECS {
            let m = &v["metrics"][s.key.id()];
            // indicateurs d'activité : la valeur est une part du temps, sans unité
            let unit = if s.bars { "" } else { s.unit };
            assert_eq!((m["label"].as_str(), m["unit"].as_str()), (Some(s.title), Some(unit)), "{}", s.key.id());
        }
    }

    #[test]
    fn metrics_route_describes_every_indicator_in_display_order() {
        let (s, v) = get(&Mutex::new(History::new()), "/api/v1/metrics", 1.0);
        assert_eq!(s, 200);
        let list = v["metrics"].as_array().unwrap();
        let ids: Vec<&str> = list.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["cpu", "ram", "swap", "freq", "power", "temp", "fan", "throttle"]);
        for (m, s) in list.iter().zip(crate::app::SPECS) {
            assert_eq!(m["label"].as_str(), Some(s.title));
            assert_eq!(m["decimals"].as_u64(), Some(s.decimals as u64), "{}", s.key.id());
            assert_eq!(m["kind"].as_str(), Some(if s.bars { "bar" } else { "line" }));
        }
        assert_eq!(list[0]["unit"], json!("%"));
        assert_eq!(list[0]["range"], json!([0.0, 100.0]));
        assert!(list[3]["range"].is_null(), "fréquence : échelle automatique");
        assert_eq!((list[6]["unit"].as_str(), list[6]["range"].clone()), (Some(""), json!([0.0, 1.0])), "ventilateur : part du temps");
        assert_eq!(v["disk_levels"], json!({ "warn": 80.0, "bad": 90.0 }));
    }

    #[test]
    fn current_lists_the_top_ram_processes() {
        let mut h = History::new();
        let (_, none) = get(&Mutex::new(History::new()), "/api/v1/metrics/current", 1.0);
        assert_eq!(none["top_ram"], json!([]));
        h.record_top(vec![crate::sensors::ProcessRam { name: "chromium".into(), mb: 512.456, percent: 6.789 }]);
        let (_, v) = get(&Mutex::new(h), "/api/v1/metrics/current", 1.0);
        assert_eq!(v["top_ram"][0], json!({ "name": "chromium", "mb": 512.46, "percent": 6.79 }));
    }

    #[test]
    fn current_lists_the_mount_points_with_their_usage() {
        let (_, none) = get(&Mutex::new(History::new()), "/api/v1/metrics/current", 1.0);
        assert_eq!(none["disks"], json!([]));
        let mut h = History::new();
        h.record_disks(vec![crate::sensors::DiskUsage { mount: "/media/disk1".into(), total_mb: 1000.0, used_mb: 333.333 }]);
        let (_, v) = get(&Mutex::new(h), "/api/v1/metrics/current", 1.0);
        assert_eq!(v["disks"][0], json!({ "mount": "/media/disk1", "total_mb": 1000.0, "used_mb": 333.33, "percent": 33.33 }));
    }

    #[test]
    fn current_exposes_fan_and_throttle_details() {
        let mut h = History::new();
        h.record_fast(1000.0, Some(FanReading { state: Some(2), pwm: Some(0), rpm: None }));
        h.record_slow(1000.0, &Readings { throttle: Some(parse_throttled(0x50005)), ..Default::default() });
        let (_, v) = get(&Mutex::new(h), "/api/v1/metrics/current", 1001.0);
        let fan = &v["metrics"]["fan"];
        assert_eq!((fan["active"].as_bool(), fan["state"].as_i64(), fan["rpm"].is_null()), (Some(true), Some(2), true));
        let t = &v["metrics"]["throttle"];
        assert_eq!(t["active"].as_bool(), Some(true));
        assert_eq!(t["now"][0].as_str(), Some("sous-tension"));
        assert_eq!(t["since_boot"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn current_exposes_uptime_and_marks_unknown_values_unavailable() {
        let (_, v) = get(&Mutex::new(History::new()), "/api/v1/metrics/current", 1.0);
        assert_eq!(v["uptime"], json!({ "boot_ts": null, "started_ts": null, "load": null, "history_since_ts": null }));
        let mut h = History::new();
        h.record_started(900.0);
        h.record_uptime(Some(100.0), Some([0.5, 0.456, 1.0 / 3.0]));
        h.record_slow(1000.0, &Readings { cpu: Some(5.0), ..Default::default() });
        let (_, v) = get(&Mutex::new(h), "/api/v1/metrics/current", 1001.0);
        assert_eq!(v["uptime"], json!({ "boot_ts": 100.0, "started_ts": 900.0, "load": [0.5, 0.46, 0.33], "history_since_ts": 1000.0 }));
    }

    #[test]
    fn current_fan_is_null_when_unreadable() {
        let (_, v) = get(&Mutex::new(History::new()), "/api/v1/metrics/current", 1.0);
        assert!(v["metrics"]["fan"]["active"].is_null());
        assert!(v["metrics"]["throttle"]["active"].is_null());
    }

    #[test]
    fn history_returns_timestamped_points_filtered_by_period_and_key() {
        let (s, v) = get(&filled(), "/api/v1/metrics/history?period=20&key=cpu", 1030.0);
        assert_eq!(s, 200);
        assert_eq!(v["step_s"].as_f64(), Some(10.0));
        let cpu = v["series"]["cpu"].as_array().unwrap();
        assert_eq!(v["series"].as_object().unwrap().len(), 1);
        assert_eq!(cpu.last().unwrap()[0].as_f64(), Some(1020.0)); // [ts, moyenne, min, max]
        assert!(cpu.first().unwrap()[0].as_f64().unwrap() >= 1010.0);
    }

    #[test]
    fn history_defaults_to_every_key_and_one_hour() {
        let (_, v) = get(&filled(), "/api/v1/metrics/history", 1030.0);
        assert_eq!(v["period_s"].as_f64(), Some(3600.0));
        assert_eq!(v["series"].as_object().unwrap().len(), 8);
        assert!(v["series"]["ram"].as_array().unwrap().is_empty());
    }

    #[test]
    fn invalid_query_is_a_400_with_a_message() {
        for url in ["/api/v1/metrics/history?period=abc", "/api/v1/metrics/history?period=0", "/api/v1/metrics/history?key=nope", "/api/v1/metrics/stats?period=-5"] {
            let (s, v) = get(&filled(), url, 1030.0);
            assert_eq!(s, 400, "{url}");
            assert!(v["error"].as_str().is_some());
        }
    }

    #[test]
    fn period_is_capped_to_the_48h_retention() {
        let (s, v) = get(&filled(), "/api/v1/metrics/history?period=99999999", 1030.0);
        assert_eq!((s, v["period_s"].as_f64()), (200, Some(172800.0)));
    }

    #[test]
    fn stats_give_min_max_mean_or_null() {
        let (s, v) = get(&filled(), "/api/v1/metrics/stats?period=3600", 1030.0);
        assert_eq!(s, 200);
        let t = &v["stats"]["temp"];
        assert_eq!((t["min"].as_f64(), t["max"].as_f64(), t["mean"].as_f64()), (Some(40.0), Some(40.0), Some(40.0)));
        assert!(v["stats"]["ram"].is_null());
    }

    #[test]
    fn events_merge_consecutive_active_periods() {
        let mut h = History::new();
        let fan = |on| Some(FanReading { state: Some(on), pwm: None, rpm: None });
        for (t, on) in [(1000.0, 1), (1010.0, 1), (1020.0, 0), (1030.0, 1)] {
            h.record_fast(t, fan(on));
        }
        let (s, v) = get(&Mutex::new(h), "/api/v1/metrics/events?period=3600", 1040.0);
        assert_eq!(s, 200);
        let ev = v["events"]["fan"].as_array().unwrap();
        assert_eq!(ev.len(), 2);
        assert_eq!((ev[0]["start"].as_f64(), ev[0]["end"].as_f64()), (Some(1000.0), Some(1020.0)));
        assert_eq!((ev[1]["start"].as_f64(), ev[1]["end"].as_f64()), (Some(1030.0), Some(1040.0)));
        assert!(v["events"]["throttle"].as_array().unwrap().is_empty());
    }

    fn health_of(h: &History, now: f64) -> Value {
        health(h, &info(), now, Some(HttpCounters::default()))
    }

    #[test]
    fn health_is_unknown_before_the_first_measurement() {
        assert_eq!(health_of(&History::new(), 1000.0)["state"], json!("inconnu"));
    }

    #[test]
    fn health_is_operational_with_recent_measurements_and_degraded_once_a_sensor_is_frozen() {
        let mut h = History::new();
        h.record_slow(1000.0, &Readings { cpu: Some(5.0), ..Default::default() });
        assert_eq!(health_of(&h, 1000.0 + STALE_AFTER_S)["state"], json!("operationnel"));
        let late = health_of(&h, 1000.0 + STALE_AFTER_S + 1.0);
        assert_eq!(late["state"], json!("degrade"));
        assert_eq!(late["sensors"]["cpu"], json!({ "last_ts": 1000.0, "frozen": true }));
        assert_eq!(late["sensors"]["ram"], json!({ "last_ts": null, "frozen": false }), "absent de la machine : pas figé");
    }

    #[test]
    fn health_is_degraded_while_the_last_save_failed_and_recovers_after_a_success() {
        let mut h = History::new();
        h.record_slow(1000.0, &Readings { cpu: Some(5.0), ..Default::default() });
        h.record_save(1001.0, Err("disque plein".into()));
        let v = health_of(&h, 1002.0);
        assert_eq!(v["state"], json!("degrade"));
        assert_eq!(v["save"], json!({ "last_ok_ts": null, "last_error_ts": 1001.0, "last_error": "disque plein" }));
        h.record_save(1002.0, Ok(()));
        assert_eq!(health_of(&h, 1002.0)["state"], json!("operationnel"));
    }

    #[test]
    fn public_health_gives_the_state_without_details() {
        let mut h = History::new();
        h.record_slow(1000.0, &Readings { cpu: Some(5.0), ..Default::default() });
        let v = health(&h, &info(), 2000.0, None);
        assert_eq!((v["status"].clone(), v["state"].clone()), (json!("ok"), json!("degrade")));
        assert!(v.get("sensors").is_none() && v.get("save").is_none());
        assert!(health_of(&h, 2000.0)["save"].is_null(), "sans sauvegarde configurée");
    }

    /// Machine fictive stable : chaque champ de chaque réponse a une valeur (sauf ce qui manque vraiment sur un Pi).
    fn contract_machine() -> Mutex<History> {
        let mut h = History::new();
        let t0 = CONTRACT_NOW - 120.0;
        for i in 0..12 {
            let ts = t0 + 10.0 * i as f64;
            let f = i as f64;
            h.record_slow(ts, &Readings {
                cpu: Some(20.0 + (f * 0.7) % 30.0),
                freq: Some(1500.0 + 10.0 * (i % 9) as f64),
                power: Some(4.0 + (i % 5) as f64 * 0.25),
                ram: Some(35.5 + (i % 4) as f64),
                swap: Some(2.25),
                temp: Some(48.0 + (i % 6) as f64 * 0.5),
                throttle: Some(parse_throttled(if (8..10).contains(&i) { 0x50005 } else { 0x50000 })),
                cores: (0..2).map(|c| Some(10.0 + 5.0 * c as f64 + (f % 7.0))).collect(),
            });
            let on = (3..6).contains(&i);
            h.record_fast(ts, Some(FanReading { state: Some(if on { 2 } else { 0 }), pwm: Some(if on { 128 } else { 0 }), rpm: Some(if on { 3120 } else { 0 }) }));
        }
        h.record_disks(vec![
            crate::sensors::DiskUsage { mount: "/".into(), total_mb: 59_000.0, used_mb: 12_100.5 },
            crate::sensors::DiskUsage { mount: "/media/sauvegarde".into(), total_mb: 1_900_000.0, used_mb: 1_750_000.0 },
        ]);
        h.record_started(CONTRACT_NOW - 3_600.0);
        h.record_uptime(Some(CONTRACT_NOW - 266_000.0), Some([0.52, 0.48, 0.4]));
        h.record_save(CONTRACT_NOW - 30.0, Err("écriture impossible : disque plein".into()));
        h.record_save(CONTRACT_NOW - 20.0, Ok(()));
        h.record_process(crate::process::ProcessUsage {
            cpu_percent: Some(0.37),
            rss_bytes: Some(9_437_184),
            peak_rss_bytes: Some(11_534_336),
            threads: Some(5),
            open_files: Some(12),
        });
        h.record_top(vec![
            crate::sensors::ProcessRam { name: "chromium".into(), mb: 512.46, percent: 6.25 },
            crate::sensors::ProcessRam { name: "rpi-monitor".into(), mb: 8.5, percent: 0.1 },
        ]);
        Mutex::new(h)
    }

    const CONTRACT_NOW: f64 = 1_700_000_000.0;
    const CONTRACT_HTTP: HttpCounters = HttpCounters {
        active: 1, max_active: 6, accepted: 1520, refused: 0, incomplete: 3, invalid: 1, write_errors: 0, client_errors: 4, server_errors: 0,
    };
    const CONTRACT_ROUTES: [(&str, &str); 6] = [
        ("health", "/api/v1/health"),
        ("metrics", "/api/v1/metrics"),
        ("current", "/api/v1/metrics/current"),
        ("history", "/api/v1/metrics/history?period=900"),
        ("stats", "/api/v1/metrics/stats?period=900"),
        ("events", "/api/v1/metrics/events?period=900"),
    ];

    /// Contrat commun avec la page Web : `web/app.test.js` affiche ces mêmes exemples.
    /// Après un changement voulu de l'API : `MAJ_EXEMPLES_API=1 cargo test contract`, puis relire le diff.
    #[test]
    fn contract_examples_are_exactly_what_the_api_answers() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/exemples-api");
        let h = contract_machine();
        let started = Info { demo: false, started_at: CONTRACT_NOW - 3600.0 };
        for (name, url) in CONTRACT_ROUTES {
            let r = handle("GET", url, &h, &started, CONTRACT_NOW);
            assert_eq!(r.status, 200, "{url}");
            let mut live: Value = serde_json::from_slice(&r.body).unwrap();
            if name == "health" {
                live = health(&lock(&h), &started, CONTRACT_NOW, Some(CONTRACT_HTTP)); // la page est connectée : elle reçoit le détail
            }
            if name == "health" {
                live["version"] = json!("0.0.0 exemple"); // change à chaque version : seul son type compte
            }
            let file = dir.join(format!("{name}.json"));
            let text = serde_json::to_string_pretty(&live).unwrap() + "\n";
            if std::env::var_os("MAJ_EXEMPLES_API").is_some() {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&file, &text).unwrap();
            }
            let saved = std::fs::read_to_string(&file).unwrap_or_default();
            assert!(saved == text, "{} ne correspond plus à la réponse de {url} : si le changement est voulu, MAJ_EXEMPLES_API=1 cargo test contract", file.display());
        }
        let r = handle("GET", "/api/v1/health", &h, &started, CONTRACT_NOW);
        assert!(serde_json::from_slice::<Value>(&r.body).unwrap()["version"].is_string());
    }

    #[test]
    fn unknown_route_is_404_and_writes_are_refused() {
        let h = filled();
        assert_eq!(get(&h, "/api/v1/nope", 1.0).0, 404);
        for m in ["POST", "PUT", "DELETE", "PATCH"] {
            assert_eq!(handle(m, "/api/v1/metrics/current", &h, &info(), 1.0).status, 405);
        }
    }

    #[test]
    fn concurrent_readers_do_not_block_each_other() {
        let h = std::sync::Arc::new(filled());
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let h = h.clone();
                std::thread::spawn(move || (0..50).all(|_| handle("GET", "/api/v1/metrics/current", &h, &info(), 1030.0).status == 200))
            })
            .collect();
        assert!(threads.into_iter().all(|t| t.join().unwrap()));
    }

    fn long_history() -> Mutex<History> {
        let mut h = History::new();
        for t in (0..(24 * 3600)).step_by(10) {
            // température : 40 °C avec un pic isolé de 90 °C ; trou de 2 h sans mesure
            if (3600 * 10..3600 * 12).contains(&t) {
                continue;
            }
            let v = if t == 3600 * 5 { 90.0 } else { 40.0 };
            h.record_slow(t as f64, &Readings { temp: Some(v), ..Default::default() });
        }
        Mutex::new(h)
    }

    #[test]
    fn long_periods_are_resampled_but_keep_peaks() {
        let (s, v) = get(&long_history(), "/api/v1/metrics/history?key=temp&period=172800&max_points=300", 24.0 * 3600.0);
        assert_eq!(s, 200);
        let pts = v["series"]["temp"].as_array().unwrap();
        assert!(pts.len() <= 300, "{}", pts.len());
        let step = v["step_s"].as_f64().unwrap();
        assert!(step > 10.0 && step % 10.0 == 0.0);
        let max = pts.iter().map(|p| p[3].as_f64().unwrap()).fold(0.0, f64::max);
        assert_eq!(max, 90.0, "le pic doit survivre au rééchantillonnage");
    }

    #[test]
    fn resampling_does_not_fill_gaps_with_zeros() {
        let (_, v) = get(&long_history(), "/api/v1/metrics/history?key=temp&period=172800&max_points=300", 24.0 * 3600.0);
        let step = v["step_s"].as_f64().unwrap();
        let pts = v["series"]["temp"].as_array().unwrap();
        assert!(pts.iter().all(|p| p[1].as_f64().unwrap() > 0.0));
        let biggest_gap = pts.windows(2).map(|w| w[1][0].as_f64().unwrap() - w[0][0].as_f64().unwrap()).fold(0.0, f64::max);
        assert!(biggest_gap > 3600.0 * 1.5, "le trou doit rester visible ({biggest_gap}, pas {step})");
    }

    #[test]
    fn short_periods_keep_the_native_10_second_resolution() {
        let (_, v) = get(&long_history(), "/api/v1/metrics/history?key=temp&period=900", 24.0 * 3600.0);
        assert_eq!(v["step_s"].as_f64(), Some(10.0));
        assert!(v["series"]["temp"].as_array().unwrap().len() >= 89);
    }

    #[test]
    fn max_points_is_validated() {
        for bad in ["abc", "0", "5", "999999"] {
            let (s, _) = get(&filled(), &format!("/api/v1/metrics/history?max_points={bad}"), 1030.0);
            assert_eq!(s, 400, "{bad}");
        }
    }

    #[test]
    fn default_history_is_light_enough_for_polling() {
        let (_, v) = get(&long_history(), "/api/v1/metrics/history?period=172800", 24.0 * 3600.0);
        let total: usize = v["series"].as_object().unwrap().values().map(|a| a.as_array().unwrap().len()).sum();
        assert!(total <= 7 * 600);
    }

    #[test]
    fn numbers_are_rounded_to_two_decimals_to_keep_payloads_small() {
        let mut h = History::new();
        h.record_slow(1000.0, &Readings { cpu: Some(12.345678), temp: Some(40.004), ..Default::default() });
        let h = Mutex::new(h);
        let (_, cur) = get(&h, "/api/v1/metrics/current", 1001.0);
        assert_eq!(cur["metrics"]["cpu"]["value"].as_f64(), Some(12.35));
        let (_, hist) = get(&h, "/api/v1/metrics/history?key=cpu", 1001.0);
        assert_eq!(hist["series"]["cpu"][0][1].as_f64(), Some(12.35));
        let (_, st) = get(&h, "/api/v1/metrics/stats", 1001.0);
        assert_eq!(st["stats"]["temp"]["mean"].as_f64(), Some(40.0));
    }

    #[test]
    fn health_reports_the_running_build() {
        let (_, v) = get(&Mutex::new(History::new()), "/api/v1/health", 1.0);
        let version = v["version"].as_str().unwrap();
        assert!(version.starts_with(env!("CARGO_PKG_VERSION")) && version.len() > env!("CARGO_PKG_VERSION").len(), "{version}");
        assert_eq!(version, VERSION);
    }

    fn with_cores() -> Mutex<History> {
        let mut h = History::new();
        for t in 0..30 {
            h.record_slow(1000.0 + t as f64, &Readings { cpu: Some(40.0), cores: vec![Some(10.0), Some(90.0 + (t % 2) as f64 / 3.0), None, Some(40.0)], ..Default::default() });
        }
        Mutex::new(h)
    }

    #[test]
    fn current_cpu_lists_each_core_with_null_when_unavailable() {
        let (_, v) = get(&with_cores(), "/api/v1/metrics/current", 1030.0);
        let cores = v["metrics"]["cpu"]["cores"].as_array().unwrap();
        assert_eq!(cores.len(), 4);
        assert_eq!((cores[0].as_f64(), cores[3].as_f64()), (Some(10.0), Some(40.0)));
        assert!(cores[2].is_null(), "un cœur sans mesure : null, jamais 0");
        assert_eq!(v["metrics"]["cpu"]["value"].as_f64(), Some(40.0), "le chiffre reste la moyenne globale");
    }

    #[test]
    fn current_cpu_cores_is_empty_when_the_machine_gives_none() {
        let (_, v) = get(&filled(), "/api/v1/metrics/current", 1030.0);
        assert_eq!(v["metrics"]["cpu"]["cores"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn history_gives_one_series_per_core_next_to_the_cpu_series() {
        let (s, v) = get(&with_cores(), "/api/v1/metrics/history?key=cpu&period=60", 1030.0);
        assert_eq!(s, 200);
        let cores = v["cpu_cores"].as_array().unwrap();
        assert_eq!(cores.len(), 4);
        assert_eq!(cores[0][0][1].as_f64(), Some(10.0)); // [ts, moyenne, min, max]
        assert!(cores[2].as_array().unwrap().is_empty());
        assert_eq!(v["series"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn core_series_only_come_with_the_cpu() {
        let (_, v) = get(&with_cores(), "/api/v1/metrics/history?key=temp", 1030.0);
        assert!(v.get("cpu_cores").is_none());
        let (_, all) = get(&with_cores(), "/api/v1/metrics/history", 1030.0);
        assert_eq!(all["cpu_cores"].as_array().unwrap().len(), 4);
    }
}
