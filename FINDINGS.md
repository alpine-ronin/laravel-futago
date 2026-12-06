# Findings du spike Futago

Les Phases 0 à 7 ont validé l'environnement, implémenté le diff et le plan de migration, installé Ping CRM avec son graphe phpgraph, construit le proxy shadow, porté des routes côté Laravel Rust et ajouté les commandes de diagnostic ainsi qu'un scénario de trafic multi-utilisateur. Après correction de l'extraction HTML Inertia et de la comparaison de `content-type`, les réponses PHP/Rust de `GET /` ont correspondu sur 200 comparaisons sous l'ancien critère de readiness. Le Step 5 a validé le premier portage en écriture (`POST /contacts`); le Step 6 ajoute une readiness par couverture et un rollback automatique Rust→PHP, avec un run réel de 204 correspondances avant le test du mode Rust. La cohabitation des sessions garde un problème de lecture concurrente documenté ci-dessous.

## Résumé des outils

- **phpgraph `2.5.0`** : construit un graphe de connaissances de la codebase PHP, expose un serveur MCP sur stdio (`serve`) et propose notamment `build`, `mcp-config` et `check`. Le graphe Ping CRM réel est au format version 2; son schéma est documenté dans [`docs/phpgraph-graph-schema.md`](docs/phpgraph-graph-schema.md).
- **Kekkai `0.1.0`** : hooks et MCP actifs depuis la Phase 5; le scope porte sur la route, son shim local-only, son patch de setup et les tests de diff concernés. `apps/legacy` reste hors périmètre sauf ces fichiers précisément approuvés. Le fichier de plan `.junie` a été gardé hors scope à votre demande et est signalé par le contrôle final.
- **laravel-bento / `bento-mcp` `0.2.0`** : le binaire et le lock `apps/next` indiquent `laravel-rust` `0.2.0`, alors que `KIT_VERSION.md` du dépôt public cible toujours `0.1.4`; vous avez choisi de continuer en `0.2.0`. Les outils utilisés sont consignés dans le journal de route ci-dessous.

## Phase 1 — futago-diff

- Implémenté un diff strict de statut, d'en-têtes allowlistés et de corps JSON/Inertia; les pages Inertia sont projetées sur `component`, `props` et `url`, avec `version` et le `props.head` généré par Laravel Rust ignorés. Les pointeurs JSON ignorés supportent `*` et `**`, les flottants ont une tolérance configurable, les dates RFC 3339 sont comparées par instant UTC et les tableaux peuvent être configurés comme non ordonnés.
- Le fallback HTML retire les balises CSRF et réduit les espaces; les divergences HTML sont signalées comme mode dégradé. Les réponses JSON invalides retombent sur une comparaison textuelle stricte en octets.
- Les tests unitaires, d'intégration et de propriétés couvrent les comportements et cas limites ci-dessus. À la fin de la Phase 1, aucune réponse issue d'applications Laravel réelles n'avait encore été comparée; la première comparaison directe est consignée en Phase 5.

## Phase 2 — Ping CRM et phpgraph

- Ping CRM est clonée à `59c77d038f47758417119c28d840025caa9aac6d` dans `apps/legacy`; lors de la Phase 2, son code n'avait pas été modifié. En Phase 5, le seul ajout autorisé est le shim d'authentification local-only, livré comme patch séparé et réappliqué par `scripts/setup-legacy.sh`. Le script configure le `.env` local, installe les dépendances, génère la clé, exécute `migrate:fresh --seed`, construit les assets et démarre le serveur Docker.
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
- Limite connue à la fin de la Phase 4 : les requêtes et réponses sont bufferisées intégralement en mémoire, sans plafond configuré; aucun test de charge, aucune mesure latence/mémoire sous trafic réel et aucun résultat de parité Ping CRM/Laravel Rust n'avaient encore été observés. La première comparaison directe a été faite en Phase 5; `report`/`diff` restent pour les phases suivantes.

## Phase 5 — Laravel Rust et première route

