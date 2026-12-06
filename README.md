# Futago

Futago est un spike pour vérifier progressivement la parité entre une application Laravel PHP et son portage Laravel Rust : le proxy sert PHP en mode `shadow` et compare en arrière-plan les réponses Rust. Les Phases 0 à 7 ont préparé l'environnement, implémenté `futago-diff`, installé Ping CRM, ajouté `futago-graph` avec `futago plan`, construit le proxy shadow, porté les premières routes et validé le trafic réel. Les Steps 6 à 9 du plan courant ajoutent la readiness et le rollback, le corpus held-out, le score de parité et de couverture comportementale, puis l'estimation de faisabilité avant génération.

## État du spike

| Phase | État |
|---|---|
| 0 — Environnement | Terminée : outils, workspace Rust, PostgreSQL et image PHP vérifiés |
| 1 — `futago-diff` | Terminée : comparateur de réponses JSON/Inertia/HTML et tests unitaires/propriétés |
| 2 — Ping CRM et phpgraph | Terminée : Ping CRM épinglée, opérationnelle sur Postgres, graphe généré et schéma documenté |
| 3 — Graphe et `futago plan` | Terminée : graphe phpgraph lu et routes ordonnées avec score explicable |
| 4 — Proxy shadow | Terminée : routage legacy/Rust, comparaison shadow bornée, SQLite, health et métriques |
| 5 — Laravel Rust, première route | Terminée : `GET /` répond avec les mêmes props Inertia que Ping CRM via une identité signée |
| 6 — CLI et trafic | Terminée : `report`, `diff`, `set-mode` et scénario multi-utilisateur GET/HEAD |
| 7 — Démo | Terminée : parité réelle `GET /` à 100 % sur 200 comparaisons, état `ready`, bascule à chaud en mode `rust` vérifiée |
| Step 6 — Readiness et rollback | Terminée : couverture multi-utilisateur/HTML/Inertia/query/temps, miroir PHP en mode `rust` et retour automatique en `legacy` |
| Step 7 — Corpus avec held-out | Terminée : corpus local couvrant 32 routes configurées, splits train/held-out et replay comparatif |
| Step 8 — Inventaire comportemental | Terminée : parité held-out globale `9,4 %`, couverture comportementale `48,9 %`, détail par route |
| Step 9 — Faisabilité de portage | Terminée : 27 routes évaluées, 26 estimées portables (`96,3 %`), traitement d'image Glide bloqué |
| Step 11 — Conventions Laravel Rust | Vérifiées par `kekkai check` : refus d'une réponse texte brute, `apps/next` conforme; `check_changes` indisponible |
| Step 13 — Bout en bout | En cours : `Host` partagé, URL Inertia normalisée, erreurs Laravel `minimal`; 10 pages en plus du dashboard portées; `POST /login`/`DELETE /logout` gardées sur PHP; parité held-out `80,0 %` (`24/30`), Ping CRM `85,2 %` (`23/27`), couverture `48,9 %` (`68/139`); dépense connue `9,48 $` plus le coût inconnu d'un run interrompu (`2,796952 $` pour les quatre ports approuvés); `futago port` refuse un arbre sale et stoppe les retries sur une limite d'utilisation. 11 routes portables restent à porter. Ouverts : le prompt doit exécuter `vp check --fix` et le scope doit être dérivé du nom de composant Inertia. |

## Prérequis observés

| Outil | Version / emplacement d'exécution |
|---|---|
| Rust, Cargo, Clippy, rustfmt | `1.100.0`, via `~/.cargo/bin` |
| Docker / Compose | `28.1.1` / `v2.35.1` |
| Git | `2.34.1` |
| Laravel CLI | `0.5.0` |
| Node.js / npm | `v26.14.0` (LTS Lithium) / `11.21.3`, Node installé avec nvm |
| PHP / Composer | `8.3.37` / `2.10.3`, dans l'image Docker `legacy` (`pdo_pgsql`, `gd`, `exif` activés) |
| phpgraph | `2.5.0` |
| Kekkai | `0.1.0` |
| bento-mcp / Laravel Rust | `0.2.0` / `0.2.0`; le `KIT_VERSION.md` public de bento cible encore `0.1.4` |
| oha / k6 | `1.17.0` / `v2.4.0` |

Les outils de l'hôte sont installés dans `~/.cargo/bin`, `~/.local/bin`, `~/.laravel/bin` et nvm. Si une nouvelle session ne charge pas ces chemins, exécuter :

