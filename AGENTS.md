# Cross-Platform Architecture

- Fat `core/`, thin native shells: keep algorithms, direction catalog, workflow state machine, validation, delivery orchestration, shared copy, and report schemas in `core/`. Frontends only handle UI, OS APIs (PhotoKit, AVPlayer, Share, file pickers, GTK4/GStreamer), and local caches.
- Pass platform differences as capability flags to `core/` for unified gating instead of scattering UI branches. Put business regression tests in `core/`.

# Releases & Versioning

- Release titles in English (`MomentStays`); body in English first, then matching Simplified Chinese. Include only user-visible changes and required compatibility notes—omit build/commit steps or boilerplate.
- Share one incrementing product version and single tag (e.g. `v2.2.1`) across clients; increment platform build numbers independently. `core` crate versions are internal.

# Dependencies & Licenses

- Allowed for third-party deps/reused code: MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unlicense, Unicode-3.0/DFS-2016, MPL-2.0, CC0-1.0 (fonts: OFL-1.1).
- Forbidden: GPL, AGPL, SSPL, static/bundled LGPL, and other strong copyleft (EUPL, OSL, code CC-BY-SA). Dynamically linked OS/Flatpak-runtime LGPL libs (GTK, GStreamer) are allowed. Ask the user when unsure.
- Use OS codecs for patented formats (e.g. HEVC); do not bundle x265, FFmpeg, or libde265.
- Dependency changes must pass `cargo deny check licenses` (never relax `core/deny.toml`) and update `THIRD_PARTY_NOTICES.md`.
