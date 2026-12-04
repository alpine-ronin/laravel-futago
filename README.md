# Futago

Futago est un spike pour vérifier progressivement la parité entre une application Laravel PHP et son portage Laravel Rust : le proxy sert PHP en mode `shadow` et compare en arrière-plan les réponses Rust. Les Phases 0 à 5 ont préparé l'environnement, implémenté `futago-diff`, installé Ping CRM, ajouté `futago-graph` avec `futago plan`, construit le proxy shadow et porté la première route Laravel Rust.

## État du spike

| Phase | État |
|---|---|
| 0 — Environnement | Terminée : outils, workspace Rust, PostgreSQL et image PHP vérifiés |
| 1 — `futago-diff` | Terminée : comparateur de réponses JSON/Inertia/HTML et tests unitaires/propriétés |
| 2 — Ping CRM et phpgraph | Terminée : Ping CRM épinglée, opérationnelle sur Postgres, graphe généré et schéma documenté |
| 3 — Graphe et `futago plan` | Terminée : graphe phpgraph lu et routes ordonnées avec score explicable |
| 4 — Proxy shadow | Terminée : routage legacy/Rust, comparaison shadow bornée, SQLite, health et métriques |
| 5 — Laravel Rust, première route | Terminée : `GET /` répond avec les mêmes props Inertia que Ping CRM via le header de test local |
| 6–7 — CLI, trafic et démo | À faire |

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

## Proxy : modes legacy, shadow et rust

La configuration initiale est dans [`futago.toml`](futago.toml). Démarrer d'abord Ping CRM, puis lancer le proxy à la racine du dépôt :

```sh
cargo run -p futago-proxy
```

Par défaut, le proxy écoute sur `127.0.0.1:8081`, lit `futago.toml` et stocke les comparaisons dans `.futago/comparisons.sqlite`. `FUTAGO_BIND` change l'adresse d'écoute et `FUTAGO_CONFIG` le fichier de configuration. Le fichier est relu toutes les 500 ms; une configuration invalide est journalisée et la dernière configuration valide reste active.

Les routes non déclarées et toutes les méthodes autres que `GET`/`HEAD` sont servies uniquement par PHP. Une route `shadow` renvoie la réponse PHP au client, puis rejoue la requête (cookies et en-têtes compris) vers Rust sur un canal borné; si le canal est plein, la copie est abandonnée et comptée sans attendre. Une route `rust` déclarée sert la réponse Rust, sans basculer les méthodes d'écriture vers Rust.

Les endpoints locaux `GET /_futago/health` (état de SQLite) et `GET /_futago/metrics` (Prometheus) ne sont pas transmis aux upstreams. Les résultats détaillés sont enregistrés dans `comparisons`; `route_stats` conserve les compteurs, la série consécutive et l'état `ready`. Les compteurs de copies abandonnées sont visibles immédiatement dans les métriques et écrits périodiquement dans SQLite.

Les routes initiales shadow sont `GET /` et `GET /login`, premières du plan approuvé. `GET /` est désormais portée; `GET /login` ne l'est pas encore et produira un écart si elle est appelée en shadow. Une comparaison directe réelle de `GET /` est consignée dans [`FINDINGS.md`](FINDINGS.md); le proxy n'a pas encore été exercé avec les deux applications réelles.

## Laravel Rust : première route

`apps/next` a été générée avec Laravel CLI et `--rust`. Le lockfile résout `laravel-rust` `0.2.0`; l'installation bento et ses règles ont également été initialisées pour cette version. Le `KIT_VERSION.md` du dépôt bento déclare toujours `0.1.4`; le spike continue en `0.2.0` à votre demande, donc les exemples publiés par bento peuvent ne pas être à jour.

Après avoir démarré Postgres et Ping CRM, lancer l'application Rust depuis `apps/next` :

```sh
APP_ENV=local \
DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm' \
SESSION_DRIVER=memory \
FUTAGO_INERTIA_VERSION=b00b9c1be26a6c28d7b36b0a5820a8a3 \
cargo run -- serve --host 127.0.0.1 --port 8080
```

Le `DATABASE_URL` pointe vers la base partagée existante; aucun schéma ni migration n'est créé côté Rust. Après une reconstruction des assets PHP, mettre `FUTAGO_INERTIA_VERSION` à jour avec la valeur `version` de la page PHP pour éviter le `409` Inertia. Si le port `8080` est déjà occupé, choisir un port libre et mettre à jour l'upstream `next` dans `futago.toml`.

Le header `X-Futago-User: 1` fournit l'identité du compte semé uniquement quand `APP_ENV=local`, côté PHP comme côté Rust. Il s'agit d'un mécanisme de démonstration explicite, pas d'un partage de session : le driver Rust local est `memory`, et la compatibilité des cookies/sessions Laravel PHP n'est pas établie. Ne pas activer ce header en production.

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

- `apps/legacy` contient le checkout Ping CRM ignoré par le dépôt; le shim local-only est versionné comme patch et réappliqué par `scripts/setup-legacy.sh`.
- Seule `GET /` est portée côté Rust; `GET /login`, les rapports et les autres commandes CLI restent à faire. La comparaison réelle a été faite directement aux deux applications, pas encore via le proxy shadow.
- Le proxy ne réplique que `GET` et `HEAD`; les écritures (`POST`, `PUT`, `PATCH`, `DELETE`) restent toujours sur PHP pour éviter les doubles effets de bord.
- Le scénario de démo en une commande reste à définir après l'implémentation du CLI et du script de trafic en Phases 6–7.

Les notes et mesures seront ajoutées dans [`FINDINGS.md`](FINDINGS.md) au fil des phases.