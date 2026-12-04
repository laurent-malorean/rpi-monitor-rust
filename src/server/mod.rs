//! Service permanent : configuration, API HTTP, authentification.

pub mod api;
pub mod auth;
pub mod config;
pub mod diagnostic;
pub mod http;

pub use http::{HttpCounters, HttpStats, MAX_CONNECTIONS};

use crate::collector::History;
use api::{Info, Response};
use auth::{Auth, Login};
use serde_json::json;
use config::Config;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use http::{HttpServer, RawRequest, Reply};

const INDEX_HTML: &str = include_str!("../../web/index.html");
const STYLES_CSS: &str = include_str!("../../web/styles.css");
const APP_JS: &str = include_str!("../../web/app.js");
const MAX_BODY: usize = 1024;

/// Requête HTTP réduite à ce dont le routage a besoin.
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub cookie: Option<&'a str>,
    pub body: &'a [u8],
    pub https: bool, // requête relayée par un tunnel HTTPS (X-Forwarded-Proto)
}

pub struct Shared {
    pub history: Arc<Mutex<History>>,
    pub info: Info,
    pub auth: Auth,
    pub http: Arc<HttpStats>,
}

fn plain(status: u16, content_type: &'static str, body: &str) -> Response {
    Response { status, content_type, body: body.as_bytes().to_vec(), set_cookie: None, script_nonce: None }
}

fn json_msg(status: u16, v: serde_json::Value) -> Response {
    Response { status, content_type: "application/json", body: v.to_string().into_bytes(), set_cookie: None, script_nonce: None }
}

/// Page d'accueil : son petit script en ligne (qui fixe la base des chemins relatifs) reçoit un nonce
/// frais, repris dans la CSP : aucun script en ligne n'est autorisé en dehors de celui-là.
fn index_page() -> Response {
    let Ok(nonce) = auth::random_token() else {
        return json_msg(500, json!({ "error": "aléa système indisponible" }));
    };
    let mut r = plain(200, "text/html; charset=utf-8", &INDEX_HTML.replace("{{NONCE}}", &nonce));
    r.script_nonce = Some(nonce);
    r
}

fn login(shared: &Shared, req: &Request, now: f64) -> Response {
    if req.body.len() > MAX_BODY {
        return json_msg(413, json!({ "error": "requête trop grande" }));
    }
    let password = serde_json::from_slice::<serde_json::Value>(req.body)
        .ok()
        .and_then(|v| v["password"].as_str().map(String::from))
        .unwrap_or_default();
    match shared.auth.login(&password, now) {
        Login::Granted(token) => {
            let mut r = json_msg(200, json!({ "status": "ok" }));
            r.set_cookie = Some(auth::set_cookie(&token, req.https));
            r
        }
        Login::Denied => json_msg(401, json!({ "error": "mot de passe incorrect" })),
        Login::TooManyAttempts => json_msg(429, json!({ "error": "trop de tentatives, réessayer dans une minute" })),
    }
}

/// Route une requête : fichiers statiques et santé publics, tout le reste derrière la session.
pub fn route(shared: &Shared, req: &Request, now: f64) -> Response {
    let path = req.url.split('?').next().unwrap_or("");
    if req.method == "GET" {
        match path {
            "/" | "/index.html" => return index_page(),
            "/styles.css" => return plain(200, "text/css; charset=utf-8", STYLES_CSS),
            "/app.js" => return plain(200, "text/javascript; charset=utf-8", APP_JS),
            "/api/v1/health" => {
                // l'état global est public (supervision externe) ; le détail demande une session
                let detailed = shared.auth.is_valid(req.cookie.and_then(auth::token_from_cookie).unwrap_or(""), now);
                let h = shared.history.lock().unwrap_or_else(|e| e.into_inner());
                return json_msg(200, api::health(&h, &shared.info, now, detailed.then(|| shared.http.counters())));
            }
            _ => {}
        }
    }
    let token = req.cookie.and_then(auth::token_from_cookie).unwrap_or("");
    match (req.method, path) {
        ("POST", "/api/v1/login") => login(shared, req, now),
        ("POST", "/api/v1/logout") => {
            shared.auth.logout(token);
            let mut r = json_msg(200, json!({ "status": "ok" }));
            r.set_cookie = Some(format!("{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0", auth::COOKIE));
            r
        }
        _ if !path.starts_with("/api/") => json_msg(404, json!({ "error": "introuvable" })),
        _ if !shared.auth.is_valid(token, now) => json_msg(401, json!({ "error": "authentification requise" })),
        ("GET", "/api/v1/diagnostic") => {
            let text = {
                let h = shared.history.lock().unwrap_or_else(|e| e.into_inner());
                diagnostic::report(&h, &shared.info, now, shared.http.counters(), shared.auth.is_enabled(), &crate::journal::recent())
            };
            plain(200, "text/markdown; charset=utf-8", &text)
        }
        _ => api::handle(req.method, req.url, &shared.history, &shared.info, now),
    }
}

