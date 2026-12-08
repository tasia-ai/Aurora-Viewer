# Tasia Viewer configuration endpoint

Set the PHP document root to `backend/public`; never expose `backend/private`.
Copy `backend/private/config.example.php` to `backend/private/config.php` and
replace placeholders locally. Keep provider master credentials out of
`client_config`: every value returned by `apikeys.php` is extractable from the
distributed viewer. Private provider access belongs behind separate server
proxy endpoints.

The viewer uses HTTPS `GET /viewer/config/apikeys.php` without any token: every
field in the response is client-safe public configuration. Rate-limit the route
at the HTTPS gateway to protect the provider quota; no token is stored in the
viewer, a build variable or a launch command.

The endpoint accepts only GET, bounds the refresh interval, emits generic
client errors, and keeps details in the server error log. It requires PHP 8.0+.
The Rust client applies independent response-size limits, retries transient
failures, retains the last successful config in memory, and refreshes using the
server-provided interval.

The response uses `schema_version`, `config_version`, `generated_at`,
`refresh_after_seconds`, a boolean `features` map, and a `services` map. Provider
entries are objects such as `{"enabled": true, "api_key": "…"}`; service
entries may also contain `base_url` and `client_token`. Values in this response
are client-visible. The current `tasia_grids_news` service points to a `.txt`
resource; it is not the login news feed, whose client expects a folder of
language-specific Markdown files such as `en.md`.

The optional `primfeed` service exposes only the public Primfeed viewer client
identifier as `api_key`; never put Primfeed master credentials or private
provider keys there. The user's OAuth bearer token is obtained through browser
consent and stored in the operating system credential store by avatar.

The optional `flickr` service exposes only the public Flickr application key.
Set that key once under the private top-level `flickr.api_key`; `apikeys.php`
publishes it and both proxy routes compare the viewer's `X-Flickr-API-Key`
against it. The app secret belongs only under the private top-level `flickr`
entry, never under `client_config`. No shared viewer token is used.
`POST /viewer/flickr/oauth.php` signs Flickr's
request-token and access-token exchanges server-side using the Legacy Viewer's
OAuth 1 GET flow (`indra/newview/exoflickrauth.cpp`). The viewer opens Flickr's
authorization page with `perms=write` and accepts only the one-time verifier; it
stores the resulting per-avatar user token pair in the operating system
credential store. `POST
/viewer/flickr/upload.php` accepts a photo and that stored OAuth pair, signs the
upload server-side, and returns a validated Flickr post URL. No app key, app
secret, or reusable account token is entered by the user. Deploy both routes
only over HTTPS, with gateway rate limits and request-size limits; neither
endpoint logs submitted authorization values, and `apikeys.php` never returns
the app secret or user tokens.

The optional `viewer_update` service accepts `enabled` and `url` (or
`base_url`) pointing to an HTTPS JSON manifest hosted on `tasiaviewer.work` or
one of its subdomains. The manifest contains `version`, `channel` (`stable` or
`beta`), `release_date`, `mandatory`, `notes`, and `downloads` entries keyed by
platform. Each download URL must also be HTTPS on that domain. These URLs are
landing pages opened by the viewer; this manifest does not provide installable
packages or enable automatic installation.

The optional `tasia_feedback_form` service accepts `enabled`, `base_url` and
`client_token`. The viewer posts a user-authored JSON report to
`<base_url>?action=post` with a Bearer token and `title`, `description`, and
`category_id`. Keep the token scoped to viewer feedback. The client only sends
that token to `https://api.tasiaviewer.work`.

`GET /viewer/profile/banner.php?theme=aqua&variant=1` generates a public
1200×360 PNG for a profile's `banner_url`. It requires PHP GD, accepts only a
listed theme (`aqua`, `violet`, or `rose`) and variants 1–4, and returns no
user-supplied text or profile data. Put the HTTPS endpoint URL into the
selected user's `banner_url` in the public profile configuration; generated
PNGs stay under the viewer's 8 MiB image limit and 2048-pixel side limit.
Change the query string when a profile needs a different generated look so the
viewer can cache each URL independently.

Example profile field:

```json
{"uuid":"<avatar-uuid>","banner_url":"https://api.tasiaviewer.work/viewer/profile/banner.php?theme=aqua&variant=1"}
```

## Shared weather

