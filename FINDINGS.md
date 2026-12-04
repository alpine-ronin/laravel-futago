# Findings du spike Futago

Les Phases 0 à 2 ont validé l'environnement, implémenté le diff et installé Ping CRM avec son graphe phpgraph. Aucune comparaison de parité PHP/Rust, ordre de migration, cohabitation de sessions ou mesure de trafic n'a encore été observé.

## Résumé des outils

- **phpgraph `2.5.0`** : construit un graphe de connaissances de la codebase PHP, expose un serveur MCP sur stdio (`serve`) et propose notamment `build`, `mcp-config` et `check`. Le graphe Ping CRM réel est au format version 2; son schéma est documenté dans [`docs/phpgraph-graph-schema.md`](docs/phpgraph-graph-schema.md).
- **Kekkai `0.1.0`** : maintient des périmètres déclarés dans `.kekkai/`, avec hooks et contrôles pour bloquer les modifications hors périmètre. L'initialisation et l'activation dans le dépôt sont différées jusqu'à la Phase 5.
- **laravel-bento / `bento-mcp` `0.1.4`** : kit en lecture seule fondé sur la version verrouillée de `laravel-rust`; la version cible déclarée dans `KIT_VERSION.md` est `0.1.4`. Les outils documentés incluent `laravel_rust_version`, `lookup_symbol`, `list_module`, `search_docs` et `check_traps`.

## Phase 1 — futago-diff

- Implémenté un diff strict de statut, d'en-têtes allowlistés et de corps JSON/Inertia; les pointeurs JSON ignorés supportent `*` et `**`, les flottants ont une tolérance configurable, les dates RFC 3339 sont comparées par instant UTC et les tableaux peuvent être configurés comme non ordonnés.
- Le fallback HTML retire les balises CSRF et réduit les espaces; les divergences HTML sont signalées comme mode dégradé. Les réponses JSON invalides retombent sur une comparaison textuelle stricte en octets.
- Les tests unitaires, d'intégration et de propriétés couvrent les comportements et cas limites ci-dessus. Aucune réponse issue d'applications Laravel réelles n'a encore été comparée; aucun écart de parité observé n'est consigné à ce stade.

## Phase 2 — Ping CRM et phpgraph

- Ping CRM est clonée à `59c77d038f47758417119c28d840025caa9aac6d` dans `apps/legacy`, sans modification de son code suivi. `scripts/setup-legacy.sh` configure le `.env` local, installe les dépendances, génère la clé, exécute `migrate:fresh --seed`, construit les assets et démarre le serveur Docker.
- Le conteneur utilise PHP `8.3.37`, Composer `2.10.3` et les extensions `pdo_pgsql`, `gd` et `exif`. Le service écoute sur le port `8000`; le test de connexion Postgres a répondu `accepting connections`. La base contenait 100 contacts, 100 organisations et 6 utilisateurs après le seed observé. Les valeurs Faker peuvent varier entre les exécutions.
- Vérification HTTP réussie : `/login` répond `200`; le compte semé `johndoe@example.com` / `secret` s'authentifie; `/contacts` renvoie une page Inertia `Contacts/Index` avec les props `filters` et `contacts`. Une requête Inertia sans `X-Inertia-Version` a renvoyé le `409` attendu avec `X-Inertia-Location`; l'envoi de la version de la page HTML a donné la réponse JSON attendue.
- phpgraph a parsé 44 fichiers sans échec, et généré 221 nœuds et 496 arêtes. `graph.json` a les clés racines `version`, `meta`, `nodes`, `edges`; la version de format observée est `2`. Les sortes de nœuds comprennent `route`, `class`, `method`, `file` et `external`; les modèles sont représentés comme des `class`, pas par un genre `model` distinct.
- La route `GET /contacts` est reliée par `handled_by` à `ContactsController::index`; les méthodes `edit`, `update`, `destroy` et `restore` référencent `App\Models\Contact`. La configuration `.mcp.json` est générée par `phpgraph mcp-config`; l'échange `initialize` sur stdio a répondu avec phpgraph `2.5.0` et le protocole MCP `2025-11-25`.
- `migrate:fresh --seed` est destructif pour les tables de la base `pingcrm`; la documentation signale de réserver cette base au spike. Le runtime PHP reste dans Docker; Node/npm et phpgraph sont utilisés sur l'hôte.

## Écarts PHP/Rust rencontrés

À compléter après les comparaisons de réponses en shadow : dates, valeurs nulles, pagination, casse, ordre et sérialisation.

## Ordre de migration et difficulté réelle

À compléter après `futago plan` et les portages de routes.

## Manques des outils et journal bento par route

À compléter au fil des phases 2 à 7. Aucun appel de bento relatif à une route n'a encore été effectué, puisqu'aucune application Laravel Rust n'est générée.

## Cohabitation des sessions

À investiguer en Phase 5; aucune conclusion n'est encore disponible sur la lecture de sessions PHP depuis Laravel Rust. La connexion Ping CRM testée ici établit uniquement que la session de démonstration fonctionne côté PHP.

## API Laravel Rust manquantes ou instables

À compléter après génération de l'application et vérification via bento-mcp en Phase 5.

## Mesures observées : latences et mémoire

Aucune mesure de charge n'a encore été prise. Les versions et l'état de l'environnement Phase 0 sont consignés dans `README.md`.

## Notes d'environnement

- Le build PHP a nécessité le réseau hôte pour que `apt` résolve `deb.debian.org`; le build Docker isolé échouait à résoudre ce nom dans l'environnement de développement.
- Le runtime PHP/Composer destiné à Ping CRM est dans Docker. Laravel CLI et Node sont installés sur l'hôte, mais PHP/Composer hôte ne sont pas utilisés comme runtime de Ping CRM.