```sh
export PATH="$HOME/.local/bin:$PATH"
source "$HOME/.cargo/env"
source "$HOME/.config/laravel-cli/env.sh"
source "$HOME/.nvm/nvm.sh"
nvm use default
```

Le PHP de Ping CRM reste dans Docker; le Laravel CLI et Node sont installés sur l'hôte pour les phases ultérieures. Aucun PHP ni Composer hôte n'est requis.

## Vérifier et démarrer l'environnement

Construire d'abord l'image PHP, puis lancer le contrôle complet des prérequis :

```sh
docker compose --profile legacy build legacy
scripts/check-prereqs.sh
```

Démarrer PostgreSQL partagé et vérifier qu'il accepte les connexions :

```sh
docker compose up -d postgres
docker compose exec -T postgres sh -c 'pg_isready -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Le résultat attendu est `accepting connections`. PostgreSQL utilise un volume nommé; le port hôte par défaut est `5432` et peut être changé dans `.env` avec `FUTAGO_PG_PORT`. L'utilisateur, le mot de passe et la base par défaut sont `pingcrm`; `POSTGRES_USER` et `POSTGRES_PASSWORD` peuvent également être définis dans `.env` pour le développement local.

Le service `legacy` est derrière le profil `legacy` et monte `apps/legacy` sur `/var/www/html`. Le build utilise le réseau hôte pour les commandes `apt` : le réseau BuildKit isolé de l'environnement de développement ne résolvait pas `deb.debian.org`.

## Legacy : Ping CRM et phpgraph

À la racine du dépôt, initialiser Ping CRM et démarrer son service :

```sh
scripts/setup-legacy.sh
```

Le script clone `inertiajs/pingcrm` au commit `59c77d038f47758417119c28d840025caa9aac6d` dans `apps/legacy`, configure l'accès à Postgres, installe Composer/npm, génère la clé Laravel, migre et peuple la base, construit les assets Vite, puis démarre `legacy` sur <http://localhost:8000>. Le script charge nvm depuis `~/.nvm/nvm.sh` si npm n'est pas déjà dans le `PATH`.

> **Attention :** la commande `migrate:fresh --seed` réinitialise toutes les tables de la base `pingcrm`. Utiliser cette commande uniquement avec la base locale dédiée au spike.

La base partagée est accessible depuis le conteneur PHP sous le nom d'hôte `postgres`. Le lancement de Postgres et son contrôle restent disponibles séparément :

```sh
docker compose up -d postgres
docker compose exec -T postgres sh -c 'pg_isready -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Pour régénérer le graphe :

```sh
phpgraph build apps/legacy -o apps/legacy/phpgraph-out
```

Le résultat est ignoré avec le checkout imbriqué de Ping CRM. Le fichier [`docs/phpgraph-graph-schema.md`](docs/phpgraph-graph-schema.md) décrit le schéma `graph.json` observé. La configuration MCP Claude générée est dans `.mcp.json`; elle contient les chemins absolus de cette machine et doit être régénérée avec `phpgraph mcp-config claude -p apps/legacy` après un déplacement ou un nouveau clone du dépôt.

Après l'initialisation, l'interface est disponible à <http://localhost:8000>; le compte de démonstration semé par Ping CRM est `johndoe@example.com` / `secret`.

## Ordre de migration : `futago plan`

Depuis la racine du dépôt, afficher l'ordre calculé à partir du graphe phpgraph :

```sh
cargo run -p futago-cli -- plan
```

La commande lit `apps/legacy/phpgraph-out/graph.json`. Si le fichier est absent ou plus ancien que le dernier fichier PHP détecté sous `apps/legacy`, elle lance `phpgraph build apps/legacy -o apps/legacy/phpgraph-out` avant de calculer le plan. Chaque route affiche son handler, les méthodes atteignables par les arêtes `calls`, les modèles touchés, les dépendances, le score et les raisons de classement en écriture.

Le score est volontairement explicable : nombre de cibles de dépendances non-modèles distinctes + deux points par modèle touché. Les routes autres que `GET`/`HEAD` sont classées comme écritures et placées après toutes les routes en lecture; des noms de méthodes d'écriture reconnus constituent un signal supplémentaire. Cette détection est heuristique : les méthodes appelées ne sont suivies que lorsque phpgraph fournit un nœud de méthode, et les écritures cachées derrière des appels non résolus ou inconnus peuvent ne pas être détectées. L'ordre observé pour Ping CRM et le détail des heuristiques sont consignés dans [`FINDINGS.md`](FINDINGS.md).