`GET /viewer/weather/current.php` publishes a weather profile selected by
grid, sim, parcel, group or people list from private JSON files. The grid slug
is required, so the same region on another grid keeps its own weather. The
JSON admin API lives at `/viewer/weather/admin.php` and the operator panel at
`/viewer/weather/admin.html`; the HTTPS gateway must protect both admin paths.
The panel can optionally turn on a private, multi-user login stored as password
hashes in `admin-users.json` outside the web root; deployments without that
file keep the original gateway-only behaviour. See [the shared weather backend](../docs/WEATHER_BACKEND.md)
for the data directory, schemas, scope order, login contract, deployment and
the PHP tests.

This service is a task-specific exception to the repository's shared-weather
rule, authorised by the repository owner on 2026-11-30. It writes only to our
own backend files: nothing is sent to a grid, hidden in an asset or seen by
other viewers.

## Tasia accounts (browser viewer)

`/viewerauth/` is the Tasia account service of the browser viewer. The browser
flow is: **Tasia login** (this service), then the **user's data** (profile,
settings, saved grids), then the **viewer's grid login** (handled by the
bridge), then the world. A Tasia account is separate from the grid account: the
grid password is entered in the viewer and never reaches Tasia.

Routes (PHP 8.0+, `pdo_sqlite`):

| Route | Method | Purpose |
|---|---|---|
| `/viewerauth/` | GET | Account page: sign in, create account, saved grids |
| `/viewerauth/register.php` | POST | Create a Tasia account and sign in |
| `/viewerauth/login.php` | POST | Sign in |
| `/viewerauth/logout.php` | POST | Destroy the session and clear the cookie |
| `/viewerauth/session.php` | GET | Who is signed in, CSRF token and the user's data |
| `/viewerauth/profile.php` | POST | Save `display_name`, `profile`, `settings` or `grids` |
| `/viewerauth/password.php` | POST | Change the password and end every other session |

The handlers are in `backend/public/viewerauth/`, the shared code in
`backend/private/account/auth.php` (values, accounts, sessions, users data,
HTTP) and `backend/private/account/store.php` (SQLite schema and connection).
Point the PHP document root at `backend/public`; `backend/private` stays outside
the web root.

Security contract:

- public registration is disabled unless `account.allow_registration` is the
  boolean `true`; disabling it does not prevent attacks on existing accounts;
- passwords are stored only as `password_hash()` output; no submitted password
  is logged, returned or written anywhere;
- session tokens are 32 random bytes; only their SHA-256 is stored, and the
  cookie is `HttpOnly` (`Secure` on HTTPS, `SameSite=Lax` by default);
- state-changing requests need a same-origin (or `allowed_origins`) `Origin`
  and the per-session `X-Tasia-CSRF` header;
- login attempts, including successes, are rate-limited per client address
  and per name/address pair; an unknown name verifies a precomputed bcrypt hash.
  Shared addresses share a quota, and distributed attempts remain possible;
- an account name is 3–32 characters of `a-z0-9._-`, starting with a letter or
  digit; a password is 8–72 bytes (length only, no composition puzzle);
- `profile` and `settings` are opaque JSON objects, `grids` is a list of
  `{name, uri}` with `http`/`https` URIs. Unknown fields are refused.

The account service has not completed a security review. Distributed
credential stuffing and password guessing against one account are not bounded
by the application; there is no global username lockout because it would allow
targeted denial of service. Restrict access through a trusted gateway or
network where feasible, monitor abuse without logging credentials, and use
strong unique passwords. Configure trusted proxies so `REMOTE_ADDR` is the
actual client address. See [browser deployment](../docs/BROWSER_DEPLOY.md).

The private configuration (`backend/private/config.php`) may add an `account`
section; see `config.example.php`. The SQLite database, its WAL and its shared
memory files live in `data_dir`, which must be an absolute path outside the web
root (the service refuses one under the document root) and defaults to
`backend/private/account-data`. The service answers `503` when `pdo_sqlite`
is missing or the data directory is unavailable, instead of falling back to an
unlocked file.

Tests: `powershell backend/tests/run.ps1` runs the pure PHP tests, including
`backend/tests/account_test.php` (it creates a throwaway database in the
temporary directory and removes it). The account test skips with a note when
`pdo_sqlite` is not installed.
