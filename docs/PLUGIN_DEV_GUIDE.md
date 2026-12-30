# Plugin Development Guide

ResourcesMonitor plugins are **declarative JSON documents**, not programs.
A plugin describes *what to fetch, which fields to extract, and how to display
them*; the host performs the fetch and the rendering. A plugin never ships or
executes code — no scripts, no DLLs, no shell command strings. This keeps every
plugin auditable by reading one file, and keeps the security surface small.

Bundled, original examples live in [`assets/plugins/`](../assets/plugins/):

| File | Shows |
| --- | --- |
| `public-ip.json` | A keyless HTTP JSON API, two output fields |
| `github-repo.json` | Templated URL from user inputs, optional token secret |
| `weather-placeholder.json` | A placeholder template needing the user's own API key |
| `universal-api.json` | A generic "any JSON API" template the user points anywhere |

## File format

A plugin file is a single JSON object with five top-level sections:
`id`, `meta`, `inputs`, `execution`, `outputs`.

```json
{
  "id": "public-ip",
  "meta": {
    "name": "Public IP",
    "description": "Shows this machine's public IP address and location.",
    "author": "ResourcesMonitor contributors",
    "version": "1.0.0",
    "homepage": "https://example.invalid/public-ip",
    "icon": "globe",
    "refreshIntervalSeconds": 600
  },
  "inputs": [],
  "execution": {
    "type": "http",
    "method": "GET",
    "url": "https://ipapi.co/json/",
    "headers": { "Accept": "application/json" },
    "timeoutSeconds": 10,
    "responseType": "json"
  },
  "outputs": [
    { "key": "ip", "label": "Public IP", "path": "$.ip", "format": "text" },
    { "key": "city", "label": "City", "path": "$.city", "format": "text" }
  ]
}
```

### `id`

- Required. Lowercase kebab-case (`a-z`, `0-9`, `-`), unique across installed
  plugins, stable across versions (user settings and layout refer to it).
  Surrounding whitespace is trimmed.
- Must match the file name: `assets/plugins/<id>.json`.
- A plugin in the user plugins folder shadows a bundled plugin with the
  same `id` (first folder wins), so copying a bundled example there and
  editing it takes effect. Two files in the same folder claiming one
  `id` are rejected at load with the reason listed in Settings.

### `meta`

| Field | Required | Notes |
| --- | --- | --- |
| `name` | yes | Display name. Keep it short; it labels a panel tile. |
| `description` | yes | One or two sentences: what it shows, what it contacts. |
| `author` | yes | Who wrote the plugin declaration. |
| `version` | yes | Semver of the declaration itself. |
| `homepage` | no | Project or API documentation URL. |
| `icon` | no | Host icon name (e.g. `globe`, `cloud`, `code`); unknown names fall back to a default icon. |
| `refreshIntervalSeconds` | no | Default refresh cadence. Host enforces a minimum (30 s for HTTP) and the user can override it. |

### `inputs`

User-configurable values, collected in Settings and substituted into the
execution template as `{{input.<key>}}`.

```json
"inputs": [
  {
    "key": "owner",
    "label": "Repository owner",
    "type": "string",
    "required": true,
    "default": "S842155114",
    "placeholder": "e.g. octocat"
  },
  {
    "key": "token",
    "label": "GitHub token (optional, raises rate limit)",
    "type": "secret",
    "required": false
  }
]
```

| Field | Notes |
| --- | --- |
| `key` | Identifier used in templates: `{{input.owner}}`. Must be non-empty and unique among the plugin's inputs (surrounding whitespace is trimmed); duplicates are rejected at load. |
| `label` | Shown in Settings. Say what the value is and where to get it. |
| `type` | `string`, `number`, `boolean`, `secret`, or `select` (with `options`). |
| `required` | If true and unset, the plugin tile shows "not configured" instead of fetching. |
| `default` | Optional pre-filled value. Never put a real credential here. |
| `placeholder` / `help` | Optional hint text. |

`secret`/`password` inputs are masked in the UI, kept only in memory for the current session (never written to `settings.json`), and substituted only into the declared request. Re-enter them after restarting the app. Never ask users to paste a secret
into a non-`secret` field, and never ship your own API key as a default.

### `execution`

Exactly one execution block. Supported types are `http`, `api_json`, `api_text`, and `chain`; unknown types are rejected.

#### `http`

```json
"execution": {
  "type": "http",
  "method": "GET",
  "url": "https://api.github.com/repos/{{input.owner}}/{{input.repo}}",
  "headers": {
    "Accept": "application/vnd.github+json",
    "Authorization": "Bearer {{input.token}}"
  },
  "timeoutSeconds": 10,
  "responseType": "json"
}
```

