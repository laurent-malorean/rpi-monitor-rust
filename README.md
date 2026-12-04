# rpi-monitor-rust

Monitoring de **Raspberry Pi 5**, en **lecture seule**, **sans sudo** et **sans Python**, avec deux interfaces : un tableau de bord dans le **terminal** (TUI) et une **interface Web** alimentée par un **service permanent**. C'est un portage en Rust de [rpi-monitor](https://github.com/laurent-malorean/rpi-monitor), l'application Python d'origine.

## Une expérience : ma première application en Rust

C'est ma première application en Rust, et je ne connais pas le langage. Le but du projet n'est pas seulement le moniteur : c'est de **tester le développement d'une application Rust entièrement menée avec une IA (Claude Code), sans connaître Rust**.

Le cadre est le même que pour le projet Python : un `CLAUDE.md` qui impose la méthode, et une documentation vivante dans `docs/`.

- **TDD strict** : chaque fonctionnalité commence par un test qui échoue, puis le code minimal, puis le nettoyage.
- **Commits atomiques** en Conventional Commits, avec un hook pre-commit qui lance `cargo test` et refuse le commit si un test échoue.
- **Vocabulaire métier** tenu à jour dans `docs/ontology.md`, **bonnes pratiques** dans `docs/kb_dev.md`.

Le code produit par l'IA est donc contrôlé par ses tests et par ces règles, pas par ma lecture du Rust. Les limites de ce mode de travail (ce que les tests ne couvrent pas, ce que je ne peux pas relire) font partie de ce qu'on cherche à mesurer.

## Ce que fait l'application

Huit indicateurs et trois blocs surveillés, dans cet ordre :

1. **CPU (%)** : charge globale, moyenne des cœurs (`/proc/stat`) ; la courbe montre chaque cœur.
2. **Disques** *(bloc)* : une barre de progression par point de montage (chemin, occupé / total). Lecture de `df`, toutes les 30 s.
3. **RAM (%)** : mémoire utilisée, hors cache (`/proc/meminfo`).
4. **Swap (%)** : part du swap utilisée ; « indisponible » si la machine n'a pas de swap.
5. **Top RAM** *(bloc)* : les 5 applications qui occupent le plus de mémoire (processus de même nom additionnés), toutes les 5 s.
6. **Fréquence (MHz)** : fréquence courante du processeur (`cpufreq`).
7. **Consommation (W)** : puissance estimée, somme tension × courant des rails du PMIC (`vcgencmd pmic_read_adc`). C'est une estimation, pas la mesure à l'entrée USB-C.
8. **Température (°C)** : température du processeur.
9. **Ventilateur** : activité par périodes de 10 s. Une activation d'une seule mesure reste visible.
10. **Throttling** : sous-tension, fréquence bridée, throttle, limite de température. « En cours » est distingué de « survenu depuis le démarrage ».
11. **Disponibilité** *(bloc)* : allumé depuis (durée et date du dernier démarrage du Pi), service actif depuis (un écart avec le Pi révèle une relance du moniteur), charge moyenne sur 1, 5 et 15 minutes, historique disponible depuis (plus ancienne mesure conservée, 48 h au plus). Lecture de `/proc/stat` et `/proc/loadavg`, toutes les 5 s.

Les trois blocs (Disques, Top RAM, Disponibilité) montrent l'état courant, sans courbe ni historique.

Une mesure absente est affichée `--` (ou « indisponible » sur le Web) et n'est jamais comptée comme zéro. Collecte : ventilateur toutes les 500 ms, le reste toutes les secondes.

| | Terminal (TUI) | Service + interface Web |
|---|---|---|
| Lancement | `rpi-monitor` (ou `tui`) | `rpi-monitor serve` |
| Fonctionne sans session SSH | non | **oui** (systemd, 24 h/24) |
| Historique | 30 min, perdu à la fermeture | **48 h glissantes**, conservé après un redémarrage |
| Consultation | dans le terminal | navigateur (ordinateur, tablette, téléphone), plusieurs en même temps |
| Protection | aucune (session locale) | **mot de passe** obligatoire |

## Interface terminal (TUI)

![Capture de rpi-monitor-rust sur un Raspberry Pi 5](docs/screen.png)

