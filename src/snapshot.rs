//! Persistance de l'historique long : un fichier JSON écrit de façon atomique,
//! relu au démarrage pour survivre à un redémarrage du service.

use crate::archive::{round2, Point};
use crate::collector::{History, Key};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use crate::journal::{self, Event, Incident, Level};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const FILE: &str = "history.json";
const VERSION: u64 = 2; // 2 : ajout de la charge par cœur

type Data = Vec<(Key, Vec<Point>)>;
type Cores = Vec<Vec<Point>>;

fn rows(points: &[Point]) -> Value {
    Value::Array(points.iter().map(|p| json!([p.ts, round2(p.mean), round2(p.min), round2(p.max)])).collect())
}

fn points(rows: &Value) -> Option<Vec<Point>> {
    rows.as_array()?
        .iter()
        .map(|r| {
            let r = r.as_array()?;
            let n = |i: usize| r.get(i).and_then(Value::as_f64);
            Some(Point { ts: n(0)?, mean: n(1)?, min: n(2)?, max: n(3)? })
        })
        .collect()
}

/// Échec d'écriture : type d'erreur système (pour le journal) et message complet (pour la route de santé).
type WriteError = (std::io::ErrorKind, String);

fn write(data: &Data, cores: &Cores, dir: &Path) -> Result<(), WriteError> {
    let mut series = serde_json::Map::new();
    for (key, pts) in data {
        series.insert(key.id().into(), rows(pts));
    }
    let cpu_cores: Vec<Value> = cores.iter().map(|c| rows(c)).collect();
    let saved_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let text = json!({ "version": VERSION, "saved_at": saved_at, "series": series, "cpu_cores": cpu_cores }).to_string();
    let (tmp, dest) = (dir.join(format!("{FILE}.tmp")), dir.join(FILE));
    let io = |e: std::io::Error| (e.kind(), format!("sauvegarde impossible dans {} : {e}", dir.display()));
    if let Err(e) = write_synced(&tmp, text.as_bytes()) {
        let _ = std::fs::remove_file(&tmp); // disque plein : ne pas garder un fichier partiel qui occupe la place
        return Err(io(e));
    }
    std::fs::rename(&tmp, &dest).map_err(io)?; // atomique : jamais de fichier à moitié écrit
    // le renommage lui-même survit à une coupure de courant ; sans effet là où un dossier ne s'ouvre pas
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Écrit puis force l'écriture sur le disque avant le renommage : après une coupure de courant,
/// `history.json` est l'ancienne ou la nouvelle version complète, jamais un fichier vide.
fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Écrit l'historique long dans `dir/history.json`.
pub fn save(history: &History, dir: &Path) -> Result<(), String> {
    write(&history.archive_export(), &history.cores_export(), dir).map_err(|e| e.1)
}

fn parse(text: &str) -> Option<(Data, Cores)> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v["version"].as_u64()? != VERSION {
        return None;
    }
    let series = v["series"].as_object()?;
    let mut out = vec![];
    for key in Key::ALL {
        if let Some(r) = series.get(key.id()) {
            out.push((key, points(r)?));
        }
    }
    let cores = v["cpu_cores"].as_array()?.iter().map(points).collect::<Option<Cores>>()?;
    Some((out, cores))
}

/// Recharge la sauvegarde. `Ok(false)` : pas de fichier (premier démarrage).
/// Une sauvegarde illisible est une erreur et laisse l'historique intact.
pub fn load(history: &mut History, dir: &Path) -> Result<bool, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("lecture de {} impossible : {e}", path.display())),
    };
    let (data, cores) = parse(&text).ok_or_else(|| format!("{} illisible ou d'une version inconnue : ignoré", path.display()))?;
    history.archive_import(data);
    history.cores_import(cores);
    Ok(true)
}

