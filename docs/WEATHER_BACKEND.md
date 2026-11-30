# Shared weather backend

This document describes the Tasia-owned PHP backend for shared weather and
the read-only viewer client in `tasia_shared_weather.rs`. The backend publishes
JSON documents and an admin page; the viewer applies an accepted profile
locally and never writes one back to the grid.

This is an explicit, task-specific exception to the repository's rule against
shared weather. The owner authorised it on 2026-11-30 (`yes its my decision we
can do it`). It stays inside that decision: weather is stored only in our own
private JSON files on our HTTPS host. It is never written into an EEP asset, a
notecard, a script, an object field, a name, a description, chat or IM, and no
Aurora-only value is hidden in a low bit, a name suffix or an extra protocol
key. Other viewers receive no data from it, and our viewer does not read such
a value back from the grid.

## Deployment

Requires PHP 8.0+. Serve only `backend/public` as the document root; keep
`backend/private` outside the web root, as for
[the configuration endpoint](../backend/README.md).

Both routes look for `store.php` next to the document root, in its parent's
`private/weather`, and under `viewer/config/private/weather`. They also derive
a candidate from the folder named by `TASIA_PRIVATE_CONFIG` or
`TASIA_WEATHER_PRIVATE_CONFIG`, so a host that already serves `apikeys.php`
finds the store without a new setting. If our private code lives elsewhere, set
`TASIA_WEATHER_STORE` to the absolute path of `store.php`; both routes try it
first.

The data directory is absolute and private. Choose one of:

- `TASIA_WEATHER_DATA_DIR` in the server environment;
- `weather.data_dir` in `backend/private/config.php`;
- the default, `backend/private/weather-data` (ignored by Git).

If `store.php` is placed under `viewer/config/private`, the default data
directory would be under the web root; set `TASIA_WEATHER_DATA_DIR` explicitly
to a private path outside `DOCUMENT_ROOT`.

The weather store reads the same `TASIA_PRIVATE_CONFIG` environment override
as `apikeys.php` and the Flickr routes, plus a weather-specific
`TASIA_WEATHER_PRIVATE_CONFIG` when a host needs a separate file. The path must
stay outside `DOCUMENT_ROOT`; the route refuses a data directory under the web
root.

Create it with owner-only permissions (`0700` on Unix); the PHP process needs
read and write access. The three JSON documents are written `0600`. The files
are the source of truth: deleting them resets the service to its built-in
`clear` profile and empty lists. Failures log only fixed codes such as
`weather_data_dir_unavailable`, `weather_data_path_must_be_private` or
`invalid_weather_document`; no path or submitted identifier is logged.

Protect both admin paths at the HTTPS gateway:

- `/viewer/weather/admin.php` — JSON API, writes the documents;
- `/viewer/weather/admin.html` — small admin panel using that API.

There is deliberately no login, password, session, token or verifier in the
PHP code or the panel: the gateway owns authentication. Where the gateway can
pass the client address through, `weather.admin_ips` in the private config is
an optional credential-free second check (exact `REMOTE_ADDR` matches). If it
is absent or empty, only the gateway decides. The check is an exact
`REMOTE_ADDR` match: behind a reverse proxy it sees the proxy, so either pass
the real client address through or rely on the gateway alone. Listing the
proxy address lets every client behind it write.

Gateway rate limits apply to every route. No route uses CORS, and no route
logs a submitted identifier, path, address or document.

A `GET /viewer/weather/admin.php?action=load` that answers `200` to an
anonymous client means the gateway is not protecting the admin paths: anyone
could then save or delete documents. Check it after every deployment and put
the route behind the gateway (or the optional address check) before using it.

## Files

| File | Source of truth for |
|---|---|
| `profiles.json` | Named weather profiles: `label` plus a full viewer `WeatherSettings` object in `settings` |
| `lists.json` | Named people lists: `label` plus an array of avatar UUIDs in `members` |
| `assignments.json` | The `default` profile id and maps for `agent`, `people`, `group`, `parcel`, `region` and `grid` |

Each document has `schema_version: 2`. Profile and list ids are lowercase slugs
matching `[a-z0-9][a-z0-9_-]{0,63}`. Grid slugs match
`[a-z0-9][a-z0-9._-]{0,126}` and are lower-cased; use a stable public id such
as `agni`, `aditi` or the viewer's login host. Every non-default assignment is
keyed by grid: `agent`, `group` and `region` use `<grid>:<uuid>`, `people` uses
`<grid>:<list id>`, `parcel` uses `<grid>:<region uuid>:<local parcel id>`, and
`grid` uses the grid slug itself. The same region UUID on another grid is
therefore a different assignment. The profile map, the list map and each
assignment scope are JSON objects, written `{}` when empty (PHP's empty array
would otherwise encode as `[]` and a client would read a map as a list); the
admin panel also accepts a `[]` left by an older store. Profiles, lists and
assignments are all
validated before a save: an unknown profile, an unknown member list, a
duplicate member, a malformed UUID or grid slug, or a value outside the
viewer's slider range refuses the whole save. Schema 2 replaced the earlier
unscoped keys; delete the three JSON files if a host still has schema 1 test
data, so the store starts from the built-in `clear` profile.