- `apps/next` a été générée avec Laravel CLI. `Cargo.lock` verrouille `laravel-rust` `0.2.0`; le `KIT_VERSION.md` bento consulté cible encore `0.1.4`. La décision de continuer en `0.2.0` a été approuvée. Le serveur bento annonce `bento-mcp 0.2.0 (laravel-rust 0.2.0)`.
- Route portée : `GET /` → `Dashboard/Index`. Les modèles `PingCrmUser` et `Account` lisent les tables `users` et `accounts` existantes; aucune migration Rust ni écriture de données n'a été exécutée.
- Authentification : les documents Laravel Rust ne confirment pas la compatibilité avec les sessions PHP. Avec votre accord, les deux apps acceptaient `X-Futago-User` uniquement en environnement local; ce shim est remplacé depuis par l'identité signée décrite dans « Cohabitation des sessions ».
- Comparaison HTTP directe : `GET /` a répondu `200` côté PHP et Rust avec l'utilisateur semé `1` (`johndoe@example.com`, compte `Acme Corporation`) et la même version Inertia `b00b9c1be26a6c28d7b36b0a5820a8a3`. Après projection Inertia autorisée, `component`, `url`, `errors`, `auth.user` et `flash` sont identiques. Ce n'est pas encore une comparaison enregistrée par le proxy shadow.
- Écart de format observé : Laravel Rust ajoute `props.head` et des champs d'enveloppe propres au framework; PHP expose `clearHistory`/`encryptHistory`. Le comparateur ignore l'enveloppe hors `component`/`props`/`url` et retire `props.head`; les autres props métier restent strictes. Les tests couvrent les différences de framework et vérifient que des changements de `component`, `url` ou props applicatives restent détectés.
- Version Inertia : sans aligner le champ `version`, Laravel Rust renvoie `409` lorsque le client envoie la version d'assets PHP. `HandleInertiaRequests::version` utilisait l'override documenté `FUTAGO_INERTIA_VERSION`, mis à jour à la main après une reconstruction des assets; le Step 3 le remplace par le MD5 du manifeste PHP.
- Journal bento pour `GET /`: `laravel_rust_version`; `lookup_symbol` pour `Router::get`, `Request::header`, `find_or_fail` et `Middleware::version`; `search_docs` pour Inertia, middleware, modèle et sessions; `check_traps` a contrôlé 62 règles sans avertissement. Aucun faux positif ni symbole manquant observé.
- Kekkai : hooks et MCP actifs; le scope a été élargi avec raison pour le patch réappliqué par `scripts/setup-legacy.sh`, le diff Inertia et cette documentation. La revue signale toujours le fichier `.junie` comme hors scope, conformément à votre choix de le garder non suivi et exclu; les autres fichiers de route autorisés passent.
- `GET /login` reste en mode shadow dans `futago.toml` mais n'est pas porté; toute comparaison de cette route produira un écart jusqu'à son portage. À la fin de la Phase 5, aucun trafic de charge ni mesure de latence/mémoire réelle n'avait été réalisé.

## Phase 6 — CLI et scénario de trafic

- `futago report` rassemble modes, totaux, taux de parité, streak, p50/p95 legacy/Rust, `ready` et `dropped`; les percentiles utilisent le rang le plus proche sur les comparaisons persistées. `futago diff <route> --last N` affiche les différences récentes, marque `HTML (degraded)` et colore les valeurs seulement sur un terminal. `futago set-mode` préserve les commentaires avec `toml_edit` et remplace le fichier atomiquement; la commande réelle a refusé `GET /` en mode `rust` lorsque la série n'était pas prête, sans modifier `futago.toml`. Le chemin `--force` a été exercé puis restauré sur une config temporaire isolée.
- `scripts/traffic.sh` a exécuté 18 GET et un HEAD via le proxy pour les utilisateurs `1` et `2`, sur le dashboard, les listes avec recherche/filtre/pagination et les pages d'édition de contacts, organisations et utilisateurs. Toutes les réponses ont été `200`; aucune méthode d'écriture n'a été envoyée. La version d'assets a été lue par un GET local PHP distinct, puis le dashboard a été demandé au proxy avec `X-Inertia` et `X-Inertia-Version`.
- Le magasin `.futago/comparisons.sqlite` contient six résultats pour `GET /` : les IDs `#1` et `#2` sont des écarts HTML dégradés, et `#3` à `#6` sont des correspondances Inertia. Les deux plus récents (`#5`, `#6`) proviennent des deux utilisateurs de ce scénario. Dans les réponses HTML, Laravel PHP expose le JSON Inertia dans un attribut `data-page` échappé, tandis que Laravel Rust l'enveloppe dans un élément `<script data-page="app">`; le comparateur tombe sur le diff HTML brut. L'en-tête allowlisté `content-type` diffère également par la casse de `charset=UTF-8`/`charset=utf-8`.
- Le rapport local après le scénario affiche `GET /`: `6` comparaisons, `4/6` correspondantes (`66.7%`), streak `4`, `ready=no`, `dropped=0`, legacy p50/p95 `18.6/27.9 ms`, Rust p50/p95 `6.6/53.1 ms`. Ces latences viennent d'un échantillon de six requêtes, incluant les deux écarts HTML, et ne constituent pas une mesure de charge. Le seuil configuré à `200` n'est pas atteint.
- Le script n'envoie que GET/HEAD. Les chemins contacts/organisations/utilisateurs sont encore en mode legacy par défaut; le test de parité shadow porte seulement sur `GET /`. Le scénario de démo complet et le traitement des écarts HTML restent en Phase 7.
- Le scope Kekkai a été élargi avec votre accord aux commandes CLI, au stockage et ses tests, aux manifests/lockfile concernés, au script de trafic et à la documentation. Le contrôle final signale uniquement `.junie/plans/futago-phase0-environment.md`, gardé hors périmètre conformément à votre choix; aucune autre violation n'a été rapportée.

