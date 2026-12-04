//! Journal technique : des événements à nom stable, écrits sur une ligne `clé=valeur` (sortie d'erreur,
//! recueillie par journald en service) et gardés en mémoire en nombre borné (les plus récents).
//!
//! Confidentialité par construction : une valeur d'événement n'est jamais un texte libre (pas de message
//! d'erreur brut, de chemin, de mot de passe ni de contenu de requête), seulement un identifiant fixé dans
//! le code, un nombre, un type d'erreur système ou une adresse d'écoute.

use std::collections::VecDeque;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Événements gardés en mémoire (les plus récents).
pub const MAX_RECENT: usize = 50;
/// Un incident qui dure est rappelé au plus une fois par heure.
pub const REMIND_EVERY: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }

    /// Priorité syslog, comprise par journald en tête de ligne (`<4>`).
    fn priority(self) -> u8 {
        match self {
            Level::Info => 6,
            Level::Warn => 4,
            Level::Error => 3,
        }
    }
}

/// Valeur autorisée dans un événement : jamais de texte libre.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Id(&'static str),
    Count(u64),
    Kind(std::io::ErrorKind),
    Addr(SocketAddr),
}

impl From<&'static str> for Value {
    fn from(v: &'static str) -> Self {
        Value::Id(v)
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Value::Count(v)
    }
}

impl From<std::io::ErrorKind> for Value {
    fn from(v: std::io::ErrorKind) -> Self {
        Value::Kind(v)
    }
}

impl From<SocketAddr> for Value {
    fn from(v: SocketAddr) -> Self {
        Value::Addr(v)
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Id(s) => write!(f, "{s}"),
            Value::Count(n) => write!(f, "{n}"),
            Value::Kind(k) => write!(f, "{k:?}"),
            Value::Addr(a) => write!(f, "{a}"),
        }
    }
}

/// Événement technique : niveau, composant, nom stable, champs.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub level: Level,
    pub component: &'static str,
    pub name: &'static str,
    pub fields: Vec<(&'static str, Value)>,
}

impl Event {
    pub fn new(level: Level, component: &'static str, name: &'static str) -> Self {
        Self { level, component, name, fields: vec![] }
    }

    pub fn with(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.fields.push((key, value.into()));
        self
    }

    /// `WARN collecteur capteur_indisponible echecs=3 capteur=temp`
    pub fn line(&self) -> String {
        let mut s = format!("{} {} {}", self.level.name(), self.component, self.name);
        for (k, v) in &self.fields {
            s.push_str(&format!(" {k}={v}"));
        }
        s
    }

    pub fn field(&self, key: &str) -> Option<&Value> {
        self.fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }
}

/// Ligne écrite sur la sortie d'erreur ; sous journald, préfixée de la priorité syslog.
pub fn output_line(e: &Event, journald: bool) -> String {
    if journald {
        format!("<{}>{}", e.level.priority(), e.line())
    } else {
        e.line()
    }
}

static TO_STDERR: AtomicBool = AtomicBool::new(false);

/// Derniers événements, en nombre borné : le plus ancien part quand un nouveau arrive.
#[derive(Debug, Default)]
pub struct Recent(VecDeque<(f64, Event)>);

impl Recent {
    pub fn push(&mut self, ts: f64, e: Event) {
        if self.0.len() >= MAX_RECENT {
            self.0.pop_front();
        }
        self.0.push_back((ts, e));
    }

    pub fn list(&self) -> Vec<(f64, Event)> {
        self.0.iter().cloned().collect()
    }
}

fn recent_store() -> &'static Mutex<Recent> {
    static RECENT: OnceLock<Mutex<Recent>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(Recent::default()))
}

fn under_journald() -> bool {
    static JOURNALD: OnceLock<bool> = OnceLock::new();
    *JOURNALD.get_or_init(|| std::env::var_os("JOURNAL_STREAM").is_some())
}

/// Active l'écriture sur la sortie d'erreur (service) ; en mode terminal elle casserait l'affichage.
pub fn to_stderr(on: bool) {
    TO_STDERR.store(on, Ordering::SeqCst);
}

/// Enregistre un événement. Une sortie d'erreur fermée ou en échec n'arrête rien.
pub fn emit(e: Event) {
    if TO_STDERR.load(Ordering::SeqCst) {
        let _ = writeln!(std::io::stderr().lock(), "{}", output_line(&e, under_journald()));
    }
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    recent_store().lock().unwrap_or_else(|p| p.into_inner()).push(ts, e);
}

/// Derniers événements (heure, événement), du plus ancien au plus récent.
pub fn recent() -> Vec<(f64, Event)> {
    recent_store().lock().unwrap_or_else(|p| p.into_inner()).list()
}

/// Étape d'un incident qui mérite d'être journalisée.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Started { failures: u64 },
    Reminder { failures: u64, since: Duration },
    Recovered { failures: u64, lasted: Duration },
}

impl Step {
    /// Événement de l'étape : début et rappel sous le nom `started` au niveau donné, fin en INFO sous `recovered`.
    pub fn event(self, level: Level, component: &'static str, started: &'static str, recovered: &'static str) -> Event {
        match self {
            Step::Started { failures } => Event::new(level, component, started).with("echecs", failures),
            Step::Reminder { failures, since } => Event::new(level, component, started)
                .with("echecs", failures)
                .with("depuis_s", since.as_secs())
                .with("rappel", "oui"),
            Step::Recovered { failures, lasted } => {
                Event::new(Level::Info, component, recovered).with("echecs", failures).with("duree_s", lasted.as_secs())
            }
        }
    }
}

