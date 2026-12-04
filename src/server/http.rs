//! Serveur HTTP/1.1 minimal, bibliothèque standard seule : une requête par connexion, délai global
//! d'abandon des clients lents, nombre de connexions simultanées plafonné. Remplace tiny_http, dont la
//! répartition des connexions entre threads pouvait laisser une requête en attente derrière des clients muets.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use crate::journal::{self, Incident, Level};
use std::time::{Duration, Instant};

/// Taille maximale de la ligne de requête et des en-têtes réunis.
pub const MAX_HEAD: usize = 8 * 1024;
/// Connexions servies en même temps ; au-delà, réponse 503 immédiate.
pub const MAX_CONNECTIONS: usize = 32;
/// Délai global pour recevoir une requête entière et envoyer la réponse.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// Requête reçue, avant routage.
#[derive(Debug, PartialEq)]
pub struct RawRequest {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawRequest {
    /// Valeur d'un en-tête, nom sans distinction de casse.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Réponse à écrire ; `Content-Length` et `Connection: close` sont ajoutés à l'écriture.
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum ParseError {
    Malformed,
    HeadTooLarge,
    LengthRequired,
    /// connexion fermée, délai dépassé ou erreur réseau : rien à répondre
    Io,
}

impl ParseError {
    /// Statut à renvoyer au client, `None` si la connexion est simplement fermée.
    pub fn status(&self) -> Option<u16> {
        match self {
            ParseError::Malformed => Some(400),
            ParseError::HeadTooLarge => Some(431),
            ParseError::LengthRequired => Some(411),
            ParseError::Io => None,
        }
    }
}

fn read_line(r: &mut impl BufRead, head_len: &mut usize) -> Result<String, ParseError> {
    let mut buf = Vec::new();
    let room = (MAX_HEAD - *head_len) as u64 + 1;
    r.by_ref().take(room).read_until(b'\n', &mut buf).map_err(|_| ParseError::Io)?;
    *head_len += buf.len();
    if *head_len > MAX_HEAD {
        return Err(ParseError::HeadTooLarge);
    }
    if !buf.ends_with(b"\n") {
        return Err(ParseError::Io); // fin de flux au milieu d'une ligne
    }
    buf.pop();
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    String::from_utf8(buf).map_err(|_| ParseError::Malformed)
}

/// Lit une requête. Le corps est tronqué à `max_body + 1` octets : l'appelant détecte ainsi un corps trop grand.
pub fn read_request(r: &mut impl BufRead, max_body: usize) -> Result<RawRequest, ParseError> {
    let mut head_len = 0;
    let line = read_line(r, &mut head_len)?;
    let parts: Vec<&str> = line.split(' ').collect();
    let [method, target, version] = parts[..] else { return Err(ParseError::Malformed) };
    let method_ok = !method.is_empty() && method.bytes().all(|b| b.is_ascii_uppercase());
    if !method_ok || !target.starts_with('/') || !version.starts_with("HTTP/1.") {
        return Err(ParseError::Malformed);
    }
    let mut headers = vec![];
    loop {
        let line = read_line(r, &mut head_len)?;
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':').ok_or(ParseError::Malformed)?;
        if k.is_empty() || k.contains(char::is_whitespace) {
            return Err(ParseError::Malformed);
        }
        headers.push((k.to_string(), v.trim().to_string()));
    }
    let mut req = RawRequest { method: method.into(), target: target.into(), headers, body: vec![] };
    if req.header("Transfer-Encoding").is_some() {
        return Err(ParseError::LengthRequired);
    }
    let len = match req.header("Content-Length") {
        None => 0,
        Some(v) => v.parse::<usize>().map_err(|_| ParseError::Malformed)?,
    };
    let want = len.min(max_body + 1);
    r.by_ref().take(want as u64).read_to_end(&mut req.body).map_err(|_| ParseError::Io)?;
    if req.body.len() < want {
        return Err(ParseError::Io); // corps annoncé mais pas reçu
    }
    Ok(req)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Écrit la réponse ; retours à la ligne retirés des valeurs d'en-tête (aucune injection d'en-tête possible).
pub fn write_reply(w: &mut impl Write, reply: &Reply) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", reply.status, reason(reply.status));
    for (k, v) in &reply.headers {
        let v: String = v.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", reply.body.len()));
    w.write_all(head.as_bytes())?;
    w.write_all(&reply.body)?;
    w.flush()
}

/// Réponse d'erreur sans routage (requête illisible, service saturé).
pub fn error_reply(status: u16) -> Reply {
    let body = serde_json::json!({ "error": reason(status) }).to_string().into_bytes();
    Reply { status, headers: vec![("Content-Type", "application/json".into()), ("Cache-Control", "no-store".into())], body }
}

/// Compteurs du serveur depuis son lancement, partagés sans verrou entre les threads de connexion.
#[derive(Debug, Default)]
pub struct HttpStats {
    active: AtomicUsize,
    max_active: AtomicU64,
    accepted: AtomicU64,
    refused: AtomicU64,
    incomplete: AtomicU64,
    invalid: AtomicU64,
    write_errors: AtomicU64,
    client_errors: AtomicU64,
    server_errors: AtomicU64,
}

/// Relevé des compteurs du serveur (voir `docs/observabilite.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HttpCounters {
    pub active: u64,
    pub max_active: u64,
    pub accepted: u64,
    pub refused: u64,
    pub incomplete: u64,
    pub invalid: u64,
    pub write_errors: u64,
    pub client_errors: u64,
    pub server_errors: u64,
}

