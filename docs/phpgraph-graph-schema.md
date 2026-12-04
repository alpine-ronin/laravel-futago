# Schéma observé de `graph.json` phpgraph

Cette référence décrit le graphe réellement généré pour Ping CRM, et non un schéma supposé. Snapshot produit avec phpgraph `2.5.0` sur le commit Ping CRM `59c77d038f47758417119c28d840025caa9aac6d`, le 4 décembre 2026. La commande utilisée est `phpgraph build apps/legacy -o apps/legacy/phpgraph-out`.

## Enveloppe

Le fichier est un objet JSON de format `2`, avec quatre clés racines :

| Clé | Forme observée | Rôle |
|---|---|---|
| `version` | entier (`2`) | Version du format du graphe |
| `meta` | objet | Racine du projet, date et empreinte de génération, version phpgraph, options et résumé d'analyse |
| `nodes` | tableau d'objets | Fichiers, classes, méthodes, routes et références externes |
| `edges` | tableau d'objets | Relations dirigées entre les identifiants des nœuds |

Dans ce snapshot, `meta` contient `root`, `generatedAt`, `filesParsed`, `fingerprint`, `phpgraph`, `options` et `summary`. `meta.summary` fournit des agrégats, notamment les résultats HTTP, appels, injections, services et la pile détectée. Les chemins de `root`, l'horodatage et l'empreinte dépendent de la génération; ils ne constituent pas des identifiants stables.

## Nœuds et arêtes

Les objets nœud partagent `id`, `label` et `kind`; les nœuds de code observés possèdent aussi `file` et `line`. Certains types ajoutent des champs : les routes incluent par exemple `alias`. Les cinq valeurs de `kind` présentes dans ce graphe sont `class`, `external`, `file`, `method` et `route`. Les modèles Laravel, dont `App\Models\Contact`, sont des nœuds `class`; le snapshot ne contient pas de type `model` distinct.

Les arêtes utilisent `source`, `target`, `relation` et `confidence`, avec parfois des détails comme `via` pour une relation Eloquent. Les relations observées sont `calls`, `defines`, `extends`, `handled_by`, `has_method`, `imports`, `instantiates`, `overrides`, `reads_state_of`, `references`, `relates_to` et `uses_trait`.

Exemple réel de route et de sa cible :

```json
{
  "id": "route:routes/web.php#GET /contacts",
  "label": "GET /contacts",
  "kind": "route",
  "file": "routes/web.php",
  "line": 104,
  "alias": "contacts"
}
```

```json
{
  "source": "route:routes/web.php#GET /contacts",
  "target": "App\\Http\\Controllers\\ContactsController::index",
  "relation": "handled_by",
  "confidence": "EXTRACTED"
}
```

La méthode `ContactsController::edit` référence le modèle de contact. L'exemple montre la représentation observée du contrôleur et du modèle :

```json
{
  "id": "App\\Http\\Controllers\\ContactsController::edit",
  "label": "ContactsController::edit()",
  "kind": "method",
  "file": "app/Http/Controllers/ContactsController.php",
  "line": 71
}
```

```json
{
  "source": "App\\Http\\Controllers\\ContactsController::edit",
  "target": "App\\Models\\Contact",
  "relation": "references",
  "confidence": "EXTRACTED"
}
```

```json
{
  "id": "App\\Models\\Contact",
  "label": "Contact",
  "kind": "class",
  "file": "app/Models/Contact.php",
  "line": 10
}
```

## Mesures du snapshot

- 44 fichiers parsés, 0 échec.
- 221 nœuds et 496 arêtes.
- Les métadonnées identifient phpgraph `2.5.0` et le format `2`.
- Les fichiers produits sont dans `apps/legacy/phpgraph-out/`, sous le checkout ignoré de Ping CRM; le graphe généré n'est donc pas versionné.

Ces observations documentent la sortie de cette version sur cette application. Avant de coder des types Rust pour `futago-graph`, vérifier de nouveau le format et les champs dans un graphe généré avec la version réellement utilisée.