Les indicateurs sont empilés : la valeur actuelle en gros à gauche (avec min / max / moyenne), la courbe dans le temps à droite. Pour le CPU, le chiffre est la moyenne et la courbe affiche **un cœur par couleur** (pastilles de légende dans le titre). Les blocs Disques et Top RAM s'intercalent aux mêmes places que sur le Web. Il faut un terminal d'environ 55 lignes. Elle fonctionne par SSH.

| Touche | Action |
|---|---|
| `q` | quitter (`Ctrl+C` aussi) |
| `p` | pause de l'affichage (la collecte continue) |
| `r` | remise à zéro de l'historique |
| `w` | fenêtre d'affichage 1 / 5 / 30 min (5 min au départ) |

## Interface Web

![Interface Web de rpi-monitor-rust sur un Raspberry Pi 5 (thème sombre, période 1 h, avec Disques et Top RAM)](docs/screen-web.png)

- Les 8 indicateurs à courbe : valeur actuelle, **min / moyenne / max** sur la période, courbe avec la plage min-max, info-bulle au survol.
- **Disques** (sous le CPU) : une barre par point de montage, orange dès 80 %, rouge dès 90 %.
- **Top RAM** (sous le swap) : les 5 applications les plus gourmandes.
- **CPU par cœur** : le chiffre est la moyenne de tous les cœurs, la courbe affiche **un cœur par couleur** (légende, et détail de chacun dans l'info-bulle).
- La **version** du service (commit et date de compilation) s'affiche dans l'en-tête, pour savoir quel binaire tourne.
- **Période au choix** : 15 min, 1 h, 6 h, 24 h, 48 h.
- **Événements** du ventilateur et du throttling (début, fin, durée), détail du ventilateur (niveau, PWM, tr/min), indicateurs de throttling en cours ou survenus depuis le démarrage.
- **Actualisation automatique** chaque seconde ; une donnée indisponible est signalée, et la **perte de connexion** avec le serveur est affichée (bannière, valeurs grisées).
- Adaptée aux écrans d'ordinateur, de tablette et de téléphone, thème clair ou sombre selon le système. Aucun framework ni service externe : la page est embarquée dans le binaire.
- Lecture seule : aucun client ne peut agir sur le matériel.

### Service permanent

`rpi-monitor serve` fait tourner la collecte sans terminal, expose l'API et l'interface Web, sauvegarde l'historique (toutes les 10 min et à l'arrêt) et s'arrête proprement sur SIGINT / SIGTERM. Lancé par systemd, il démarre avec le Pi et redémarre en cas de panne.

```sh
rpi-monitor serve                         # sur le Pi : http://127.0.0.1:8765
rpi-monitor serve --host 0.0.0.0          # accessible depuis le réseau local
rpi-monitor serve --port 9090             # autre port
cargo run -- serve --demo --no-auth       # essai sur Mac, sans Raspberry Pi
```

| Réglage | Option | Variable d'environnement | Défaut |
|---|---|---|---|
| Adresse d'écoute | `--host` | `RPI_MONITOR_HOST` | `127.0.0.1` |
| Port | `--port` | `RPI_MONITOR_PORT` | `8765` |
| Fichier du mot de passe | `--password-file` | `RPI_MONITOR_PASSWORD_FILE` | `password`, à côté de l'exécutable |
| Dossier de sauvegarde | `--data-dir` | `RPI_MONITOR_DATA_DIR` | le dossier de l'exécutable |

Priorité : défaut < variable d'environnement < option. Un port invalide ou occupé donne un message explicite.

**Tout tient dans un seul dossier** : celui où l'on pose l'exécutable contient le binaire, le fichier `password` et la sauvegarde `history.json`.

