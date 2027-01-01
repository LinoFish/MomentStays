<p align="center">
  <img src="docs/branding/github-header.svg" alt="MomentStays — The moment stays. Photo migration between Android and iPhone: Motion ⇄ Live Photos, burst groups, cover timestamps, HDR gain maps, and Photos library integration." width="100%">
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <strong>macOS 12+ (SwiftUI) · Linux (GTK 4 / libadwaita) · Local processing · Version 2.2.4</strong>
</p>

# MomentStays — Android ⇄ iPhone Photo Migration for macOS

Move your photos between Android and iPhone, intact. MomentStays converts Android Motion Photos to Apple Live Photos and back, and can carry Android burst photos into Apple Photos as burst groups (experimental).

- **Motion ⇄ Live Photos:** Samsung, Xiaomi, Google Pixel, Huawei/Honor, OPPO and vivo Motion Photos — JPEG, plus validated Samsung HEIC layouts.
- **Burst migration (experimental):** recognizes JPEG bursts from Google, Samsung and known Huawei/Honor formats, keeps the original frame numbers, and lets you choose the representative photo. Newer Huawei/Honor formats may not be recognized.
- **Nothing quietly lost:** the cover frame is matched by its original timestamp, video and audio are remuxed without re-encoding, and Ultra HDR gain maps are preserved.
- **Local:** import results straight into your Photos library. Everything runs on your Mac; nothing is uploaded.

安卓与 iPhone 之间的照片迁移工具：在 Mac 上互转安卓动态照片与苹果实况照片，并可将 Google、三星及已知华为/荣耀格式的连拍迁移为苹果连拍组（实验性）。保留封面帧、原始音视频与 Ultra HDR，全部本地处理。

<p align="center">
  <img src="https://img.shields.io/badge/macOS-12%2B-black" alt="macOS 12+">
  <img src="https://img.shields.io/badge/SwiftUI-Native-orange" alt="Native SwiftUI">
  <img src="https://img.shields.io/badge/License-GPL--3.0--only-blue" alt="License GPL-3.0-only">
</p>

