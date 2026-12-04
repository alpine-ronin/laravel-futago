# Futago

Futago est un spike pour vérifier progressivement la parité entre une application Laravel PHP et son portage Laravel Rust : le proxy prévu servira PHP en mode `shadow` et comparera en arrière-plan les réponses Rust. La Phase 0 prépare uniquement l'environnement et le workspace; aucune logique produit n'est encore implémentée.

## État du spike

| Phase | État |
|---|---|
| 0 — Environnement | Terminée : outils, workspace Rust, PostgreSQL et image PHP vérifiés |
| 1 — `futago-diff` | Terminée : comparateur de réponses JSON/Inertia/HTML et tests unitaires/propriétés |
| 2 — Ping CRM et phpgraph | À faire |
| 3 — Graphe et `futago plan` | À faire |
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
| PHP / Composer | `8.3.37` / `2.10.3`, dans l'image Docker `legacy` (`pdo_pgsql` activé) |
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

Le service `legacy` est derrière le profil `legacy` et monte `apps/legacy` sur `/var/www/html`. Il ne peut pas servir Ping CRM avant son clonage en Phase 2. Le build utilise le réseau hôte pour les commandes `apt` : le réseau BuildKit isolé de l'environnement de développement ne résolvait pas `deb.debian.org`.

## Vérifications Rust

Le toolchain est épinglé à Rust `1.100.0` avec Clippy et rustfmt. À la racine du dépôt :

```sh
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --workspace
```

## Limites actuelles

- `apps/legacy` et `apps/next` ne contiennent pas encore d'applications; aucune route, migration ou donnée Ping CRM n'est incluse.
- Le proxy, le diff, le graphe, `futago plan` et les rapports ne sont pas encore implémentés.
- La conception du spike ne réplique que `GET` et `HEAD` par défaut. Les écritures (`POST`, `PUT`, `PATCH`, `DELETE`) devront rester hors du shadow pour éviter les doubles effets de bord.
- Le scénario de démo en une commande sera défini après l'implémentation du proxy et des applications.

Les notes et mesures seront ajoutées dans [`FINDINGS.md`](FINDINGS.md) au fil des phases.