fn bump(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

impl HttpStats {
    pub fn counters(&self) -> HttpCounters {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        HttpCounters {
            active: self.active.load(Ordering::SeqCst) as u64,
            max_active: g(&self.max_active),
            accepted: g(&self.accepted),
            refused: g(&self.refused),
            incomplete: g(&self.incomplete),
            invalid: g(&self.invalid),
            write_errors: g(&self.write_errors),
            client_errors: g(&self.client_errors),
            server_errors: g(&self.server_errors),
        }
    }

    /// Compte une réponse écrite (ou dont l'écriture a échoué) selon son statut.
    fn replied(&self, status: u16, written: bool) {
        match status {
            400..=499 => bump(&self.client_errors),
            500..=599 => bump(&self.server_errors),
            _ => {}
        }
        if !written {
            bump(&self.write_errors);
        }
    }
}

/// Lecture bornée par une échéance globale : un client qui envoie un octet de temps en temps est coupé quand même.
struct Deadline<'a> {
    stream: &'a TcpStream,
    end: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        (&*self.stream).read(buf)
    }
}

pub type Handler = dyn Fn(&RawRequest) -> Reply + Send + Sync;

/// Ferme proprement : fin d'écriture, puis lecture brève de ce que le client a encore envoyé,
/// pour que la fermeture n'envoie pas un RST qui ferait perdre la réponse au client.
fn close(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = io::copy(&mut stream.take(64 * 1024), &mut io::sink());
}

fn serve_connection(stream: TcpStream, handler: &Handler, max_body: usize, stats: &HttpStats) {
    let _ = stream.set_write_timeout(Some(CLIENT_TIMEOUT));
    let end = Instant::now() + CLIENT_TIMEOUT;
    let mut reader = BufReader::new(Deadline { stream: &stream, end });
    let reply = match read_request(&mut reader, max_body) {
        Ok(req) => Some(handler(&req)),
        Err(e) => {
            bump(if e == ParseError::Io { &stats.incomplete } else { &stats.invalid });
            e.status().map(error_reply)
        }
    };
    if let Some(reply) = reply {
        let written = write_reply(&mut &stream, &reply).is_ok();
        stats.replied(reply.status, written);
        close(&stream);
    }
}

/// Décompte des connexions en cours, rendu même si le traitement panique.
struct Slot(Arc<HttpStats>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Serveur en fonctionnement ; arrêté par `stop`.
pub struct HttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: JoinHandle<()>,
}