/// Suit un incident répétitif : un événement au début (après `threshold` échecs consécutifs),
/// un rappel par heure au plus, un à la fin avec le nombre d'échecs et la durée. Horloge monotone.
#[derive(Debug, Clone)]
pub struct Incident {
    threshold: u64,
    failures: u64,
    first: Option<Instant>,
    open: bool,
    reminded: Option<Instant>,
}

impl Incident {
    pub fn new(threshold: u64) -> Self {
        Self { threshold: threshold.max(1), failures: 0, first: None, open: false, reminded: None }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn failure(&mut self, now: Instant) -> Option<Step> {
        self.failures += 1;
        let first = *self.first.get_or_insert(now);
        if !self.open {
            if self.failures < self.threshold {
                return None;
            }
            self.open = true;
            self.reminded = Some(now);
            return Some(Step::Started { failures: self.failures });
        }
        let last = self.reminded.unwrap_or(first);
        if now.saturating_duration_since(last) >= REMIND_EVERY {
            self.reminded = Some(now);
            return Some(Step::Reminder { failures: self.failures, since: now.saturating_duration_since(first) });
        }
        None
    }

    pub fn success(&mut self, now: Instant) -> Option<Step> {
        let step = match (self.open, self.first) {
            (true, Some(first)) => Some(Step::Recovered { failures: self.failures, lasted: now.saturating_duration_since(first) }),
            _ => None,
        };
        *self = Self::new(self.threshold);
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_one_key_value_line() {
        let e = Event::new(Level::Warn, "collecteur", "capteur_indisponible").with("capteur", "temp").with("echecs", 3u64);
        assert_eq!(e.line(), "WARN collecteur capteur_indisponible capteur=temp echecs=3");
        let addr: SocketAddr = "127.0.0.1:8765".parse().unwrap();
        let e = Event::new(Level::Info, "service", "service_demarre").with("adresse", addr);
        assert_eq!(e.line(), "INFO service service_demarre adresse=127.0.0.1:8765");
        let e = Event::new(Level::Error, "sauvegarde", "sauvegarde_echec").with("cause", std::io::ErrorKind::PermissionDenied);
        assert_eq!(e.line(), "ERROR sauvegarde sauvegarde_echec cause=PermissionDenied");
    }

    #[test]
    fn under_journald_the_line_starts_with_the_syslog_priority() {
        let e = |l| Event::new(l, "c", "n");
        assert_eq!(output_line(&e(Level::Info), true), "<6>INFO c n");
        assert_eq!(output_line(&e(Level::Warn), true), "<4>WARN c n");
        assert_eq!(output_line(&e(Level::Error), true), "<3>ERROR c n");
        assert_eq!(output_line(&e(Level::Warn), false), "WARN c n", "lancé à la main : pas de préfixe");
    }

    #[test]
    fn recent_events_are_kept_but_bounded() {
        let mut r = Recent::default();
        for i in 0..(MAX_RECENT as u64 + 20) {
            r.push(i as f64, Event::new(Level::Info, "test", "borne").with("n", i));
        }
        let l = r.list();
        assert_eq!(l.len(), MAX_RECENT);
        assert_eq!((l[0].0, l[MAX_RECENT - 1].0), (20.0, MAX_RECENT as f64 + 19.0), "les plus récents restent, dans l'ordre");
    }

    fn at(base: Instant, s: u64) -> Instant {
        base + Duration::from_secs(s)
    }

    #[test]
    fn an_incident_starts_after_the_threshold_and_ends_with_its_count_and_duration() {
        let t = Instant::now();
        let mut i = Incident::new(3);
        assert_eq!(i.failure(at(t, 0)), None);
        assert_eq!(i.failure(at(t, 1)), None);
        assert_eq!(i.failure(at(t, 2)), Some(Step::Started { failures: 3 }));
        assert!(i.is_open());
        assert_eq!(i.failure(at(t, 3)), None, "pas de répétition");
        assert_eq!(i.success(at(t, 10)), Some(Step::Recovered { failures: 4, lasted: Duration::from_secs(10) }));
        assert!(!i.is_open());
        assert_eq!(i.success(at(t, 11)), None, "déjà rétabli");
    }

    #[test]
    fn a_short_glitch_below_the_threshold_logs_nothing() {
        let t = Instant::now();
        let mut i = Incident::new(3);
        i.failure(at(t, 0));
        i.failure(at(t, 1));
        assert_eq!(i.success(at(t, 2)), None);
        assert_eq!(i.failure(at(t, 3)), None, "le compte repart de zéro");
    }

    #[test]
    fn an_hour_of_failures_every_second_gives_one_start_one_reminder_and_one_end() {
        let t = Instant::now();
        let mut i = Incident::new(3);
        let steps: Vec<Step> = (0..=3602).filter_map(|s| i.failure(at(t, s))).collect();
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(steps[0], Step::Started { failures: 3 });
        assert!(matches!(steps[1], Step::Reminder { since, .. } if since == Duration::from_secs(3602)));
        assert!(matches!(i.success(at(t, 3603)), Some(Step::Recovered { failures: 3603, .. })));
    }

    #[test]
    fn steps_become_events_with_a_stable_name() {
        let ev = |s: Step| s.event(Level::Warn, "collecteur", "capteur_indisponible", "capteur_retabli").line();
        assert_eq!(ev(Step::Started { failures: 3 }), "WARN collecteur capteur_indisponible echecs=3");
        assert_eq!(
            ev(Step::Reminder { failures: 3600, since: Duration::from_secs(3601) }),
            "WARN collecteur capteur_indisponible echecs=3600 depuis_s=3601 rappel=oui"
        );
        assert_eq!(
            ev(Step::Recovered { failures: 5, lasted: Duration::from_secs(42) }),
            "INFO collecteur capteur_retabli echecs=5 duree_s=42"
        );
    }
}
