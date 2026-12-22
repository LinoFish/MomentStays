# Rust batch engine (`core/src/engine`)

The Rust replacement for the Swift engine in `apple/shared`. It keeps the
Swift engine's request keys, option JSON, manifest and report keys,
`implementation` revisions, output names and user-facing texts, so results
written by the Swift app are resumed, verified and delivered unchanged.

Byte and container work runs in Rust. Pixel and codec work goes through
`engine::Native`, implemented by the direct Rust Apple platform backend.

## Swift → Rust map

| Swift | Rust |
|---|---|
| `ConversionOptions`, `AndroidOptions` (+ `json`) | `engine::options` |
| `NativeBatch.files/selection/relative/validateOutput/normalized/root` | `engine::paths` |
| `ScanRow`, `SourceVersion`, `NativeBatch.scanFile` | `engine::scanrow` |
| `NativeBatch.verify/publish/restoreNames/convert/run/scan` | `engine::batch` |
| `BatchScheduling` (worker count, memory budget, reservations, admission) | `engine::decisions::scheduling` (run by `engine::batch::perform`) |
| `MotionLive.movie`, `exportAuxiliary`, `PhotoFormat.repairAuxiliaryDuration` | `engine::movie` |
| `PhotoFormat.liveStill`, `PhotoHDR.upgradeISO/colorProfile/ultra/packGainMap`, `legacyGain` math | `engine::still` |
| `CoverCandidateSession` | `engine::candidates` (frame decode via `Native::frame_jpeg`) |
| `AndroidExport`, `AndroidHDR.prepare` | `engine::android` |
| `AndroidTransfer` | `engine::transfer` |
| `NativeDriver.swift` modes | `engine::request` (+ `momentstays driver`) |

Revisions written: `gui-native-1.1.5` (to Apple), `reverse-native-1.2.1`
(to Android), `google-to-honor-a-modern-1` (Google → Honor). Resume accepts
the same earlier revisions as Swift.

Besides the NativeDriver modes (`format`, `scan`, `batch`,
`android-assemble`, `android-still`, `cover-candidates`), the request layer
has the calls the UI makes outside a batch: `scan-file` (one row, with the
version used to reuse it in `batch` via `scan_rows`), `android-pair`
(Photos import, preview), `preview-cover` (cover frame and candidates for
the motion preview, replacing `sourceCoverTiming` there), `still-check`
(the import guard on stills), plus `movie` and `export-auxiliary`.