## Phase 7 — Démo shadow → ready → rust

- Deux écarts réels des réponses HTML ont été corrigés dans `futago-diff`. Le parseur extrait maintenant la page JSON du `<script data-page="app">` de Laravel Rust, en plus de l'attribut `data-page` échappé de PHP; le diff compare les pages comme Inertia (`component`, `props`, `url`) et continue d'ignorer `version`/`props.head` selon le contrat existant.
- La comparaison de l'en-tête `content-type` met en minuscules le type média, les noms de paramètres et la valeur de `charset`, qui sont insensibles à la casse. Les autres valeurs de paramètres, dont `boundary`, gardent une comparaison sensible à la casse. Les tests de régression couvrent ces cas et la comparaison complète des deux shells HTML; les props applicatives restent strictes.
- Le test live a utilisé un fichier de configuration et une base SQLite isolés sous `target/phase7-run`, sans modifier `futago.toml` ni les comparaisons préexistantes. Après deux requêtes initiales (une HTML et une Inertia), 99 passages du scénario pour les utilisateurs `1` et `2` ont ajouté 198 comparaisons et pris `59 s`.
- Rapport final `GET /` en mode `shadow` : `200` comparaisons, `100.0%` de parité, streak `200`, `ready=yes`, `dropped=0`; latences p50/p95 observées `18.0/23.5 ms` côté legacy et `4.1/6.1 ms` côté Rust. C'est un échantillon séquentiel local, pas un benchmark.
- `futago set-mode 'GET /' rust` a accepté la route prête sans redémarrage du proxy. En HTML et Inertia, le client a reçu `200` et un corps identique à la réponse directe Laravel Rust; le scénario sûr a aussi réussi après la bascule. La configuration versionnée reste en `shadow` pour rejouer le contrôle readiness; la commande de retour à ce mode a été vérifiée.
- La validation de parité porte uniquement sur `GET /`. `GET /login` n'est pas portée; les autres pages testées sont servies en legacy. Aucune écriture, aucun test de charge et aucune mesure mémoire n'ont été effectués.
- Kekkai a été élargi avec votre accord uniquement à `crates/futago-diff/src/html.rs` et `crates/futago-diff/src/diff.rs` pour ces correctifs; `.junie` et la configuration Kekkai restent exclus.
- La revue finale Kekkai ne signale que `.junie/plans/futago-phase0-environment.md`, laissé hors scope comme demandé; aucun check configuré n'a été exécuté.

## Écarts PHP/Rust rencontrés

Pour `GET /`, les props applicatives correspondent lors des requêtes Inertia JSON après projection sur `component`, `props` et `url`. Les deux écarts HTML observés en Phase 6 (attribut PHP `data-page` contre script Rust, casse du charset dans `content-type`) ont été corrigés et validés en Phase 7 sur du trafic réel. Les dates, valeurs nulles, pagination, ordre et sérialisation restent à comparer sur d'autres routes en shadow.

## Ordre de migration et difficulté réelle

Le premier candidat `GET /` s'est porté avec une faible surface (un handler, un composant et des modèles read-only); il est trop tôt pour valider la pertinence générale du classement ou le temps de portage.

## Manques des outils et journal bento par route

Le journal bento pour `GET /` est consigné dans la section Phase 5. Le principal décalage est que le dépôt bento déclare `KIT_VERSION.md` `0.1.4` tandis que l'outil installé et l'application utilisent `0.2.0`; les exemples peuvent donc être obsolètes. `check_traps` est textuel et ne remplace ni compilation ni tests.

## Cohabitation des sessions

Le shim `X-Futago-User` est remplacé (Step 1 du plan) par une identité signée : le proxy déchiffre le cookie `laravel_session` avec l'`APP_KEY`, lit la session du driver `file` et envoie `X-Futago-Identity` signé HMAC-SHA256 aux deux apps, qui vérifient signature et âge. Rust ne lit toujours pas la session PHP lui-même.

