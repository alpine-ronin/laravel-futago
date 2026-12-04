# Futago

Futago est un spike pour vérifier progressivement la parité entre une application Laravel PHP et son portage Laravel Rust : le proxy prévu servira PHP en mode `shadow` et comparera en arrière-plan les réponses Rust. Les Phases 0 à 3 ont préparé l'environnement, implémenté `futago-diff`, installé Ping CRM et ajouté `futago-graph` avec `futago plan`; le proxy reste à faire.

## État du spike

| Phase | État |
|---|---|
| 0 — Environnement | Terminée : outils, workspace Rust, PostgreSQL et image PHP vérifiés |
| 1 — `futago-diff` | Terminée : comparateur de réponses JSON/Inertia/HTML et tests unitaires/propriétés |
| 2 — Ping CRM et phpgraph | Terminée : Ping CRM épinglée, opérationnelle sur Postgres, graphe généré et schéma documenté |
| 3 — Graphe et `futago plan` | Terminée : graphe phpgraph lu et routes ordonnées avec score explicable |
| 4 — Proxy shadow | À faire |
| 5–7 — Laravel Rust, CLI et démo | À faire |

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
| bento-mcp | `0.1.4`, vérifié pour `laravel-rust` `0.1.4` |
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

## Vérifications Rust

Le toolchain est épinglé à Rust `1.100.0` avec Clippy et rustfmt. À la racine du dépôt :

```sh
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --workspace
```

## Limites actuelles

- `apps/legacy` contient le checkout Ping CRM ignoré par le dépôt; `apps/next` n'est pas encore générée.
- Le proxy, les rapports et les autres commandes CLI restent à faire; `futago-diff`, `futago-graph` et `futago plan` sont disponibles.
- La conception du spike ne réplique que `GET` et `HEAD` par défaut. Les écritures (`POST`, `PUT`, `PATCH`, `DELETE`) devront rester hors du shadow pour éviter les doubles effets de bord.
- Le scénario de démo en une commande sera défini après l'implémentation du proxy et des applications.

Les notes et mesures seront ajoutées dans [`FINDINGS.md`](FINDINGS.md) au fil des phases.