## Faisabilité de portage : `futago assess` (Step 9)

Avant de générer un portage, évaluer les routes à partir de Ping CRM, de phpgraph, de `composer.json` et des capacités documentées par bento pour la version `laravel-rust` verrouillée :

```sh
cargo run -p futago-cli -- assess apps/legacy
```

La commande actualise le graphe phpgraph s'il est absent ou plus ancien que les sources PHP. Elle classe chaque route avec son handler et une raison; un package d'exécution non catalogué ou explicitement incompatible bloque prudemment les routes, tandis que les dépendances `require-dev` sont exclues. Les appels SQL bruts reconnus dans les fichiers liés au handler et le traitement d'images Glide sont signalés comme blocages. Les autres routes sont des estimations de portabilité, pas des preuves de parité : l'authentification entre les deux runtimes, les bindings personnalisés et les filtres de soft-delete restent à adapter et à vérifier. Sur Ping CRM, le rapport évalué dans le Step 9 compte 26 routes portables sur 27 (`96,3 %`); `GET /img/{path}` est bloquée faute d'équivalent Glide documenté. Les détails et limites figurent dans [`FINDINGS.md`](FINDINGS.md).

## Conventions de l'application Laravel Rust (Step 11)

`kekkai check` lance `scripts/check-next-conventions.py` sur les sources de `apps/next`. Les routes câblent les handlers sans accéder directement aux modèles; les handlers peuvent dépendre des modèles et policies, tandis que ces derniers ne dépendent pas de la couche HTTP. Les modules utilisent `snake_case`; les actions publiques des handlers utilisent les noms CRUD `index`, `show`, `create`, `store`, `edit`, `update`, `destroy` ou `restore`.

Le contrôle interdit dans les handlers les extracteurs Axum `Path<T>`, les créations Eloquent `Model::create`, les chaînes `.where()`, les requêtes SQLx brutes et les implémentations `todo!`/`unimplemented!`. Une réponse texte brute ou un corps JSON construit en ligne est également refusé : utiliser une page Inertia, une redirection ou un DTO typé. Les chaînes de contrat du framework (composant Inertia, chemin de redirection et clés/messages flash) restent autorisées. Ce contrôle statique par motifs complète les tests et la compilation; il ne remplace pas une analyse Rust syntaxique.

Dans cette installation, `kekkai check_changes` n'existe pas; `kekkai check` est la commande disponible et exécute le contrôle configuré. Les cas synthétiques du checker peuvent être validés avec `python3 scripts/check-next-conventions.py --self-test`.

## Boucle de portage de routes (Step 12)

`futago port <route>` charge le graphe phpgraph, déclare le scope Kekkai correspondant et lance Claude Code avec les contextes MCP phpgraph et bento. Le générateur effectue au plus trois tentatives, vérifie les tests et les conventions Laravel Rust, puis marque la route pour revue humaine; il ne commit pas. Les blocages de permissions ou de scope arrêtent les tentatives immédiatement.

La commande peut déclencher des appels LLM payants : demander l'autorisation avant de l'exécuter. Son coût et le dernier diff sont conservés par exécution sous `.futago/ports/` dans des fichiers horodatés `.json` et `.diff`; un échec au plafond laisse ces artefacts disponibles.

Les tests de `apps/next` rafraîchissent leur base. Fournir une base PostgreSQL dédiée, dont le nom contient `test`; ne jamais utiliser la base partagée `pingcrm` :

```sh
export FUTAGO_TEST_DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/futago_test'
cargo run -p futago-cli -- port 'GET /contacts'
```

La vérification du nom par la commande ne garantit pas à elle seule l'isolation : l'URL doit réellement pointer vers une base jetable distincte. La route `GET /contacts` reste en mode `legacy` dans `futago.toml` jusqu'à une validation de parité ultérieure.

## Proxy : modes legacy, shadow et rust

La configuration initiale est dans [`futago.toml`](futago.toml). Démarrer d'abord Ping CRM, puis lancer le proxy à la racine du dépôt :

```sh
cargo run -p futago-proxy
```

Par défaut, le proxy écoute sur `127.0.0.1:8081`, lit `futago.toml` et stocke les comparaisons dans `.futago/comparisons.sqlite`. `FUTAGO_BIND` change l'adresse d'écoute et `FUTAGO_CONFIG` le fichier de configuration. Le fichier est relu toutes les 500 ms; une configuration invalide est journalisée et la dernière configuration valide reste active.