- Vérification réelle (2026-12-05) : deux connexions réelles par `POST /login` à travers le proxy (utilisateurs `1` et `2`), puis 5 passages de `scripts/traffic.sh` : 15/15 comparaisons `GET /` correspondantes; une requête Inertia supplémentaire de l'utilisateur `2` a renvoyé `auth.user.id = 2` et a correspondu.
- Header signé à la main : `200` des deux apps; signature falsifiée ou valeur non signée (`1`) : `401` des deux apps; l'ancien `X-Futago-User: 1` n'authentifie plus (PHP redirige vers `/login`, Rust `401`).
- Écart restant : un invité sans session sur `GET /` reçoit une redirection `302` vers `/login` de PHP et `401` de Rust; le portage Rust ne reproduit pas encore la redirection du middleware `auth`.
- Le proxy suivait les redirections (client `reqwest` par défaut) : `POST /login` renvoyait la page suivie en `200` au lieu du `302` et de son `Set-Cookie`. Le client ne suit plus les redirections; un test le couvre.
- `php artisan serve` ne transmet à ses workers que `$passthroughVariables` et les variables de `.env` : un secret passé par Docker Compose n'atteint pas l'application. Le secret est donc écrit dans `apps/legacy/.env`.
- Limites : seul le driver `file` avec sérialisation PHP et des ids entiers est lu; la configuration `[identity]` n'est pas rechargée à chaud; le secret partagé est lu des variables d'environnement par le proxy et Rust.
- Sous charge (Step 2), 6 comparaisons sur 1500 ont reçu `401` de Rust alors que PHP servait le même utilisateur en `200`. Hypothèse non confirmée : le driver `file` réécrit la session à chaque requête et le proxy la lit sans verrou; une lecture vide ou partielle donne « invité » sans journal, donc aucun header signé. Une relance de 10 s (498 comparaisons) n'a pas reproduit l'écart. Piste : lire la session sous verrou partagé (`flock`) et journaliser le cas « session vide ».

## Step 2 — Durcissement du proxy

- En `shadow`, la requête part vers PHP et Rust en même temps (moins de décalage de données) et chaque comparaison tourne dans sa propre tâche. Un sémaphore de `shadow.channel_capacity` places remplace le canal et le worker unique; une copie sans place libre est abandonnée et comptée.
- La série consécutive et `ready` sont calculés dans un seul `UPSERT` SQLite à partir de la ligne stockée, et non plus lus puis réécrits.
- `shadow.max_body_bytes` (1 Mio par défaut) plafonne le corps de requête et la réponse PHP bufferisés; au-delà, la réponse est transmise en streaming sans comparaison et `futago_shadow_oversize_total` augmente. Ce compteur n'est pas persisté dans SQLite.
- Les modes `legacy` et `rust` transmettent requête et réponse en streaming.
- Bug corrigé : la copie Rust recevait le corps de la *réponse* PHP comme corps de requête; sans effet sur les `GET`/`HEAD` actuels.
- Tests : 10 comparaisons concurrentes avec un Rust lent de 400 ms finissent en moins de 1,2 s avec une série exacte de 10; une requête unique compare en moins de 600 ms (PHP et Rust lents de 400 ms); corps de requête et de réponse trop gros non comparés et comptés; premier chunk d'une réponse `legacy` reçu avant la fin de l'upstream; série remise à zéro par un écart.
- Mesure réelle (2026-12-05, proxy `--release`, Ping CRM sur 8000, Rust sur 8092, un utilisateur connecté) : `oha -z 30s -q 50` sur `GET /` : 1500 réponses `200`, 50,06 req/s, latence client p50/p95/p99 `22,4/82,1/129,5 ms`; 1500 comparaisons enregistrées, `dropped=0`, `oversize=0`, 1494 correspondances et 6 écarts `401` de Rust (voir « Cohabitation des sessions »).

## Step 3 — Table de routes et version Inertia