Shared UI decisions (`engine::decisions`, for macOS and the GNOME app):
`hdr-kinds` (stable `hdr_kind` codes, also in every scan row), `filename-time`
(capture time from an original filename), `track-info` (per-track sample
facts from MP4/MOV bytes), `action-blocking-reason` (per-item conversion
blocker), `queue-state` (a queue item's static HDR flag, convertibility,
initial state and queue category), `live-selection` (still paired with a
selected Live movie) and the input selection (`decisions::selection`):
`input-files` (photos under a file or folder: hidden entries, symlinks and
package contents skipped, an unreadable folder fails the selection),
`input-selection` (inputs expanded, deduplicated, Finder-ordered, with their
common base folder; `"android": true` lets a chosen movie stand for its
still) and `validate-output` (the output folder must not be or lie inside a
source folder). URLs travel as `{"path", "dir"}` because Swift URL equality
depends on `hasDirectoryPath`. Their file-system facts and Foundation path
semantics come from an `Fs`: on Apple platforms `platform/apple_fs.rs`
(CFURL resource values and directory enumerator, `localizedStandardCompare`
flags, `getattrlist(ATTR_CMN_FULLPATH)` plus swift-foundation path
standardization for `standardizedFileURL.resolvingSymlinksInPath()`),
elsewhere `std::fs` (`PortableFs`). `normalized-paths` and `standard-order`
expose the normalization and ordering for the parity check.
The conversion settings model (`decisions::settings`) answers
`conversion-settings-tables` (defaults of a new settings value; which routes
export to Android, which vendor writes HEIC (Samsung only), which
destinations import into Photos, share or use a cache folder; the direction
and vendor of each target preset and the preset of each direction/vendor)
and `conversion-settings` (one settings value: `normalized` (the constraints
between options: Android routes never ask or import into Photos, Apple
routes never share, auxiliary-only never imports, candidates or chosen
covers force the primary track, a blank album title becomes `MomentStays`,
HEIC only for Samsung, qualities clamped to 0.01...1 with 0.95 for a value
JSON cannot carry), `options` (the engine option fields, with `carry` naming
the per-source maps that reach the engine; qualities pass through),
`private_hdr_available` / `private_hdr_enabled` (the experiment is off by
default and unavailable for Google → HONOR and auxiliary-only Apple output),
`destinations`, `action` and `preset`).
Second-stage photo-time planning and EXIF writing (`decisions::photo_time`,
`engine::photo_time_io`) answer `photo-time-facts` (single-photo plain-file
check, supported single-still check, IPTC/EXIF/TIFF/XMP capture dates, and
SHA-256 digest), `photo-time-plan` (the planning order: original filenames
compared numerically and case-insensitively in `en_US_POSIX`, ties by photo
path; each distinct photo once, reading its facts in core when `facts` is
omitted and returning each planned photo's `digest`; a photo with any nonblank
existing date (IPTC, EXIF original/digitized, TIFF, XMP) is preserved, never
overwritten; otherwise its filename time in the chosen zone, or the synthetic
filename-order time `now + n`; refused outside EXIF years 1...9999),
`photo-time-fallbacks` (the synthetic order times of the sources of a
conversion), `photo-time-output` (what happens to one converted still:
never written over a date its source had, order times only with synthetic
times on, motion containers refused), `photo-time-write` (destination conflict
check, source digest check, non-empty-date guard, lossless metadata write to a
staged `.writing-*` file, read-back verification of `DateTimeOriginal`,
`DateTimeDigitized` and `OffsetTimeOriginal`/XMP date, and atomic non-overwriting
publish when `publish` is true), and `photo-time-publish` (source digest recheck
and atomic non-overwriting publish of a staged file after caller feature
verification). `filename-time` with a `zone` also answers `resolved` instants:
wall-clock tokens in the zone (a time the zone skips is rejected, a repeated one
takes its first occurrence, Julian dates before 1582-10-15, as Foundation's
Gregorian calendar does). Zone offsets, filename order and ImageIO metadata I/O
come from the host: on Apple platforms `platform/apple_time.rs` (Foundation
`NSTimeZone`, `CFStringCompareWithOptionsAndLocale`, CF NFC for Swift `String <`)
and `platform/apple_photo_time.rs` (CoreFoundation resource values and ImageIO
reading/lossless writing for JPEG, HEIC/HEIF, PNG, TIFF); elsewhere fixed
`UTC`/`GMT±hh:mm` zones and pure-Rust metadata reading plus lossless JPEG EXIF
writing.
The file-export record (`decisions::file_export`) answers
`file-export-remaining` (the frozen originals a later run still exports once a
conversion delivered some: the `source`, `sources` and burst members' sources
of every converted or resumed entry are done), `file-export-results` (one
export item per result folder, the first), `file-export-record` with a
`stage`: `planned` (the plan's rejected files are the report so far, their
failures the counts, state `正在导出`), `gate` (no export when stopped
(`已停止`) or nothing was planned (`本轮无待导出项` without rejected files,
else `没有可导出项`); an export resumes complete earlier output and asks about
any other, `existing_output: resume`, `ask_existing_output: true`),
`finished` (the export's counts plus the plan's failures, the rejected files
ahead of the exported ones, `已停止` / `部分失败` / `已结束`) and
`interrupted` (`待继续（本轮已停止）` when stopped before it began, else
`已停止` or `未完成`); `file-export-view` (the record's summary text and the
files it exported, copied or resumed), `library-import-decision` (a Photos
import creates an asset only without a record or for a definitely unsubmitted
`pending` one; an existing asset is never recreated, a missing committed or
uncertain one is an error) and `burst-library-recognized` (Photos holds
exactly the expected assets, more than one, with one shared nonempty burst
identifier, one representative, all in that group). Values Swift read with
`as? String` / `as? [String]` / `as? [[String:Any]]` are read the same way,
and strings compare as Swift `String`s (canonical equivalence, the photo-time
host's `key`). `delivery-keys` returns, for a list of `items` in one call,
each delivered file's dedupe key: SHA-256 of the canonical JSON (keys sorted
by byte order, compact) of the conversion `options` plus `delivery_revision`
(`1.3.1` for `to-apple`, else `1.3.0`) and either the Photos `origin`
(`asset`, `version`, `edited`) or `source_sha256`. It replaced Swift's
`DeliveryStore.key`; keys of records from older app versions are not
translated, so such an item may be imported once more. The record's storage
(`DeliveryStore` persistence, `DeliveryTask` summaries, `DeliveredFile.verify`,
dedup keys, `collect`, `stageShare` and safe cache cleanup now live in
`engine::delivery_store`, exposed over `ms_delivery_store_call`).
The scan-inspection cache (`decisions::inspection_cache`) answers
`inspection-cache-tables` (every decision over every combination of facts, so
the app asks once per process and looks decisions up locally; a scan never
calls the bridge per file) and `inspection-cache-plan` (one decision, with a
`stage`: `entry`, `projection`, `finish`, `evict`, `stamps`). A cancelled
selection evicts nothing; a completed one evicts every entry outside it. Per
file: no version (`lstat` regular file) drops the entry; a different version
replaces it (its snapshot removed); an image over 256 MiB with a burst
filename gets the limited row and is never parsed; `to-android` lists the
sibling movies and drops its stored row when their versions changed. A stored
row of the direction is a hit; otherwise `to-android` runs the pair
validation and every other direction reads the source and shares one neutral
parse (its stored error, or its snapshot, parsing again when the snapshot is
gone): `to-apple` answers the neutral row, the transfer directions validate
the parsed photo. Capture-time facts are read once per entry, the Honor
private HDR preflight once per entry and only for an Honor private HDR row.
Stored folder inventories and listings are reused only while every stamp had
a version and is unchanged; movie selections and pair versions compare whole
stamp lists (two missing versions are equal). Extension lists come from the
tables. The stateful incremental cache itself (`engine::inspection_cache::InspectionCache`)
now lives in Rust `core` and owns the per-file `lstat` version tracking,
directory inventories/listings, sibling stamps, compact private temporary
snapshots, capture-time/HDR preflight facts, cancellation, and
changed-during-inspection checks; Swift `SourceInspectionCache` is a thin
wrapper over `ms_inspection_cache_*`.
Batch scheduling (`decisions::scheduling`) decides a batch's worker count
(1 when the host is seriously or critically hot; else 4 for a scan or
pass-through remux conversion, 2 for a heavy conversion involving cover
candidates, chosen covers, legacy/private HDR conversion, or pixel
re-encoding, at most half the CPUs and one per 2 GiB of physical memory, at
least 1), the memory admitted at once (physical memory / 8, at least
256 MiB; 1 GiB when unknown), each item's reservation (its size, the whole
budget when unreadable, capped at the budget, times 4 for pass-through remux
or 24 for heavy work, at least 64 MiB and at most the budget) and
admission (items start in order, each when a worker is free and its
reservation fits beside the ones running; an idle scheduler always admits, so
a large item runs alone). A `scan` or `batch` request without `concurrency`
but with `host` facts (`cpus`, `physical_memory`, `thermal`) gets its worker
count from them, one decision per request; without either, the engine
decides for its own host (`available_parallelism`, `hw.memsize` or
`/proc/meminfo`, nominal heat). `batch-scheduling` answers lists of these
decisions (`limits` with optional `heavy` defaulting to `false`, `budgets`,
`costs`, `admits`, `workers`, and `simulations` that replay `perform`'s
admission for given reservations and run times) for the parity check.
The Apple app calls nine of them: `WorkspaceModel.actionBlockingReason`
(one `action-blocking-reason` call per plan revision for the whole queue),
`PhotoQueueItem` (`queue-state`: one call per scan batch for `initialState`,
`isConvertible` and `isStaticHDR`, and one per plan revision for
`WorkspaceModel.category`),
`PhotoTimeRepair` (`inferredTime`: `filename-time` with Foundation's own
stems, `"stems": true`, and a `zone`; `planSecondStep`: `photo-time-plan`
with core-read photo facts; `write`: `photo-time-write` + caller feature
verification + `photo-time-publish`; `PhotoTimeOutputProcessor`:
`photo-time-fallbacks` and `photo-time-output`) and `CoreInputSelection` (`input-files`, `input-selection`,
`validate-output`; formerly `NativeBatch.files` / `selection` /
`validateOutput` and `AndroidExport.selection`, whose movie branch is
`live-selection`) and `ConversionSettings` (`conversion-settings-tables` once
for defaults and choice facts, `conversion-settings` for `normalize()`,
`options`, the private HDR experiment, `destinations` and `actionTitle`;
titles, `summary`, `coverIndex(for:)` and the Codable form stay in Swift)) and the export record
(`FileExportRecord.summary` / `outputs`, `FileExportRequest.remainingOriginals`
/ `results` / `run` (`planned`, `gate`, `finished`), the interrupted states
`MacPlatformServices` sets, `LibraryImportPolicy.shouldCreate` and
`BurstLibraryFacts.recognized`; `DeliveryStore.key`, `collect`, `stageShare`
and the `DeliveryTask` summaries stay in Swift) and `SourceInspectionCache`
(thin wrapper around Rust `ms_inspection_cache_*`; `inspection-cache-tables`
stays tested by `CoreDecisionParityTests`) and
`BatchScheduling` (`CoreScheduling` sends the host facts with each `scan` /
`batch` request; reading `ProcessInfo` stays in Swift).
Parity with the removed Swift code is checked by
`apple/macos/scripts/check_core_decisions.py`. `MotionPreview` calls
`track-info` (`RustCore.trackInfo`) instead of `AVAssetReader` +
`AVAssetTrack.segments` for sample timestamps and edit-list presentation
timelines; `track-info` exposes `presented_timescale` (minimal common
timescale with edit-list movie-timescale offsets) so AAC priming edit-lists
and timed-metadata tracks behind non-integer-tick empty edits match CoreMedia
exactly (`24/24` identical in `check_core_decisions.py`). Preview playback
and frame decoding (`AVMutableComposition` / `AVAssetImageGenerator`) stay in
Swift.

