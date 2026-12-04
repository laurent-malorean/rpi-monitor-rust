# Observabilité du service

Ce document décrit comment le service rend compte de son propre fonctionnement. Il reste proportionné : pas de serveur de journaux, pas de dépendance ajoutée, et des structures en mémoire de taille bornée.

## État de santé détaillé

La route `GET /api/v1/health` donne l'état global à tout le monde. Avec une session, elle ajoute deux blocs qui décrivent le service lui-même, et non le Pi.

### `http` : compteurs du serveur Web, depuis le lancement

- `max_connections` : la limite de connexions simultanées (au-delà, réponse 503 immédiate).
- `active` : connexions en cours, y compris celle qui lit ces compteurs.
- `max_active` : le plus grand nombre de connexions simultanées atteint. S'il égale `max_connections`, le serveur a été saturé au moins une fois.
- `accepted` : connexions prises en charge.
- `refused` : connexions refusées pour saturation.
- `incomplete` : connexions fermées sans requête complète (client parti, ou délai de 5 s dépassé).
- `invalid` : requêtes illisibles (400, 411, 431).
- `client_errors` et `server_errors` : réponses 4xx et 5xx, y compris les 503 de saturation.
- `write_errors` : réponses qui n'ont pas pu être envoyées.

Ce sont des compteurs atomiques, sans verrou et sans mémoire qui grandit. Ils ne contiennent ni adresse de client ni contenu de requête.

### `process` : consommation du moniteur lui-même

Elle est relevée toutes les 10 s dans `/proc/self`, sans commande externe. Hors Linux (Mac), toutes les valeurs sont `null`.

- `cpu_percent` : part de la capacité totale de la machine, tous cœurs réunis (0 à 100), même échelle que l'indicateur CPU. Elle est calculée sur les 10 dernières secondes, et vaut `null` au premier relevé.
- `rss_bytes` : mémoire résidente.
- `peak_rss_bytes` : la plus haute mémoire résidente atteinte depuis le lancement.
- `threads` : nombre de threads.
- `open_files` : descripteurs ouverts, y compris celui qui sert à les compter.

Seul le dernier relevé est gardé, sans historique.

Le coût de ce relevé sur le Pi n'a pas encore été mesuré : il faudra le faire pendant l'essai de 48 h.

## Rapport de diagnostic

`GET /api/v1/diagnostic` renvoie un rapport en Markdown. Il est réservé aux utilisateurs connectés : une fois connecté à la page, ouvrir `http://<adresse>/api/v1/diagnostic` dans le navigateur, puis copier le texte. Le rapport n'est jamais envoyé nulle part automatiquement.

Il contient :

- la version (avec le commit), le système, le mode (réel ou démonstration) et l'authentification ;
- l'état global, les démarrages de la machine et du service, et le début de l'historique ;
- l'état de chaque capteur : à jour, figé ou jamais mesuré ;
- la dernière réussite et le dernier échec de la sauvegarde ;
- les compteurs du serveur et la consommation du moniteur ;
- les 50 derniers événements du journal technique.

Les heures sont en UTC, pour éviter toute ambiguïté chez un lecteur d'un autre fuseau.

Le rapport est construit à partir d'une liste fermée de champs. Il réutilise l'état de santé détaillé, donc les mêmes règles que la route de santé. Le message d'erreur de la sauvegarde, qui contient un chemin, n'y figure pas : seule son heure est donnée.

La taille du rapport est bornée : des sections fixes et 50 événements au plus, soit moins de 16 ko, ce que vérifie un test. Un test piégé vérifie aussi qu'un message d'erreur contenant un chemin, un jeton et un mot de passe ne passe pas dans le rapport.

## Journal technique

### Où le lire

En mode service (`serve`), chaque événement technique est écrit sur une ligne de la sortie d'erreur. systemd la confie à journald :

```sh
journalctl -u rpi-monitor -f                  # en direct
journalctl -u rpi-monitor -p warning          # avertissements et erreurs seulement
journalctl -u rpi-monitor | grep sauvegarde_  # un type d'événement
```