- `futago routes sync` lit `php artisan route:list --json` (PHP hôte si présent, sinon `docker compose exec -T legacy`) et reconstruit `[[routes]]`. Sur Ping CRM : 32 motifs, aucun doublon, identiques à `route:list` (vérifié par comparaison de listes triées). Les routes absentes sont ajoutées en `legacy`; une route supprimée chez Laravel disparaît de la table.
- Les motifs acceptent une liste de méthodes (`GET|HEAD /`) et les paramètres optionnels (`{user?}`). Le mode est conservé si un ancien motif a le même chemin et au moins une méthode commune : `GET /` (shadow) devient `GET|HEAD /` (shadow) sans repasser en `legacy`. Les statistiques déjà stockées sous l'ancien motif restent dans `report` sous leur ancienne clé.
- Limite : `route:list --json` n'expose pas les contraintes `where`. `/img/{path}` (contrainte `.*`) n'est reconnu que sur un segment; les chemins d'image plus profonds restent servis par PHP, sans comparaison.
- Version Inertia : Laravel calcule `md5_file(public/build/manifest.json)` (ou `mix-manifest.json`, ou `md5(asset_url)`). Laravel Rust utilisait par défaut un hash FNV de son propre manifeste, d'où le `409` et l'override `FUTAGO_INERTIA_VERSION`. `HandleInertiaRequests::version` calcule maintenant le MD5 du manifeste PHP avec la même priorité (`ASSET_URL`, `mix-manifest.json`, `build/manifest.json`); `FUTAGO_LEGACY_PUBLIC` change le répertoire public (défaut `../legacy/public`).
- Vérification réelle (2026-12-05) : `npm run build` dans `apps/legacy` (hash `b00b9c1be26a6c28d7b36b0a5820a8a3`, inchangé car build déterministe), Rust sur 8092 sans aucune variable `FUTAGO_INERTIA_VERSION`, proxy sur 8081, `scripts/traffic.sh` : 4/4 comparaisons `GET|HEAD /` correspondantes (HTML de lecture de version, deux navigations Inertia et un HEAD), aucun `409`. Le processus Rust ne contenait ni `FUTAGO_INERTIA_VERSION`, ni `FUTAGO_LEGACY_PUBLIC`, ni `ASSET_URL`.

## Step 4 — Bases de données jetables

- `futago env up` construit une base template `pingcrm_template` à partir de la base seedée `pingcrm` (`pg_dump --no-owner --no-privileges | psql`, ~0,4 s la première fois), puis recrée `pingcrm_legacy` et `pingcrm_next` par `CREATE DATABASE ... TEMPLATE`. Les copies sont supprimées avec `DROP DATABASE ... WITH (FORCE)`.
- Sur 6 exécutions de `env up`/`env reset`, la création des deux copies a pris 0,57 à 0,76 s, sous la limite de 10 s. PHP est prêt en ~0,4 s ; Laravel Rust en ~0,4 s lorsque le binaire est déjà construit (le premier `cargo run` à froid a pris ~30 s).
- `futago env check` compare les copies et vérifie l'isolation : `users` 6/6, `contacts` 100/100, `organizations` 100/100, `accounts` 1/1 ; une table sonde créée dans `pingcrm_legacy` est absente de `pingcrm_next` et de `pingcrm_template`.
- Vérification réelle : PHP (`127.0.0.1:8001`) répond `200` sur `/login` et sa configuration pointe `pingcrm_legacy` ; Laravel Rust (`127.0.0.1:8002`) répond `200` sur `GET /` avec un header signé et `401` avec une signature falsifiée, avec `DATABASE_URL=postgres://.../pingcrm_next`.
- PHP tourne dans un second conteneur issu de l'image `futago-legacy` avec `APP_ENV=futago-legacy`, qui charge `apps/legacy/.env.futago-legacy` (copie de `.env` avec `DB_DATABASE` remplacé) dans `artisan serve` et ses workers. Cela évite de modifier `.env` et contourne le filtrage des variables d'environnement par `artisan serve`.
- `env reset` recrée les copies puis redémarre les deux apps. Sans redémarrage, la première requête Rust après un `DROP DATABASE ... FORCE` a renvoyé un `500` transitoire (`terminating connection due to administrator command`) car le pool SQLx gardait une connexion terminée ; après redémarrage, la requête immédiate répond `200`.
- Limites : `env check` compare des comptes de lignes, pas une empreinte complète ; les noms de bases sont fixes ; le template n'est pas rafraîchi quand le seed change (`FUTAGO_ENV_REFRESH_TEMPLATE=1` pour le refaire) ; les apps sont détachées et non supervisées ; le coût du premier démarrage Rust reste ~30 s.
- Bug corrigé pendant l'implémentation : le `kill` de `sh` (dash) rejette `--`, donc l'ancien processus Rust n'était pas arrêté ; l'arrêt utilise maintenant le binaire `kill` et vérifie l'état de l'enfant avant la sonde HTTP.

## Step 5 — Première écriture : `POST /contacts`

