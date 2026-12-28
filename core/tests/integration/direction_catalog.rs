//! Integration tests for DirectionCatalog + PlatformCapabilities across
//! `workspace_state::handle_request`, `engine::request::handle`, and
//! `messages::annotate` localization coverage.

use momentstays_core::engine::direction_catalog::{
    output_availability, DirectionCatalog, PlatformCapabilities,
};
use momentstays_core::engine::request::{handle, NoEvents};
use momentstays_core::engine::{workspace_state, StopToken};
use momentstays_core::messages::{annotate, render, VERBATIM};
use momentstays_core::platform::SystemNative;
use serde_json::{json, Value};

fn assert_all_annotated_non_verbatim(value: &Value, path: &str) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k.ends_with("_message") {
                    let code = v["code"].as_str().unwrap_or("");
                    assert_ne!(
                        code,
                        VERBATIM,
                        "verbatim message at {path}.{k}: {v} (original: {:?})",
                        map.get(&k[..k.len() - 8])
                    );
                    let en = render(v, "en").expect("render en");
                    let zh = render(v, "zh").expect("render zh");
                    assert!(!en.is_empty(), "empty en at {path}.{k}");
                    if let Some(orig) = map.get(&k[..k.len() - 8]).and_then(Value::as_str) {
                        assert_eq!(zh, orig, "zh round-trip mismatch at {path}.{k}");
                    }
                } else {
                    assert_all_annotated_non_verbatim(v, &format!("{path}.{k}"));
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                assert_all_annotated_non_verbatim(item, &format!("{path}[{i}]"));
            }
        }
        _ => {}
    }
}

#[test]
fn workspace_and_engine_endpoints_return_identical_catalogs() {
    for caps in [
        json!({"photos_library": true, "system_share": true}),
        json!({"photos_library": false, "system_share": false}),
    ] {
        let ws = workspace_state::handle_request(&json!({
            "op": "direction-catalog",
            "capabilities": caps,
        }))
        .unwrap();
        let eng = handle(
            &SystemNative,
            &NoEvents,
            &StopToken::new(),
            &json!({
                "mode": "direction-catalog",
                "capabilities": caps,
            }),
        )
        .unwrap();
        assert_eq!(ws, eng);
    }
}

#[test]
fn catalog_and_output_availability_localize_without_verbatim() {
    for caps in [
        json!({"photos_library": true, "system_share": true}),
        json!({"photos_library": false, "system_share": false}),
    ] {
        let mut catalog = workspace_state::handle_request(&json!({
            "op": "direction-catalog",
            "capabilities": caps,
        }))
        .unwrap();
        annotate(&mut catalog);
        assert_all_annotated_non_verbatim(&catalog, "catalog");

        for direction in [
            "to-apple",
            "to-android",
            "android-to-android",
            "honor-to-google",
        ] {
            for export_mode in [
                "livephoto",
                "livephoto+auxiliary",
                "auxiliary-only",
                "livephoto+candidates",
            ] {
                let mut avail = workspace_state::handle_request(&json!({
                    "op": "output-availability",
                    "direction": direction,
                    "export_mode": export_mode,
                    "capabilities": caps,
                }))
                .unwrap();
                annotate(&mut avail);
                assert_all_annotated_non_verbatim(
                    &avail,
                    &format!("output_availability({direction},{export_mode})"),
                );
            }
        }
    }
}

#[test]
fn macos_vs_linux_platform_capability_pruning_matrix() {
    let mac = DirectionCatalog::for_platform(PlatformCapabilities::macos());
    let linux = DirectionCatalog::for_platform(PlatformCapabilities::linux());

    assert_eq!(mac.groups.len(), linux.groups.len());
    assert_eq!(mac.directions.len(), linux.directions.len());

    // Common vs experimental grouping is platform-independent.
    let common_mac = &mac.group("common").unwrap().direction_ids;
    let common_linux = &linux.group("common").unwrap().direction_ids;
    assert_eq!(
        common_mac,
        &vec!["apple".to_string(), "honorToGoogle".to_string()]
    );
    assert_eq!(common_mac, common_linux);

    // Import & output gating differs cleanly by PlatformCapabilities.
    let apple_mac = mac.entry("apple").unwrap();
    let apple_linux = linux.entry("apple").unwrap();
    assert!(apple_mac.allows_photos_library_import);
    assert!(!apple_linux.allows_photos_library_import);
    assert!(apple_mac.output_availability.allows_photos);
    assert!(!apple_linux.output_availability.allows_photos);
    assert!(apple_linux.output_availability.allows_folder);

    // Android routes allow system share on macOS, never on Linux.
    for id in [
        "honorToGoogle",
        "google",
        "xiaomi",
        "samsung",
        "huawei",
        "honor",
        "oppo",
        "vivo",
        "googleToHonor",
    ] {
        let m = mac.entry(id).unwrap();
        let l = linux.entry(id).unwrap();
        assert!(!m.output_availability.allows_photos, "{id}");
        assert!(m.output_availability.allows_share, "{id}");
        assert!(m.output_availability.allows_folder_and_share, "{id}");
        assert!(!l.output_availability.allows_photos, "{id}");
        assert!(!l.output_availability.allows_share, "{id}");
        assert!(!l.output_availability.allows_folder_and_share, "{id}");
        assert!(l.output_availability.allows_folder, "{id}");
    }

    // Auxiliary-only export mode disables Photos even on macOS.
    let aux = output_availability("to-apple", "auxiliary-only", PlatformCapabilities::macos());
    assert!(!aux.allows_photos);
    assert!(!aux.allows_folder_and_photos);
    assert!(aux.allows_folder);
    assert!(!aux.allows_share);
}
