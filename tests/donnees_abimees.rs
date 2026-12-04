//! Lectures face à des données abîmées ou aléatoires : jamais de plantage, jamais de valeur absurde
//! (négative, infinie, « NaN », pourcentage hors de 0 à 100). Une donnée illisible devient « indisponible ».
//!
//! Générateur pseudo-aléatoire à graine fixe : un échec se reproduit à l'identique. Chaque cas trouvé
//! est ensuite gardé comme test permanent (`cas_trouves_*`).

use rpimon::collector::History;
use rpimon::sensors::linux::{parse_df, parse_pmic_power, LinuxSensors};
use rpimon::sensors::Sensors;
use rpimon::server::api::{handle, Info};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const TOURS: usize = 1500;

/// xorshift64 : assez pour varier les entrées, sans dépendance.
struct Hasard(u64);

impl Hasard {
    fn n(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn sous(&mut self, max: usize) -> usize {
        (self.n() % max as u64) as usize
    }
    fn choix<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.sous(v.len())]
    }
    /// Nombre plausible, extrême ou illisible.
    fn nombre(&mut self) -> String {
        let extremes = ["0", "-1", "-0", "18446744073709551615", "18446744073709551616", "99999999999999999999999", "1e309", "NaN", "inf", "-inf", "", "0x", "12abc", "3.5", " ", "٣"];
        if self.sous(3) == 0 { self.choix(&extremes).to_string() } else { (self.n() % 5_000_000).to_string() }
    }
    /// Abîme un texte valide : coupe, remplace des nombres, insère des caractères parasites.
    fn abime(&mut self, valide: &str) -> String {
        let mut s: String = valide
            .split(' ')
            .map(|mot| if mot.chars().next().is_some_and(|c| c.is_ascii_digit()) && self.sous(3) == 0 { self.nombre() } else { mot.to_string() })
            .collect::<Vec<_>>()
            .join(" ");
        match self.sous(5) {
            0 => {
                let mut coupe = self.sous(s.len() + 1);
                while !s.is_char_boundary(coupe) {
                    coupe -= 1;
                }
                s.truncate(coupe)
            }
            1 => {
                let mut ou = self.sous(s.len() + 1);
                while !s.is_char_boundary(ou) {
                    ou -= 1;
                }
                let parasite = self.choix(&["\0", "\n\n", "=", ":", "é", "\u{feff}", "\t"]);
                s.insert_str(ou, parasite)
            }
            2 => s = s.lines().rev().collect::<Vec<_>>().join("\n"),
            _ => {}
        }
        s
    }
}

