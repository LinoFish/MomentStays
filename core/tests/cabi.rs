//! C ABI smoke test (ROADMAP item 10): compile `cabi_smoke.c` against
//! the committed header, link the release staticlib, and run it.
//!
//! The staticlib is a declared crate-type (`crate-type = ["rlib",
//! "staticlib"]`), so a plain `cargo build` / `cargo test` produces it
//! next to the rlib; this test fails clearly if it is absent instead of
//! silently skipping, because the C ABI is a shipped surface.

use base64::Engine;
use std::process::Command;

fn manifest() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn target_dir() -> std::path::PathBuf {
    if let Ok(t) = std::env::var("CARGO_TARGET_DIR") {
        return std::path::PathBuf::from(t);
    }
    manifest().join("target")
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ms-cabi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Newest mtime among the lib sources (recursively under src/ plus
/// Cargo.toml, which feeds the version string).
fn newest_source_mtime(dir: &std::path::Path) -> std::time::SystemTime {
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(t) = e.metadata() else { continue };
            if t.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                if let Ok(m) = t.modified() {
                    newest = newest.max(m);
                }
            }
        }
    }
    newest
}

/// The release staticlib, built on demand when missing or older than
/// the lib sources (`cargo test` only builds the rlib). The nested build
/// is bounded: if it cannot finish in time (e.g. a target-dir lock),
/// the test fails with a clear message instead of hanging.
fn ensure_staticlib() -> std::path::PathBuf {
    let lib = target_dir().join("release").join("libmomentstays_core.a");
    let stale = match std::fs::metadata(&lib) {
        Err(_) => true,
        Ok(m) => match m.modified() {
            Err(_) => true,
            Ok(t) => {
                let src = newest_source_mtime(&manifest().join("src")).max(
                    std::fs::metadata(manifest().join("Cargo.toml"))
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                );
                src > t
            }
        },
    };
    if stale {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let mut child = Command::new(cargo)
            .arg("build")
            .arg("--release")
            .arg("--lib")
            .arg("--manifest-path")
            .arg(manifest().join("Cargo.toml"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("failed to run cargo build for the staticlib");
        let mut waited = 0;
        let status = loop {
            match child.try_wait().expect("cargo build wait failed") {
                Some(s) => break s,
                None => {
                    if waited >= 2400 {
                        let _ = child.kill();
                        panic!("cargo build --release --lib timed out; run it manually, then rerun the test");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    waited += 1;
                }
            }
        };
        assert!(
            status.success() && lib.exists(),
            "cargo build --release --lib failed; run it manually, then rerun the test"
        );
    }
    lib
}

fn build_smoke() -> std::path::PathBuf {
    let lib = ensure_staticlib();
    let out = tmp("cabi_smoke");
    let mut cmd = Command::new("cc");
    cmd.arg("-O2")
        .arg("-I")
        .arg(manifest().join("include"))
        .arg(manifest().join("tests").join("cabi_smoke.c"))
        .arg(&lib)
        .arg("-o")
        .arg(&out);
    if cfg!(target_os = "linux") {
        cmd.args(["-lpthread", "-ldl", "-lm"]);
    }
    if cfg!(target_vendor = "apple") {
        cmd.args([
            "-framework",
            "CoreFoundation",
            "-framework",
            "CoreGraphics",
            "-framework",
            "ImageIO",
            "-framework",
            "CoreMedia",
            "-framework",
            "AVFoundation",
            "-lobjc",
        ]);
    }
    let res = cmd.output().unwrap();
    assert!(
        res.status.success(),
        "cc failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    out
}

fn fixture(name: &str) -> Vec<u8> {
    let text = std::fs::read_to_string(manifest().join("tests/fixtures-pycli").join(name)).unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(text.trim_ascii())
        .unwrap()
}

#[test]
fn c_abi_smoke() {
    // Windows is skipped outright, not just when `cc` is missing:
    // stock Windows runners either have no `cc`, or a MinGW `cc`
    // (via Git) that cannot link the Rust staticlib without
    // MSVC-style system libs, so probing for `cc` is not enough
    // to decide. The C ABI's real consumer is the Swift bridge
    // (macOS), which CI covers; a Windows C toolchain check
    // would need MSVC flags and is future work. Same skip
    // pattern as the ffprobe differential check.
    if cfg!(target_os = "windows") {
        eprintln!("Windows: skipping C ABI smoke test (needs a macOS/Linux C toolchain)");
        return;
    }
    let exe = build_smoke();
    // Version round-trip.
    let v = Command::new(&exe).arg("--version").output().unwrap();
    assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stderr));
    assert_eq!(
        String::from_utf8_lossy(&v.stdout).trim(),
        env!("CARGO_PKG_VERSION")
    );
    // Real Motion Photo fixture: JSON ok, format present, video present.
    let input = tmp("in.jpg");
    std::fs::write(&input, fixture("motion.jpg.b64")).unwrap();
    let out = Command::new(&exe).arg(&input).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("C program prints JSON");
    assert_eq!(json["ok"], true);
    assert!(json["format"].as_str().is_some_and(|f| !f.is_empty()));
    assert!(json["video_bytes"].as_u64().is_some_and(|n| n > 0));
    // Invalid bytes are JSON `ok: false`, not a crash.
    let bad = tmp("bad.bin");
    std::fs::write(&bad, b"not a photo at all").unwrap();
    let out = Command::new(&exe).arg(&bad).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("C program prints JSON");
    assert_eq!(json["ok"], false);
}

#[test]
fn c_abi_workspace_call_roundtrip() {
    let req = serde_json::json!({
        "op": "start-preflight",
        "messages": true,
        "can_start": true,
        "is_preview": false,
        "manual_prompt_presented": false,
        "manual_preparation": false,
        "burst_approved": false,
        "has_selected_burst_groups": false,
        "queue_scope": "ready",
        "has_manual_items": true
    })
    .to_string();
    let resp =
        unsafe { momentstays_core::engine::cabi::ms_workspace_call(req.as_ptr(), req.len()) };
    assert!(!resp.is_null());
    let mut len = 0usize;
    let ptr = unsafe { momentstays_core::ffi::ms_core_bytes(resp, 0, &mut len) };
    assert!(!ptr.is_null() && len > 0);
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
    unsafe { momentstays_core::ffi::ms_core_free(resp) };
    assert_eq!(v["decision"], "manual_prompt");
    assert_eq!(v["follows_results"], true);
    assert_eq!(v["next_queue_scope"], "manual");
}

#[test]
fn c_abi_workspace_session_roundtrip() {
    use momentstays_core::engine::cabi::{
        ms_workspace_session_call, ms_workspace_session_free, ms_workspace_session_new,
    };
    use momentstays_core::ffi::{ms_core_bytes, ms_core_free};

    let call = |session, payload: serde_json::Value| -> serde_json::Value {
        let req = payload.to_string();
        let resp = unsafe { ms_workspace_session_call(session, req.as_ptr(), req.len()) };
        assert!(!resp.is_null());
        let mut len = 0usize;
        let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
        assert!(!ptr.is_null() && len > 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
        unsafe { ms_core_free(resp) };
        v
    };

    let session = ms_workspace_session_new();
    assert!(!session.is_null());

    let sync = call(
        session,
        serde_json::json!({
            "op": "sync_items",
            "items": [{
                "id": "/a/p1.jpg",
                "name": "p1.jpg",
                "relative": "p1.jpg",
                "manufacturer": "Google",
                "detail": "",
                "hdr": "SDR",
                "hdr_kind": "sdr",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "0.4s",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": "p1",
            }],
            "burst_groups": [],
        }),
    );
    assert_eq!(sync["ok"], true);
    assert_eq!(sync["items_count"], 1);

    let full = call(
        session,
        serde_json::json!({
            "op": "plan",
            "messages": true,
            "diff_items": true,
            "settings": { "direction": "to-apple", "destination": "folder", "output_confirmed": true },
            "burst_choices": {},
            "selected_ids": [],
            "has_explicit_selection": false,
            "queue_scope": "ready",
            "feature_filters": [],
            "search": "",
            "unconverted_export": "none",
            "unconverted_output_set": false,
            "migration_target_confirmed": true,
            "scan_complete": true,
            "is_busy": false,
            "sharing": false,
            "output_is_chosen": true,
            "manual_plan_active": false,
            "manual_preparation": false,
            "manual_prompt_presented": false,
            "default_time_zone": "UTC",
            "manual_cover_ids": [],
            "custom_cover_ids": [],
            "manual_midpoint_ids": [],
        }),
    );
    assert_eq!(full["items_mode"], "full");
    assert_eq!(full["motion_count"], 1);

    let delta = call(
        session,
        serde_json::json!({
            "op": "plan",
            "messages": true,
            "diff_items": true,
            "settings": { "direction": "to-apple", "destination": "folder", "output_confirmed": true },
            "burst_choices": {},
            "selected_ids": [],
            "has_explicit_selection": false,
            "queue_scope": "ready",
            "feature_filters": [],
            "search": "nonexistent",
            "unconverted_export": "none",
            "unconverted_output_set": false,
            "migration_target_confirmed": true,
            "scan_complete": true,
            "is_busy": false,
            "sharing": false,
            "output_is_chosen": true,
            "manual_plan_active": false,
            "manual_preparation": false,
            "manual_prompt_presented": false,
            "default_time_zone": "UTC",
            "manual_cover_ids": [],
            "custom_cover_ids": [],
            "manual_midpoint_ids": [],
        }),
    );
    assert_eq!(delta["items_mode"], "delta");
    assert!(delta["changed_items"].as_array().unwrap().is_empty());
    assert!(delta["visible_indices"]["all"]
        .as_array()
        .unwrap()
        .is_empty());

    unsafe { ms_workspace_session_free(session) };
}

#[test]
fn c_abi_delivery_store_batch_roundtrip() {
    use momentstays_core::engine::cabi::ms_delivery_store_call;
    use momentstays_core::ffi::{ms_core_bytes, ms_core_free};

    let root = tmp("delivery-batch");
    let _ = std::fs::remove_dir_all(&root);
    let call = |payload: serde_json::Value| -> serde_json::Value {
        let req = payload.to_string();
        let resp = unsafe { ms_delivery_store_call(req.as_ptr(), req.len(), std::ptr::null()) };
        assert!(!resp.is_null());
        let mut len = 0usize;
        let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
        assert!(!ptr.is_null() && len > 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
        unsafe { ms_core_free(resp) };
        v
    };

    let resp = call(serde_json::json!({
        "action": "inspected-batch",
        "root": root.to_string_lossy(),
        "scope": "album|to-apple|original",
        "entries": [
            { "id": "a1", "version": "v1" },
            { "id": "a2", "version": "v2" }
        ]
    }));
    assert_eq!(resp["ok"], true);

    let ver = call(serde_json::json!({
        "action": "inspection-version",
        "root": root.to_string_lossy(),
        "scope": "album|to-apple|original",
        "id": "a2"
    }));
    assert_eq!(ver["version"], "v2");

    let batch_rec = call(serde_json::json!({
        "action": "save-records-batch",
        "root": root.to_string_lossy(),
        "records": [
            { "key": "k1", "assetID": "id1", "albumID": "alb", "state": "completed", "message": "" },
            { "key": "k2", "assetID": "id2", "albumID": "alb", "state": "completed", "message": "" }
        ]
    }));
    assert_eq!(batch_rec["ok"], true);

    let recs = call(serde_json::json!({
        "action": "records",
        "root": root.to_string_lossy()
    }));
    assert_eq!(recs["records"]["k1"]["state"], "completed");
    assert_eq!(recs["records"]["k2"]["state"], "completed");

    let _ = std::fs::remove_dir_all(&root);
}