- `POST /contacts` est enregistré dans le routeur web. `StoreContactInput` porte les champs de Ping CRM, leurs longueurs et la validation d'email; une règle de validation personnalisée vérifie que l'organisation appartient au compte de l'utilisateur signé. La création utilise `Contact`, `PingCrmUser` et les modèles déjà présents; elle redirige vers `/contacts` avec le flash `success`.
- Le middleware Inertia transforme les erreurs de session du formulaire par défaut en une map champ → premier message, comme Laravel PHP. Cela corrige aussi `props.errors` pour les autres pages Rust après une validation échouée.
- Vérification réelle le 5 décembre 2026 : `env reset` a recréé les deux copies en `0,54 s`; PHP était prêt en `0,41 s` et Rust en `0,42 s` (application déjà compilée). PHP tournait dans Docker sur `8001`, Postgres sur `5432`, Rust sur `8002`. `env check` avait confirmé `users` 6/6, `contacts` 100/100, `organizations` 100/100 et `accounts` 1/1, avec isolation de la table sonde.
- `bash scripts/contact-parity.sh` a connecté les utilisateurs `1` et `2` par le vrai formulaire PHP et signé leurs identités pour Rust. Pour chacun, un POST cross-site sans jeton CSRF a répondu `419` dans les deux apps sans écriture; le formulaire invalide (prénom vide, email invalide, organisation inexistante) a répondu `302` vers `/contacts/create`, avec les mêmes erreurs `first_name`, `email` et `organization_id`, sans écriture; le formulaire valide a répondu `302` vers `/contacts`, avec le même flash de succès. Les contacts sont passés de `100` à `101`, puis `102` dans chaque base; les lignes `101` et `102` correspondaient sur tous les champs comparés, y compris `account_id=1` et `organization_id=1`. Les horodatages générés sont exclus du diff.
- Le cas négatif a remplacé temporairement `first_name: input.first_name` par une mauvaise valeur dérivée de `last_name`; le script a échoué et signalé deux mismatches de ligne, un par utilisateur, alors que les réponses et comptes de lignes restaient égaux. Le mapping correct a été restauré, les bases réinitialisées et le replay final a réussi.
- Vérifications : `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check` et `cargo test --workspace` passent (78 tests). Dans `apps/next`, le formatage, Clippy avec `-D warnings` et `cargo test` passent également (13 tests). Le script de parité a terminé sans mismatch.
- Décision/coût : oui, la parité d'écriture fonctionne pour cette route. Le coût d'implémentation est un handler, ses règles de validation et de tenant, l'exposition des erreurs Inertia, les tests et un harnais de replay HTTP/SQL; aucune durée d'ingénierie ni latence par requête n'a été mesurée.
- À suivre : les deux comptes semés appartiennent au même compte; le rejet d'une organisation d'un autre compte est appliqué par la requête mais n'est pas exercé avec un second tenant. Le diff exclut `created_at`/`updated_at`; le script est spécifique à Ping CRM et ajoute deux contacts dans chaque copie, donc exécuter `env reset` avant chaque replay.

## Step 6 — Readiness par couverture et rollback

- `ready` n'est plus un simple seuil de streak. Le store le recalcule à chaque lecture à partir de la série de correspondances consécutives depuis le dernier mismatch, en appliquant la configuration active. Les anciennes lignes SQLite migrées ont `representation='other'`, aucun utilisateur et une query vide : elles ne peuvent pas satisfaire artificiellement les nouveaux critères. Les changements de seuil sont donc visibles sans recalcul destructif.
- Seuils par défaut (`futago.toml`) : 200 matches consécutifs, deux utilisateurs issus de `X-Futago-Identity` signé, un GET HTML, un GET Inertia, deux formes de query et une fenêtre d'au moins 60 s. Une représentation n'est attribuée qu'à un GET : `X-Inertia: true` donne Inertia, `Accept: text/html` donne HTML; `HEAD` et JSON comptent comme `other`. La forme de query est l'ensemble trié des noms de paramètres distincts, sans leurs valeurs.
- En mode `rust`, le client reçoit Rust tandis que PHP est demandé en miroir inverse. Cette comparaison utilise le même sémaphore borné; si aucun slot n'est libre, le miroir est abandonné et compté, mais la requête Rust continue. Les statuts Rust `>=500` et les erreurs/expirations de transport alimentent la fenêtre glissante; les 4xx ne sont pas des erreurs de rollback. Par défaut, au moins 5 échantillons parmi les 20 derniers avec un taux d'échec d'au moins 50 % enregistrent un rollback persistant. La requête au seuil est servie par PHP et les suivantes vont directement à PHP, même si `futago.toml` reste en mode `rust`; `report` affiche `legacy*` et le motif. Une commande `set-mode` qui change le mode ou réapplique `rust` efface cet état.
- Tests : 200 requêtes identiques restent non prêtes; des métadonnées avec deux utilisateurs, HTML/Inertia, deux queries et 60 s rendent le test store prêt; le même store devient non prêt quand `ready_threshold` augmente. Une base de l'ancien schéma est migrée. L'intégration proxy avec fenêtre de 4, minimum 2 et seuil 50 % provoque le rollback au second 500, sert PHP sur cette requête et les suivantes, et conserve le motif. La couverture des classifications HTML/Inertia/query et les validations de configuration sont également testées.
- Run réel isolé (`target/phase6-live`, Ping CRM `:8000`, Postgres `:5432`, Laravel Rust `:8092`, proxy `:8081`) : `scripts/traffic.sh` exécuté 34 fois, avec 2 s de pause entre passages. Chaque passage fournit six requêtes sur `GET|HEAD /` : les deux utilisateurs, HTML, Inertia et deux formes de query. Avant le test Rust, le rapport comptait 204/204 matches, streak 204, `ready=yes`, `dropped=0`; latences observées p50/p95 PHP `18.2/23.2 ms`, Rust `4.5/6.4 ms`. C'est un scénario local séquentiel, pas un benchmark.
- Test live de reverse shadow : `set-mode 'GET|HEAD /' rust` a été accepté sans `--force`; la première requête Inertia a répondu `200`, la seconde `401` côté Rust pendant que PHP était demandé en miroir. Le résultat final du store isolé est 206 comparaisons, 205 matches (99,5 %), streak 0; la config temporaire a été remise en `shadow`. Le `401` n'étant pas un 5xx, le rollback automatique n'est pas déclenché. Cela reproduit la lecture de session potentiellement partielle/non signée quand PHP réécrit le fichier de session; le script de trafic complet est à exécuter en `shadow` jusqu'à résolution de cette course.
- Documentation utilisateur, configuration des seuils, sortie `report`, script de trafic et comportement `set-mode` mis à jour dans les fichiers listés dans le Handoff du `PLAN.md`.
- `kekkai check` : les 10 fichiers modifiés sont dans le scope déclaré; contrôle terminé avec succès. Le seul élargissement autorisé concerne `scripts/traffic.sh` et son motif est visible dans le scope.

