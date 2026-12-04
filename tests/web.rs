//! Interface Web : contrôles de structure et logique JS (Node ; sauté si absent, obligatoire si RPI_MONITOR_REQUIRE_NODE est défini).

use std::fs;
use std::path::Path;
use std::process::Command;

fn web(file: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("web").join(file)).unwrap()
}

#[test]
fn page_is_responsive_and_loads_only_local_files() {
    let html = web("index.html");
    assert!(html.contains("name=\"viewport\"") && html.contains("width=device-width"));
    assert!(html.contains("lang=\"fr\"") && html.contains("app.js") && html.contains("styles.css"));
}

#[test]
fn no_external_resource_is_needed() {
    // le Pi est souvent sur un réseau sans accès aux CDN ; la CSP du serveur l'interdit de toute façon
    for f in ["index.html", "styles.css", "app.js"] {
        let text = web(f);
        assert!(!text.contains("http://") && !text.contains("https://") && !text.contains("//cdn"), "{f}");
    }
}

#[test]
fn the_page_only_calls_routes_the_api_serves() {
    let known = ["api/v1/health", "api/v1/metrics", "api/v1/metrics/current", "api/v1/metrics/history", "api/v1/metrics/stats", "api/v1/metrics/events", "api/v1/login", "api/v1/logout"];
    let js = web("app.js");
    let mut found = 0;
    for (i, _) in js.match_indices("api/v1/") {
        let route: String = js[i..].chars().take_while(|c| !matches!(c, '\'' | '"' | '`' | '?' | '$' | ' ' | ')')).collect();
        assert!(known.contains(&route.as_str()), "route inconnue côté serveur : {route}");
        found += 1;
    }
    assert!(found >= 5, "la page doit appeler l'API");
}

#[test]
fn page_never_writes_html_from_data() {
    // les valeurs viennent du serveur : textContent seulement, jamais innerHTML
    assert!(!web("app.js").contains("innerHTML"));
}

/// Lance les tests JS avec `node`. Sans Node : échec si `required`, sinon tests sautés et signalés (`None`).
fn run_js_tests(node: &str, required: bool) -> Option<std::process::Output> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    match Command::new(node).arg(dir.join("app.test.js")).output() {
        Ok(out) => Some(out),
        Err(e) if required => panic!("node absent alors que RPI_MONITOR_REQUIRE_NODE est défini : {e}"),
        Err(_) => {
            eprintln!("node absent : tests JS SAUTÉS (non joués, pas réussis)");
            None
        }
    }
}

#[test]
fn js_logic_passes_its_node_tests() {
    let required = std::env::var_os("RPI_MONITOR_REQUIRE_NODE").is_some();
    let Some(out) = run_js_tests("node", required) else { return };
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn page_shows_which_build_is_running() {
    assert!(web("index.html").contains("id=\"version\""));
    let js = web("app.js");
    assert!(js.contains("api/v1/health") && js.contains("version"));
}

#[test]
fn page_works_behind_a_path_prefix_such_as_a_tunnel_mount() {
    // un tunnel peut publier le service sous un chemin (https://hote/rpi-monitor/) : aucune URL absolue
    let html = web("index.html");
    assert!(!html.contains("src=\"/") && !html.contains("href=\"/"), "ressources de la page : chemins relatifs");
    let js = web("app.js");
    for bad in ["'/api", "\"/api", "`/api", "fetch('/", "fetch(\"/"] {
        assert!(!js.contains(bad), "URL absolue dans app.js : {bad}");
    }
}

#[test]
fn page_finds_its_own_base_with_or_without_the_trailing_slash() {
    // /rpi-monitor (sans « / ») : les chemins relatifs sortiraient du chemin du tunnel ;
    // un petit script en ligne (nonce, CSP) pose donc <base> avant tout chargement
    let html = web("index.html");
    assert_eq!(html.matches("nonce=\"{{NONCE}}\"").count(), 1);
    let boot = html.find("nonce=\"{{NONCE}}\"").unwrap();
    assert!(boot < html.find("styles.css").unwrap() && boot < html.find("app.js").unwrap(), "le script de base passe avant toute ressource");
    let script = &html[boot..html.find("</script>").unwrap()];
    assert!(script.contains("createElement('base')") && script.contains("location.pathname"));
    assert!(!web("app.js").contains("document.write"));
}

#[test]
#[should_panic(expected = "node absent")]
fn missing_node_fails_when_node_is_required() {
    // en CI (RPI_MONITOR_REQUIRE_NODE défini), sauter les tests JS ferait passer pour réussi un test non joué
    run_js_tests("node-introuvable-pour-le-test", true);
}

#[test]
fn missing_node_is_reported_as_skipped_otherwise() {
    assert!(run_js_tests("node-introuvable-pour-le-test", false).is_none());
}

/// Feuille de style sans les blocs `:root { … }`, seuls endroits où une couleur littérale est permise (la palette).
fn strip_palette(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(i) = rest.find(":root") {
        out.push_str(&rest[..i]);
        let close = rest[i..].find('}').map_or(rest.len(), |j| i + j + 1);
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

#[test]
fn colors_come_only_from_the_palette_variables() {
    let css = strip_palette(&web("styles.css"));
    for (n, line) in css.lines().enumerate() {
        let hex = line.match_indices('#').any(|(i, _)| line[i + 1..].chars().take_while(char::is_ascii_hexdigit).count() >= 3);
        let func = ["rgb(", "rgba(", "hsl(", "hsla("].iter().any(|f| line.contains(f));
        assert!(!hex && !func, "couleur écrite en dur hors de la palette (ligne {}) : {line}", n + 1);
    }
}

#[test]
fn the_palette_check_sees_literal_colors() {
    // le contrôle lui-même : une couleur hors palette doit être repérée, une dans :root ignorée
    let sample = ":root { --x: #123456; }\n@media (prefers-color-scheme: dark) {\n  :root { --x: #654321; }\n}\n.a { color: #fff; }";
    let stripped = strip_palette(sample);
    assert!(stripped.contains("#fff") && !stripped.contains("#123456") && !stripped.contains("#654321"), "{stripped}");
}

#[test]
fn every_indicator_has_its_color_in_both_themes() {
    let css = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/styles.css")).unwrap();
    for key in rpimon::collector::Key::ALL {
        let var = format!("--c-{}:", key.id());
        assert_eq!(css.matches(&var).count(), 2, "couleur {var} (thème clair + sombre)");
    }
}
