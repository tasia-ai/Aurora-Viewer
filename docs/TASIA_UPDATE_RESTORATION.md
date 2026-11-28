# Tasia update source restoration

A Tasia build never cross-updates to the upstream Aurora release feed. The
production update source is inert unless a public Tasia manifest URL is
supplied by deployment configuration. Set `TASIA_UPDATE_MANIFEST_URL` at build
time or in the viewer process environment; the runtime value takes precedence.
Only HTTPS on `tasiaviewer.work` or one of its subdomains is accepted for the
manifest. Download landing pages may additionally use `storage.to`. Redirects
are subject to the same host checks, and credentials in a URL are rejected.

The manifest schema keeps `version`, `channel`, `mandatory`, `notes` and
`downloads`, including an explicit mandatory rollback and a per-platform web
download link. Stable and beta channels stay separate. A manifest points only
at a browser page: the viewer never installs a package from it automatically,
and the signed-package path remains for the loopback update fixtures. A
production source with no manifest answers no update check at all, without a
network request.

## Validation and limitations

- Unit tests cover the inert default, host restrictions, channel isolation and
  mandatory rollback.
- The original authenticated Tasia configuration service is not restored; a
  public manifest URL must be supplied by the maintainer. No private
  credential belongs in the repository or in a viewer build.
- Packaged installation from a Tasia manifest, its signing and the release
  publishing identity still need a separate review before they can be
  enabled.
