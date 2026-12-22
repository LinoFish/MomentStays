//! iOS per-item batches: `batch-plan` with `layout: per-item` and a target
//! `preset`, `scan` with `skip_unsupported`, and `batch` with `outcome`
//! (one call per item answers what the finished row means).
use crate::engine_support;
use engine_support::{b64, motion, Dir};
use momentstays_core::engine::request;
use momentstays_core::engine::{NoNative, StopToken};
use momentstays_core::model::{Cover, Vendor};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn call(req: Value) -> Value {
    let reply = request::handle(&NoNative, &request::NoEvents, &StopToken::new(), &req).unwrap();
    serde_json::from_str(&reply.to_string().replace("\\\\", "/")).unwrap()
}

fn slash(p: &Path) -> String {
    momentstays_core::engine::paths::normalized(p)
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn preset_picks_direction_and_vendor_like_the_ios_rule() {
    let cases = [
        ("apple", "to-apple", None),
        ("Apple", "to-apple", None),
        ("samsung", "to-android", Some("samsung")),
        ("Google", "to-android", Some("google")),
        ("XIAOMI", "to-android", Some("xiaomi")),
        ("vivo", "to-android", Some("vivo")),
        ("googleToHonor", "to-android", Some("google")),
        ("nokia", "to-android", Some("google")),
        ("", "to-android", Some("google")),
    ];
    for (preset, direction, vendor) in cases {
        let p = call(
            json!({"mode": "batch-plan", "output": "/out", "layout": "per-item",
            "preset": preset, "items": []}),
        );
        assert_eq!(p["direction"], direction, "{preset}");
        if let Some(v) = vendor {
            assert_eq!(p["effective_options"]["android"]["vendor"], v, "{preset}");
        }
    }
    // An explicit direction wins over a preset.
    let p = call(
        json!({"mode": "batch-plan", "output": "/out", "direction": "to-apple",
        "preset": "samsung", "items": []}),
    );
    assert_eq!(p["direction"], "to-apple");
}

#[test]
fn per_item_plans_never_group_a_burst_across_items() {
    let d = Dir::new("per-item-burst");
    let names = [
        "IMG_20230108_205201_BURST001_COVER.JPG",
        "IMG_20230108_205201_BURST002.JPG",
    ];
    let mut items = Vec::new();
    for n in names {
        std::fs::write(d.0.join(n), b64("tests/fixtures-pycli/base.jpg.b64")).unwrap();
    }
    let rows = call(
        json!({"mode": "scan", "inputs": [d.0.join(names[0]), d.0.join(names[1])], "full_rows": true}),
    );
    for (i, row) in rows["rows"].as_array().unwrap().iter().enumerate() {
        items.push(json!({"id": format!("u{i}"), "path": row["source"], "row": row, "version": row["version"]}));
    }
    let mirror = call(json!({"mode": "batch-plan", "output": "/out", "items": items.clone()}));
    let kinds: Vec<&str> = mirror["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["classification"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"burst-follower"), "{mirror:#}");
    let per =
        call(json!({"mode": "batch-plan", "output": "/out", "layout": "per-item", "items": items}));
    for i in per["items"].as_array().unwrap() {
        assert_ne!(i["action"], "follow", "{per:#}");
        // A lone frame leads its own group, as a run of that one file does.
        assert_eq!(i["burst_leader"], i["id"]);
        assert!(i["target"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/out/{}/", i["id"].as_str().unwrap())));
    }
    assert_eq!(per["active"].as_array().unwrap().len(), 2);
}

#[test]
fn scan_can_leave_out_files_that_are_not_photos() {
    let d = Dir::new("scan-skip");
    std::fs::write(
        d.0.join("a.jpg"),
        motion(Cover::Time(800_000), Vendor::Google),
    )
    .unwrap();
    std::fs::write(d.0.join("b.png"), b"png").unwrap();
    let inputs = json!([d.0.join("a.jpg"), d.0.join("b.png")]);
    assert!(request::handle(
        &NoNative,
        &request::NoEvents,
        &StopToken::new(),
        &json!({"mode": "scan", "inputs": inputs})
    )
    .is_err());
    let rows = call(
        json!({"mode": "scan", "inputs": inputs, "skip_unsupported": true, "full_rows": true}),
    );
    let rows = rows["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["motion"], true);
    let none =
        call(json!({"mode": "scan", "inputs": [d.0.join("b.png")], "skip_unsupported": true}));
    assert_eq!(none["rows"], json!([]));
}

/// What one per-item run answers: plan, run into `<output>/<id>` with the
/// scan rows, outcome from the same call.
fn run_item(
    out: &Path,
    id: &str,
    inputs: Value,
    preset: &str,
    rows: Option<&Value>,
) -> (Value, Value) {
    let mut item = json!({"id": id, "path": inputs[0]});
    if let Some(r) = rows {
        item = json!({"id": id, "path": r["source"], "row": r, "version": r["version"]});
    }
    let p = call(
        json!({"mode": "batch-plan", "output": out, "layout": "per-item",
        "preset": preset, "items": [item]}),
    );
    let planned = p["items"][0].clone();
    let mut req = json!({"mode": "batch", "folder_export": false, "inputs": inputs, "output": out.join(id),
        "direction": p["direction"], "vendor": p["effective_options"]["android"]["vendor"],
        "include_report_data": true, "concurrency": 1, "outcome": {"result_files": true}});
    if let Some(r) = rows {
        req["scan_rows"] = json!([r]);
    }
    (planned, call(req))
}

#[test]
fn one_call_per_item_answers_the_outcome_and_its_files() {
    let d = Dir::new("per-item-outcome");
    let src = d.0.join("in");
    std::fs::create_dir_all(&src).unwrap();
    let base = || b64("tests/fixtures-pycli/base.jpg.b64");
    std::fs::write(
        src.join("Motion One.jpg"),
        motion(Cover::Time(800_000), Vendor::Samsung),
    )
    .unwrap();
    std::fs::write(src.join("still.jpg"), base()).unwrap();
    std::fs::write(
        src.join("hdr.jpg"),
        momentstays_core::engine::hdr::ultra(&base(), &base(), 2.0).unwrap(),
    )
    .unwrap();
    // `run` writes under the normalized output (8.3 names expanded on Windows).
    let out = momentstays_core::engine::paths::normalized(&d.0.join("out"));
    let scanned = call(
        json!({"mode": "scan", "inputs": [src.join("Motion One.jpg"), src.join("still.jpg"), src.join("hdr.jpg")],
        "full_rows": true, "skip_unsupported": true, "concurrency": 1}),
    );
    let rows: BTreeMap<String, Value> = scanned["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["relative"].as_str().unwrap().to_owned(), r.clone()))
        .collect();
    // Motion: converted, the still then the movie, at the planned target.
    let (planned, reply) = run_item(
        &out,
        "u1",
        json!([src.join("Motion One.jpg")]),
        "apple",
        rows.get("Motion One.jpg"),
    );
    assert_eq!(planned["action"], "convert");
    let o = &reply["outcome"]["items"][0];
    assert_eq!(reply["outcome"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(o["category"], "converted", "{reply:#}");
    let target = planned["target"].as_str().unwrap();
    assert_eq!(o["output"], target);
    assert_eq!(
        o["result_files"],
        json!([
            format!("{target}/Motion One.jpg"),
            format!("{target}/Motion One.mov")
        ])
    );
    for f in o["result_files"].as_array().unwrap() {
        assert!(Path::new(f.as_str().unwrap()).is_file(), "{f}");
    }
    // Static: skipped before any run.
    assert_eq!(rows["still.jpg"]["static"], true);
    let p = call(
        json!({"mode": "batch-plan", "output": out, "layout": "per-item", "preset": "apple",
        "items": [{"id": "u2", "path": rows["still.jpg"]["source"], "row": rows["still.jpg"], "version": rows["still.jpg"]["version"]}]}),
    );
    assert_eq!(p["items"][0]["action"], "skip-static");
    // Static HDR: an unchanged copy, counted as copied; its one file.
    let (planned, reply) = run_item(
        &out,
        "u3",
        json!([src.join("hdr.jpg")]),
        "apple",
        rows.get("hdr.jpg"),
    );
    assert_eq!(planned["classification"], "static-hdr");
    let o = &reply["outcome"]["items"][0];
    assert_eq!(o["category"], "copied", "{reply:#}");
    let target = planned["target"].as_str().unwrap();
    assert_eq!(o["result_files"], json!([format!("{target}/hdr.jpg")]));
    // Back to Android from the Live Photo pair: the verified motion photo.
    let pair = out.join("u1").join("Motion One.jpg.livephoto");
    let (_, reply) = run_item(
        &out,
        "u4",
        json!([pair.join("Motion One.jpg"), pair.join("Motion One.mov")]),
        "Samsung",
        None,
    );
    let o = &reply["outcome"]["items"][0];
    assert_eq!(o["category"], "converted", "{reply:#}");
    let files = o["result_files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{reply:#}");
    assert!(
        files[0].as_str().unwrap().ends_with("/Motion One.MP.jpg"),
        "{reply:#}"
    );
    assert!(Path::new(files[0].as_str().unwrap()).is_file());
    assert!(slash(Path::new(files[0].as_str().unwrap())).contains("/u4/"));
    // Without `result_files` the reply is what it was (no paths, manifest names only).
    let reply = call(
        json!({"mode": "batch", "folder_export": false, "inputs": [pair.join("Motion One.jpg"), pair.join("Motion One.mov")],
        "output": out.join("u5"), "direction": "to-android", "include_report_data": true, "outcome": {}}),
    );
    assert!(reply["outcome"]["items"][0].get("result_files").is_none());
    assert_eq!(
        reply["outcome"]["items"][0]["files"]["video"],
        "Motion One.mov"
    );
    let reply = call(
        json!({"mode": "batch", "folder_export": false, "inputs": [pair.join("Motion One.jpg"), pair.join("Motion One.mov")],
        "output": out.join("u6"), "direction": "to-android", "include_report_data": true}),
    );
    assert!(reply.get("outcome").is_none());
}