Les routes non déclarées et toutes les méthodes autres que `GET`/`HEAD` sont servies uniquement par PHP. Une route `shadow` envoie la requête (cookies et en-têtes compris) à PHP et à Rust en même temps, renvoie la réponse PHP au client et termine la comparaison en arrière-plan. Au plus `shadow.channel_capacity` comparaisons sont en cours (valeur lue au démarrage); au-delà, la copie est abandonnée et comptée sans attendre. Une requête ou une réponse PHP plus grande que `shadow.max_body_bytes` (1 Mio par défaut) passe sans comparaison et est comptée dans `futago_shadow_oversize_total`. Les routes `legacy` et `rust` transmettent les corps en streaming, sans les bufferiser. Une route `rust` déclarée sert la réponse Rust, sans basculer les méthodes d'écriture vers Rust.

Les endpoints locaux `GET /_futago/health` (état de SQLite) et `GET /_futago/metrics` (Prometheus) ne sont pas transmis aux upstreams. Les résultats détaillés sont enregistrés dans `comparisons`; `route_stats` conserve les compteurs, la série consécutive et le motif d'un éventuel rollback. `ready` est recalculé avec la configuration active et exige, par défaut, 200 correspondances consécutives, deux utilisateurs signés, un GET HTML, un GET Inertia, deux formes de query et une fenêtre d'au moins 60 s. Les compteurs de copies abandonnées sont visibles immédiatement dans les métriques et écrits périodiquement dans SQLite; les compteurs de corps trop gros restent en mémoire (métriques seulement).

Les routes initiales shadow sont `GET|HEAD /` et `GET|HEAD /login`, premières du plan approuvé. `GET|HEAD /` est portée; `GET|HEAD /login` ne l'est pas encore et produira un écart si elle est appelée en shadow. Les premiers essais Phase 6 avaient révélé un écart entre le `data-page` HTML de PHP et le `<script data-page="app">` de Rust, ainsi qu'une casse différente de `charset` dans `content-type`. En Phase 7, le diff extrait désormais les deux pages Inertia et normalise uniquement la casse insensible du type média et de `charset`; les autres paramètres et props applicatives restent stricts. Les 200 comparaisons réelles de `GET|HEAD /` ont correspondu sans copie abandonnée. Les autres chemins du scénario restent servis uniquement par PHP.

## Table de routes et version Inertia (Step 3)

`futago routes sync` reconstruit la table `[[routes]]` depuis `php artisan route:list --json` et conserve le mode des routes déjà configurées. Toutes les routes absentes de la table sont ajoutées en `legacy`; une route qui n'existe plus chez Laravel est retirée. La commande utilise PHP sur l'hôte s'il est disponible, sinon `docker compose exec -T legacy php artisan route:list --json` :

```sh
cargo run -p futago-cli -- routes sync
```

Les motifs reprennent la liste de méthodes de Laravel (`GET|HEAD /`), les paramètres de binding (`/contacts/{contact}/edit`) et les paramètres optionnels (`{user?}`). Les contraintes `where` ne figurent pas dans `route:list --json` : une route comme `/img/{path}` (contrainte `.*`) n'est donc reconnue que sur un segment, et les chemins d'image plus profonds restent servis par PHP. Le mode est conservé quand un ancien motif cible le même chemin avec au moins une méthode commune, ce qui permet à `GET /` de devenir `GET|HEAD /` sans repasser en `legacy`. Les comparaisons déjà stockées sous l'ancien motif restent visibles dans `report` sous leur ancienne clé.

Côté Rust, `HandleInertiaRequests::version` calcule le même MD5 que Laravel à partir du manifeste Vite de Ping CRM (`../legacy/public/build/manifest.json` par défaut, ou `FUTAGO_LEGACY_PUBLIC`), avec la même priorité `ASSET_URL` puis `mix-manifest.json`. `FUTAGO_INERTIA_VERSION` n'est plus nécessaire : après `npm run build` dans `apps/legacy`, la version suit sans redémarrage ni variable d'environnement.

## Environnements jetables : `futago env`

`futago env up` démarre PHP et Laravel Rust sur deux copies jetables de la base seedée. La commande crée une fois une base template `pingcrm_template` à partir de `pingcrm`, recrée `pingcrm_legacy` et `pingcrm_next` par copie de template, puis lance les deux applications : PHP sur <http://127.0.0.1:8001> et Laravel Rust sur <http://127.0.0.1:8002>. Elle écrit aussi une configuration proxy `.futago/env/futago.toml` pointant vers ces ports :

