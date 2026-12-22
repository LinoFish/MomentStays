# Draft releases

Before tagging a release commit, increment the shared product version in
`apple/macos/packaging/Info.plist` (`CFBundleShortVersionString`) and
`linux/Cargo.toml`, update `linux/Cargo.lock`, and increment the macOS
`CFBundleVersion` independently. The Rust core crate version is internal.
Push one new `vMAJOR.MINOR.PATCH` tag pointing at that commit.

Draft Release builds the tag's commit on GitHub-hosted runners:

- macOS — Universal DMG and ZIP (arm64 and x86_64), using the existing ad-hoc
  signature. There is no Developer ID signing or notarization setup. macOS may
  require manually allowing the app on first launch.
- Linux — GNOME Flatpak bundles for x86_64 and aarch64. Flathub supplies the
  GNOME 50 runtime.
- Windows — Rust core CI only. There is currently no desktop installer target.

The workflow uses the automatically provided `GITHUB_TOKEN` and requires no
configured signing or notarization secrets. Missing signing credentials do
not affect the existing ad-hoc build.

When all packages pass verification, the workflow attaches them and
`SHA256SUMS.txt` to one draft. Wait for the workflow to finish before
editing attachments or publishing in GitHub. Fill in the release notes with
1–5 short English items followed by the matching Chinese translation.

For transient upload failures, re-run failed jobs to reuse the same verified
packages. The workflow resumes missing uploads and skips byte-identical
attachments. If an upload left an incomplete attachment, or a rebuilt asset
conflicts with an existing name, inspect that attachment in the draft and
resolve the conflict before retrying. GitHub has no draft-only asset upload
operation, so keep the draft unpublished until the workflow completes.

Pull requests that touch the packaging inputs run the same packaging and
verification jobs, producing Actions artifacts only.
