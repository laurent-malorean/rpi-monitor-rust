//! Le service HTTP de bout en bout, avec de vraies sockets (port éphémère, capteurs de démo).

use rpimon::collector::{Key, Monitor};
use rpimon::sensors::demo::DemoSensors;
use rpimon::server::config::Config;
use rpimon::server::{self, Running};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

fn config(port: u16, no_auth: bool) -> Config {
    Config { addr: SocketAddr::from(([127, 0, 0, 1], port)), demo: true, no_auth, password_file: None, data_dir: None }
}

fn start(monitor: &Monitor, password: Option<&str>) -> Running {
    server::start(&config(0, password.is_none()), monitor.history(), password.map(String::from)).expect("démarrage")
}

/// Envoie une requête HTTP/1.1 et renvoie (statut, en-têtes, corps).
fn http(addr: SocketAddr, method: &str, path: &str, headers: &[&str], body: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let extra: String = headers.iter().map(|h| format!("{h}\r\n")).collect();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len()).unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head.to_string(), body.to_string())
}

#[test]
fn serves_health_with_security_headers() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let (status, head, body) = http(srv.addr(), "GET", "/api/v1/health", &[], "");
    assert_eq!(status, 200);
    assert!(body.contains("\"status\":\"ok\""));
    let lower = head.to_lowercase();
    assert!(lower.contains("x-content-type-options: nosniff") && lower.contains("cache-control: no-store"), "{head}");
    srv.stop();
}

#[test]
fn busy_port_gives_an_explicit_error() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let err = server::start(&config(port, true), m.history(), None).err().expect("doit échouer");
    assert!(err.contains(&port.to_string()) && err.contains("déjà utilisé"), "{err}");
}

#[test]
fn login_over_the_wire_sets_a_hardened_cookie_that_unlocks_the_api() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, Some("pw-de-test"));
    let a = srv.addr();
    assert_eq!(http(a, "GET", "/api/v1/metrics/current", &[], "").0, 401);
    assert_eq!(http(a, "POST", "/api/v1/login", &[], r#"{"password":"faux"}"#).0, 401);
    let (status, head, _) = http(a, "POST", "/api/v1/login", &["X-Forwarded-Proto: https"], r#"{"password":"pw-de-test"}"#);
    assert_eq!(status, 200);
    let set = head.lines().find(|l| l.to_lowercase().starts_with("set-cookie:")).expect("Set-Cookie");
    assert!(set.contains("HttpOnly") && set.contains("Secure") && set.contains("SameSite=Strict"), "{set}");
    let cookie = set.split_once(':').unwrap().1.trim().split(';').next().unwrap().to_string();
    let (status, _, body) = http(a, "GET", "/api/v1/metrics/current", &[&format!("Cookie: {cookie}")], "");
    assert_eq!(status, 200);
    assert!(body.contains("\"cpu\""));
    srv.stop();
}

#[test]
fn many_clients_at_once_all_get_answers() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let a = srv.addr();
    let threads: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(move || (0..15).all(|_| http(a, "GET", "/api/v1/metrics/current", &[], "").0 == 200)))
        .collect();
    assert!(threads.into_iter().all(|t| t.join().unwrap()));
    srv.stop();
}

#[test]
fn a_stalled_client_does_not_block_others() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let _stalled: Vec<TcpStream> = (0..10).map(|_| TcpStream::connect(srv.addr()).unwrap()).collect();
    let t = Instant::now();
    assert_eq!(http(srv.addr(), "GET", "/api/v1/health", &[], "").0, 200);
    assert!(t.elapsed() < Duration::from_secs(2));
    srv.stop();
}

#[test]
fn collection_runs_without_any_client_and_survives_server_stop() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    std::thread::sleep(Duration::from_millis(2300)); // aucun client connecté
    let n = m.history().lock().unwrap().archive_points(Key::Cpu, None).len();
    assert!(n >= 1, "la collecte doit alimenter l'historique sans client");
    srv.stop();
    let before = m.history().lock().unwrap().snapshot(Key::Temp).values.len();
    std::thread::sleep(Duration::from_millis(1200));
    assert!(m.history().lock().unwrap().snapshot(Key::Temp).values.len() > before, "arrêter le serveur ne doit pas arrêter la collecte");
}

#[test]
fn stop_is_prompt_and_frees_the_port() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let addr = srv.addr();
    let t = Instant::now();
    srv.stop();
    assert!(t.elapsed() < Duration::from_secs(2), "arrêt trop lent : {:?}", t.elapsed());
    TcpListener::bind(addr).expect("le port doit être libéré");
}

#[test]
fn clients_that_never_send_their_announced_body_cannot_freeze_the_server() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let stalled: Vec<TcpStream> = (0..12)
        .map(|_| {
            let mut s = TcpStream::connect(srv.addr()).unwrap();
            write!(s, "POST /api/v1/login HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\n").unwrap(); // corps jamais envoyé
            s
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    assert_eq!(http(srv.addr(), "GET", "/api/v1/health", &[], "").0, 200);
    assert!(t.elapsed() < Duration::from_secs(3), "serveur bloqué : {:?}", t.elapsed());
    drop(stalled);
    srv.stop();
}

#[test]
fn csp_allows_only_the_nonce_inline_script_on_the_index_page() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let (_, head, body) = http(srv.addr(), "GET", "/", &[], "");
    let csp = head.lines().find(|l| l.to_lowercase().starts_with("content-security-policy:")).unwrap().to_string();
    let nonce = csp.split("'nonce-").nth(1).and_then(|r| r.split('\'').next()).expect("nonce dans la CSP");
    let script_src = csp.split(';').find(|d| d.trim().starts_with("script-src")).expect("directive script-src");
    assert!(script_src.contains("'self'") && !script_src.contains("unsafe-inline"), "{csp}");
    assert!(body.contains(&format!("nonce=\"{nonce}\"")), "le script en ligne porte le nonce de la CSP");
    let (_, other, _) = http(srv.addr(), "GET", "/app.js", &[], "");
    assert!(!other.to_lowercase().contains("nonce-"), "pas de nonce sur les autres fichiers");
    srv.stop();
}