## Step 7 — Corpus de trafic et held-out

- `futago corpus` produit des enregistrements JSONL avec identifiant déterministe, route, méthode, cible, en-têtes autorisés, corps, utilisateur signé éventuel, provenances et split. Les routes phpgraph sont complétées par les motifs de la configuration active : 27 routes proviennent du graphe, cinq routes système sont uniquement dans `futago.toml`, soit 32 routes configurées couvertes. Chaque route a au moins un exemple train et un held-out; les exemples supplémentaires sont affectés de façon déterministe par empreinte de requête.
- Les entrées viennent des appels littéraux trouvés dans les tests PHP Feature, de `scripts/traffic.sh`, de cas invalides formés à partir des règles `required` des FormRequest reliées par phpgraph, et de fichiers HAR optionnels (`--har`, répétable). La génération a trouvé 8 origines de tests PHP, 3 du harnais trafic et 2 cas FormRequest. Les comptes de provenance peuvent se chevaucher après déduplication. Les secrets/cookies et en-têtes non allowlistés sont omis; les champs sensibles connus des corps/query sont supprimés, les corps multipart ne sont pas conservés et les corps HAR de plus de 64 Kio sont rejetés.
- Les artefacts sont `.futago/corpus/manifest.json`, `train.jsonl` et `held-out.jsonl`; le répertoire est local et ignoré par Git. `futago replay` lit held-out par défaut, précharge séparément les cookies/jetons CSRF de chaque upstream, signe les identités lorsqu'elles sont présentes et persiste les résultats dans `.futago/comparisons.sqlite`. Les écritures HAR/tests sont ignorées sauf `--allow-writes`; les deux routes de mutation Ignition restent toujours bloquées.
- Mesure réelle (2026-12-06, Ping CRM Docker `:8000`, Postgres `:5432`, Laravel Rust `:8093`; `:8080` était réservé) : 71 requêtes dédupliquées, dont 37 train et 34 held-out, sur les 32 routes. Le replay a envoyé 32 enregistrements aux deux applications, ignoré les deux POST Ignition, enregistré 3 correspondances et 29 divergences, sans erreur d'upstream. Les résultats se trouvent dans le store SQLite local; ils ne sont pas un score de parité classé par comportement.
- Vérification : `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check` et `cargo test --workspace` passent (94 tests). Les suites ciblées CLI/proxy passent également. Aucun fichier `apps/next` n'a été modifié; `cargo test` dans `apps/next` n'était donc pas requis. La commande disponible `kekkai check` passe pour les 10 fichiers modifiés suivis par Git; le scope couvre aussi les artefacts locaux ignorés. Le scope a été déclaré après les premiers changements, et non avant eux.
- Décisions : le split est stable et route par route afin que le générateur futur puisse consommer uniquement `train.jsonl`; le replay sélectionne held-out par défaut. Les paramètres de query sont conservés sauf champs sensibles connus. Les routes Ignition d'exécution/mise à jour de configuration sont dans le corpus pour la couverture, mais ne sont jamais exécutées.
- Limites : aucun HAR réel n'a été fourni pendant cette mesure; son parseur et la redaction sont couverts par tests unitaires, mais pas par une capture de bout en bout. L'extracteur des tests PHP ne prend que les chemins littéraux. Les 29 divergences n'ont pas encore été classées par comportement; seul `GET /` est porté côté Rust, ce qui explique que le replay ne prouve pas une parité générale.