### Batch plan (`batch-plan`)

`batch::run` is `plan` + `execute`: the selection and the scan (or the
reused `scan_rows`) give each file a row, `batch::plan` decides everything
else without touching the disk (kind per file: convert, static, static HDR,
time repair, burst leader/follower; burst groups; run order; the target
package of each run; the case-folded clash), and `batch::execute` carries it
out (static rows first with progress index 0, then the clash failure, then
bounded scheduling where a burst group reserves for its largest member).
`tests/batch_plan_corpus.rs` pins `batch::run` outcomes and event streams
recorded before the split.

Request mode `batch-plan` answers the same decisions for files the caller
lists, with nothing read from disk: `items` (`id`, `path`, optional `row` as
`scan`'s full rows give it, `version` as the row's `version` object or
`"dev:ino:size:mtime_ns:ctime_ns"`), `output`, optional `base`, `direction`,
`options` (as `batch`), `layout` `mirror|per-item` (`<output>/<id>/<name>`),
`listing` `recursive|top-level`, `existing` `ask|resume|skip|overwrite`,
`stop` `immediate|after-current` (both echoed for the executor) and
`require_motion`. A row is used only when its version equals the item's.
The reply has `order` (all planned ids, selection order), `active` (run
order), `total`, `effective_options`, `error` (`output-collision`,
`source-list-changed`, `duplicate-id`, `invalid-id`, `outside-base`) and per
item `classification` (`motion|static|static-hdr|time-repair|unknown|
burst-leader|burst-follower`), `action` (`convert|skip-static|follow|inspect|
reject`), `reason` (`motion`, `unconfirmed`, `not-scanned`, `stale-scan`,
`static`, `not-motion`, `nested`, `hidden`, `not-photo`, `duplicate`, …),
`target`, `expected_names`, `burst_leader` and `clash`. Folder exports
use the selected directory as `target` for flat items. `flat_namespace`
is their stable filename prefix, and `data_file` names the optional
manifest. `batch` and mirror plans default to folder export. Set
`folder_export: false` for internal package workflows. Per-item plans
default to package layout. Folder exports default to media only, and
`export_data_files: true` adds the available manifests, reports, and
archives. Apple Live Photo conversions retain their paired directory.
With `layout`
`per-item` each item is planned alone, as its own run is (no burst group
spans two items). Instead of `direction`, `preset` takes a target preset as
the user picked it (case-insensitive; `apple` → `to-apple`, any other →
`to-android` with that vendor, Google when unknown).

