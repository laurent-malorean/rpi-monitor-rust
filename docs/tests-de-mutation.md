# Tests de mutation

Un test de mutation modifie volontairement le code (un `>` devient `>=`, une fonction renvoie toujours `None`…) et relance les tests : si aucun test n'échoue, la modification est « non détectée » et révèle un comportement que les tests ne protègent pas.

## Périmètre et outil

- Parties critiques : capteurs (`src/sensors/`), historique (`src/history.rs`, `src/collector.rs`, `src/archive.rs`), sauvegarde (`src/snapshot.rs`), mot de passe (`src/server/auth.rs`).
- Outil : `cargo-mutants`, lancé dans un conteneur Linux (le système du Pi) pour ne rien installer sur le poste. Tests utilisés : bibliothèque, serveur, service et données abîmées (les contrôles de structure du dépôt, comme les droits des hooks, ne concernent pas ce code).

```sh
docker run --rm -v "$PWD":/src:ro rust:1 bash -c "cp -r /src /w && rm -rf /w/target /w/worktrees && cd /w && cargo install --locked cargo-mutants && cargo mutants -j 4 -f src/sensors/linux.rs -f src/sensors/mod.rs -f src/history.rs -f src/collector.rs -f src/archive.rs -f src/snapshot.rs -f src/server/auth.rs -- --lib --test donnees_abimees --test server --test service"
```

## Résultat (décembre 2026)

- 1re passe : 465 modifications, 378 détectées, 44 non détectées, 41 qui ne compilent pas, 2 qui bloquent les tests (comptées comme détectées).
- Tests ajoutés pour les 30 vrais manques, puis seconde passe ciblée sur les fonctions concernées : il ne reste que les cas ci-dessous.

## Manques corrigés par un test

- **Mot de passe** :
  - une 2e connexion fermait-elle la 1re ? Rien ne le vérifiait (ordinateur et téléphone connectés ensemble) ;
  - les sessions expirées doivent libérer la place avant qu'une session valide soit évincée ;
  - une session est expirée à l'instant exact de son échéance ;
  - le blocage après 5 échecs n'était testé qu'avec de petites heures : une soustraction remplacée par une addition passait inaperçue avec de vraies heures.
- **Historique** :
  - la fenêtre de 30 min (1800 valeurs) ;
  - l'horodatage des mesures à l'heure réelle ;
  - le ventilateur sans mesure, qui doit être indisponible et non 0 ;
  - la période pile à la limite de conservation ;
  - une période répétée dans une sauvegarde rechargée.
- **Capteurs** :
  - une machine sans swap, consommation, throttling, disques ou cœurs les déclare indisponibles, jamais à 0 ;
  - un disque de taille nulle est à 0 % et non « NaN » ;
  - un ventilateur renuméroté est retrouvé à la lecture suivante ;
  - aucune commande système n'est lancée sur un faux arbre de fichiers ;
  - une ligne `/proc/stat` minimale (5 compteurs) reste lisible.
- **Sauvegarde** : abandonner le sauvegardeur sans l'arrêter fait quand même la dernière sauvegarde avant de rendre la main.
- **Code mort** : la fonction qui disait si un mot de passe est exigé n'était utilisée nulle part. Elle est retirée.

## Non détectés, acceptés

- **Arrêt explicite du collecteur et du sauvegardeur remplacé par rien** : la libération de l'objet fait le même arrêt. Ces modifications ne changent donc aucun comportement.
- **Fin du collecteur sans attente** : à la libération, la fin du canal arrête déjà la boucle. Seule l'attente disparaît, sans effet observable de façon fiable.
- **Commandes du Pi** (`vcgencmd`, `df`) : appelées seulement sur le vrai `/sys`. Elles ne se testent que sur un Pi. Leurs sorties sont vérifiées par les tests d'analyse (`parse_pmic_power`, `parse_df`) et les données abîmées.
- **Nouvelle détection du ventilateur quand la vitesse *ou* le PWM manque** (au lieu des deux) : relit l'arbre plus souvent, sans changer la valeur affichée.
- **Purge des sessions expirées à l'instant exact de leur échéance** : une session à cet instant est déjà refusée. La garder une itération de plus ne change rien de visible.