fn dossier(nom: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rpimon-abime-{nom}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn ecrit(chemin: &Path, texte: &str) {
    fs::create_dir_all(chemin.parent().unwrap()).unwrap();
    fs::write(chemin, texte).unwrap();
}

fn pourcentage_valide(v: Option<f64>, quoi: &str, entree: &str) {
    if let Some(v) = v {
        assert!(v.is_finite() && (0.0..=100.0).contains(&v), "{quoi} = {v} pour :\n{entree}");
    }
}

const STAT: &str = "cpu  4705 150 1120 16250 520 0 30 0 0 0\ncpu0 1200 40 300 4000 130 0 8 0 0 0\ncpu1 1100 35 280 4100 128 0 7 0 0 0\nintr 1 2 3\n";
const MEMINFO: &str = "MemTotal: 8000000 kB\nMemFree: 2000000 kB\nMemAvailable: 5000000 kB\nSwapTotal: 2000000 kB\nSwapFree: 1500000 kB\n";
const DF: &str = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/mmcblk0p2 60000000 12000000 45000000 21% /\n/dev/sda1 1000000000 500000000 500000000 50% /media/disk 1\n";
const PMIC: &str = "  VDD_CORE_A current(7)=2.50000000A\n  VDD_CORE_V volt(15)=0.85000000V\n  EXT5V_A current(0)=1.20000000A\n  EXT5V_V volt(8)=5.10000000V\n";

#[test]
fn capteurs_face_a_des_fichiers_abimes() {
    let mut h = Hasard(0x5eed_0001);
    let d = dossier("capteurs");
    for _ in 0..TOURS {
        let (stat, meminfo, temp, freq) = (h.abime(STAT), h.abime(MEMINFO), h.nombre(), h.nombre());
        ecrit(&d.join("proc/stat"), &stat);
        ecrit(&d.join("proc/meminfo"), &meminfo);
        ecrit(&d.join("sys/class/thermal/thermal_zone0/temp"), &temp);
        ecrit(&d.join("sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq"), &freq);
        let mut s = LinuxSensors::with_roots(&d.join("sys"), &d.join("proc"));
        s.cpu_percent(); // 1re lecture : point de départ
        ecrit(&d.join("proc/stat"), &h.abime(STAT));
        pourcentage_valide(s.cpu_percent(), "CPU", &stat);
        for c in s.cpu_cores_percent() {
            pourcentage_valide(c, "cœur", &stat);
        }
        pourcentage_valide(s.ram_percent(), "RAM", &meminfo);
        pourcentage_valide(s.swap_percent(), "Swap", &meminfo);
        if let Some(t) = s.temperature_c() {
            assert!(t.is_finite(), "température {t} pour {temp:?}");
        }
        if let Some(f) = s.cpu_freq_mhz() {
            assert!(f.is_finite() && f > 0.0, "fréquence {f} pour {freq:?}");
        }
    }
}

#[test]
fn sortie_df_abimee() {
    let mut h = Hasard(0x5eed_0002);
    for _ in 0..TOURS {
        let texte = h.abime(DF);
        for disque in parse_df(&texte) {
            assert!(disque.total_mb.is_finite() && disque.total_mb >= 0.0, "taille {} pour :\n{texte}", disque.total_mb);
            assert!(disque.used_mb.is_finite() && disque.used_mb >= 0.0, "occupation {} pour :\n{texte}", disque.used_mb);
            pourcentage_valide(Some(disque.percent()), "disque", &texte);
        }
    }
}

#[test]
fn sortie_pmic_abimee() {
    let mut h = Hasard(0x5eed_0003);
    for _ in 0..TOURS {
        // les valeurs sont collées à « = » : on les remplace directement
        let (a, v, w) = (h.nombre(), h.nombre(), h.nombre());
        let modele = PMIC.replace("2.50000000", &a).replace("0.85000000", &v).replace("5.10000000", &w);
        let texte = h.abime(&modele);
        if let Some(w) = parse_pmic_power(&texte) {
            assert!(w.is_finite() && w >= 0.0, "consommation {w} pour :\n{texte}");
        }
    }
}

#[test]
fn sauvegarde_abimee_au_demarrage() {
    let mut h = Hasard(0x5eed_0004);
    let d = dossier("sauvegarde");
    let mut valide = History::new();
    for t in 0..40 {
        valide.record_slow(1000.0 + t as f64 * 10.0, &rpimon::collector::Readings { cpu: Some(20.0 + t as f64), temp: Some(45.0), ..Default::default() });
    }
    rpimon::snapshot::save(&valide, &d).unwrap();
    let texte = fs::read_to_string(d.join("history.json")).unwrap();
    for _ in 0..300 {
        let abime = h.abime(&texte.replace(',', ", ").replace(':', ": "));
        fs::write(d.join("history.json"), &abime).unwrap();
        let mut hist = History::new();
        let _ = rpimon::snapshot::load(&mut hist, &d); // illisible : erreur signalée, jamais de plantage
        for (key, points) in hist.archive_export() {
            for p in points {
                assert!(p.ts.is_finite() && p.mean.is_finite() && p.min.is_finite() && p.max.is_finite(), "{} : point {p:?} relu de :\n{abime}", key.id());
            }
        }
    }
}

#[test]
fn adresses_d_api_aleatoires() {
    let mut h = Hasard(0x5eed_0005);
    let hist = Mutex::new(History::new());
    let info = Info { demo: true, started_at: 0.0 };
    let routes = ["/api/v1/health", "/api/v1/metrics", "/api/v1/metrics/current", "/api/v1/metrics/history", "/api/v1/metrics/stats", "/api/v1/metrics/events", "/api/v1/x", "/", ""];
    let params = ["period", "key", "max_points", "", "=", "&"];
    for _ in 0..TOURS {
        let mut url = h.choix(&routes).to_string();
        for i in 0..h.sous(4) {
            url.push(if i == 0 { '?' } else { '&' });
            url.push_str(h.choix(&params));
            url.push('=');
            url.push_str(&h.nombre());
        }
        let r = handle(h.choix(&["GET", "POST", "DELETE", ""]), &url, &hist, &info, 1000.0);
        assert!([200, 400, 404, 405].contains(&r.status), "{} pour {url}", r.status);
        assert!(serde_json::from_slice::<serde_json::Value>(&r.body).is_ok(), "réponse non JSON pour {url}");
    }
}