`scan` with `skip_unsupported` leaves out files that are not photos (no row)
instead of failing. `batch` with `outcome` (an object of `batch-outcome`
fields) answers in the same call what the finished rows mean (`outcome`, the
`batch-outcome` reply). There `result_files: true` adds per row
`result_files`, the output paths of the photo (`still`, `static` or
`motionphoto`) then the movie, with the run's verified names
(`verification.output_files`) for a row that lists none (iOS shows and saves
exactly these).

### Batch outcome (`batch-outcome`, `batch-job-settings`)

`decisions/batch_outcome.rs` answers what a finished batch means, for every
report row in one call: `files` (the `report_data.files` rows), `counts`,
`cancelled`, and for result files `output_mode` and `cover_sources` (the
sources with a chosen cover). A field of the wrong JSON type counts as
absent; a `files` list with a non-object element is empty. Per row (`items`,
in order): `category` (`converted|resumed|copied|skipped|static|failed`: an
unchanged copy that converted or resumed is `copied`, a row classified
`static` is `static`, an unknown status is `failed`), `original_copy`,
`source`, `output`, `detail` (else `error`), `files` (the manifest's
`output_files`, else the names a conversion writes for the output mode and a
cover choice) and `candidates` (`role`, `photo`, `video` for `original` and
`candidate_<n>`, n ≥ 0, sorted by role). Totals: `counts` as shown (a report
without a `copied` counter counts its unchanged copies out of `converted`),
`static`, `skipped_other` (skipped minus static), `summary` and `status`
(both with message codes `batch_outcome.*`). With an optional `plan` (a
`batch-plan` reply) each row carries the planned `id`, and `unreported`
lists the active ids no row reports.

