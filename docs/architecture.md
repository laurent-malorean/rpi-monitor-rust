# Architecture

Un seul moteur de monitoring, deux interfaces : le terminal (TUI) et le Web. Schéma complet : [architecture.svg](architecture.svg).

```
 Capteurs (sensors/)  ->  Collecteur (collector.rs, thread "collector")
                                   |
                         History partagée (Arc<Mutex<History>>)
                          |                          |
        buffers 30 min (TUI)              archive 48 h horodatée (archive.rs)
                          |                          |
                    TUI autonome            API JSON (server/api.rs)  <->  snapshot.rs (history.json)
                    (app.rs, ui.rs)                  |
                                          serveur HTTP (server/mod.rs) -> interface Web (web/)
```

## Deux modes, un seul collecteur

- `rpi-monitor [tui] [--demo]` : TUI autonome (inchangée). Elle démarre son propre collecteur ; c'est le mode SSH ponctuel.
- `rpi-monitor serve [--demo]` : service permanent. Collecteur + serveur HTTP + sauvegarde, sans terminal, arrêt propre sur SIGINT/SIGTERM.

Le collecteur ignore ses clients : fermer un navigateur, arrêter le serveur ou n'avoir aucun client n'a aucun effet sur la collecte. En service, il n'existe qu'un seul collecteur ; la TUI autonome ne se connecte pas au service (lancer les deux en parallèle lit simplement deux fois les capteurs, en lecture seule).

## Données

- **Buffers TUI** (`history.rs`) : 30 min à 1 s, sans horodatage, vidables par `r`. Non modifiés.
- **Archive** (`archive.rs`) : 48 h glissantes, périodes de 10 s (moyenne, min, max), horodatées. Une période sans mesure est absente (donnée indisponible), jamais 0. Le ventilateur et le throttling y valent 1 (actif) ou 0 par mesure, donc la moyenne d'une période est la fraction d'activité. Le `reset` de la TUI ne la touche pas.
- **Sauvegarde** (`snapshot.rs`) : `history.json` (dans le dossier de l'exécutable par défaut), écrit de façon atomique (fichier temporaire forcé sur le disque, puis `rename` ; un temporaire raté est retiré, la sauvegarde précédente reste intacte) toutes les 10 min et à l'arrêt, relu au démarrage. Une écriture qui échoue ou un fichier illisible n'arrête jamais la collecte ni le démarrage.

## Interface

Palette, niveaux d'alerte, composants et règles d'affichage des indicateurs : `docs/design-system.md`.

## API (lecture seule, JSON, `/api/v1`)

| Route | Contenu |
|---|---|
| `GET /health` | `status` « ok » dès que le service répond ; `state` : santé réelle, « operationnel », « degrade » (un capteur sans nouvelle mesure depuis plus de 60 s, ou dernière sauvegarde en échec) ou « inconnu » (aucune mesure encore) ; version, uptime, mode démo. Public sans session (supervision externe) ; avec session, en plus : `sensors` (heure de la dernière mesure et `frozen` par indicateur ; jamais mesuré = absent de la machine, pas figé) et `save` (`last_ok_ts`, `last_error_ts`, `last_error`, ou `null` sans sauvegarde configurée), `http` (compteurs du serveur) et `process` (consommation du moniteur lui-même), définis dans [observabilite.md](observabilite.md) |
| `GET /metrics` | description des 8 indicateurs dans l'ordre d'affichage (`id`, `label`, `unit`, `decimals`, `kind` « line » ou « bar », `range` fixe ou `null`) et seuils d'alerte des disques (`disk_levels` : `warn`, `bad`, en %) ; la page Web s'en sert au lieu d'une liste à elle |
| `GET /metrics/current` | dernière valeur, libellé, unité des 8 indicateurs ; `null` si indisponible ; détails ventilateur et throttling ; `disks` (points de montage) et `top_ram` (applications), derniers relevés sans historique |
| `GET /metrics/history?period=&key=&max_points=` | points `[ts, moyenne, min, max]`, rééchantillonnés à `max_points` (600 par défaut) en gardant pics et trous |
| `GET /metrics/stats?period=&key=` | min / max / moyenne sur la période |
| `GET /metrics/events?period=` | intervalles d'activité du ventilateur et du throttling |
| `GET /diagnostic` | rapport de diagnostic en Markdown (`text/markdown`), construit par `server/diagnostic.rs` à partir de l'état de santé détaillé (mêmes règles), de la disponibilité et des 50 derniers événements du journal ; voir [observabilite.md](observabilite.md) |
| `POST /login`, `POST /logout` | session |

Toute méthode autre que GET sur les données est refusée (405) : aucun client ne peut agir sur le matériel.

Contrat commun service / page : `tests/exemples-api/` contient une réponse exemple par route GET, produite à partir d'une machine fictive stable. Côté Rust, chaque exemple doit être exactement la réponse du service (régénération volontaire : `MAJ_EXEMPLES_API=1 cargo test contract`, puis relire le diff). Côté Node, la page affiche ces mêmes exemples avec sa vraie fonction d'affichage : aucun « indisponible », aucun nombre invalide dans les graphiques. Un champ renommé ou retiré d'un côté casse donc un test de l'autre.

## Sécurité

Le service écoute sur 127.0.0.1 par défaut ; un tunnel le publie. Derrière un tunnel, toutes les requêtes arrivent depuis 127.0.0.1 : filtrer par adresse source est inutile, d'où l'authentification applicative (mot de passe en fichier, cookie de session aléatoire HttpOnly / SameSite=Strict, 5 échecs par minute, en-têtes CSP et nosniff). Le mot de passe est le fichier `password` à côté de l'exécutable (droits 600 exigés). Le démarrage est refusé s'il manque, sauf `--no-auth` explicite.

## Fiabilité

Un capteur en échec ou qui panique donne `None` ; le serveur répond depuis la mémoire ; les écritures disque sont dans un thread séparé. Serveur HTTP maison (`server/http.rs`, bibliothèque standard) : un thread par connexion, une requête par connexion, délai global de 5 s par requête, 32 connexions simultanées au plus (au-delà, 503 immédiat) ; un client lent ou muet ne bloque jamais les autres.

Le service tient un journal technique (`src/journal.rs`) : événements à nom stable sur stderr pour journald, incidents dédoublonnés (début, rappel horaire, fin), 50 derniers gardés en mémoire. Voir [observabilite.md](observabilite.md).

## Déploiement

`scripts/build-pi.sh` (aussi lancé par le hook `post-commit`) remplit `dist/` : le binaire ARM64, l'unité systemd (un modèle) et `install-service.sh`. Le script, lancé sur le Pi dans le dossier où l'on a copié ces fichiers, génère l'unité avec ce dossier et son propriétaire, et démarre le service : binaire, `password` et `history.json` restent dans ce seul dossier. Le tunnel pour l'accès distant est au choix de l'utilisateur et hors du service. Voir [deploy-linux.md](deploy-linux.md).
