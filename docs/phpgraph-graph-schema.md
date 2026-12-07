# Observed phpgraph `graph.json` schema

This reference describes the graph actually generated for Ping CRM, not an assumed schema. Snapshot produced with phpgraph `2.5.0` on Ping CRM commit `59c77d038f47758417119c28d840025caa9aac6d`, on 4 December 2026. The command used is `phpgraph build apps/legacy -o apps/legacy/phpgraph-out`.

## Envelope

The file is a format `2` JSON object, with four root keys:

| Key | Observed shape | Role |
|---|---|---|
| `version` | integer (`2`) | Graph format version |
| `meta` | object | Project root, generation date and fingerprint, phpgraph version, options and analysis summary |
| `nodes` | array of objects | Files, classes, methods, routes and external references |
| `edges` | array of objects | Directed relations between node identifiers |

In this snapshot, `meta` holds `root`, `generatedAt`, `filesParsed`, `fingerprint`, `phpgraph`, `options` and `summary`. `meta.summary` provides aggregates, including HTTP results, calls, injections, services and the detected stack. The `root` paths, the timestamp and the fingerprint depend on the generation; they are not stable identifiers.

## Nodes and edges

Node objects share `id`, `label` and `kind`; the observed code nodes also have `file` and `line`. Some kinds add fields: routes include `alias`, for example. The five `kind` values present in this graph are `class`, `external`, `file`, `method` and `route`. Laravel models, including `App\Models\Contact`, are `class` nodes; the snapshot has no distinct `model` kind.

Edges use `source`, `target`, `relation` and `confidence`, sometimes with details such as `via` for an Eloquent relation. The observed relations are `calls`, `defines`, `extends`, `handled_by`, `has_method`, `imports`, `instantiates`, `overrides`, `reads_state_of`, `references`, `relates_to` and `uses_trait`.

Real example of a route and its target:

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

The `ContactsController::edit` method references the contact model. The example shows the observed representation of the controller and the model:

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

## Snapshot measures

- 44 files parsed, 0 failures.
- 221 nodes and 496 edges.
- The metadata identify phpgraph `2.5.0` and format `2`.
- The output files are in `apps/legacy/phpgraph-out/`, under the ignored Ping CRM checkout; the generated graph is therefore not versioned.

These observations document the output of this version on this application. Before writing Rust types for `futago-graph`, check the format and the fields again in a graph generated with the version actually used.