**Sécurité** : le service n'écoute que sur `127.0.0.1` par défaut ; un tunnel de votre choix permet l'accès hors du réseau local (le service ne dépend d'aucun tunnel en particulier). Comme un tunnel rend le service public, un **mot de passe est obligatoire** (le démarrage est refusé sans fichier `password`, sauf `--no-auth` explicite) : cookie de session aléatoire de 30 jours, 5 échecs par minute au maximum.

**Journal** : le service écrit ses événements techniques (démarrage, arrêt, capteur qui ne répond plus, sauvegarde en échec, serveur saturé, connexions bloquées, et chaque retour à la normale) sur une ligne `clé=valeur`, lisible avec `journalctl -u rpi-monitor`. Une panne qui dure donne un début, un rappel par heure et une fin, jamais une ligne par échec ; aucun secret ni chemin n'y figure. Détail : [docs/observabilite.md](docs/observabilite.md).

### API

JSON, lecture seule, protégée par la session (sauf `health`) :

| Route | Contenu |
|---|---|
| `GET /api/v1/health` | santé réelle du service : opérationnel, dégradé (capteur sans nouvelle mesure depuis plus d’une minute, ou dernière sauvegarde en échec) ou inconnu (aucune mesure encore) ; détail par capteur et par sauvegarde, compteurs du serveur Web et consommation du moniteur lui-même avec une session. La page Web affiche un bandeau quand le service est dégradé |
| `GET /api/v1/metrics` | description des indicateurs (ordre, libellé, unité, décimales, type, échelle) et seuils d’alerte des disques |
| `GET /api/v1/metrics/current` | dernières valeurs, unités, `null` si indisponible ; `disks` (points de montage), `top_ram` (applications) et `uptime` (démarrage du Pi, lancement du service, charge moyenne, début de l'historique) |
| `GET /api/v1/metrics/history?period=&key=` | courbes horodatées |
| `GET /api/v1/metrics/stats?period=&key=` | min / max / moyenne |
| `GET /api/v1/metrics/events?period=` | événements ventilateur et throttling |
| `GET /api/v1/diagnostic` | rapport de diagnostic en Markdown (version, état, capteurs, sauvegarde, serveur, consommation du moniteur, derniers événements), à copier pour un humain ou une IA ; sans secret ni chemin. Une fois connecté, l'ouvrir dans le navigateur |

## Deux modes de capteurs

- **Capteurs réels** : sur le Raspberry Pi (Linux).
- **Mode démo** (`--demo`) : données synthétiques cohérentes (charge qui varie, température progressive, ventilateur, événements de throttling). Il permet de tout tester sans Raspberry Pi, par exemple sur Mac. Il est **activé automatiquement hors Linux**.

## Installation sur un Raspberry Pi

1. **Compiler** (sur le poste de développement) : `scripts/build-pi.sh` remplit `dist/` avec trois fichiers : `rpi-monitor`, `rpi-monitor.service`, `install-service.sh` (aussi recompilé à chaque commit par un hook git).
2. **Copier** ces trois fichiers dans un dossier du Pi, au choix (par exemple `~/rpi-monitor`), avec l'outil de votre choix (client SFTP, `scp`...).
3. **Installer** (sur le Pi) :
   ```sh
   cd ~/rpi-monitor
   sudo sh install-service.sh     # demande le mot de passe d'accès, puis démarre le service
   ```
4. **Consulter** `http://127.0.0.1:8765` depuis le Pi, ou, avec `RPI_MONITOR_HOST=0.0.0.0`, depuis un autre appareil du réseau local (`http://<nom-du-pi>.local:8765`).

Pour lancer à la main plutôt qu'avec systemd : `./rpi-monitor` (TUI) ou `./rpi-monitor serve` dans ce dossier. Ni Python ni `sudo` ne sont nécessaires pour la TUI. Le binaire est un exécutable Linux ARM64 autonome d'environ 1 Mo (glibc 2.36, Raspberry Pi OS Bookworm).

Détails (configuration du port et de l'adresse, tunnel, mise à jour, désinstallation, dépannage) : [docs/deploy-linux.md](docs/deploy-linux.md). Poste de développement et compilation croisée : [docs/install.md](docs/install.md).

## Développement

Prérequis (installation détaillée : [docs/install.md](docs/install.md)) :

- **Rust** (via `rustup`) : obligatoire.
- **Node** : nécessaire pour les tests de l'interface Web (`web/app.test.js`). Sans Node, ces tests sont sautés : le signaler, ne jamais les compter comme réussis.
- **zig** et **cargo-zigbuild**, avec la cible `aarch64-unknown-linux-gnu` : seulement pour compiler le binaire du Pi.

Depuis un clone neuf :

```sh
git clone https://github.com/laurent-malorean/rpi-monitor-rust.git
cd rpi-monitor-rust
git config core.hooksPath .githooks       # active les hooks : tests avant chaque commit et chaque envoi, binaire Pi après
cargo test                                # tous les tests (aucun Raspberry Pi nécessaire)
cargo clippy --all-targets -- -D warnings # aucun avertissement toléré
cargo run -- --demo                       # TUI en mode démo (automatique hors Linux)
cargo run -- serve --demo --no-auth       # service + interface Web sur http://127.0.0.1:8765
cargo run                                 # TUI avec capteurs réels, à lancer sur le Pi
scripts/build-pi.sh                       # binaire du Pi dans dist/
```

Chaque révision envoyée sur GitHub est vérifiée automatiquement (tests avec Node obligatoire, clippy, failles des dépendances, compilation pour le Pi). Chaque tâche se développe sur sa propre branche, dans son propre dossier de travail : [docs/travail-en-branches.md](docs/travail-en-branches.md).

## Architecture

![Architecture de rpi-monitor-rust](docs/architecture.svg)

- `src/sensors/` : le trait `Sensors`, les capteurs Linux (`linux.rs`, avec les racines `/sys` et `/proc` injectables pour les tests) et les capteurs de démo (`demo.rs`).
- `src/history.rs` : buffers circulaires (30 min) et agrégation par périodes de 10 s.
- `src/collector.rs` : thread de collecte, indépendant de l'interface.
- `src/render.rs` : fonctions de tracé pures (courbes braille, blocs, échelle, rééchantillonnage, gros chiffres).
- `src/app.rs` : état (pause, fenêtre, reset, touches) et mise en forme des indicateurs.
- `src/ui.rs` : dessin avec ratatui. `src/main.rs` et `src/cli.rs` : point d'entrée.
- `src/archive.rs` : historique long (48 h, horodaté). `src/snapshot.rs` : sauvegarde et restauration.
- `src/server/` : configuration, API JSON (`api.rs`), authentification (`auth.rs`), serveur HTTP. `src/service.rs` : cycle de vie du service. `web/` : interface Web (HTML, CSS, JS, embarquée dans le binaire). `deploy/` : unité systemd.

Pour ajouter une métrique : une méthode dans `Sensors`, une série dans `History`, un `Spec` dans `app.rs`.

## État du projet

- Plus de 300 tests automatiques, qui ne nécessitent aucun Raspberry Pi (les lectures `/sys` et `/proc` sont testées sur des arbres de fichiers simulés ; le serveur est testé avec de vraies sockets sur un port éphémère ; la logique de l’interface Web est testée avec Node si présent, y compris l’affichage des mêmes exemples de réponses que le service vérifie ; les lectures sont aussi soumises à des données abîmées ou aléatoires).
- Le mode démo a été vérifié dans un vrai terminal sur Mac, et la compilation croisée pour le Pi fonctionne.
- Le service et l'interface Web tournent sur un vrai Raspberry Pi 5 (capture ci-dessus) ; ils ont aussi été vérifiés sur Mac en mode démo (navigateur ordinateur et téléphone, perte de connexion, arrêt par SIGTERM).
- **À valider** : l'exécution complète sur un vrai Raspberry Pi 5 (chemins sysfs, `vcgencmd`, service systemd), la mesure de la consommation CPU / RAM / disque du service, et la comparaison de performances avec la version Python (mémoire, CPU, démarrage).

## Documentation

- [CLAUDE.md](CLAUDE.md) : méthode de développement et conventions.
- [docs/ontology.md](docs/ontology.md) : le vocabulaire métier.
- [docs/kb_dev.md](docs/kb_dev.md) : les bonnes pratiques relevées au fil du développement.
- [docs/install.md](docs/install.md) : poste de développement (Mac) et compilation pour le Pi.
- [docs/deploy-linux.md](docs/deploy-linux.md) : déploiement du service sur Linux (systemd, mot de passe, port, tunnel).
- [docs/design-system.md](docs/design-system.md) : palette, niveaux d’alerte, composants de l’interface et règles d’affichage des indicateurs.
- [docs/travail-en-branches.md](docs/travail-en-branches.md) : une branche et un dossier de travail (`git worktree`) par tâche.
- [docs/architecture.md](docs/architecture.md) : architecture du moteur, de l'API et de la sécurité.
- [docs/observabilite.md](docs/observabilite.md) : journal technique du service (format, catalogue des événements, confidentialité).
- [docs/tests-de-mutation.md](docs/tests-de-mutation.md) : efficacité des tests sur les parties critiques, cas non détectés et leur traitement.
