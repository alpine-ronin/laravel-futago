# Findings du spike Futago

Les Phases 0 à 4 ont validé l'environnement, implémenté le diff et le plan de migration, installé Ping CRM avec son graphe phpgraph, puis construit le proxy shadow. Aucune comparaison réelle entre Ping CRM et Laravel Rust, cohabitation de sessions ou mesure de trafic n'a encore été observée.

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

## Phase 3 — futago-graph et `futago plan`

- `futago-graph` lit le format phpgraph `2` observé. Les nœuds et arêtes sont typés, les métadonnées et champs inconnus sont conservés, les nœuds externes peuvent avoir `file`/`line` nuls, et les autres versions de format sont rejetées.
- `futago plan` charge `apps/legacy/phpgraph-out/graph.json`; il relance `phpgraph build apps/legacy -o apps/legacy/phpgraph-out` si le graphe manque ou si un fichier PHP suivi par le scan a une date de modification plus récente. Le scan ignore `.git`, `node_modules` et `phpgraph-out`; le verdict dépend des horodatages du système de fichiers.
- L'analyse suit les arêtes `calls` vers les méthodes locales que phpgraph représente comme nœuds `method`. Les arêtes `calls`, `references`, `instantiates`, `reads_state_of`, `uses_trait` et `extends` contribuent aux dépendances. Les modèles sont inférés des nœuds `class` dont l'identifiant contient `\\Models\\` ou dont le chemin est sous `Models/`; un appel relationnel tel que `App\\Models\\Account::organizations` est ramené à la classe modèle `App\\Models\\Account`.
- Score : nombre de cibles distinctes de dépendances non-modèles + `2 ×` le nombre de modèles distincts. Les routes sont triées par lecture/écriture, score croissant, puis libellé. Une méthode HTTP autre que `GET`/`HEAD`, un nom de handler d'écriture reconnu, ou un appel de mutation reconnu marque une route comme écriture. C'est un indicateur heuristique, pas une preuve d'absence d'effet de bord; les méthodes sans nœud et noms de mutation inconnus peuvent être manqués. Les `GET`/`HEAD` sans indice d'écriture restent classés en lecture.
- Sur le graphe Ping CRM de 27 routes généré par phpgraph `2.5.0` le 4 décembre 2026, l'ordre observé est :

| Rang | Route | Score | Écriture |
|---:|---|---:|:---:|
| 1 | `GET /` | 2 | non |
| 2 | `GET /login` | 2 | non |
| 3 | `GET /organizations/create` | 2 | non |
| 4 | `GET /reports` | 2 | non |
| 5 | `GET /users/create` | 2 | non |
| 6 | `GET /contacts` | 4 | non |
| 7 | `GET /img/{path}` | 4 | non |
| 8 | `GET /users/{user}/edit` | 5 | non |
| 9 | `GET /organizations/{organization}/edit` | 7 | non |
| 10 | `GET /contacts/create` | 8 | non |
| 11 | `GET /organizations` | 9 | non |
| 12 | `GET /contacts/{contact}/edit` | 10 | non |
| 13 | `GET /users` | 10 | non |
| 14 | `DELETE /logout` | 3 | oui |
| 15 | `DELETE /contacts/{contact}` | 4 | oui |
| 16 | `DELETE /organizations/{organization}` | 4 | oui |
| 17 | `PUT /contacts/{contact}/restore` | 4 | oui |
| 18 | `PUT /organizations/{organization}/restore` | 4 | oui |
| 19 | `PUT /users/{user}/restore` | 4 | oui |
| 20 | `DELETE /users/{user}` | 5 | oui |
| 21 | `POST /contacts` | 5 | oui |
| 22 | `PUT /organizations/{organization}` | 5 | oui |
| 23 | `PUT /contacts/{contact}` | 7 | oui |
| 24 | `PUT /users/{user}` | 7 | oui |
| 25 | `POST /organizations` | 9 | oui |
| 26 | `POST /users` | 10 | oui |
| 27 | `POST /login` | 11 | oui |

- Cet ordre n'a pas encore été comparé à la difficulté réelle de portage; `GET /contacts` apparaît au rang 6 et `GET /contacts/{contact}/edit` au rang 12. Cette comparaison devra être faite après les portages, sans présenter le score comme une mesure de temps ou de complexité validée.

## Phase 4 — Proxy shadow

- `futago-proxy` expose un serveur Axum, un client Reqwest et une configuration TOML validée. `futago.toml` contient les upstreams, la capacité du canal, le timeout Rust, le seuil de readiness, les routes initiales `GET /` et `GET /login` et la configuration du diff. Le processus relit le fichier toutes les 500 ms; une erreur de parsing garde la dernière valeur valide. L'état de mode est partagé avec les requêtes, donc les changements prennent effet sans redémarrage.
- Les patrons `METHOD /path/{param}` exigent une correspondance exacte du verbe, du nombre de segments et des segments littéraux; `{param}` capture un segment non vide. Une route non déclarée passe en `legacy`; les méthodes autres que `GET`/`HEAD` passent à PHP même si une route leur demande `shadow` ou `rust`.
- En `shadow`, Futago bufferise les corps, attend la réponse PHP pour le client, puis tente un `try_send` vers un canal borné. Le worker rejoue le verbe, le chemin/query, les en-têtes non hop-by-hop et les cookies vers Rust, avec timeout configurable. La saturation incrémente le compteur `dropped` et n'attend pas de place dans le canal.
- SQLite est séparé de la base Ping CRM dans `.futago/comparisons.sqlite`. `comparisons` garde la route, l'horodatage Unix en ms, le résultat, les différences JSON, le type de corps et les latences; `route_stats` garde total, matchs, écarts, série consécutive, `ready` et copies abandonnées. Les différences d'upstream Rust (erreur ou timeout) sont enregistrées comme écarts `upstream:next`. Le compteur `dropped` est disponible immédiatement en mémoire et réconcilié périodiquement dans SQLite.
- `GET /_futago/health` vérifie SQLite; `GET /_futago/metrics` expose les compteurs, la série de matchs, `ready` et `dropped` au format Prometheus. Les journaux du proxy/worker utilisent `tracing`.
- Vérification via faux upstreams Axum locaux : modes et fallback, HEAD, bascule de mode à chaud, réponse PHP en shadow, cookies, résultats match/mismatch, seuil `ready`, timeout Rust, saturation du canal, santé et métriques. Ces tests vérifient le proxy, pas la parité réelle des deux applications.
- Limite connue : les requêtes et réponses sont bufferisées intégralement en mémoire, sans plafond configuré; aucun test de charge, aucune mesure latence/mémoire sous trafic réel et aucun résultat de parité Ping CRM/Laravel Rust n'existent encore. `apps/next` et les commandes CLI `report`/`diff` restent pour les phases suivantes.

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