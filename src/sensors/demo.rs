//! Capteurs synthétiques pour développer hors Raspberry Pi (`--demo`).

use super::{DiskUsage, FanReading, ProcessRam, Sensors};

const LOAD_PERIOD_S: f64 = 240.0; // cycle charge faible / forte : ventilateur et throttling se déclenchent
const FAN_ON_C: f64 = 52.0;
const THROTTLE_C: f64 = 58.0;

pub struct DemoSensors {
    rng: u64,
    tick: u64,
    cpu: f64,
    temp: f64,
    ram: f64,
    swap: f64,
    boot: f64, // démarrage fictif, quelques jours avant le lancement
}

impl DemoSensors {
    pub fn new(seed: u64) -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let boot = now - (3.0 * 86_400.0 + 4.0 * 3600.0 + 12.0 * 60.0);
        Self { rng: seed.max(1), tick: 0, cpu: 20.0, temp: 45.0, ram: 30.0, swap: 10.0, boot }
    }

    /// xorshift64 : reproductible, sans dépendance. Valeur dans [-1, 1].
    fn noise(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }

    fn fan_on(&self) -> bool {
        self.temp > FAN_ON_C
    }
}

impl Sensors for DemoSensors {
    fn cpu_percent(&mut self) -> Option<f64> {
        self.tick += 1;
        let phase = self.tick as f64 / LOAD_PERIOD_S * std::f64::consts::TAU;
        let n = self.noise();
        self.cpu = (55.0 + 40.0 * phase.sin() + 8.0 * n).clamp(0.0, 100.0);
        Some(self.cpu)
    }

    fn cpu_cores_percent(&mut self) -> Vec<Option<f64>> {
        // quatre cœurs autour de la charge globale, chacun avec sa propre variation
        (0..4).map(|i| {
            let n = self.noise();
            let share = [1.35, 1.0, 0.8, 0.55][i];
            Some((self.cpu * share + 12.0 * n).clamp(0.0, 100.0))
        }).collect()
    }

    fn cpu_freq_mhz(&mut self) -> Option<f64> {
        let n = self.noise();
        Some(1500.0 + 900.0 * self.cpu / 100.0 + 30.0 * n)
    }

    fn ram_percent(&mut self) -> Option<f64> {
        self.ram = (self.ram + self.noise()).clamp(5.0, 95.0);
        Some(self.ram)
    }

    fn swap_percent(&mut self) -> Option<f64> {
        self.swap = (self.swap + self.noise() * 0.3).clamp(0.0, 60.0);
        Some(self.swap)
    }

    fn disks(&mut self) -> Vec<DiskUsage> {
        // (point de montage, taille Mo, occupation %) : le dernier disque est presque plein
        [("/", 59_000.0, 21.0), ("/media/disk1", 953_000.0, 55.0), ("/media/disk2", 3_815_000.0, 91.0)]
            .into_iter()
            .map(|(mount, total_mb, pct)| DiskUsage { mount: mount.into(), total_mb, used_mb: total_mb * pct / 100.0 })
            .collect()
    }

    fn top_ram(&mut self, n: usize) -> Vec<ProcessRam> {
        const APPS: [(&str, f64); 6] =
            [("chromium", 14.0), ("python3", 6.0), ("rpi-monitor", 3.0), ("node", 2.5), ("sshd", 0.6), ("systemd", 0.4)];
        let total_mb = 8192.0;
        let mut out: Vec<ProcessRam> = APPS
            .iter()
            .map(|&(name, pct)| {
                let percent = (pct + self.noise() * 0.2).max(0.1);
                ProcessRam { name: name.into(), mb: percent / 100.0 * total_mb, percent }
            })
            .collect();
        out.sort_by(|a, b| b.mb.total_cmp(&a.mb));
        out.truncate(n);
        out
    }

    fn temperature_c(&mut self) -> Option<f64> {
        let target = 35.0 + 0.32 * self.cpu;
        let n = self.noise();
        self.temp += (target - self.temp) * 0.05 + 0.3 * n;
        Some(self.temp)
    }

    fn power_w(&mut self) -> Option<f64> {
        let n = self.noise();
        Some(2.5 + 4.0 * self.cpu / 100.0 + 0.1 * n)
    }

    fn throttled(&mut self) -> Option<u32> {
        Some(if self.temp > THROTTLE_C { 0x8 } else { 0 }) // limite de température en cours
    }

    fn fan(&mut self) -> Option<FanReading> {
        let on = self.fan_on();
        let (state, pwm, rpm) = if on { (1, 75, 1700) } else { (0, 0, 0) };
        Some(FanReading { state: Some(state), pwm: Some(pwm), rpm: Some(rpm) })
    }

    fn boot_time(&mut self) -> Option<f64> {
        Some(self.boot)
    }

