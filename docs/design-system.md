# Design system

Règles communes de l'interface Web (`web/`) et de l'interface terminal. Une nouvelle fonction réutilise ces éléments ; un nouvel élément s'ajoute ici, avec son test, jamais en copie locale.

## Palette

- Toutes les couleurs sont des variables CSS déclarées dans les blocs `:root` de `web/styles.css`, en thème clair et en thème sombre.
- Le terminal lit ces mêmes variables, dans le thème sombre (`src/palette.rs`) : couleurs des indicateurs, des cœurs et des niveaux d'alerte. Seules la barre d'en-tête et les touches du pied de page gardent leurs couleurs propres.
- Ailleurs dans la feuille de style, aucune couleur littérale (`#…`, `rgb(…)`, `hsl(…)`) : `tests/web.rs` le refuse.
- Familles de variables :
  - **fond et texte** : `--bg`, `--card`, `--text`, `--muted`, `--line` ;
  - **accent** : `--accent` (barre d'en-tête, bouton principal), et ce qui s'affiche dessus : `--on-accent`, `--on-accent-soft`, `--on-accent-badge`, `--on-accent-selected` ;
  - **niveaux** : `--ok`, `--warn`, `--bad`, et le texte sur fond d'alerte `--on-bad` ;
  - **état de connexion** : `--dot-idle`, `--dot-ok`, `--dot-lost` ;
  - **indicateurs** : `--c-<identifiant>` (une par indicateur) et `--c-core0` à `--c-core7` (cœurs du CPU) ; chaque indicateur a sa couleur dans les deux thèmes (test dans `web/app.test.js`).

## Niveaux d'alerte

- Normal, alerte, critique : `--ok`, `--warn`, `--bad`.
- Disques : alerte dès 80 % d'occupation, critique dès 90 % (`DISK_WARN_PERCENT`, `DISK_BAD_PERCENT` dans `src/app.rs`, transmis à la page ; `diskLevel` côté Web).

## Indicateurs

- Libellés, unités et décimales sont décrits une seule fois, dans `SPECS` (`src/app.rs`) ; l'API en tire libellés et unités.
- Décimales : aucune pour CPU, RAM, Swap, Fréquence et Consommation ; une pour la Température.
- Arrondi : toujours au supérieur, dans le terminal comme sur la page Web (valeurs, statistiques, tailles, pourcentages) : `round_up` (`src/app.rs`) et `ceilTo` (`web/app.js`).
- Ventilateur : vitesse en tr/min. Dans l'API, la valeur du ventilateur et du throttling est une part du temps, donc sans unité.
- La page Web reçoit cette description et les seuils des disques par l'API (`GET /api/v1/metrics`) : elle n'en garde aucune copie, un test le vérifie.

## Composants (`web/app.js`, styles en fin de `web/styles.css`)

- **`card(id, titre, …contenu)`** : carte titrée ; même structure pour les indicateurs et les blocs (Disques, Top RAM, Disponibilité).
- **`list(type)`** : liste sans puces (`list disks`, `list top-ram`, `list uptime`, `list events`) ; un `.name` trop long est tronqué par des points de suspension.
- **`meter(pourcentage, libellé)`** : barre de progression accessible (`role="progressbar"`, valeur et libellé lus par les lecteurs d'écran), bornée à 0–100, colorée selon le niveau d'alerte.
- **Bandeau** (`#banner`, en haut de page) : un seul message à la fois. Connexion perdue en `--bad` (prioritaire) ; service dégradé en `--warn` (`banner warn`), texte donné par `healthMessage`, qui dit ce qui ne va pas (capteurs figés, sauvegarde en échec).
- **`emptyState(texte, balise)`** : affichage unique d'une donnée absente, en `--muted`. Une absence est toujours un texte (« indisponible », « Aucune donnée sur la période »), jamais un zéro. Ses variantes ne changent que la taille ou la position selon l'endroit (gros chiffre, courbe, liste d'événements).

Chaque composant est testé dans `web/app.test.js`, avec un DOM minimal simulé.

## Ce que l'agent décide seul, ce qu'il demande

- **Seul** : assembler une nouvelle carte ou un nouveau bloc avec ces composants et ces variables.
- **Demander** (`CLAUDE.md`, décisions réservées) : une nouvelle couleur ou un changement de palette, un nouveau composant visible, la mise en page, le nombre de décimales, les arrondis, les libellés affichés.
