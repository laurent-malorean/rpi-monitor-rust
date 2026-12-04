//! Rapport de diagnostic : un texte Markdown à transmettre à un humain ou à une IA.
//!
//! Construit à partir d'une liste fermée de champs : l'état de santé détaillé (mêmes règles que la route
//! de santé), la disponibilité et les derniers événements du journal technique. Jamais de texte libre :
//! le message d'erreur de la sauvegarde (qui contient un chemin) n'y figure pas, seulement son heure.
//! Taille bornée : sections fixes, un capteur par ligne, 50 événements au plus.

use super::api::{health, Info, VERSION};
use super::http::HttpCounters;
use crate::app::{fmt_datetime, fmt_duration};
use crate::collector::History;
use crate::journal::Event;
use serde_json::Value;
use std::fmt::Write;

fn date(ts: Option<f64>) -> String {
    ts.map_or("inconnue".into(), |t| format!("{} UTC", fmt_datetime(t, 0.0)))
}

fn since(ts: Option<f64>, now: f64) -> String {
    ts.map_or("inconnu".into(), |t| format!("{} (il y a {})", date(Some(t)), fmt_duration(now - t)))
}

fn num(v: &Value) -> String {
    match v {
        Value::Null => "indisponible".into(),
        v => v.to_string(),
    }
}

fn bytes(v: &Value) -> String {
    v.as_f64().map_or("indisponible".into(), |b| format!("{:.1} Mo", b / 1_048_576.0))
}

