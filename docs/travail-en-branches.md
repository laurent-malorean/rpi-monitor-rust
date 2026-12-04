# Travailler par tâche : une branche et un dossier de travail

Méthode reprise du projet MALOREAN Notes (`doc/developpement/travail-en-branches.md`), adaptée à ce projet. Elle remplace le travail direct sur `main`.

## Principe

Une **tâche** (un changement qui a un sens : « limite des essais de mot de passe », « santé réelle du service ») se développe sur **sa propre branche**, dans **son propre dossier de travail** (un `git worktree`). Elle est vérifiée, poussée, puis fusionnée dans `main`. Pendant ce temps, une autre tâche peut avancer ailleurs.

## Nommage (sans exception)

- Le nom vient de **la tâche**, en kebab-case, jamais de l'agent qui la fait : `limite-essais-mot-de-passe`, `sante-du-service`. Aucun nom du genre `agent-…`.
- Branche : `<tache>`. Dossier : `worktrees/<tache>`, à la racine du projet (visible dans l'éditeur, ignoré par git : `worktrees/` est dans `.gitignore`). **Jamais dans `.claude/`.**

## Créer

```sh
git fetch origin
git worktree add worktrees/<tache> -b <tache> origin/main
```

Pas par l'option d'isolation de l'outil d'agent, qui crée un dossier et une branche au nom généré.

## Travailler dans le dossier

- L'agent exécute toutes ses commandes dans `worktrees/<tache>` et n'écrit jamais dans le dossier principal.
- Un dossier de compilation par tâche, hors du projet : `export CARGO_TARGET_DIR=$HOME/.cache/rpi-monitor-target-<tache>`. Il se supprime à la fin.
- Les hooks (`.githooks/`, activés par `git config core.hooksPath .githooks`) sont partagés par tous les dossiers de travail : `pre-commit` lance `cargo test` à chaque commit. Le `post-commit` recompile le binaire du Pi dans le `dist/` du dossier de travail.
- TDD, commits atomiques en Conventional Commits, documentation vivante : les règles de `CLAUDE.md` s'appliquent sans changement.

## Avant de rendre la main

Dans `worktrees/<tache>` :

```sh
cargo test                     # tous les tests, Node compris pour l'interface Web
cargo clippy --all-targets -- -D warnings
```

Un test non exécuté (par exemple les tests Web sans Node) est signalé comme tel, jamais annoncé comme réussi.

## Publier et fusionner

- La branche se pousse (`git push origin <tache>`), jamais directement dans `main`. L'envoi se fait avec le compte GitHub personnel (voir `CLAUDE.local.md`).
- Avant de fusionner : `git fetch`, puis rebaser la branche sur `origin/main` pour traiter les conflits dans la branche et non dans `main`, et relancer les vérifications ci-dessus sur le résultat.
- L'envoi déclenche le hook `pre-push` (tests et clippy) puis la vérification GitHub (`.github/workflows/verification.yml`) sur la révision exacte.
- La fusion dans `main` est faite par l'agent principal après ces vérifications et le verdict GitHub vert, jamais par l'agent qui a développé la tâche.

## Nettoyer, après la fusion

```sh
git worktree remove worktrees/<tache>
git branch -d <tache>
git push origin --delete <tache>
rm -rf ~/.cache/rpi-monitor-target-<tache>
```

## À savoir

- Deux tâches qui touchent aux mêmes fichiers se fusionnent l'une après l'autre ; la seconde se met à jour sur `main` avant de fusionner.
- Une tâche vit quelques heures ou quelques jours ; au-delà, la découper.
- Un agent par tâche ; jamais deux agents en même temps sur la même branche.