```sh
cargo run -p futago-cli -- env up
FUTAGO_CONFIG=.futago/env/futago.toml cargo run -p futago-proxy
```

`GET /` côté Rust reste protégé par l'identité signée ; `env check` vérifie donc les bases sans passer par une session. Les autres commandes :

```sh
cargo run -p futago-cli -- env check   # copies identiques + isolation des écritures
cargo run -p futago-cli -- env reset   # recrée les copies et redémarre les apps
cargo run -p futago-cli -- env down    # arrête le conteneur PHP et le processus Rust
```

La création des deux copies prend moins d'une seconde ; le premier démarrage de Laravel Rust peut prendre environ 30 s s'il faut le compiler. PHP tourne dans un second conteneur `futago-legacy` avec `APP_ENV=futago-legacy` et lit `apps/legacy/.env.futago-legacy` (généré), sans modifier `.env`. Les ports se changent avec `FUTAGO_ENV_LEGACY_PORT` et `FUTAGO_ENV_NEXT_PORT` ; `FUTAGO_ENV_REFRESH_TEMPLATE=1` reconstruit le template après un nouveau seed. Les fichiers d'état et de log sont sous `.futago/env/`.

## Parité d'écriture : `POST /contacts` (Step 5)

Après `futago env up`, rejouer les mêmes formulaires sur Ping CRM et Laravel Rust :

```sh
cargo run -p futago-cli -- env reset
bash scripts/contact-parity.sh
```

Le script se connecte comme les utilisateurs semés `1` et `2`, vérifie qu'un POST cross-site sans jeton CSRF est rejeté (HTTP `419`), puis envoie des requêtes invalides et valides avec leurs jetons. Il compare les redirections, les erreurs/flash Inertia, les comptes de lignes et chaque champ de contact enregistré (hors horodatages générés). Chaque exécution ajoute deux contacts dans chacune des bases jetables; relancer `env reset` avant une nouvelle comparaison pour repartir du seed.

## Diagnostics CLI et trafic (Phase 6)

Les commandes s'exécutent depuis la racine du dépôt. `report` lit la configuration active (`FUTAGO_CONFIG`, sinon `futago.toml`) et les comparaisons persistées dans `.futago/comparisons.sqlite` :

```sh
cargo run -p futago-cli -- report
cargo run -p futago-cli -- diff 'GET|HEAD /' --last 5
cargo run -p futago-cli -- set-mode 'GET|HEAD /' shadow
```

`report` affiche le mode, le nombre de comparaisons, le taux de parité, la série consécutive, les p50/p95 de latence legacy/Rust, l'état `ready`, les copies abandonnées et les raisons de non-readiness ou de rollback. Une route configurée `rust` mais automatiquement repliée s'affiche `legacy*`. Les percentiles sont calculés par rang le plus proche à partir de toutes les comparaisons enregistrées. `diff` montre les derniers écarts (cinq par défaut), marque explicitement le fallback HTML comme dégradé et colore le statut/les valeurs dans un terminal; la couleur est désactivée si la sortie est redirigée ou si `NO_COLOR` est défini. `set-mode` modifie atomiquement le mode de la route déclarée en préservant les commentaires TOML. Le passage à `rust` est refusé jusqu'à ce que tous les critères de couverture soient remplis, sauf avec `--force`; réappliquer le mode courant `rust` efface un rollback automatique. Une route marquée `keep_legacy = true` dans `futago.toml` reste sur PHP par choix de conception (aujourd'hui `POST /login` et `DELETE /logout`, car l'identité partagée vient de la session PHP) : la configuration refuse tout autre mode, `routes sync` conserve le marqueur et `futago score` l'exclut de la parité (pas de la couverture) en l'affichant à part.

Après avoir démarré Postgres, Ping CRM, Laravel Rust et le proxy comme décrit ci-dessus, générer un scénario court avec deux utilisateurs semés :

```sh
scripts/traffic.sh
# Ou : scripts/traffic.sh http://127.0.0.1:8081 johndoe@example.com:secret autre@example.com:password
```