/// Connexion brute : envoie `raw` tel quel et lit la réponse jusqu'à la fermeture (5 s au plus).
fn raw(addr: SocketAddr, raw: &[u8]) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn a_silent_client_is_disconnected_after_the_timeout() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let mut s = TcpStream::connect(srv.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let t = Instant::now();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf); // le serveur doit fermer : un client muet ne garde pas sa place
    let waited = t.elapsed();
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(8), "fermeture après {waited:?}");
    srv.stop();
}

#[test]
fn a_client_dribbling_bytes_is_cut_at_the_overall_deadline() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let mut s = TcpStream::connect(srv.addr()).unwrap();
    let t = Instant::now();
    // un octet par seconde : jamais assez lent pour un délai par lecture, mais la requête entière a un délai
    let mut closed = false;
    for b in b"GET /api/v1/health HTTP/1.1\r\nX-Lent: aaaaaaaaaaaa" {
        if s.write_all(&[*b]).is_err() {
            closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
        if t.elapsed() > Duration::from_secs(9) {
            break;
        }
    }
    let mut buf = [0u8; 64];
    let _ = s.set_read_timeout(Some(Duration::from_secs(1))); // échoue sur une socket déjà fermée par le serveur (macOS)
    closed = closed || matches!(s.read(&mut buf), Ok(0) | Err(_));
    assert!(closed && t.elapsed() < Duration::from_secs(9), "client lent toujours servi après {:?}", t.elapsed());
    srv.stop();
}

#[test]
fn too_many_connections_get_503_instead_of_exhausting_the_service() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    let held: Vec<TcpStream> = (0..server::MAX_CONNECTIONS).map(|_| TcpStream::connect(srv.addr()).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    let resp = raw(srv.addr(), b"GET /api/v1/health HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(resp.starts_with("HTTP/1.1 503"), "{resp}");
    assert!(t.elapsed() < Duration::from_secs(2));
    // retour à la normale : les connexions libérées, le service répond et le journal le dit
    drop(held);
    std::thread::sleep(Duration::from_millis(300));
    let resp = raw(srv.addr(), b"GET /api/v1/health HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    srv.stop();
    let lines: Vec<String> = rpimon::journal::recent().iter().map(|(_, e)| e.line()).collect();
    assert!(lines.iter().any(|l| l.starts_with("WARN serveur serveur_sature echecs=1")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("INFO serveur serveur_disponible echecs=1")), "{lines:?}");
}

#[test]
fn malformed_requests_get_400_and_oversized_heads_431() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    assert!(raw(srv.addr(), b"n'importe quoi\r\n\r\n").starts_with("HTTP/1.1 400"));
    let mut big = b"GET / HTTP/1.1\r\nX-Gros: ".to_vec();
    big.extend(std::iter::repeat_n(b'a', 20_000));
    big.extend(b"\r\n\r\n");
    assert!(raw(srv.addr(), &big).starts_with("HTTP/1.1 431"));
    srv.stop();
}

#[test]
fn detailed_health_counts_what_the_server_went_through() {
    let m = Monitor::start(Box::new(DemoSensors::new(1)));
    let srv = start(&m, None);
    assert_eq!(http(srv.addr(), "GET", "/nope", &[], "").0, 404);
    assert!(raw(srv.addr(), b"n'importe quoi\r\n\r\n").starts_with("HTTP/1.1 400"));
    drop(TcpStream::connect(srv.addr()).unwrap()); // connexion fermée sans rien envoyer
    let held: Vec<TcpStream> = (0..server::MAX_CONNECTIONS).map(|_| TcpStream::connect(srv.addr()).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(200));
    assert!(raw(srv.addr(), b"GET / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 503"));
    drop(held);
    std::thread::sleep(Duration::from_millis(300));
    let (status, _, body) = http(srv.addr(), "GET", "/api/v1/health", &[], "");
    srv.stop();
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let h = &v["http"];
    let n = |k: &str| h[k].as_u64().unwrap_or_else(|| panic!("{k} : {h}"));
    assert_eq!(n("max_connections"), server::MAX_CONNECTIONS as u64);
    assert_eq!(n("max_active"), server::MAX_CONNECTIONS as u64, "le pic de connexions simultanées est gardé");
    assert_eq!(n("active"), 1, "la requête de santé elle-même");
    assert_eq!(n("refused"), 1);
    assert_eq!(n("invalid"), 1);
    assert_eq!(n("client_errors"), 2, "404 et 400");
    assert_eq!(n("server_errors"), 1, "le 503 de saturation");
    assert!(n("incomplete") > server::MAX_CONNECTIONS as u64, "fermées sans requête : {h}");
    assert!(n("accepted") >= 3 + server::MAX_CONNECTIONS as u64);
    assert_eq!(n("write_errors"), 0);
    assert!(v["process"].is_object(), "consommation du moniteur : {v}");
}