`batch-job-settings` takes `targets` (`motion`, `burst`, `manual_midpoint`)
and answers the settings a job overrides: with no motion target outside a
burst `export_mode` `livephoto`, `track` `primary` and `clear_covers`; with a
confirmed manual midpoint `missing_time` `midpoint` (else nulls / false).

## Platform backend and host events

`platform::SystemNative` implements ImageIO and AVFoundation directly in Rust
on Apple: complete image checks, sRGB ICC, gray JPEG decode/encode, JPEG
re-encoding with source properties, HEIC gain-map reading (the existing
`heic_gain` module), and transformed video-frame JPEG extraction. Core
container, timing, HDR decisions and batch work remain platform independent.
On Linux, `--features linux-native` supplies the same backend through
libjpeg-turbo, lcms2, libheif and GStreamer (see `LINUX_NATIVE.md`); other
platforms (and default Linux builds) explicitly refuse codec operations.
The `Native` trait and optional `MsNative` codec callbacks allow another backend
without changing the engine. The macOS app supplies **no codec callbacks**.

Swift supplies only progress, existing-output decisions and scan-row delivery.
Callback contexts stay alive until the synchronous engine request has returned;
cancellation uses an owned `ms_stop_*` token. Image/video codec objects and
Objective-C autorelease pools belong to each Rust invocation.