    fn load_avg(&mut self) -> Option<[f64; 3]> {
        let one = 4.0 * self.cpu / 100.0; // quatre cœurs
        Some([one, 0.85 * one + 0.2, 0.7 * one + 0.3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::parse_throttled;

    /// Une seconde de démo : tous les capteurs lus dans l'ordre du collecteur.
    struct Tick {
        cpu: f64,
        freq: f64,
        ram: f64,
        temp: f64,
        power: f64,
        throttled: u32,
        fan: FanReading,
    }

    fn run(seed: u64, n: usize) -> Vec<Tick> {
        let mut s = DemoSensors::new(seed);
        (0..n)
            .map(|_| Tick {
                cpu: s.cpu_percent().unwrap(),
                freq: s.cpu_freq_mhz().unwrap(),
                ram: s.ram_percent().unwrap(),
                temp: s.temperature_c().unwrap(),
                power: s.power_w().unwrap(),
                throttled: s.throttled().unwrap(),
                fan: s.fan().unwrap(),
            })
            .collect()
    }

    #[test]
    fn demo_has_three_mount_points_with_used_below_total() {
        let disks = DemoSensors::new(1).disks();
        assert_eq!(disks.iter().map(|d| d.mount.as_str()).collect::<Vec<_>>(), ["/", "/media/disk1", "/media/disk2"]);
        assert!(disks.iter().all(|d| d.used_mb > 0.0 && d.used_mb < d.total_mb));
    }

    #[test]
    fn values_stay_in_plausible_ranges() {
        for t in run(1, 2000) {
            assert!((0.0..=100.0).contains(&t.cpu));
            assert!((5.0..=95.0).contains(&t.ram));
            assert!((1000.0..=2800.0).contains(&t.freq));
            assert!((20.0..=90.0).contains(&t.temp));
            assert!((1.0..=10.0).contains(&t.power));
        }
    }

    #[test]
    fn same_seed_gives_same_series() {
        let a: Vec<f64> = run(7, 50).iter().map(|t| t.cpu).collect();
        let b: Vec<f64> = run(7, 50).iter().map(|t| t.cpu).collect();
        assert_eq!(a, b);
    }

    #[test]
    fn cpu_activity_varies() {
        let ticks = run(1, 600);
        let (lo, hi) = ticks.iter().fold((100.0f64, 0.0f64), |(l, h), t| (l.min(t.cpu), h.max(t.cpu)));
        assert!(hi - lo > 40.0, "cpu trop plat : {lo}..{hi}");
    }

    #[test]
    fn fan_and_throttling_events_both_occur_and_both_stop() {
        let ticks = run(1, 3000);
        let fans: Vec<bool> = ticks.iter().map(|t| t.fan.active().unwrap()).collect();
        assert!(fans.contains(&true) && fans.contains(&false));
        let thr: Vec<bool> = ticks.iter().map(|t| parse_throttled(t.throttled).active()).collect();
        assert!(thr.contains(&true) && thr.contains(&false));
    }

    #[test]
    fn fan_reading_is_coherent_with_its_state() {
        for t in run(1, 1000) {
            let on = t.fan.active().unwrap();
            assert_eq!(on, t.fan.rpm.unwrap() > 0);
            assert_eq!(on, t.fan.pwm.unwrap() > 0);
        }
    }

    #[test]
    fn temperature_follows_load_progressively() {
        let ticks = run(1, 1000);
        let max_step = ticks.windows(2).map(|w| (w[1].temp - w[0].temp).abs()).fold(0.0, f64::max);
        assert!(max_step < 2.0, "température en dents de scie : {max_step}");
    }

    #[test]
    fn demo_has_four_cores_in_range() {
        let mut d = DemoSensors::new(3);
        for _ in 0..50 {
            let cores = d.cpu_cores_percent();
            assert_eq!(cores.len(), 4);
            assert!(cores.iter().all(|c| matches!(c, Some(v) if (0.0..=100.0).contains(v))));
        }
    }

    #[test]
    fn demo_cores_differ_from_each_other() {
        let mut d = DemoSensors::new(3);
        let distinct = (0..30).any(|_| {
            let c = d.cpu_cores_percent();
            c[0] != c[1]
        });
        assert!(distinct);
    }

    #[test]
    fn demo_machine_was_booted_days_ago_and_has_a_plausible_load() {
        let mut d = DemoSensors::new(1);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let boot = d.boot_time().unwrap();
        assert!(now - boot > 86_400.0 && now - boot < 7.0 * 86_400.0);
        assert_eq!(d.boot_time(), Some(boot), "l'heure de démarrage ne bouge pas");
        d.cpu_percent();
        let load = d.load_avg().unwrap();
        assert!(load.iter().all(|v| (0.0..=4.0).contains(v)), "{load:?}");
    }
}