fn now_s() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn csp(nonce: Option<&str>) -> String {
    let script = nonce.map_or(String::new(), |n| format!(" script-src 'self' 'nonce-{n}';"));
    format!("default-src 'self';{script} style-src 'self' 'unsafe-inline'; frame-ancestors 'none'")
}

/// Traduit une requête reçue en réponse complète (routage, en-têtes de sécurité).
fn serve_one(shared: &Shared, request: &RawRequest) -> Reply {
    let https = request.header("X-Forwarded-Proto").is_some_and(|f| f.eq_ignore_ascii_case("https"));
    let req = Request { method: &request.method, url: &request.target, cookie: request.header("Cookie"), body: &request.body, https };
    let r = route(shared, &req, now_s());
    // données (JSON, rapport de diagnostic) jamais en cache ; fichiers de la page revalidés
    let page = ["text/html", "text/css", "text/javascript"].iter().any(|t| r.content_type.starts_with(t));
    let cache = if page { "no-cache" } else { "no-store" };
    let mut headers = vec![
        ("Content-Type", r.content_type.to_string()),
        ("Cache-Control", cache.to_string()),
        ("X-Content-Type-Options", "nosniff".to_string()),
        ("Referrer-Policy", "no-referrer".to_string()),
        ("Content-Security-Policy", csp(r.script_nonce.as_deref())),
    ];
    if let Some(c) = r.set_cookie {
        headers.push(("Set-Cookie", c));
    }
    Reply { status: r.status, headers, body: r.body }
}

/// Serveur HTTP en fonctionnement ; arrêté par `stop`.
pub struct Running {
    http: HttpServer,
}

impl Running {
    pub fn addr(&self) -> SocketAddr {
        self.http.addr()
    }

    /// Arrête l'acceptation et libère le port aussitôt : un redémarrage immédiat du service (systemd)
    /// ne trouve pas « port déjà utilisé ». Les connexions en cours se terminent seules (délai borné).
    pub fn stop(self) {
        self.http.stop();
    }
}

fn bind_error(addr: SocketAddr, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse => {
            format!("port {} déjà utilisé sur {} (un autre rpi-monitor ?) ; choisir un autre port avec --port", addr.port(), addr.ip())
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("port {} interdit sur {} : les ports < 1024 demandent des privilèges ; choisir un port plus élevé", addr.port(), addr.ip())
        }
        _ => format!("écoute impossible sur {addr} : {e}"),
    }
}