Production macOS calls `ms_core_engine` for batch/convert, all scan projections,
Apple pairing, preview cover resolution, candidate preparation/export and the
Photos still-data guard, and `ms_inspection_cache_*` for incremental source
scanning. The UI retains preview rendering, settings, Photos/system sharing
services and report model.
The replaced Swift parser, writers, batch implementation and reference switch
have been removed. Swift fixture generation is compiled only into test drivers.

## C ABI

```c
void *ms_core_engine(const MsNative *native, const uint8_t *request, size_t len, void *token);
void *ms_delivery_store_call(const uint8_t *request, size_t len, const void *token);
void *ms_stop_new(void); void ms_stop_cancel(const void *); void ms_stop_free(void *);
void  ms_buffer_append(void *buffer, const uint8_t *data, size_t len);
void *ms_inspection_cache_new(void);
void  ms_inspection_cache_free(void *cache);
void  ms_inspection_cache_clear(void *cache);
void  ms_inspection_cache_remove_folder(const void *cache);
void *ms_inspection_cache_folder(const void *cache);
int32_t ms_inspection_cache_stats(const void *cache, MsInspectionCacheStats *out);
void *ms_inspection_cache_rows(void *cache, const MsNative *native, const uint8_t *request, size_t len, const void *token);
```

The request is the driver JSON (`{"mode":"batch", …}`); the reply is read
with `ms_core_bytes(r, 0, &len)` and released with `ms_core_free`.
Declarations: `apple/shared/RustCore.h`.

## Production engine checks (macOS)

```sh
apple/macos/scripts/build_gui_tests.sh
apple/macos/scripts/run_checks_with_rust.sh
```

The driver now calls the same `RustCore.engine` and direct platform backend as
the app. Only synthetic fixture generation remains Swift, in
`apple/shared/tests/TestFixtures.swift`. The runner supports
macOS Bash 3.2 empty argument arrays and never swaps the running driver.
Validation logs and limitations for the local integration are recorded outside
git in `.build/rust-engine-integration/handoff.md`.

## Known differences from the Swift engine

- **Movie writer.** The MOV is a sample-copy remux, not AVAssetWriter
  output. The content identifier is QuickTime keyed metadata
  (`moov/meta` `keys`/`ilst`); the still-image-time track uses the native
  iPhone `mebx` form with a 1/600 s marker sample, so
  `cover_duration_seconds` is 1/600 instead of the frame duration. Edit
  lists are kept. Whether Photos pairs these files has not been tested.
- **XMP serialization.** Google/Honor JPEG outputs use scoped namespaces
  and explicit closing tags matching the Honor-tested native profile. Other
  writers keep their existing serialization. Unchanged packets stay byte-identical.
  Old Google/Honor XMP profiles and MP4 layouts require explicit overwrite.
- **Timelines.** Times are matched exactly (integer ticks); a cover exactly
  halfway between two frames is refused rather than resolved to the first.
- **Scheduling.** The Apple hosts supply CPU count, physical memory and
  thermal state; the core decides the worker count from them. The memory
  budget comes from the core's own read of physical memory (`hw.memsize`,
  which is `ProcessInfo.physicalMemory`; Linux `/proc/meminfo`; 1 GiB
  elsewhere). Item sizes are read with `metadata` (following symlinks; the
  removed Swift `perform` used `lstat` and charged a non-regular file the
  whole budget). The scan inside a `batch` request for rows its `scan_rows`
  lack uses the engine's own host facts (nominal heat), as before.
- **Folder walk.** Finder ordering (`localizedStandardCompare`) and package
  detection (`.skipsPackageDescendants`) are approximated: case-insensitive
  natural sort, and a fixed list of package extensions.
- **Error texts** from parsing and I/O are the Rust core's (parsing has
  gone through Rust since `ms_core` op 0).


## Source-bound legacy Huawei manual covers

Only the Android → Apple engine scan/extract/preview/batch routes accept the validated legacy 40-byte Huawei layout. The global format parser and Android transfer routes remain strict. Opaque gaps are limited to the experimentally validated 5420-byte ctrace footer layout (LE payload length 5408 and `ctrace\0\0`); this is not a general specification of its contents.

