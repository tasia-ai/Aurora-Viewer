# Tasia release workflow handoff

The source repository retains the upstream build, verification, artifact and signing jobs and now uses Tasia release archive names and macOS application branding. The three publication jobs require an explicit repository variable TASIA_PUBLISH_FROM_SOURCE=true. With it unset, a tag run produces signed artifacts for the manual handoff and creates no GitHub release. Leave it unset while distributing only approved builds through the maintained public runner. No releases or tags have been created as part of this change.

The previously maintained storage.to uploader and its unit tests are restored from the original Tasia main commit for compatibility with the existing public runner. This does not configure a new production storage endpoint or change any existing credentials.

The public runner at tasia-ai/tasia-playground currently checks out source main and expects the old tasia-viewer executable; the new source candidate uses aurora-viewer internally. Before merging or publishing, adapt that runner to detect the executable and use the matching platform packager. Do not publish unreviewed development-branch packages to public storage. Verify Windows, Linux and both macOS architectures, artifact filenames, checksums, and release links. The release workflow and uploader tests have not been executed in this editing environment.