## Step 8 — Inventaire comportemental et score

- `futago score` construit son inventaire à partir des 27 routes phpgraph, de leurs alias/handlers et des méthodes `resolveRouteBinding` des modèles `Contact`, `Organization` et `User`. Des règles Ping CRM vérifiées dans les routes, FormRequest et contrôleurs complètent les faits absents du graphe : middleware auth/guest, filtres `search`/`trashed`/`role`, validations, erreurs de binding `404`, login/throttling, garde du compte démo et image manquante. Les cinq routes système connues uniquement de `futago.toml` apparaissent dans le rapport mais n'entrent pas dans le dénominateur comportemental.
- `futago replay` conserve désormais un JSONL par split (`held-out-results.jsonl`, `train-results.jsonl`) contenant l'identifiant, la route, le split, les statuts PHP/Rust, la parité, les motifs de skip et uniquement les chemins de différences, pas les valeurs des réponses. Le score exige une correspondance un-à-un exacte entre IDs du held-out courant et résultats, vérifie route/split et exclut les requêtes skipées de la parité.
- Mesure réelle (2026-12-06, Ping CRM Docker `:8000`, Postgres `:5432`, Laravel Rust `:8093`) : 34 enregistrements held-out, 32 comparaisons, 2 mutations Ignition bloquées, 3 réponses identiques et 29 divergentes, sans erreur d'upstream. La parité du corpus complet est `3/32` (`9,4 %`); la parité des seules routes Ping CRM reliées par phpgraph est `2/29` (`6,9 %`), car le GET `/up` hors graphe correspond.
- La couverture comportementale est `68/139` (`48,9 %`). Le rapport donne les comportements non exercés par route; il s'agit d'une couverture par probes et réponses PHP, pas d'une instrumentation de branches. Pour les 29 divergences des routes Ping CRM, les chemins de diff se classent en 18 catégories statut HTTP, 17 corps/props et 5 en-têtes; les catégories se chevauchent sur certaines réponses.
- Aucune classe `*Policy` n'est présente dans le graphe, et `LoginRequest::authorize()` ne refuse pas la requête : aucun chemin de refus `403` de policy n'a été ajouté au dénominateur. Le serveur bento local confirme Laravel Rust `0.2.0`; sa documentation décrit le binding manquant comme `404` et un refus explicite `authorize` comme `403`, ce qui distingue les deux cas sans conclure que Ping CRM PHP possède une policy.
- Vérifications : `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check` et `cargo test --workspace` passent (97 tests, dont 23 CLI). `kekkai check` passe pour les sept fichiers modifiés; tous sont dans le scope déclaré, avec un élargissement utilisateur pour `corpus.rs` et les résultats JSONL. En live, `/login` de PHP répond `200`, Postgres accepte les connexions; Rust `:8093` répond `401` à un GET sans identité, puis le replay signé termine sans erreur d'upstream. Aucun fichier `apps/next` n'a été modifié.

## API Laravel Rust manquantes ou instables

L'API `Middleware::version` documentée permet de fixer la version Inertia envoyée par Rust. Depuis le Step 3, Rust calcule le MD5 du manifeste PHP et `FUTAGO_INERTIA_VERSION` n'est plus utilisé. Aucun blocage d'API n'a empêché le premier portage, mais le décalage bento `0.1.4`/framework `0.2.0` reste un risque de documentation.

## Mesures observées : latences et mémoire

Aucune mesure mémoire n'a été prise; la seule mesure de charge est celle du Step 2 (`oha`, 30 s à 50 req/s, voir plus haut). En Phase 6, les six comparaisons initiales ont affiché legacy p50/p95 `18.6/27.9 ms` et Rust `6.6/53.1 ms`, avec deux écarts HTML. En Phase 7, les 200 comparaisons séquentielles ont affiché legacy `18.0/23.5 ms` et Rust `4.1/6.1 ms`. Les deux séries sont des mesures locales de scénario, pas des benchmarks et n'autorisent aucune conclusion de performance.

## Notes d'environnement

- Le build PHP a nécessité le réseau hôte pour que `apt` résolve `deb.debian.org`; le build Docker isolé échouait à résoudre ce nom dans l'environnement de développement.
- Le runtime PHP/Composer destiné à Ping CRM est dans Docker. Laravel CLI et Node sont installés sur l'hôte, mais PHP/Composer hôte ne sont pas utilisés comme runtime de Ping CRM.