/// Rapport complet ; `now` en secondes epoch.
pub fn report(h: &History, info: &Info, now: f64, http: HttpCounters, auth: bool, events: &[(f64, Event)]) -> String {
    let v = health(h, info, now, Some(http));
    let up = h.uptime();
    let mut r = String::new();
    let _ = writeln!(r, "# RPi Monitor — Diagnostic\n\nGénéré le {}.\n", date(Some(now)));

    let _ = writeln!(r, "## Version\n");
    let _ = writeln!(r, "- Version : {VERSION}");
    let _ = writeln!(r, "- Système : {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(r, "- Mode : {}", if info.demo { "démonstration (capteurs simulés)" } else { "réel" });
    let _ = writeln!(r, "- Authentification : {}\n", if auth { "active" } else { "désactivée" });

    let _ = writeln!(r, "## État général\n");
    let _ = writeln!(r, "- État : {}", v["state"].as_str().unwrap_or("inconnu"));
    let _ = writeln!(r, "- Machine démarrée le : {}", since(up.boot_ts, now));
    let _ = writeln!(r, "- Service lancé le : {}", since(Some(info.started_at), now));
    let _ = writeln!(r, "- Historique disponible depuis : {}\n", date(up.history_since_ts));

    let _ = writeln!(r, "## Capteurs\n");
    let _ = writeln!(r, "Un capteur jamais mesuré est absent de la machine. Un capteur figé n'a plus donné de mesure depuis plus d'une minute.\n");
    if let Some(sensors) = v["sensors"].as_object() {
        for (id, s) in sensors {
            let state = match (s["last_ts"].as_f64(), s["frozen"].as_bool()) {
                (None, _) => "jamais mesuré".to_string(),
                (Some(t), Some(true)) => format!("figé, dernière mesure il y a {}", fmt_duration(now - t)),
                (Some(_), _) => "à jour".to_string(),
            };
            let _ = writeln!(r, "- {id} : {state}");
        }
    }

    let _ = writeln!(r, "\n## Sauvegarde de l'historique\n");
    match v["save"].as_object() {
        None => {
            let _ = writeln!(r, "- Aucune sauvegarde tentée (pas encore, ou pas de dossier configuré).");
        }
        Some(s) => {
            let failing = h.save_status().is_some_and(|s| s.failing());
            let _ = writeln!(r, "- Dernière réussite : {}", since(s["last_ok_ts"].as_f64(), now));
            let _ = writeln!(r, "- Dernier échec : {}", since(s["last_error_ts"].as_f64(), now));
            let _ = writeln!(r, "- En échec actuellement : {}", if failing { "oui" } else { "non" });
        }
    }

    let _ = writeln!(r, "\n## Serveur Web (depuis le lancement)\n");
    let c = &v["http"];
    for (k, label) in [
        ("active", "Connexions en cours"),
        ("max_active", "Pic de connexions simultanées"),
        ("max_connections", "Limite de connexions simultanées"),
        ("accepted", "Connexions acceptées"),
        ("refused", "Connexions refusées (saturation)"),
        ("incomplete", "Connexions sans requête complète"),
        ("invalid", "Requêtes illisibles"),
        ("client_errors", "Réponses 4xx"),
        ("server_errors", "Réponses 5xx"),
        ("write_errors", "Réponses non envoyées"),
    ] {
        let _ = writeln!(r, "- {label} : {}", num(&c[k]));
    }

    let _ = writeln!(r, "\n## Consommation du moniteur lui-même\n");
    let p = &v["process"];
    let cpu = p["cpu_percent"].as_f64().map_or("indisponible".into(), |x| format!("{x} % de la capacité totale de la machine"));
    let _ = writeln!(r, "- CPU : {cpu}");
    let _ = writeln!(r, "- Mémoire résidente : {}", bytes(&p["rss_bytes"]));
    let _ = writeln!(r, "- Mémoire résidente maximale : {}", bytes(&p["peak_rss_bytes"]));
    let _ = writeln!(r, "- Threads : {}", num(&p["threads"]));
    let _ = writeln!(r, "- Fichiers ouverts : {}", num(&p["open_files"]));

    let _ = writeln!(r, "\n## Derniers événements techniques\n");
    if events.is_empty() {
        let _ = writeln!(r, "- Aucun.");
    }
    for (ts, e) in events.iter().rev().take(crate::journal::MAX_RECENT) {
        let _ = writeln!(r, "- {} : `{}`", date(Some(*ts)), e.line());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::Readings;
    use crate::journal::{Event, Level};

    const NOW: f64 = 1_700_000_000.0;

    fn machine() -> History {
        let mut h = History::new();
        h.record_slow(NOW - 5.0, &Readings { cpu: Some(12.0), temp: Some(50.0), ..Default::default() });
        h.record_slow(NOW - 300.0, &Readings { ram: Some(40.0), ..Default::default() });
        h.record_started(NOW - 3600.0);
        h
    }

    fn info() -> Info {
        Info { demo: false, started_at: NOW - 3600.0 }
    }

    #[test]
    fn the_report_locates_the_failing_parts() {
        let mut h = machine();
        h.record_save(NOW - 60.0, Err("écriture impossible : disque plein".into()));
        let http = HttpCounters { refused: 7, max_active: 32, ..Default::default() };
        let events = vec![(NOW - 60.0, Event::new(Level::Error, "sauvegarde", "sauvegarde_echec").with("cause", std::io::ErrorKind::StorageFull))];
        let r = report(&h, &info(), NOW, http, true, &events);
        for expected in [
            "# RPi Monitor — Diagnostic",
            &format!("- Version : {VERSION}"),
            "- Mode : réel",
            "- État : degrade",
            "- cpu : à jour",
            "- ram : figé, dernière mesure il y a 5 min",
            "- fan : jamais mesuré",
            "- En échec actuellement : oui",
            "- Connexions refusées (saturation) : 7",
            "- Pic de connexions simultanées : 32",
            "`ERROR sauvegarde sauvegarde_echec cause=StorageFull`",
            "- Service lancé le : 14/11/2023 21:13 UTC (il y a 1 h)",
        ] {
            assert!(r.contains(expected), "manque « {expected} » dans :\n{r}");
        }
    }

    #[test]
    fn secrets_and_paths_never_reach_the_report() {
        let mut h = machine();
        h.record_save(NOW - 60.0, Err("sauvegarde impossible dans /home/pi/jeton=abc123 : mot de passe hunter2".into()));
        let r = report(&h, &info(), NOW, HttpCounters::default(), true, &[]);
        for secret in ["/home/pi", "abc123", "hunter2", "mot de passe"] {
            assert!(!r.contains(secret), "« {secret} » a fuité :\n{r}");
        }
        assert!(r.contains("- Dernier échec : 14/11/2023 22:12 UTC"), "l'heure de l'échec reste :\n{r}");
    }

    #[test]
    fn the_report_size_is_bounded() {
        let many: Vec<(f64, Event)> = (0..500u64).map(|i| (NOW, Event::new(Level::Info, "test", "rempli").with("n", i))).collect();
        let r = report(&machine(), &info(), NOW, HttpCounters::default(), true, &many);
        assert_eq!(r.matches("rempli").count(), crate::journal::MAX_RECENT);
        assert!(r.len() < 16 * 1024, "{} octets", r.len());
    }

    #[test]
    fn missing_information_is_said_unavailable_not_zero() {
        let r = report(&History::new(), &Info { demo: true, started_at: NOW }, NOW, HttpCounters::default(), false, &[]);
        assert!(r.contains("- État : inconnu"), "{r}");
        assert!(r.contains("- Machine démarrée le : inconnu"), "{r}");
        assert!(r.contains("- CPU : indisponible"), "{r}");
        assert!(r.contains("- Mode : démonstration"), "{r}");
        assert!(r.contains("- Aucune sauvegarde tentée"), "{r}");
        assert!(r.contains("- Aucun."), "{r}");
    }
}
