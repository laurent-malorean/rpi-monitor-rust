# Observabilité du service

Ce document décrit comment le service rend compte de son propre fonctionnement. Il reste proportionné : pas de serveur de journaux, pas de dépendance ajoutée, et des structures en mémoire de taille bornée.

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
