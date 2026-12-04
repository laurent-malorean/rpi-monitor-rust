# CLAUDE.md

Clone en **Rust** de `laurent-malorean/rpi-monitor` (dashboard TUI de monitoring Raspberry Pi 5, lecture seule, sans sudo). Doit tourner sur Raspberry Pi (cible `aarch64-unknown-linux-gnu`) et être testable en mode **démo** (`--demo`, automatique hors Linux) sur Mac.

## Méthode de développement : TDD

Tout développement doit suivre strictement le cycle **Test-Driven Development** :

1. **Red** — écrire un test qui décrit le comportement attendu. Le test doit échouer (ou ne pas compiler), car le code n'existe pas encore.
2. **Green** — écrire le code minimal nécessaire pour faire passer ce test, sans anticiper des besoins futurs.
3. **Refactor** — une fois le test au vert, nettoyer le code (et éventuellement le test) sans changer le comportement, en vérifiant que les tests restent au vert.

Répéter ce cycle pour chaque nouvelle fonctionnalité ou correction de bug : jamais de code de production écrit avant son test correspondant.

4. **Vocabulaire** — avant de commiter, se demander : (a) le code/les tests utilisent-ils le vocabulaire déjà défini dans `docs/ontology.md` ? (b) ce dev introduit-il une notion métier absente de l'ontologie, ou change-t-il le sens d'une notion existante ? Si oui, mettre à jour `docs/ontology.md` dans le même commit. Le hook pre-commit affiche un rappel non bloquant (`scripts/check_ontology.sh`) listant les nouveaux `pub fn`/`struct`/`enum` absents de l'ontologie — ce n'est qu'un aide-mémoire : la plupart seront de l'implémentation pure et n'ont rien à y faire. En revanche `tests/ontology.rs` est bloquant : chaque fichier et chaque symbole cités dans la colonne « Où dans le code » doivent exister. Déplacer ou renommer du code cité impose donc de corriger l'ontologie dans le même commit — c'est à l'agent de le faire, pas à l'utilisateur.

## Documentation vivante

À chaque développement, mettre à jour ces documents s'ils sont impactés :

- `docs/kb_dev.md` — bonnes pratiques détectées au fil des devs (une ligne par entrée, catégorisée, avec contexte/raison).
- `README.md` — liste des indicateurs, fonctionnalités, API, installation, état du projet (nombre de tests...) : le relire et le corriger à chaque commit qui change une fonctionnalité visible ; ne pas le laisser dériver.
- `docs/design-system.md` — palette, niveaux d'alerte et composants de l'interface ; une nouvelle fonction les réutilise, un nouvel élément s'y documente avec son test.
- `docs/ontology.md` — concepts **métier** uniquement (terme, définition courte, emplacement dans le code). Jamais de concepts d'implémentation (structs, traits, threads, canaux, workers...) : s'ils n'ont de sens que pour quelqu'un qui lit le code, ils vont dans `kb_dev.md`, pas dans `ontology.md`.

La simplicité est recherchée, jamais au détriment de la qualité : une protection utile (test, contrôle, vérification) n'est pas écartée parce que le projet est petit.

## Qualité des preuves

- **Bug** : toujours un test qui échoue avant le correctif et passe après ; la cause est notée dans `docs/kb_dev.md`, et les autres endroits où elle peut se reproduire sont vérifiés.
- **Test non exécuté ≠ test réussi** : un test ignoré ou sauté (par exemple les tests Web quand Node est absent) est signalé comme tel, jamais annoncé comme réussi. « Tous les tests passent » ne se dit qu'après les avoir réellement lancés sur la révision concernée.
- **Exceptions motivées** : tout `#[ignore]`, `#[allow(...)]` ou contrôle désactivé porte, au même endroit, un commentaire qui donne la raison. Jamais d'affaiblissement d'un test ou d'un contrôle pour faire passer un changement.

## Décisions réservées

L'agent **demande avant** de :

- ajouter, retirer ou remplacer une dépendance ;
- changer le format de la sauvegarde (`history.json`) ou de l'API (routes, champs, sens d'une valeur) ;
- toucher à l'authentification ou à l'exposition réseau du service ;
- supprimer ou affaiblir un test, un hook ou un contrôle ;
- faire un choix visuel : couleurs, mise en page, nombre de décimales, arrondis, libellés affichés.

Il **décide seul** du reste, dans les rails existants (TDD, composants et vocabulaire déjà en place), et signale toute garantie qu'il n'a pas pu vérifier.

## Branches

**Une tâche = une branche et un dossier de travail** (`worktrees/<tache>`) : procédure complète (nommage, création, vérifications, fusion, nettoyage) dans `docs/travail-en-branches.md`. Seul l'agent principal fusionne dans `main`.

## Commits

Quand l'utilisateur demande de commiter :

- Découper les changements en un ou plusieurs commits **atomiques** (un commit = un changement logique cohérent, pas un fourre-tout).
- Rédiger chaque message au format **Conventional Commits** : `<type>(<scope facultatif>): <description>` (types usuels : `feat`, `fix`, `refactor`, `docs`, `test`, `chore`, `style`, `perf`).
- Après les commits, **pousser automatiquement la branche de la tâche** (`git push origin <tache>`, jamais directement dans `main`) sans attendre de confirmation supplémentaire, sauf si le push nécessite une action destructive (force push, etc.), auquel cas demander confirmation avant de continuer.

## Dépendances et environnement

- Gestion avec **cargo** (`Cargo.toml` + `Cargo.lock`, versionné car c'est un binaire). Peu de dépendances, de préférence en Rust pur (cross-compilation Pi sans toolchain C) : `ratatui` seul pour l'UI.
- Commandes usuelles : `cargo build`, `cargo test` (tests), `cargo run -- --demo` (TUI, données synthétiques, automatique hors Linux), `cargo run` (capteurs réels, sur le Pi), `cargo run -- serve --demo --no-auth` (service + interface Web sur http://127.0.0.1:8765), `cargo clippy`.
- Dépendances ajoutées pour le service : `serde_json`, `ctrlc` (Rust pur) ; le serveur HTTP est écrit avec la bibliothèque standard (`src/server/http.rs`). Interface Web dans `web/` (sans framework ni CDN) ; Node n'est utilisé que pour ses tests (`web/app.test.js`). Conception : `docs/architecture.md`.
- Build Pi : `scripts/build-pi.sh` (cible `aarch64-unknown-linux-gnu` via `cargo-zigbuild`, résultat dans `dist/rpi-monitor`). Voir `docs/install.md`.

## Hooks git

Un hook `pre-commit` (dans `.githooks/`, activé via `git config core.hooksPath .githooks`) lance `cargo test` avant chaque commit et bloque le commit si un test échoue. Sur un nouveau clone, lancer `git config core.hooksPath .githooks` pour l'activer.

Un hook `pre-push` (même dossier) relance avant chaque envoi `cargo test` et `cargo clippy --all-targets -- -D warnings`, et annule l'envoi en cas d'échec. Ne jamais le contourner (`--no-verify`).

Sur GitHub, `.github/workflows/verification.yml` vérifie chaque révision envoyée (tests avec Node obligatoire, clippy, failles connues des dépendances avec `cargo audit`, compilation pour le Pi) : le verdict est attaché au commit exact. Une branche ne se fusionne dans `main` qu'avec ce verdict vert.

Un hook `post-commit` (même dossier) recompile ensuite le binaire du Pi (`scripts/build-pi.sh`) : `dist/rpi-monitor` est donc à jour après chaque commit. Un échec de build est signalé mais ne remet pas le commit en cause.