Le script vérifie la santé du proxy, se connecte avec chaque compte par `POST /login` à travers le proxy (un cookie jar par compte), lit la version Inertia courante directement depuis PHP (`FUTAGO_LEGACY_URL`, défaut `http://127.0.0.1:8000`), puis envoie par le proxy un GET HTML sur `/`, deux GET Inertia sur `/` avec des formes de query différentes, des GET sur les listes filtrées/paginées et pages d'édition, ainsi qu'un HEAD sur `/`. Il ne fait aucune écriture. Pour collecter la readiness, garder la route en mode `shadow`; le script envoie uniquement des requêtes sûres. `FUTAGO_PROXY_URL` remplace l'adresse par défaut du proxy. Sans argument, les comptes sont `johndoe@example.com:secret` et l'utilisateur semé `2` (email lu dans Postgres, mot de passe `password` de la factory); d'autres comptes `email:password` peuvent être fournis en arguments.

## Démo complète : shadow → coverage-ready → rust (Phase 7 et Step 6)

Cette démo suppose que Postgres, Ping CRM et ses assets sont déjà préparés, et que les dépendances Rust ont été téléchargées. La configuration laisse `GET|HEAD /` en `shadow` et exige les critères de couverture documentés plus haut. Depuis la racine, lancer Laravel Rust dans un premier terminal sur un port libre (par exemple `8092` si `8080` est déjà occupé) :

```sh
cd apps/next
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' ../legacy/.env)
APP_ENV=local \
DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm' \
SESSION_DRIVER=memory \
cargo run -- serve --host 127.0.0.1 --port 8092
```

Dans un second terminal à la racine, démarrer le proxy avec le même secret :

```sh
mkdir -p .futago
sed 's|^next = "http://127.0.0.1:8080"|next = "http://127.0.0.1:8092"|' futago.toml > .futago/phase6.toml
export FUTAGO_CONFIG=.futago/phase6.toml
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' apps/legacy/.env)
cargo run -p futago-proxy
```

Dans un troisième terminal à la racine, exécuter des scénarios sûrs avec les utilisateurs semés `1` et `2`, connectés par le vrai formulaire de login. Chaque passage envoie le GET HTML, deux GET Inertia aux formes de query distinctes et un HEAD sur `/`, en plus des autres pages de lecture :

```sh
export FUTAGO_CONFIG=.futago/phase6.toml
set -e
for round in $(seq 1 100); do
    scripts/traffic.sh http://127.0.0.1:8081 >/dev/null
done
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- report
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- diff 'GET|HEAD /' --last 5
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- set-mode 'GET|HEAD /' rust
```

Le basculement est refusé tant que `report` n'indique pas `ready=yes`; ne pas utiliser `--force` pour la démo. Après le basculement, valider une requête isolée; le script de trafic complet est à exécuter en `shadow`, car le miroir PHP asynchrone en mode `rust` peut chevaucher la lecture du fichier de session. Pour réinitialiser la démo, exécuter `cargo run -p futago-cli -- set-mode 'GET|HEAD /' shadow`. La mesure historique Phase 7 de 200/200 correspondances et `ready=yes` utilisait le critère précédent (streak seul); Step 6 exige désormais également la diversité et la fenêtre temporelle, donc cette ancienne mesure ne valide pas les nouveaux critères. Les latences historiques restent un scénario local, pas un test de charge ni une conclusion de performance.

## Corpus de trafic avec held-out (Step 7)

Depuis la racine du dépôt, générer le corpus Ping CRM :

```sh
cargo run -p futago-cli -- corpus
# Des captures HAR peuvent être ajoutées, y compris plusieurs fichiers :
cargo run -p futago-cli -- corpus --har captures/pingcrm.har --output-dir .futago/corpus
```

La commande croise les routes phpgraph avec la table `[[routes]]` de la configuration active, extrait les appels HTTP littéraux des tests PHP et de `scripts/traffic.sh`, puis ajoute des cas invalides depuis les règles `required` des FormRequest reconnues. Chaque route reçoit au moins un exemple train et un held-out; l'affectation est déterministe. Les fichiers `manifest.json`, `train.jsonl` et `held-out.jsonl` sont générés sous `.futago/corpus/` (données locales ignorées par Git). Les en-têtes d'authentification/cookies, les paramètres sensibles connus et les champs de formulaire sensibles ne sont pas conservés dans les captures; les corps multipart et les corps HAR dépassant 64 Kio sont omis. Les appels PHP à arguments dynamiques ne sont pas extraits.

