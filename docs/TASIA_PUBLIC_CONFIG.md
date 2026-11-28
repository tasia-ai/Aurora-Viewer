# Tasia public configuration and profile marks

This restoration uses one explicit, credential-free startup snapshot. Configure either `TASIA_PUBLIC_CONFIG_PATH` (local JSON, preferred when present) or `TASIA_PUBLIC_CONFIG_URL` (public HTTPS JSON on api.tasiaviewer.work, runtime or build-time). The remote request has an eight-second timeout, no redirects, no credentials, and a four-MiB limit. Without a configured source, the viewer runs normally without contacting the service. The update source can also be provided independently through `TASIA_UPDATE_MANIFEST_URL`.

The JSON may contain `users` (the original Tasia profile-mark record array) and `services.viewer_update` with `enabled` and `base_url` (aliases `baseurl` and `url`). Invalid profile rows are skipped, malformed documents are rejected, and untrusted update URLs are not used. An example:

```json
{
  "users": [],
  "services": {
    "viewer_update": {
      "enabled": true,
      "base_url": "https://api.tasiaviewer.work/example-update.json"
    }
  }
}
```

The URL above is illustrative, not a verified deployment. No production service is implicitly contacted.

The existing nameplate, staff-tag and profile-tag rendering receives a Tasia mark for an explicitly configured UUID. Custom title, account type, badge icon selection, tooltip and border color are restored while retaining the current built-in Aurora/Linden logic. Configured marks are cosmetic, never simulator authority. Profile banner/badge image URLs and alternate display names remain in the parsed model but the external image rendering and full profile-field presentation still need their own bounded loading/UI integration. The existing profile banner gets the normal mark-light treatment, not a remote custom image.

## Validation

Run `cargo test --workspace profile_mark`, `cargo test --workspace public_config`, and the complete repository checks. Confirm staff tags and profile appearance on a human-controlled viewer with a non-sensitive fixture. This code has not been built or tested in the remote editing environment. The public config must be explicitly set up by the maintainer; authenticated service configuration, feedback, gallery, chat and inventory/packaging integration remain separate work.