/// Démarre le serveur. `password` : `None` désactive l'authentification.
pub fn start(config: &Config, history: Arc<Mutex<History>>, password: Option<String>) -> Result<Running, String> {
    let listener = TcpListener::bind(config.addr).map_err(|e| bind_error(config.addr, &e))?;
    let shared = Arc::new(Shared {
        history,
        info: Info { demo: config.demo, started_at: now_s() },
        auth: Auth::new(password),
        http: Arc::new(HttpStats::default()),
    });
    let stats = shared.http.clone();
    let handler = Arc::new(move |r: &RawRequest| serve_one(&shared, r));
    let http = HttpServer::start(listener, handler, MAX_BODY, stats).map_err(|e| format!("serveur HTTP : {e}"))?;
    Ok(Running { http })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(password: Option<&str>) -> Shared {
        Shared {
            history: Arc::new(Mutex::new(History::new())),
            info: Info { demo: true, started_at: 0.0 },
            auth: Auth::new(password.map(String::from)),
            http: Arc::new(HttpStats::default()),
        }
    }

    fn req<'a>(method: &'a str, url: &'a str, cookie: Option<&'a str>, body: &'a [u8]) -> Request<'a> {
        Request { method, url, cookie, body, https: false }
    }

    fn cookie_of(r: &Response) -> String {
        let c = r.set_cookie.as_ref().expect("Set-Cookie");
        c.split(';').next().unwrap().to_string()
    }

    #[test]
    fn static_pages_and_health_are_public() {
        let s = shared(Some("pw"));
        for (url, ct) in [("/", "text/html"), ("/styles.css", "text/css"), ("/app.js", "text/javascript"), ("/api/v1/health", "application/json")] {
            let r = route(&s, &req("GET", url, None, b""), 1.0);
            assert_eq!(r.status, 200, "{url}");
            assert!(r.content_type.starts_with(ct), "{url}");
        }
    }

    #[test]
    fn health_details_require_a_session() {
        let s = shared(Some("pw"));
        let body = |r: Response| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap();
        let public = body(route(&s, &req("GET", "/api/v1/health", None, b""), 1.0));
        assert!(public["state"].is_string() && public.get("sensors").is_none());
        let c = cookie_of(&route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 1.0));
        let private = body(route(&s, &req("GET", "/api/v1/health", Some(&c), b""), 2.0));
        assert!(private["sensors"].is_object());
        let open = shared(None); // --no-auth : tout est déjà lisible sans session
        assert!(body(route(&open, &req("GET", "/api/v1/health", None, b""), 1.0))["sensors"].is_object());
    }

    #[test]
    fn data_requires_a_session() {
        let s = shared(Some("pw"));
        for url in ["/api/v1/metrics", "/api/v1/metrics/current", "/api/v1/metrics/history", "/api/v1/metrics/stats", "/api/v1/metrics/events"] {
            assert_eq!(route(&s, &req("GET", url, None, b""), 1.0).status, 401, "{url}");
        }
        assert_eq!(route(&s, &req("GET", "/api/v1/metrics/current", Some("rpi_session=forged"), b""), 1.0).status, 401);
    }

    #[test]
    fn the_diagnostic_report_requires_a_session_and_is_markdown() {
        let s = shared(Some("pw"));
        assert_eq!(route(&s, &req("GET", "/api/v1/diagnostic", None, b""), 1.0).status, 401);
        let c = cookie_of(&route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 1.0));
        let r = route(&s, &req("GET", "/api/v1/diagnostic", Some(&c), b""), 2.0);
        assert_eq!((r.status, r.content_type), (200, "text/markdown; charset=utf-8"));
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.starts_with("# RPi Monitor — Diagnostic") && text.contains("- Authentification : active"), "{text}");
        assert!(!text.contains("pw\n") && !text.contains(&c), "ni mot de passe ni cookie");
    }

    #[test]
    fn login_then_session_cookie_opens_the_api() {
        let s = shared(Some("pw"));
        let r = route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 1.0);
        assert_eq!(r.status, 200);
        let c = cookie_of(&r);
        assert!(r.set_cookie.unwrap().contains("HttpOnly"));
        assert_eq!(route(&s, &req("GET", "/api/v1/metrics/current", Some(&c), b""), 2.0).status, 200);
    }

    #[test]
    fn wrong_or_malformed_login_is_401_without_cookie() {
        let s = shared(Some("pw"));
        for body in [&br#"{"password":"nope"}"#[..], b"not json", b"{}", b""] {
            let r = route(&s, &req("POST", "/api/v1/login", None, body), 1.0);
            assert_eq!(r.status, 401);
            assert!(r.set_cookie.is_none());
        }
    }

    #[test]
    fn repeated_failures_give_429() {
        let s = shared(Some("pw"));
        for _ in 0..5 {
            route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"x"}"#), 1.0);
        }
        assert_eq!(route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 2.0).status, 429);
    }

    #[test]
    fn oversized_login_body_is_refused() {
        let s = shared(Some("pw"));
        let big = vec![b'a'; MAX_BODY + 1];
        assert_eq!(route(&s, &req("POST", "/api/v1/login", None, &big), 1.0).status, 413);
    }

    #[test]
    fn logout_invalidates_the_session() {
        let s = shared(Some("pw"));
        let c = cookie_of(&route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 1.0));
        let out = route(&s, &req("POST", "/api/v1/logout", Some(&c), b""), 2.0);
        assert!(out.set_cookie.unwrap().contains("Max-Age=0"));
        assert_eq!(route(&s, &req("GET", "/api/v1/metrics/current", Some(&c), b""), 3.0).status, 401);
    }

    #[test]
    fn secure_flag_only_behind_https() {
        let s = shared(Some("pw"));
        let r = Request { https: true, ..req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#) };
        assert!(route(&s, &r, 1.0).set_cookie.unwrap().contains("Secure"));
        let r = route(&s, &req("POST", "/api/v1/login", None, br#"{"password":"pw"}"#), 1.0);
        assert!(!r.set_cookie.unwrap().contains("Secure"));
    }

    #[test]
    fn without_auth_the_api_is_open() {
        let s = shared(None);
        assert_eq!(route(&s, &req("GET", "/api/v1/metrics/current", None, b""), 1.0).status, 200);
    }

    #[test]
    fn writes_are_refused_and_unknown_paths_are_404() {
        let s = shared(None);
        assert_eq!(route(&s, &req("POST", "/api/v1/metrics/current", None, b""), 1.0).status, 405);
        assert_eq!(route(&s, &req("GET", "/nope", None, b""), 1.0).status, 404);
        assert_eq!(route(&s, &req("POST", "/", None, b""), 1.0).status, 404);
    }

    #[test]
    fn index_page_gets_a_fresh_script_nonce_matching_its_inline_bootstrap() {
        let s = shared(None);
        let (a, b) = (route(&s, &req("GET", "/", None, b""), 1.0), route(&s, &req("GET", "/", None, b""), 1.0));
        let (na, nb) = (a.script_nonce.clone().unwrap(), b.script_nonce.clone().unwrap());
        assert_ne!(na, nb);
        let html = String::from_utf8(a.body).unwrap();
        assert!(html.contains(&format!("nonce=\"{na}\"")) && !html.contains("{{NONCE}}"));
    }

    #[test]
    fn only_the_index_page_carries_a_nonce() {
        let s = shared(None);
        for url in ["/styles.css", "/app.js", "/api/v1/health", "/api/v1/metrics/current"] {
            assert!(route(&s, &req("GET", url, None, b""), 1.0).script_nonce.is_none(), "{url}");
        }
    }
}