> **Feedback welcome:** Tried it and something failed or looks wrong? [Open an issue](https://github.com/LinoFish/MomentStays/issues) — tell us the source device and format, the conversion direction and the app version, and strip sensitive information from any sample first. See [Feedback](#feedback) below.

Legacy Huawei 40-byte trailers require manual main-video frame selection; the camera still and reversible source archives are retained. See [upgrade and identity migration](apple/macos/packaging/UPGRADING.txt).

**Download v2.2.4**

- **macOS 12+ · Apple Silicon (`arm64`)** — [DMG](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-macos-arm64.dmg) · [ZIP](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-macos-arm64.zip)
- **macOS 12+ · Intel (`x86_64`)** — [DMG](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-macos-x86_64.dmg) · [ZIP](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-macos-x86_64.zip)
- **Linux · `x86_64`** — [AppImage](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-linux-x86_64.AppImage) · [Flatpak](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-linux-x86_64.flatpak)
- **Linux · `aarch64`** — [AppImage](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-linux-aarch64.AppImage) · [Flatpak](https://github.com/LinoFish/MomentStays/releases/download/v2.2.4/MomentStays-2.2.4-linux-aarch64.flatpak)

The AppImages were built and tested on Ubuntu 26.04 and use system libraries. See the [Linux runtime requirements](https://github.com/LinoFish/MomentStays/tree/v2.2.4/linux#run-the-appimage).

[All v2.2.4 assets and checksums](https://github.com/LinoFish/MomentStays/releases/tag/v2.2.4) · [All releases](https://github.com/LinoFish/MomentStays/releases) · [Build from source](#build--run)

Move photos between Android and Apple while keeping the moment you chose as the cover: Motion ⇄ Live Photos and burst groups, original video and audio remuxed, supported image and HDR data preserved, and results delivered straight into your Photos library.

[Build & run](#build--run) · [Photos integration](#works-with-your-photos-library) · [Preservation details](#what-stays-with-your-photo) · [Burst migration](#burst-migration-experimental) · [Documentation](docs/README.md)

**License: [GPL-3.0-only](LICENSE)** · Copyright © 2026 Lino · [Trademarks](TRADEMARKS.md)

## Feedback

Feedback is welcome. If a conversion fails, or the result does not look right, please [open an issue](https://github.com/LinoFish/MomentStays/issues) and describe what happened: the source device and format, the conversion direction, the app version, what you expected, and what you got instead.

If you can share a sample that reproduces the failure, please remove sensitive information first: use a photo that contains no personal content, and strip location and other private metadata before uploading. A minimal sample that still reproduces the problem is more useful than a full personal album.

## The moment stays

| | What MomentStays preserves |
| --- | --- |
| **The cover you chose** | Reads the source cover timestamp, maps it to an actual video frame, and writes the Live Photo timing marker. |
| **Original video and audio** | Remuxes compressed samples without video/audio re-encoding. Checks sample data, counts, sizes, and presentation timestamps. |
| **Image and HDR detail** | Keeps JPEG/HEIC image payloads on supported passthrough paths. Preserves existing Ultra HDR gain maps and handles supported Apple/ISO gain data through explicit models. |
| **Bursts stay bursts** | Recognizes burst groups, keeps original frame numbers and writes Apple burst markers. You choose the representative photo; missing frames are not filled in, and you can export the frames as independent photos instead (experimental). |
| **Your library workflow** | Reads complete original or matching edited resources from Photos, creates new Live Photos, and adds them to your selected album. |

MomentStays changes the container and pairing metadata. Converting HEIC to JPEG, changing JPEG quality, or converting an HDR gain map can encode image or gain-map data; the original compressed video and audio remain preserved.

## Works with your Photos library

Choose files and folders, or work directly with the system Photos library through PhotoKit.

| From | Through MomentStays | To |
| --- | --- | --- |
| Android Motion Photos in files or complete Photos originals | Extract the still image and motion clip, preserve cover timing, validate the pair | A new **Live Photo in a Photos album**, or JPEG/HEIC + MOV files |
| Apple Live Photos in Photos or complete image + MOV pairs | Read the paired resources and timed cover marker, preserve audio/video streams | An **Android Motion Photo** in a folder, or the system share menu |

The library workflow includes:

- **Album-scoped selection.** Scan the chosen library scope and recognize motion data from the actual resources.
- **Originals by default.** Optionally use a complete edited pair. The still and movie always come from the same selected version.
- **Direct Live Photo import.** Add the still and paired video in one asset-creation request, then associate the new asset with the selected album.
- **Library metadata.** Keep original resource names, capture date, and location when available from trusted source metadata.
- **Controlled iCloud access.** Downloads and monitoring during the current app session are opt-in.
- **Recoverable delivery.** Persistent task records support deduplication, import/share retries, and safe cleanup of the app's own cache.

Source files and library assets stay intact. Library changes happen only when you choose an import destination. The app checks the created asset and its paired resources; real-library playback, HDR rendering, iCloud behavior, and receiving-device compatibility still need end-to-end validation.

## What stays with your photo

### Cover timestamps, mapped to the real frame

A cover timestamp identifies the selected moment **inside the motion clip**. MomentStays reads the source timing metadata and maps it through the actual media timeline. For Live Photos, it writes the corresponding `com.apple.quicktime.still-image-time` timed marker; in the other direction, it reads that marker to restore the Android cover position.

Frame alignment is checked, with a default tolerance of half a frame. Missing, ambiguous, or out-of-range timing is reported instead of silently selecting the midpoint. Optional manifests record source timing, the mapped frame, and alignment error.

The Photos capture date is separate metadata and is carried into the new library asset when available.

### Remuxed media, verified sample by sample

Video and audio move into the destination container as their **original compressed samples**. Output verification checks sample hashes, sizes, counts, and presentation timestamps (PTS).

Static-image passthrough paths keep the original JPEG/HEIC image encoding. Full resources are used throughout—no thumbnail or video-frame substitute for the original still. New results must pass validation before replacing an existing output.

### HDR data with a defined meaning

| Source data | Behavior |
| --- | --- |
| Existing Ultra HDR JPEG | Preserve the gain map and its parameters; the default JPEG-preservation path also keeps the original base-image encoding. |
| Supported Apple Gain Map | Convert through the supported Apple luminance model to an interoperable gain map. Gain-map conversion can involve encoding. |
| Interpretable ISO gain data | Preserve the coded images and supplement metadata only when the complete parameters can be explained. |
| HEIC passthrough | Retain coded image items, auxiliary data, and supported properties. Rendering Apple-private HDR on Android depends on the receiving device. |
| SDR or unknown private HDR | Keep SDR as SDR. Report unsupported HDR rather than inventing a gain map or silently claiming conversion. |

Private HDR conversion is off by default; enable it explicitly in export settings when needed. Burst processing remains available with HDR conversion off.

Some validated private static extensions can be retained as opaque data. Retaining those bytes does not guarantee another device can render the private HDR format.

## Burst migration (experimental)

Copy an Android burst to an iPhone and you get a pile of loose photos. MomentStays recognizes the burst group and writes Apple burst markers so Photos groups it again.

| Source | Recognized when |
| --- | --- |
| Google | JPEG bursts with original `IMG_date_time_BURSTnnn[_COVER]` filenames |
| Samsung | JPEG bursts carrying valid SEF burst information |
| Huawei / Honor | JPEG bursts in known filename formats; newer Huawei/Honor formats may not be recognized |

- **Direction:** Android → Apple only, JPEG only.
- **Representative photo:** you choose it in the burst migration plan; the first frame is never assumed.
- **Missing frames:** existing members keep their original numbers; gaps are not filled and the original total is not guessed.
- **Independent export:** optionally export the selected frames as-is, without burst markers.
- **Originals and checks:** source files are archived intact; after import, Photos membership and the representative photo are checked.
- **HDR:** private HDR conversion is off by default and does not affect burst processing.

Bursts from Xiaomi, OPPO, vivo and other brands, and HEIC bursts, are not supported yet. Experimental support is based on known file formats, not every device or OS version.

## Supported workflows

| Direction | Formats and targets |
| --- | --- |
| Android → Apple | Google-compatible Motion Photo JPEG, supported Huawei/Honor, Samsung SEF, OPPO and vivo V2 containers; validated Samsung HEIC layouts → JPEG/HEIC + MOV |
| Apple → Android | JPEG: Google/generic (recommended for newer Honor), Xiaomi, Samsung, Huawei, Honor (fallback), OPPO, vivo V2. HEIC: Samsung only, retaining the existing HEIC encoding (Google and Xiaomi Motion Photos do not use HEIC) |
| Android → Android | Google → Honor: validated Google Motion Photo JPEG, preserving the complete original video and source cover; Honor → Google: recognized Honor Motion Photo JPEG. No HEIC |
| Burst, Android → Apple (experimental) | JPEG bursts from Google, Samsung and known Huawei/Honor formats → JPEG with Apple burst markers, or independent photos |

Batch processing includes progress, cancellation, verified resume, skip/overwrite decisions, optional JSON manifests/reports, and separate auxiliary-track export. A single-frame auxiliary track is never stretched into fabricated motion.

Each photo can use an auxiliary high-resolution frame as its cover while keeping primary-track motion. Candidate-photo mode exports every cover as a separate Live Photo, or keeps only the main photo live and exports the rest as stills. Library delivery creates separate assets for these candidates.

Vendor support applies to the layouts the parser can validate, not every device or firmware. See the [format scope](docs/product/双向转换与移动布局.md) (Chinese).

## Build & run

Building requires Xcode Command Line Tools. The default build produces a Universal macOS app:

```bash
git clone https://github.com/LinoFish/MomentStays.git
cd MomentStays
bash apple/macos/scripts/build_app.sh
open dist/MomentStays.app
```

A built app requires no Python, FFmpeg, ExifTool, Homebrew, or additional runtime. GitHub Releases ship separate Apple Silicon (`arm64`) and Intel (`x86_64`) packages. To build for a specific architecture locally:

```bash
bash apple/macos/scripts/build_app.sh --arm64
bash apple/macos/scripts/build_app.sh --x86_64
bash apple/macos/scripts/build_app.sh --universal
```

To produce a DMG, ZIP, and checksum list from the built app:

```bash
python3 -m pip install --target .build/dmg-tools -r apple/macos/packaging/dmg-requirements.txt
bash apple/macos/scripts/make_dmg.sh
```

The DMG uses only the app icon, Applications link and a drag arrow. The user guide is available from the app; licenses are inside the app bundle. These Python tools are needed only for packaging; app users do not need them.

Builds stay in local `dist/`. Current runtime validation is based on Intel/macOS 12; ARM hardware remains to be validated. The app uses ad-hoc signing without Developer ID signing or Apple notarization, so a downloaded copy may require approval in macOS security settings.

### First conversion

1. Select the direction and add files, a folder, or a Photos-library selection.
2. Choose the format and delivery destination: folder, Photos album, or system sharing.
3. Start conversion and review the queue/report. Stop or retry delivery when needed.

When importing files manually into Photos, select the matching JPEG/HEIC and MOV together. Independent auxiliary MOV files are ordinary videos. Keep the output folder outside the source folder.

## Local by design

Conversion and verification run locally. Personal sample photos, converted outputs, full reports, build products, and editor captures are excluded from this repository. The project artwork is code-drawn SVG and uses no personal media.

Optional reports can contain source paths, EXIF, dates, and hashes—keep them local. Run the publication audit before sharing source changes:

```bash
python3 scripts/check_publish.py
```

## Development

The Python converter is no longer maintained. The Rust engine (`core/`) and Swift UI/system bridge (`apple/shared/`) form the application; Python remains only for the macOS check scripts, packaging and documentation tooling. The app runs independently of it.

```bash
cd core && cargo test --release && cd ..
bash apple/macos/scripts/build_gui_tests.sh
python3 apple/macos/scripts/check_gui_engine.py
python3 apple/macos/scripts/check_workspace.py
```

Native layout checks use fictional data and require an available macOS desktop:

```bash
bash apple/macos/scripts/build_app.sh --diagnostics
python3 apple/macos/scripts/check_swiftui_ui.py
```

The repository is split by platform. Each platform directory owns its UI, build scripts and tests; shared behavior lives in `core/`.

| Area | Location |
| --- | --- |
| Cross-platform Rust core (parsing, remux, vendor writers, CLI, C ABI) | `core/` |
| Swift bridge and system interfaces for Apple platforms | `apple/shared/` |
| macOS app: SwiftUI, task state, Photos and sharing | `apple/macos/Sources/` |
| macOS build scripts, regression checks and test fixtures | `apple/macos/scripts/`, `apple/macos/tests/`, `apple/shared/tests/` |
| macOS app metadata, DMG layout and icon drawing | `apple/macos/packaging/` |
| Linux GNOME desktop app | `linux/` |
| Windows CLI (`momentstays`) | `core/` |
| Repository-wide tools (publication audit, website sync) | `scripts/` |
| Project icon and README artwork | [Brand assets](docs/branding/README.md) |

New to MomentStays? Start with the **[User Guide](docs/USER_GUIDE.md)** ([简体中文版](docs/USER_GUIDE.zh-CN.md)) — every feature explained, including auxiliary tracks and Photos library import.

Further technical documentation is currently in Chinese: [implementation](docs/development/SwiftUI实现说明.md), [library integration](docs/design/图库识别与自动入册规范.md), [sharing](docs/design/输出位置与系统共享规范.md), and [local fixtures/privacy](docs/development/本地样片与隐私.md).

Complex timelines, unknown HEIF structures, and unsupported private HDR may be rejected explicitly. Actual Photos playback/import, iCloud, third-party sharing, phone-gallery HDR, and ARM hardware are not covered by the synthetic regression suite.

## FAQ

### How do I convert a Samsung or Xiaomi Motion Photo to an Apple Live Photo?

Add the Motion Photo file (or a folder, or a Photos-library selection) in MomentStays, choose the Android → Apple direction, and deliver the result to a Photos album or as a JPEG/HEIC + MOV pair. The cover timestamp is mapped to the real frame, and the video/audio streams are remuxed without re-encoding.

### Can I convert an iPhone Live Photo back to an Android Motion Photo?

Yes. In the Apple → Android direction, MomentStays reads the paired image + MOV and its still-image-time marker, and writes a Motion Photo for Google/generic (recommended for newer Honor phones), Xiaomi, Samsung, Huawei, Honor (fallback), OPPO, or vivo V2 layouts (JPEG), or the Samsung layout (HEIC; Google and Xiaomi Motion Photos are JPEG-only).

Newer Honor phones have been verified to recognize Google-format files exported by MomentStays. The Honor option remains a fallback. The separate Android → Android direction supports Google → Honor (safely validated Google Motion Photo JPEG) and Honor → Google (recognized Honor Motion Photo JPEG); unsupported or ambiguous structures are rejected.

### Does converting a Motion Photo lose quality?

No video or audio re-encoding takes place: the original compressed samples are remuxed and verified sample by sample. Supported image paths keep the original JPEG/HEIC encoding, and existing Ultra HDR gain maps are preserved. One exception: Apple HEIC → Android JPEG cannot be lossless. The still image must be re-encoded because the format changes and HEIC support on Android is limited, and an Apple HDR gain map converted for Android may not be bit-exact. Choose the Samsung HEIC target to keep the original HEIC encoding.

### Which phones and formats are supported?

Google-compatible Motion Photo JPEGs, supported Samsung (including SEF and validated HEIC layouts), Xiaomi, Huawei/Honor, OPPO, and vivo V2 containers. See the Supported workflows table above for the exact directions and formats.

### Do Android bursts stay grouped on iPhone?

Yes, experimentally. MomentStays writes Apple burst markers and checks the group and representative photo after import into Photos. You choose the representative photo, or export the frames as independent photos.

### Which brands' bursts are supported?

Experimental support covers JPEG bursts from Google, Samsung and known Huawei/Honor formats, Android → Apple only. Newer Huawei/Honor formats may not be recognized; Xiaomi, OPPO and vivo bursts and HEIC bursts are not supported yet.

### Is MomentStays free and private?

Yes. MomentStays is open source under GPL-3.0-only, runs entirely on your Mac, and never uploads your photos.

## Acknowledgements

Thank you to the projects, authors and maintainers whose work MomentStays builds on:

- **Dependencies:** [oxideav-h265](https://github.com/OxideAV/oxideav-h265), [jpeg-decoder](https://github.com/image-rs/jpeg-decoder), [RustCrypto](https://github.com/RustCrypto/hashes) (`sha2`, `md-5`), [serde_json](https://github.com/serde-rs/json) and the rest of the Rust core's 34 locked third-party crates, statically linked into the app.
- **Format research:** [MotionTrans](https://github.com/Huakira/MotionTrans), [Live Photo Box](https://github.com/LengxiQwQ/live-photo-box), [ExifTool](https://exiftool.org/), [motionphoto](https://github.com/doodspav/motionphoto), [OpenHarmony](https://github.com/openharmony/multimedia_image_framework), [libultrahdr](https://github.com/google/libultrahdr) and [libheif](https://github.com/strukturag/libheif).
- **Test samples:** [MotionPhotoSamples](https://github.com/NightMean/MotionPhotoSamples).
- **Website font:** [Noto Serif SC](https://github.com/notofonts/noto-cjk) under the [SIL OFL 1.1](docs/branding/fonts/OFL.txt); see [font credits](docs/branding/fonts/README.md).

Versions, licenses and the full license texts of shipped components are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

The original source code and documentation are licensed under the **GNU General Public License v3.0 only (GPL-3.0-only)**. You may use, study, modify and redistribute them; if you distribute a modified or unmodified build, you must do so under GPL-3.0-only and provide the corresponding source. All tagged releases were published under GPL-3.0-only; source published on the main branch between 2026-11-18 and 2026-11-27, while it was briefly MIT-licensed, remains available under MIT as published.

The names **MomentStays**, **留刻** and **片刻栖所** and the app icon are not licensed under the GPL. Forks must use a different name and icon, and official app-store builds are published only by LinoFish. See [TRADEMARKS.md](TRADEMARKS.md). Contributions are accepted under the [contributor license agreement](CONTRIBUTING.md).

See [LICENSE](LICENSE), [copyright](COPYRIGHT), and [third-party/distribution notes](THIRD_PARTY_NOTICES.md). Personal input media and separately licensed system or third-party components retain their own rights and terms.
