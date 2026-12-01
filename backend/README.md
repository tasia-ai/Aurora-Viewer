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