- `method`: `GET` or `POST` (POST may carry a `body` template string).
- `url` / `headers` / `body`: templates; `{{input.<key>}}` placeholders are
  substituted with URL-encoding in the URL and verbatim in headers/body.
  The one exception is a URL that is a single placeholder and nothing
  else (`"url": "{{input.endpoint}}"`): that is a whole-URL input and is
  used verbatim, scheme and query included.
  Empty optional inputs remove the whole header if the header value becomes
  empty after substitution (so an unset token sends no `Authorization`).
- Only the declared URL template is ever contacted. Redirects are followed up
  to a small limit; the final host is shown in the tile tooltip. A redirect to
  a different origin (scheme, host or port) does not carry the plugin's custom
  headers — credentials such as `Authorization` or `X-Api-Key` are dropped,
  only `Accept`/`Accept-Language` survive — so an endpoint cannot bounce your
  token to a third party.
- `timeoutSeconds`: host-capped (max 30 s). `responseType`: `json` or `text`.
- Response size is capped by the host; oversized or non-JSON responses make the
  tile show "unavailable" with the reason, not a crash.

> Command execution is **not implemented** in this release. Unknown execution types, including `command`, are rejected; plugins can only perform the declared HTTP request.

### `outputs`

Each output becomes one row/tile value.

| Field | Notes |
| --- | --- |
| `key` | Stable identifier for the value. Must be non-empty and unique among the plugin's outputs (surrounding whitespace is trimmed); duplicates are rejected at load. |
| `label` | Display label. |
| `path` | JSON path into the response (`$.stargazers_count`, `$.items[0].name`). For `text` responses, omit `path` to use the whole body (trimmed). |
| `format` | `text`, `number`, `bytes`, `percent`, `duration`, or `date`. Controls unit formatting only: `number` thousands-groups (`1,234,567`), `percent` appends `%`, `bytes` humanizes a byte count (`1.5 KiB`), `duration` renders seconds as `HH:MM:SS`, and `date` renders an ISO timestamp as `YYYY-MM-DD HH:MM` (an epoch-seconds/milliseconds integer as UTC). A value that does not parse as the declared kind is shown verbatim. |
| `unit` | Optional suffix shown after the value (e.g. `"°C"`, `"ms"`); appended without a space for `°`/`%` units, with one otherwise, and never to the fallback. `bytes`/`duration` already carry their own unit, so `unit` is ignored for them. |
| `fallback` | Optional text shown when the path is missing (default: "—"). |

If a path does not resolve, or resolves to `null`/empty, that output shows its
fallback (`—` when none is declared); other outputs still render. A plugin must not assume every field exists in every response (error
payloads, rate-limit bodies, etc.).

## Lifecycle and failure behaviour

1. **Load** — the host scans `assets/plugins/` (and the user plugins folder),
   parses and schema-validates each file. Invalid files are listed in Settings
   with the validation error and are not executed.
2. **Configure** — required inputs are collected; until then the tile shows
   "not configured".
3. **Execute** — on the refresh cadence, on a worker thread, with timeout and
   size caps. Executions never overlap for the same plugin; a slow fetch
   delays only that plugin.
4. **Render** — outputs render from the last successful response. Failures
   (network error, HTTP error, parse error, missing path) show
   "unavailable" plus a short reason and the time of the last success.
   Stale data is labelled stale, never presented as fresh.

## Security model

- **No code execution.** Declarations are data. There is no scripting escape
  hatch, by design.
- **Declared egress only.** A plugin can contact only its declared URL
  template . Users can audit this by
  reading the file before enabling it.
- **Secrets stay session-only.** `secret`/`password` inputs are not written to `settings.json`, are masked in the UI, and are substituted only into the declared request.
- **Resource caps.** Timeout, response size, refresh-rate floor, and
  no-overlap execution bound what a buggy or hostile declaration can cost.
- **No side effects on the system.** Plugins cannot end processes, write files,
  or change settings. Alerts and actions belong to the host, not plugins.

Review checklist before enabling a third-party plugin: read `execution.url`
(where does it call?), `inputs` (does it ask for a secret it should not need?),
and `outputs` (does it display what it claims?).

## Writing your own plugin

1. Copy the closest bundled example (`universal-api.json` is the generic
   starting point) to `assets/plugins/<your-id>.json` or the user plugins
   folder.
2. Set `id` to match the file name; fill in `meta` honestly, including what
   service it contacts.
3. Declare `inputs` for anything user-specific; mark credentials `secret`.
4. Write the `execution` block; keep `refreshIntervalSeconds` polite
   (respect the API's rate limits — when in doubt, 300 s or more).
5. Map `outputs` with JSON paths; test against a real response, including an
   error response, and confirm missing fields degrade to fallbacks.
6. Refresh plugins in Settings; validation errors are shown per file.

## Versioning

The declaration format is versioned by the host. Additive fields may appear in
minor host releases and are ignored by older hosts; removing or reinterpreting
a field requires a major host release and a migration note here. Plugin
`meta.version` versions the declaration itself, independent of the host.