Sous journald (variable `JOURNAL_STREAM` présente), chaque ligne commence par sa priorité syslog (`<6>`, `<4>`, `<3>`). journald la retire et l'utilise pour `-p`. Lancé à la main, le service écrit la ligne sans ce préfixe. En mode terminal, rien n'est écrit, car cela casserait l'affichage.

Après un redémarrage du Pi, les anciens journaux ne sont conservés que si journald est configuré en stockage persistant. C'est le cas si le dossier `/var/log/journal` existe ou si `Storage=persistent` est réglé. Cette configuration n'a pas été vérifiée sur le Pi de référence.

Les 50 derniers événements sont aussi gardés en mémoire, pour le rapport de diagnostic.

### Format

Une ligne `NIVEAU composant nom clé=valeur…`, par exemple :

```
WARN collecteur capteur_indisponible echecs=3 capteur=temp
INFO collecteur capteur_retabli echecs=12 duree_s=11 capteur=temp
```

Les niveaux :

- `INFO` : démarrage, arrêt, retour à la normale ;
- `WARN` : fonctionnement dégradé, erreur récupérable ;
- `ERROR` : une fonction est compromise (sauvegarde impossible, thread non démarré).

### Incidents répétitifs

Une panne qui dure ne remplit pas le journal :

- un événement au début de l'incident ;
- un rappel par heure au plus, avec le nombre d'échecs (`depuis_s`, `rappel=oui`) ;
- un événement au retour à la normale, avec le nombre d'échecs et la durée (`duree_s`, mesurée avec une horloge monotone).

Un capteur interrogé chaque seconde et en panne pendant une heure donne donc trois lignes, pas 3 600.

### Catalogue

- `service service_demarre` (INFO) : `version`, `commit`, `adresse`, `mode` (`demo` ou `reel`), `authentification` (`active` ou `desactivee`).
- `service service_arrete` (INFO) : `adresse`.
- `historique historique_restaure` (INFO) : la sauvegarde a été relue au démarrage.
- `historique historique_illisible` (WARN) : la sauvegarde est illisible ou d'une version inconnue. Le service démarre à vide.
- `collecteur capteur_indisponible` (WARN), puis `capteur_retabli` (INFO) : `capteur`, `echecs`. Un capteur jamais mesuré depuis le lancement est considéré comme absent du matériel et ne crée pas d'incident (par exemple un Pi sans ventilateur). Un capteur déjà mesuré devient indisponible après 3 lectures ratées consécutives.
- `sauvegarde sauvegarde_echec` (ERROR), puis `sauvegarde_retablie` (INFO) : `echecs`, `cause` (type d'erreur système, par exemple `StorageFull` ou `PermissionDenied`).
- `sauvegarde thread_non_demarre` (ERROR) : `thread=snapshot`. Aucune sauvegarde périodique ne sera faite.
- `serveur serveur_sature` (WARN), puis `serveur_disponible` (INFO) : des connexions ont été refusées, car la limite de connexions simultanées était atteinte.
- `serveur thread_non_demarre` (ERROR), puis `thread_redemarre` (INFO) : une connexion n'a pas pu être servie, faute de thread.
- `authentification connexions_bloquees` (WARN) : `echecs`, `duree_s`. Trop d'essais de mot de passe ont échoué, et les connexions sont refusées pendant une minute.

Les noms sont stables : un script peut s'y fier. En changer un revient à changer un contrat, comme pour l'API.

### Confidentialité

La règle est appliquée par le type des valeurs (`journal::Value`) : une valeur n'est jamais un texte libre. Ce ne peut être qu'un identifiant écrit dans le code, un nombre, un type d'erreur système ou l'adresse d'écoute. Le journal ne peut donc contenir ni mot de passe, ni cookie, ni contenu de requête, ni message d'erreur brut, ni chemin de fichier.

Les tests le vérifient avec des données piégées :

- un mot de passe essayé ;
- un dossier de sauvegarde au nom révélateur ;
- une sauvegarde illisible dans un tel dossier.

Le message d'erreur complet de la sauvegarde, qui contient le chemin, reste consultable dans l'état de santé détaillé, réservé aux utilisateurs connectés.