Le replay utilise held-out par défaut, ne suit pas les redirections, signe l'identité avec `FUTAGO_IDENTITY_SECRET` (ou la valeur locale de `apps/legacy/.env`) et ajoute les comparaisons à `.futago/comparisons.sqlite`. Il écrit aussi `.futago/corpus/held-out-results.jsonl`, corrélé aux identifiants stables du corpus, pour isoler le score du trafic shadow sans rapport :

```sh
cargo run -p futago-cli -- replay \
  --split held-out \
  --legacy-url http://127.0.0.1:8000 \
  --next-url http://127.0.0.1:8093
cargo run -p futago-cli -- score
```

Côté Rust, l'`url` de la page Inertia est reconstruite comme `Request::fullUrl()` de Laravel : slash final retiré, clés de query triées et réencodées en RFC 3986 (`normalizeQueryString` de Symfony). `/contacts?search=a&trashed=with&page=2` donne donc `/contacts?page=2&search=a&trashed=with` des deux côtés.

Le replay envoie aux deux apps le même en-tête `Host` (celui de l'URL legacy), et le proxy transmet le `Host` du client aux deux upstreams : les URL absolues de pagination et de redirection sont donc comparables. Les URL peuvent être omises pour reprendre les upstreams de la configuration active. Les écritures importées de HAR ou de tests PHP sont ignorées par défaut; `--allow-writes` ne doit être utilisé qu'avec des bases isolées. Les mutations Laravel Ignition (`POST /_ignition/execute-solution` et `POST /_ignition/update-config`) restent bloquées même avec cette option. Première mesure du 6 décembre 2026 : 32 routes, 37 exemples train et 34 held-out; 32 exemples held-out ont été envoyés aux deux apps, deux mutations Ignition ont été ignorées, avec 3 réponses correspondantes, 29 divergentes et aucune erreur de transport.

## Score de parité et couverture comportementale (Step 8)

Après `replay --split held-out`, lancer `cargo run -p futago-cli -- score`. La commande vérifie que chaque identifiant du fichier held-out courant a exactement un résultat du même split et de la même route; elle refuse donc un score fondé sur un replay absent, incomplet ou obsolète. Relancer le replay après chaque régénération du corpus.

Le score du 6 décembre 2026 est de `3/32` (`9,4 %`) pour tous les enregistrements held-out comparés, dont `2/29` (`6,9 %`) sur les seules routes Ping CRM reliées par phpgraph. Deux mutations Ignition sont exclues des comparaisons. La couverture comportementale est `68/139` (`48,9 %`) sur les 27 routes phpgraph; la sortie donne les comportements non exercés de chaque route, sa parité et les catégories de divergence. Les catégories (statut HTTP, corps/props, en-têtes) peuvent se chevaucher pour une même réponse.

Le dénominateur combine les routes, handlers et méthodes de binding du graphe phpgraph avec les comportements Ping CRM vérifiés dans les contrôleurs et les routes : middleware auth/guest, validations, filtres de listes, binding existant/manquant (`404`), branches de login et garde du compte démo. La couverture est fondée sur les probes held-out et les réponses PHP, pas sur une instrumentation des lignes ou branches. Aucune classe de policy n'a été trouvée dans le graphe et `LoginRequest::authorize()` autorise toujours la requête; aucun chemin `403` de policy n'est donc inventé. Les routes système absentes du graphe sont affichées, mais exclues du dénominateur comportemental.

## Laravel Rust : première route

`apps/next` a été générée avec Laravel CLI et `--rust`. Le lockfile résout `laravel-rust` `0.2.0`; l'installation bento et ses règles ont également été initialisées pour cette version. Le `KIT_VERSION.md` du dépôt bento déclare toujours `0.1.4`; le spike continue en `0.2.0` à votre demande, donc les exemples publiés par bento peuvent ne pas être à jour.

Après avoir démarré Postgres et Ping CRM, lancer l'application Rust depuis `apps/next` :

```sh
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' ../legacy/.env)
APP_ENV=local \
DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm' \
SESSION_DRIVER=memory \
cargo run -- serve --host 127.0.0.1 --port 8080
```

Le `DATABASE_URL` pointe vers la base partagée existante; aucun schéma ni migration n'est créé côté Rust. Rust lit la version Inertia depuis le manifeste Vite de Ping CRM, donc après une reconstruction des assets PHP aucune variable ne doit être mise à jour; `FUTAGO_LEGACY_PUBLIC` permet de changer le répertoire public PHP (par défaut `../legacy/public` depuis `apps/next`). Si le port `8080` est déjà occupé, choisir un port libre et mettre à jour l'upstream `next` dans `futago.toml`.

## Identité partagée signée

Le proxy lit le cookie `laravel_session` de Ping CRM, vérifie son MAC et le déchiffre avec l'`APP_KEY` de `apps/legacy/.env` (AES-256-CBC, préfixe `CookieValuePrefix`), lit la session du driver `file` dans `apps/legacy/storage/framework/sessions` et en extrait l'utilisateur du guard `web`. Il envoie alors aux deux apps `X-Futago-Identity: v1.<user>.<unix>.<HMAC-SHA256>`, signé avec `FUTAGO_IDENTITY_SECRET`; tout header `X-Futago-Identity` envoyé par le client est retiré. La section `[identity]` de `futago.toml` donne les chemins et le nom du cookie; elle est lue au démarrage seulement.

PHP (middleware `FutagoIdentity`, patch `patches/pingcrm-futago-identity.patch`) et Rust (`src/http/identity.rs`) vérifient la signature et un âge maximal (`FUTAGO_IDENTITY_MAX_AGE`, 60 s par défaut, 5 s de décalage d'horloge toléré). Un header absent laisse PHP utiliser sa propre session; un header non signé, falsifié ou expiré donne `401` des deux côtés. `scripts/setup-legacy.sh` génère le secret dans `apps/legacy/.env` : `php artisan serve` ne transmet à ses workers que les variables de `.env`, une variable passée par Docker Compose n'y arrive pas.

Une requête `GET /` avec ce header renvoie le composant `Dashboard/Index`. La comparaison réelle a donné `200` des deux côtés et des valeurs identiques pour `component`, `url`, `errors`, `auth.user` (y compris `account`) et `flash`. Le comparateur projette l'enveloppe Inertia sur `component`, `props` et `url`, ignore la version et retire le `props.head` généré par Laravel Rust; les autres props applicatives restent comparées strictement.

## Vérifications Rust

Le toolchain est épinglé à Rust `1.100.0` avec Clippy et rustfmt. À la racine du dépôt :

```sh
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --workspace
```

## Limites actuelles

- `apps/legacy` contient le checkout Ping CRM ignoré par le dépôt; le middleware d'identité signée est versionné comme patch et réappliqué par `scripts/setup-legacy.sh`. Un checkout qui porte encore l'ancien patch `pingcrm-local-auth.patch` doit d'abord retrouver son état épinglé : `git -C apps/legacy checkout bootstrap/app.php` et supprimer `apps/legacy/app/Http/Middleware/FutagoUserHeader.php`.
- `GET /` et `GET /contacts` sont portées côté Rust; `GET /login` reste en shadow sans portage et n'est pas couverte par la parité validée. `GET /contacts` reste configurée `legacy` dans le proxy jusqu'à sa validation de parité; les autres listes et pages d'édition ne sont pas encore portées.
- Le proxy ne réplique que `GET` et `HEAD`; les écritures (`POST`, `PUT`, `PATCH`, `DELETE`) restent toujours sur PHP pour éviter les doubles effets de bord.
- L'identité vient de la session PHP via le proxy; Rust ne lit pas lui-même le cookie Laravel et ne gère que les ids utilisateur entiers du driver `file` (sérialisation PHP). Le kit bento cible toujours Laravel Rust `0.1.4`, alors que l'app validée utilise `0.2.0`.
- En mode `rust`, le client peut recevoir la réponse Rust avant que le miroir PHP ait fini de réécrire sa session. La lecture sans verrou du fichier peut alors produire un header signé absent et un `401` Rust; la piste `flock` documentée dans `FINDINGS.md` reste à traiter.
- `futago env` compare les copies par comptes de lignes, pas par une empreinte complète; les applications sont détachées et non supervisées, et le template n'est pas rafraîchi quand le seed change (`FUTAGO_ENV_REFRESH_TEMPLATE=1` pour le reconstruire).
- Seule une mesure de charge locale existe (`oha`, 30 s à 50 req/s sur `GET /`, voir `FINDINGS.md`); aucune mesure mémoire ou de performance représentative n'a été effectuée.

Les mesures exploratoires, leurs limites et les écarts observés sont consignés dans [`FINDINGS.md`](FINDINGS.md). La démo complète est reproductible en moins de cinq minutes lorsque les services et dépendances sont déjà préparés; le premier setup n'est pas inclus dans ce temps.