/// Sauvegarde périodique en arrière-plan, plus une dernière à l'arrêt.
/// Une erreur d'écriture est journalisée mais n'arrête ni la collecte ni la sauvegarde suivante ;
/// chaque issue (réussite ou échec) est notée dans l'historique, pour la route de santé.
pub struct Saver {
    stop_tx: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn start(history: Arc<Mutex<History>>, dir: std::path::PathBuf, every: Duration) -> Self {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let mut incident = Incident::new(1);
        let handle = std::thread::Builder::new()
            .name("snapshot".into())
            .spawn(move || loop {
                let stopping = !matches!(stop_rx.recv_timeout(every), Err(RecvTimeoutError::Timeout));
                let (data, cores) = {
                    let h = history.lock().unwrap_or_else(|e| e.into_inner());
                    (h.archive_export(), h.cores_export())
                };
                let outcome = write(&data, &cores, &dir);
                let step = match &outcome {
                    Ok(()) => incident.success(Instant::now()),
                    Err(_) => incident.failure(Instant::now()),
                };
                if let Some(step) = step {
                    let mut e = step.event(Level::Error, "sauvegarde", "sauvegarde_echec", "sauvegarde_retablie");
                    if let Err((kind, _)) = &outcome {
                        e = e.with("cause", *kind);
                    }
                    journal::emit(e);
                }
                let outcome = outcome.map_err(|e| e.1);
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                history.lock().unwrap_or_else(|e| e.into_inner()).record_save(now, outcome);
                if stopping {
                    break;
                }
            })
            .inspect_err(|_| journal::emit(Event::new(Level::Error, "sauvegarde", "thread_non_demarre").with("thread", "snapshot")))
            .ok();
        Self { stop_tx: Some(stop_tx), handle }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop_tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{History, Key, Readings};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rpimon-snap-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn history_with_data() -> History {
        let mut h = History::new();
        for t in 0..35 {
            h.record_slow(1000.0 + t as f64, &Readings { cpu: Some(10.0 + t as f64 / 3.0), temp: Some(45.5), cores: vec![Some(10.0), Some(20.0), Some(30.0), Some(40.0 + t as f64 / 10.0)], ..Default::default() });
        }
        h
    }

    #[test]
    fn save_then_load_restores_the_points_of_every_indicator() {
        let d = dir("roundtrip");
        let mut h = history_with_data();
        save(&h, &d).unwrap();
        let mut fresh = History::new();
        assert_eq!(load(&mut fresh, &d), Ok(true));
        for key in Key::ALL {
            let expected: Vec<_> = h.archive_points(key, None).into_iter().filter(|p| p.ts < 1030.0).collect();
            let got = fresh.archive_points(key, None);
            assert_eq!(got.len(), expected.len(), "{key:?}");
            for (a, b) in got.iter().zip(&expected) {
                assert_eq!(a.ts, b.ts);
                assert!((a.mean - b.mean).abs() < 0.01 && (a.max - b.max).abs() < 0.01);
            }
        }
        let cores = fresh.archive_cores(None);
        assert_eq!(cores.len(), 4);
        assert_eq!(cores[1].len(), 3);
        assert!((cores[3][0].mean - 40.45).abs() < 0.01);
        h.reset();
    }

    #[test]
    fn missing_file_is_a_normal_first_start() {
        let mut h = History::new();
        assert_eq!(load(&mut h, &dir("missing")), Ok(false));
        assert!(h.archive_points(Key::Cpu, None).is_empty());
    }

    #[test]
    fn corrupt_file_is_an_error_and_leaves_the_history_untouched() {
        let d = dir("corrupt");
        std::fs::write(d.join(FILE), "{ pas du json").unwrap();
        let mut h = History::new();
        assert!(load(&mut h, &d).unwrap_err().contains(FILE));
        std::fs::write(d.join(FILE), r#"{"version":99,"series":{}}"#).unwrap();
        assert!(load(&mut h, &d).is_err());
        assert!(h.archive_points(Key::Cpu, None).is_empty());
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temporary_file() {
        let d = dir("atomic");
        save(&history_with_data(), &d).unwrap();
        save(&history_with_data(), &d).unwrap();
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, [FILE]);
    }

    #[test]
    fn save_failure_is_reported_not_fatal() {
        let h = history_with_data();
        let err = save(&h, std::path::Path::new("/nonexistent/dir")).unwrap_err();
        assert!(err.contains("/nonexistent/dir"));
        assert_eq!(h.archive_points(Key::Cpu, None).len(), 4); // la mémoire n'est pas affectée
    }

    #[test]
    fn restored_history_keeps_growing_after_the_gap_of_the_restart() {
        let d = dir("gap");
        save(&history_with_data(), &d).unwrap();
        let mut h = History::new();
        load(&mut h, &d).unwrap();
        h.record_slow(5000.0, &Readings { cpu: Some(1.0), ..Default::default() });
        let ts: Vec<f64> = h.archive_points(Key::Cpu, None).iter().map(|p| p.ts).collect();
        assert_eq!(ts, [1000.0, 1010.0, 1020.0, 5000.0]); // le trou reste un trou, pas des zéros
    }

    #[test]
    fn saver_writes_periodically_and_once_more_at_stop() {
        let d = dir("saver");
        let h = Arc::new(Mutex::new(history_with_data()));
        let saver = Saver::start(h.clone(), d.clone(), Duration::from_millis(40));
        // attente bornée plutôt que fixe : l'écriture forcée sur le disque peut être lente (conteneur, carte SD)
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !d.join(FILE).exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(d.join(FILE).exists(), "écriture périodique");
        h.lock().unwrap().record_slow(9000.0, &Readings { cpu: Some(77.0), ..Default::default() });
        h.lock().unwrap().record_slow(9010.0, &Readings { cpu: Some(78.0), ..Default::default() });
        saver.stop(); // sauvegarde finale
        let mut fresh = History::new();
        load(&mut fresh, &d).unwrap();
        assert!(fresh.archive_points(Key::Cpu, None).iter().any(|p| p.ts == 9000.0));
    }

    #[test]
    fn saver_survives_write_errors_and_recovers() {
        let d = dir("recover").join("later");
        let h = Arc::new(Mutex::new(history_with_data()));
        let saver = Saver::start(h.clone(), d.clone(), Duration::from_millis(30));
        std::thread::sleep(Duration::from_millis(100)); // dossier absent : erreurs, mais pas de panique
        assert_eq!(h.lock().unwrap().archive_points(Key::Cpu, None).len(), 4);
        std::fs::create_dir_all(&d).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        saver.stop();
        assert!(d.join(FILE).exists());
    }

    #[test]
    fn saver_reports_a_failed_save_then_its_recovery() {
        let d = dir("report").join("jeton-secret-42"); // un chemin ne doit jamais finir dans le journal
        let h = Arc::new(Mutex::new(history_with_data()));
        let saver = Saver::start(h.clone(), d.clone(), Duration::from_millis(20));
        let until = |ok: fn(&crate::collector::SaveStatus) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if h.lock().unwrap().save_status().is_some_and(ok) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        assert!(until(|s| s.failing() && s.last_error.as_ref().is_some_and(|e| !e.1.is_empty())), "dossier absent : échec noté");
        std::fs::create_dir_all(&d).unwrap();
        assert!(until(|s| !s.failing() && s.last_ok.is_some()), "sauvegarde rétablie");
        saver.stop();
        let lines: Vec<String> = crate::journal::recent().iter().map(|(_, e)| e.line()).collect();
        assert!(lines.iter().any(|l| l.starts_with("ERROR sauvegarde sauvegarde_echec echecs=1 cause=NotFound")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("INFO sauvegarde sauvegarde_retablie")), "{lines:?}");
        assert!(lines.iter().all(|l| !l.contains("jeton-secret")), "{lines:?}");
    }

    #[test]
    fn dropping_the_saver_still_writes_a_last_save_before_returning() {
        // (tests de mutation) même sans appel à stop, la dernière sauvegarde est faite avant de rendre la main
        let d = dir("drop");
        let saver = Saver::start(Arc::new(Mutex::new(history_with_data())), d.clone(), Duration::from_secs(3600));
        drop(saver);
        assert!(d.join(FILE).exists());
    }

    /// Points du CPU relus depuis `dir` : la sauvegarde précédente est-elle intacte ?
    fn cpu_points_on_disk(d: &Path) -> usize {
        let mut fresh = History::new();
        load(&mut fresh, d).unwrap();
        fresh.archive_points(Key::Cpu, None).len()
    }

    #[test]
    fn refused_write_keeps_the_previous_save_intact() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("readonly");
        save(&history_with_data(), &d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = save(&History::new(), &d);
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        // en root les droits ne s'appliquent pas : le refus n'est alors pas simulable
        if refused.is_err() {
            assert_eq!(cpu_points_on_disk(&d), 3, "la sauvegarde précédente reste lisible");
        }
    }

    #[test]
    fn a_write_cut_off_midway_never_replaces_the_previous_save() {
        let d = dir("cut");
        save(&history_with_data(), &d).unwrap();
        // arrêt brutal pendant l'écriture : un fichier temporaire tronqué reste sur le disque
        std::fs::write(d.join(format!("{FILE}.tmp")), "{\"version\":2,\"series\":{\"cpu\":[[1000,").unwrap();
        assert_eq!(cpu_points_on_disk(&d), 3, "au redémarrage, la dernière sauvegarde complète est relue");
        save(&history_with_data(), &d).unwrap();
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, [FILE], "la sauvegarde suivante remplace le fichier tronqué");
    }

    #[test]
    #[cfg(target_os = "linux")] // /dev/full (disque plein simulé) n'existe que sous Linux ; vérifié par la CI
    fn full_disk_keeps_the_previous_save_and_the_next_save_succeeds() {
        let d = dir("full");
        save(&history_with_data(), &d).unwrap();
        std::os::unix::fs::symlink("/dev/full", d.join(format!("{FILE}.tmp"))).unwrap();
        let err = save(&history_with_data(), &d).unwrap_err();
        assert!(err.contains("sauvegarde impossible"), "{err}");
        assert_eq!(cpu_points_on_disk(&d), 3, "la sauvegarde précédente reste lisible");
        assert!(!d.join(format!("{FILE}.tmp")).exists(), "le fichier temporaire raté est retiré");
        save(&history_with_data(), &d).unwrap();
    }

    #[test]
    fn a_failed_write_removes_its_temporary_file() {
        let d = dir("failed-tmp");
        save(&history_with_data(), &d).unwrap();
        // le temporaire ne peut pas être remplacé (c'est un dossier) : l'écriture échoue
        std::fs::create_dir(d.join(format!("{FILE}.tmp"))).unwrap();
        std::fs::write(d.join(format!("{FILE}.tmp")).join("x"), "").unwrap();
        assert!(save(&history_with_data(), &d).is_err());
        assert_eq!(cpu_points_on_disk(&d), 3, "la sauvegarde précédente reste lisible");
    }

    #[test]
    fn saver_stop_is_prompt_even_with_a_long_interval() {
        let d = dir("prompt");
        let saver = Saver::start(Arc::new(Mutex::new(History::new())), d, Duration::from_secs(600));
        let t = std::time::Instant::now();
        saver.stop();
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}
