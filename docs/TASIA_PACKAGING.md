# Tasia package identity

The current upstream-based repair candidate still builds an internal executable called `aurora-viewer`. Retain that filename and the Linux app_id for compatibility with the current updater, tests and scripts; this is not a Rust crate rename. Tasia branding is restored in the Linux desktop launcher, package icon, macOS display name, localized metadata, and newly generated macOS icon. The artwork is restored from the recorded Tasia main commit.

The macOS bundle identifier is now `work.tasiaviewer.TasiaViewer` so the Tasia app does not claim the upstream Aurora bundle identity. This is a new identifier chosen from the existing Tasia domain, not a verified previous bundle ID. Review signing entitlements, keychain/settings migration and macOS package identity before distributing it. The macOS packager uses sips/iconutil, which are available on the macOS runner; the generated ICNS is not checked into the repository.

The public runner currently expects the older `tasia-viewer` filename. Update its packaging path before building this candidate there. This source change does not trigger or publish a production release. Source release workflow and artifact publishing still need reconciliation with the maintained public build runner. Do not change production update destinations or publish the branch before tests and human validation.

## Test
Run the repository checks and package both platforms in their native CI runners. Verify the Linux launcher, icon, installed version metadata, macOS bundle names/identifiers and code signing, as well as preservation of all required notices/licenses. These scripts have not been executed in the remote editing environment.
