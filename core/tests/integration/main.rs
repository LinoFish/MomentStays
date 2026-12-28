//! Consolidated integration test binary for momentstays-core.
//!
//! Grouping independent test modules into a single test crate avoids
//! linking dozens of separate binaries while keeping module-based filtering
//! (e.g. `cargo test audio_delivery`).

#[path = "../common/mod.rs"]
mod common;
#[path = "../engine_support/mod.rs"]
mod engine_support;

mod android;
mod apple_hdr;
mod audio_delivery;
mod batch_outcome;
mod batch_per_item;
mod batch_perform;
mod batch_plan;
mod batch_plan_corpus;
mod burst;
mod convert_cli;
mod cover;
mod delivery_store;
mod direction_catalog;
mod engine;
mod engine_hdr;
mod engine_output;
mod error_kind;
mod exif_time;
mod export;
mod ffi_bridge;
mod files;
mod fixtures;
mod fuzz_entrypoints;
mod fuzz_light;
mod golden_journey;
mod google_burst;
mod heic;
mod heic_matrix;
mod heif_fixtures;
mod honor_ehdr;
mod honor_hdr;
mod inspection_cache;
mod live;
mod live2motion;
mod live_still_heic;
mod manual_legacy;
mod messages_catalog;
mod mett;
mod mp4_limits;
mod oppo_uhdr;
mod output;
mod platform;
mod pycli;
mod qtmeta;
mod recovery;
mod remux;
mod samples;
mod scan;
mod static_hdr;
mod strict_boundaries;
mod track_info;
mod vendor_burst;
mod vendors;
mod xmp_parser;
mod zerocopy;