The saved settings use the viewer's own field names from
`crates/aurora-viewer/src/weather/mod.rs` and `weather/fog.rs`. Every field is
required; session-only `touched` and the legacy `wind` alias are not stored.
Enums are `Rain`/`Snow`, `Green`/`Violet`/`Red`, `Height`/`Volumetric`/
`VolumetricLights` and `Low`/`Medium`/`High`. Bounds mirror the viewer:
`fog_height` 1–60, `fog_anisotropy` 0–0.9, puddle and snow distances 10–256
and 20–256, deep snow 10–40, footprints 32–64, all other 0–1 sliders 0–1,
headings 0–360.

Saves are locked across the store, written to a temporary file and renamed
into place. A failed validation or write leaves the previous document intact.
The lock prevents interleaved writes, not lost updates from two stale panels:
the last save to a document wins, so reload before editing it again.

## Public read API

`GET /viewer/weather/current.php` requires `grid` and accepts any of:

| Query | Value | Scope key |
|---|---|---|
| `grid` | grid slug, e.g. `agni` | that slug; also used for every other scope |
| `agent` | avatar UUID | `<grid>:<uuid>` |
| `region` | region UUID | `<grid>:<uuid>` |
| `parcel` | local id or `<region uuid>:<local id>` | `<grid>:<region uuid>:<local id>` |
| `group` | group UUID | `<grid>:<uuid>` |

`grid` is mandatory even for an agent-only request: UUIDs can collide between
grids, and the same region name or id must not silently share weather. A local
parcel id uses `region` when present. Identifiers are validated and never
written to a log.

The most specific saved scope wins: **agent → people list → group → parcel →
region → grid → default**. When an agent belongs to several assigned lists on
the same grid, the lowest list id wins, so the answer is deterministic.

```json
{
  "schema_version": 2,
  "refresh_after_seconds": 60,
  "generated_at": "2026-11-30T12:00:00Z",
  "weather_label": "Snowfall",
  "weather": {
    "enabled": true,
    "precipitation_on": true,
    "precipitation": "Snow",
    "amount": 1.0
  },
  "source": { "scope": "group", "id": "agni:<group-uuid>", "grid": "agni" }
}
```

`weather` above is abbreviated; a real response contains the full settings
object directly, so the `weather` member can be deserialized into
`WeatherSettings`. Do not deserialize the whole envelope into that type:
`WeatherSettings` has `#[serde(default)]` and would silently fall back to
defaults. `label` lives in the sibling `weather_label`. The response carries an `ETag`; a
matching `If-None-Match` returns `304 Not Modified` with the same validator.
Errors are generic: `400 invalid_query`, `405 method_not_allowed`, `503
service_unavailable`. The public payload carries only the matching scope id
and its grid slug, never a people list's members; responses are cacheable by
URL but contain no authentication state.

The viewer reads this route from `tasia_shared_weather.rs` with its current
grid, agent, region, parcel and active group. Its "Shared weather" switch
applies the returned profile to this viewer's Aurora Weather drawing only:
the saved window settings, EEP sky/water/day cycles, inventory, object fields,
names, chat and IM are left alone, and nothing is sent back to the grid.

## Admin API

`GET /viewer/weather/admin.php?action=load` returns
`{"schema_version":2,"generated_at":"…","documents":{…}}` with the three
validated documents.

`POST /viewer/weather/admin.php` takes one JSON body:

```json
{
  "action": "save",
  "kind": "profiles | assignments | lists",
  "document": { "schema_version": 2, "…": "…" }
}
```

It returns `{"saved":true,"kind":"…"}`. A second POST action,
`{"action":"delete_list","id":"…"}`, removes a people list and its assignment
in one locked write and returns `{"deleted":true,"id":"…"}`. A document that
does not validate returns `400 invalid_document`; a request over 1 MiB returns
`413 request_too_large`; other methods return `405 method_not_allowed`. The
admin panel sends `fetch` requests with same-origin credentials to the same
paths.

The panel lets an operator create and edit weather profiles, add and remove
people by avatar UUID, name lists, and assign a profile to any scope. A grid
field supplies the slug for every non-default scope, including a list's
weather. It does not store names, e-mail addresses, account details or any
credential.

## Tests

Run `powershell backend/tests/run.ps1` (or `./backend/tests/run.ps1` from a
PowerShell prompt). It requires a PHP 8.0+ CLI; when PHP is not installed the
runner says so and exits without running tests. The tests cover document
creation and validation, slider bounds, UUID, grid and slug checks, scope
priority, cross-grid separation for the same region, people-list privacy,
cross-document references, atomic saves and the optional address check. They
need no network access and use a private temporary directory that is removed
afterwards.