/// Adresse à laquelle se connecter pour réveiller l'acceptation (une adresse « toutes interfaces » n'est pas joignable telle quelle).
fn wake_addr(addr: SocketAddr) -> SocketAddr {
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => SocketAddr::new(Ipv4Addr::LOCALHOST.into(), addr.port()),
        IpAddr::V6(ip) if ip.is_unspecified() => SocketAddr::new(Ipv6Addr::LOCALHOST.into(), addr.port()),
        _ => addr,
    }
}

impl HttpServer {
    pub fn start(listener: TcpListener, handler: Arc<Handler>, max_body: usize, stats: Arc<HttpStats>) -> io::Result<HttpServer> {
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let accept = std::thread::Builder::new().name("http-accept".into()).spawn(move || {
            // saturation : un événement au premier refus, un au retour à la normale (pas un par refus)
            let mut saturated = Incident::new(1);
            let mut spawn_failed = Incident::new(1);
            let log = |step: Option<journal::Step>, started, recovered, level| {
                if let Some(s) = step {
                    journal::emit(s.event(level, "serveur", started, recovered));
                }
            };
            for conn in listener.incoming() {
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = conn else {
                    std::thread::sleep(Duration::from_millis(10)); // trop de fichiers ouverts : ne pas tourner à vide
                    continue;
                };
                let before = stats.active.fetch_add(1, Ordering::SeqCst);
                if before >= MAX_CONNECTIONS {
                    stats.active.fetch_sub(1, Ordering::SeqCst);
                    bump(&stats.refused);
                    log(saturated.failure(Instant::now()), "serveur_sature", "serveur_disponible", Level::Warn);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let written = write_reply(&mut &stream, &error_reply(503)).is_ok();
                    stats.replied(503, written);
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                log(saturated.success(Instant::now()), "serveur_sature", "serveur_disponible", Level::Warn);
                bump(&stats.accepted);
                stats.max_active.fetch_max(before as u64 + 1, Ordering::Relaxed);
                let slot = Slot(stats.clone());
                let handler = handler.clone();
                let spawned = std::thread::Builder::new().name("http-conn".into()).spawn(move || {
                    let slot = slot; // rendu à la fin du traitement, même en cas de panique
                    serve_connection(stream, &*handler, max_body, &slot.0);
                });
                if spawned.is_err() {
                    log(spawn_failed.failure(Instant::now()), "thread_non_demarre", "thread_redemarre", Level::Error);
                    std::thread::sleep(Duration::from_millis(10)); // la connexion est fermée, son emplacement rendu
                } else {
                    log(spawn_failed.success(Instant::now()), "thread_non_demarre", "thread_redemarre", Level::Error);
                }
            }
        })?;
        Ok(HttpServer { addr, stop, accept })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Arrête l'acceptation et libère le port. Les connexions en cours finissent seules (délai borné).
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&wake_addr(self.addr), Duration::from_millis(500));
        let _ = self.accept.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &[u8]) -> Result<RawRequest, ParseError> {
        read_request(&mut &raw[..], 16)
    }

    #[test]
    fn reads_a_get_with_case_insensitive_headers() {
        let r = parse(b"GET /api/v1/health?x=1 HTTP/1.1\r\nHost: pi\r\ncookie: s=abc\r\n\r\n").unwrap();
        assert_eq!((r.method.as_str(), r.target.as_str()), ("GET", "/api/v1/health?x=1"));
        assert_eq!(r.header("Cookie"), Some("s=abc"));
        assert_eq!(r.header("HOST"), Some("pi"));
        assert!(r.body.is_empty());
    }

    #[test]
    fn accepts_bare_line_feeds() {
        assert_eq!(parse(b"GET / HTTP/1.0\nHost: pi\n\n").unwrap().header("host"), Some("pi"));
    }

    #[test]
    fn reads_the_announced_body() {
        let r = parse(b"POST /api/v1/login HTTP/1.1\r\nContent-Length: 5\r\n\r\nabcdeEXTRA").unwrap();
        assert_eq!(r.body, b"abcde");
    }