`manual-cover-frames` takes `input` and an `output` MP4 preview path. It returns `source_sha256`, `source_version` (device/inode/size/mtime-ns/ctime-ns), `track_index: 0`, and presentation-sorted `frames` containing `frame_index`, `media_us`, and edit-list mapped `presented_us`. These values come from real samples, never nominal FPS. The response also includes `raw_hint_field`, `source_hints` and `hint_issues`. Legacy pair components are tried only as unconfirmed millisecond hypotheses in the media and presentation domains; actual sample/edit-list mapping validates each position, and equal frame positions merge their original sources. Hints never authorize conversion or replace the original source timestamp. Selecting a hint previews a frame; an explicit source-bound `manual_cover` is still required.

A batch accepts either one `manual_cover` or a normalized-source-path keyed `manual_covers` map. Each selection contains `source_sha256`, `source_version`, `track_index`, and `frame_index`. Source version, SHA, primary-track identity and frame range are rechecked before conversion/resume; missing choices, midpoint policies and auxiliary candidate indexes cannot authorize a legacy conversion. `cover_candidate_index` remains a different operation that replaces the still from the auxiliary track.

Legacy conversion preserves the camera still coding, writes `selected-user-frame` timing provenance, and archives the complete original source, original EXIF segments, private gap and trailer as hash-protected `legacy_*` output roles. These attachments and the required manifest are retained even when optional JSON export is disabled. Missing/tampered attachments reject verify/resume; publication and overwrite remain atomic and cancellation-safe. Photos receives only JPEG/MOV; App sharing packages the complete result as a ZIP.

The unified `momentstays` CLI keeps `momentstays_core` (`rlib`/`staticlib`) free of CLI parsing while sharing `engine` and `platform::SystemNative` (native codec availability depends on OS): `momentstays driver` dispatches stdin/stdout JSON through `engine::request`; `momentstays batch` runs `engine::batch::run` (Apple Live Photo packages, flat media exports, optional manifests and reports via `--data-files`, verified resume, bursts, static HDR); `momentstays scan` runs `engine::batch::scan` and emits `engine::request::row_json` rows; `momentstays motion-to-live`, `to-motion` and `vendor` keep single-file / flat-directory CLI ergonomics while delegating HDR, still packaging, movie remux/cover verification and Android assembly to `engine::{hdr,still,movie,live::motion,live::to_android}`. Lower-level container tools (`inspect`, `extract`, `bench`, `to-live`, `boxes`) stay direct and byte-level. Python remains a packaging/fixture/test harness tool, not the App conversion runtime.

Message codes (`crate::messages`, catalog `core/messages/catalog.json`): the
core's user-facing texts (plans, reasons, details, errors) stay the exact
Chinese (zh-Hans) texts they always were, because manifests, reports and
records keep and compare them. A request with `"messages": true` also gets a
`<key>_message` sibling (`<key>_messages` for a list of strings) for every
string with Chinese text in its reply, and so do the C bridge's progress and
scan-row events of that request: `{"code", "params"}`, where each parameter
is plain text (file names, numbers, system errors) or a nested message, and
`verbatim` carries a text no entry describes. Error replies of the C bridge
always carry `error_message`. Keys holding paths, names or identifiers are
skipped. Codes come from the catalog (every Chinese literal of the library,
checked by `tests/messages_catalog.rs`): an exact entry, else the most
specific template, else a join (`；`, newline, ` · `, `：`, `。`, `，`).
Rendering a message with the catalog's zh-Hans templates gives back exactly
the text the core wrote. `messages-encode`, `messages-catalog` and
`messages-corpus` serve the platform parity checks. The platforms localize
from the code: macOS through `apple/shared/CoreMessages.xcstrings` /
`CoreMessages.swift` (`CoreText` registers the codes RustCore receives and
removes them from the reply, so callers and stored records see the reply as
before), GNOME through gettext (`linux/src/core_messages.rs`, msgids in
`linux/po`). `python3 core/messages/generate.py` regenerates those files
after the catalog changes.