    #[test]
    fn an_oversized_body_is_cut_one_byte_past_the_limit() {
        let mut raw = b"POST / HTTP/1.1\r\nContent-Length: 100\r\n\r\n".to_vec();
        raw.extend([b'x'; 100]);
        assert_eq!(parse(&raw).unwrap().body.len(), 17, "limite 16 + 1 : l'appelant sait que c'est trop grand");
    }

    #[test]
    fn a_body_shorter_than_announced_is_a_connection_error() {
        assert_eq!(parse(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc"), Err(ParseError::Io));
    }

    #[test]
    fn malformed_requests_are_400() {
        for raw in [
            &b"n'importe quoi\r\n\r\n"[..],
            b"get / HTTP/1.1\r\n\r\n",
            b"GET pas-un-chemin HTTP/1.1\r\n\r\n",
            b"GET / FTP/1.0\r\n\r\n",
            b"GET / HTTP/1.1 en trop\r\n\r\n",
            b"GET / HTTP/1.1\r\nsans deux-points\r\n\r\n",
            b"GET / HTTP/1.1\r\nNom Espace: x\r\n\r\n",
            b"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            b"GET / HTTP/1.1\r\nX: \xff\r\n\r\n",
        ] {
            let e = parse(raw).unwrap_err();
            assert_eq!((e.status(), &e), (Some(400), &ParseError::Malformed), "{}", String::from_utf8_lossy(raw));
        }
    }

    #[test]
    fn chunked_bodies_are_refused_with_411() {
        let e = parse(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap_err();
        assert_eq!(e.status(), Some(411));
    }

    #[test]
    fn heads_past_the_limit_are_431_even_without_a_line_end() {
        let mut big = b"GET / HTTP/1.1\r\nX: ".to_vec();
        big.extend(vec![b'a'; MAX_HEAD]);
        assert_eq!(parse(&big).unwrap_err().status(), Some(431));
        let mut exact = b"GET / HTTP/1.1\r\n".to_vec();
        let filler = MAX_HEAD - exact.len() - 2 - 5;
        exact.extend(b"X: ");
        exact.extend(vec![b'a'; filler]);
        exact.extend(b"\r\n\r\n");
        assert_eq!(exact.len(), MAX_HEAD, "en-têtes de exactement la taille maximale");
        assert!(parse(&exact).is_ok());
    }

    #[test]
    fn an_empty_or_cut_connection_is_closed_without_reply() {
        assert_eq!(parse(b"").unwrap_err().status(), None);
        assert_eq!(parse(b"GET / HTTP/1.1\r\nHost: p").unwrap_err().status(), None);
    }

    #[test]
    fn reply_has_length_close_and_no_header_injection() {
        let mut out = Vec::new();
        let reply = Reply { status: 200, headers: vec![("X-Test", "a\r\nSet-Cookie: pirate".into())], body: b"{}".to_vec() };
        write_reply(&mut out, &reply).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
        assert!(text.contains("X-Test: aSet-Cookie: pirate\r\n") && !text.contains("\r\nSet-Cookie"), "{text}");
        assert!(text.contains("Content-Length: 2\r\nConnection: close\r\n\r\n{}"), "{text}");
    }

    #[test]
    fn every_status_used_has_its_reason_phrase() {
        for s in [200, 400, 401, 404, 405, 411, 413, 429, 431, 500, 503] {
            assert!(!reason(s).is_empty(), "{s}");
        }
    }

    #[test]
    fn error_replies_are_json_and_not_cached() {
        let r = error_reply(503);
        assert_eq!(r.status, 503);
        assert!(r.headers.contains(&("Cache-Control", "no-store".into())));
        assert_eq!(String::from_utf8(r.body).unwrap(), r#"{"error":"Service Unavailable"}"#);
    }

    #[test]
    fn wake_address_is_reachable_for_all_interfaces() {
        assert_eq!(wake_addr("0.0.0.0:80".parse().unwrap()), "127.0.0.1:80".parse().unwrap());
        assert_eq!(wake_addr("[::]:80".parse().unwrap()), "[::1]:80".parse().unwrap());
        assert_eq!(wake_addr("192.168.1.5:80".parse().unwrap()), "192.168.1.5:80".parse().unwrap());
    }
}
