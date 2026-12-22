//! Request mode `batch-plan` and the plan half of `batch::run`.
use crate::engine_support;
use engine_support::{b64, motion, Dir};
use momentstays_core::engine::batch::{self, Kind, RunRequest};
use momentstays_core::engine::options::ConversionOptions;
use momentstays_core::engine::request::{self, row_json};
use momentstays_core::engine::scanrow::ScanRow;
use momentstays_core::engine::{hdr, NoNative, StopToken};
use momentstays_core::model::{Cover, Vendor};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn plan(req: Value) -> Value {
    let mut req = req;
    req["mode"] = json!("batch-plan");
    if req["folder_export"].is_null() {
        req["folder_export"] = json!(false);
    }
    let reply = request::handle(&NoNative, &request::NoEvents, &StopToken::new(), &req).unwrap();
    // Windows joins with `\`; the decisions are the same.
    serde_json::from_str(&reply.to_string().replace("\\\\", "/")).unwrap()
}

fn by_id(plan: &Value) -> BTreeMap<String, Value> {
    plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].as_str().unwrap().to_owned(), i.clone()))
        .collect()
}

const VERSION: &str = "1:2:3:4:5";

/// A pure item: a fabricated row whose version matches the item's.
fn item(id: &str, path: &str, row: Value) -> Value {
    let mut r = json!({"source": path, "version": {"device": 1, "inode": 2, "size": 3,
        "modified_ns": "4", "changed_ns": "5"}});
    for (k, v) in row.as_object().unwrap() {
        r[k] = v.clone();
    }
    json!({"id": id, "path": path, "row": r, "version": VERSION})
}

fn folder(dir: &Path) {
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let base = || b64("tests/fixtures-pycli/base.jpg.b64");
    std::fs::write(
        dir.join("google.jpg"),
        motion(Cover::Time(800_000), Vendor::Google),
    )
    .unwrap();
    std::fs::write(
        dir.join("sub/nested.jpg"),
        motion(Cover::Frame(2), Vendor::Huawei),
    )
    .unwrap();
    std::fs::write(dir.join("static.jpg"), base()).unwrap();
    std::fs::write(
        dir.join("hdr.jpg"),
        hdr::ultra(&base(), &base(), 2.0).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("unknown.jpg"), b"\xff\xd8\xff\xe0 nope").unwrap();
    for n in [
        "IMG_20230108_205201_BURST001_COVER.JPG",
        "IMG_20230108_205201_BURST002.JPG",
        "IMG_20230108_205201_BURST003.JPG",
    ] {
        std::fs::write(dir.join(n), base()).unwrap();
    }
}

fn scan(sources: &[PathBuf]) -> Vec<ScanRow> {
    batch::scan(
        &NoNative,
        sources,
        "to-apple",
        &StopToken::new(),
        Some(2),
        |_| {},
        |_, _| {},
    )
    .unwrap()
}

#[test]
fn plan_matches_what_run_does_with_the_same_rows() {
    let d = Dir::new("plan-vs-run");
    let src = d.0.join("in");
    folder(&src);
    let sources = vec![src.clone()];
    let rows = scan(&sources);
    let out = d.0.join("out");
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let row = row_json(r);
            json!({"id": r.relative, "path": row["source"], "row": row, "version": row["version"]})
        })
        .collect();
    // The base is the folder the selection mirrors (`paths::selection`).
    let base = momentstays_core::engine::paths::normalized(&src);
    // `run` writes under the normalized output (8.3 names expanded on Windows).
    let normalized_out = momentstays_core::engine::paths::normalized(&out);
    let p = plan(
        json!({"items": items, "output": normalized_out, "base": base, "direction": "to-apple"}),
    );
    assert!(p["error"].is_null(), "{p:#}");
    let run = batch::run(
        &NoNative,
        &RunRequest {
            sources: &sources,
            output: &out,
            options: &ConversionOptions::default(),
            scan_rows: Some(&rows),
            concurrency: Some(1),
        },
        &StopToken::new(),
        None,
        |_| {},
    )
    .unwrap();
    let items = by_id(&p);
    assert_eq!(
        p["total"],
        run.report_data["performance"]["conversion_entries"]
    );
    for f in run.report_data["files"].as_array().unwrap() {
        let source = PathBuf::from(f["source"].as_str().unwrap());
        let rel = source
            .strip_prefix(&base)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let planned = &items[&rel];
        if f["classification"] == "static" {
            assert_eq!(planned["action"], "skip-static", "{rel}");
        } else {
            assert_ne!(planned["action"], "skip-static", "{rel}");
        }
        if let Some(output) = f["output"].as_str() {
            assert_eq!(planned["target"], output.replace('\\', "/"), "{rel}");
        }
    }
    assert_eq!(items["google.jpg"]["classification"], "motion");
    assert_eq!(
        items["google.jpg"]["expected_names"],
        json!({"still": "google.jpg", "video": "google.mov"})
    );
    assert_eq!(items["sub/nested.jpg"]["relative"], "sub/nested.jpg");
    assert_eq!(items["hdr.jpg"]["classification"], "static-hdr");
    assert!(items["hdr.jpg"]["target"]
        .as_str()
        .unwrap()
        .ends_with("hdr.jpg.static-hdr"));
    assert_eq!(items["unknown.jpg"]["reason"], "unconfirmed");
    let leader = &items["IMG_20230108_205201_BURST001_COVER.JPG"];
    assert_eq!(leader["classification"], "burst-leader");
    let follower = &items["IMG_20230108_205201_BURST003.JPG"];
    assert_eq!(follower["action"], "follow");
    assert_eq!(follower["burst_leader"], leader["id"]);
    assert_eq!(follower["target"], leader["target"]);
    assert!(!p["active"].as_array().unwrap().contains(&follower["id"]));
    // Order: Finder-style over the full path, as the selection sorts.
    let order: Vec<&str> = p["order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let mut sorted = order.clone();
    sorted.sort_by(|a, b| {
        momentstays_core::engine::paths::standard_compare(
            &base.join(a).to_string_lossy(),
            &base.join(b).to_string_lossy(),
        )
    });
    assert_eq!(order, sorted);
}

#[test]
fn rows_are_used_only_while_the_version_matches() {
    let p = plan(json!({"output": "/out", "items": [
        item("fresh", "/in/a.jpg", json!({"motion": true})),
        {"id": "changed", "path": "/in/b.jpg", "version": "1:2:3:4:6",
         "row": {"source": "/in/b.jpg", "motion": true, "version": "1:2:3:4:5"}},
        {"id": "unversioned", "path": "/in/c.jpg", "row": {"source": "/in/c.jpg", "static": true}},
        {"id": "unscanned", "path": "/in/d.jpg"},
    ]}));
    let items = by_id(&p);
    assert_eq!(items["fresh"]["action"], "convert");
    assert_eq!(items["fresh"]["target"], "/out/a.jpg.livephoto");
    assert_eq!(items["changed"]["action"], "inspect");
    assert_eq!(items["changed"]["reason"], "stale-scan");
    assert_eq!(items["unversioned"]["reason"], "stale-scan");
    assert_eq!(items["unscanned"]["reason"], "not-scanned");
    assert_eq!(items["unscanned"]["classification"], "unknown");
    assert_eq!(p["base"], "/in");
    assert_eq!(p["total"], 4);
}

#[test]
fn require_motion_rejects_everything_else_with_a_reason() {
    let p = plan(json!({"output": "/out", "require_motion": true, "items": [
        item("m", "/in/m.jpg", json!({"motion": true})),
        item("s", "/in/s.jpg", json!({"static": true})),
        item("h", "/in/h.jpg", json!({"static": true, "hdr": "Ultra HDR"})),
        item("u", "/in/u.jpg", json!({})),
        {"id": "n", "path": "/in/n.jpg"},
    ]}));
    let items = by_id(&p);
    assert_eq!(items["m"]["action"], "convert");
    for (id, reason) in [
        ("s", "static"),
        ("h", "static"),
        ("u", "not-motion"),
        ("n", "not-scanned"),
    ] {
        assert_eq!(items[id]["action"], "reject", "{id}");
        assert_eq!(items[id]["reason"], reason, "{id}");
        assert!(items[id]["target"].is_null());
    }
    assert_eq!(p["order"], json!(["m"]));
    assert_eq!(p["total"], 1);
}

#[test]
fn static_photos_skip_and_photo_time_turns_them_into_time_repairs() {
    let items = || {
        json!([
            item("s", "/in/s.jpg", json!({"static": true})),
            item("m", "/in/m.jpg", json!({"motion": true}))
        ])
    };
    let p = plan(json!({"output": "/out", "items": items()}));
    let i = by_id(&p);
    assert_eq!(i["s"]["action"], "skip-static");
    assert!(i["s"]["target"].is_null());
    assert_eq!(p["total"], 1);
    assert_eq!(p["active"], json!(["m"]));
    let p = plan(
        json!({"output": "/out", "items": items(), "options": {"photo_time": {"mode": "fill"}}}),
    );
    let i = by_id(&p);
    assert_eq!(i["s"]["classification"], "time-repair");
    assert_eq!(i["s"]["target"], "/out/s.jpg.time-repair");
    assert_eq!(i["s"]["expected_names"], json!({"static": "s.jpg"}));
    assert_eq!(
        p["effective_options"]["photo_time"],
        json!({"mode": "fill"})
    );
}

#[test]
fn top_level_listing_rejects_nested_hidden_and_non_photos() {
    let items = json!([
        item("a", "/in/a.jpg", json!({"motion": true})),
        item("n", "/in/sub/n.jpg", json!({"motion": true})),
        item("h", "/in/.h.jpg", json!({"motion": true})),
        {"id": "t", "path": "/in/t.txt"},
        item("dup", "/in/a.jpg", json!({"motion": true})),
    ]);
    let top = by_id(&plan(
        json!({"output": "/out", "base": "/in", "listing": "top-level", "items": items}),
    ));
    assert_eq!(top["a"]["action"], "convert");
    assert_eq!(top["n"]["reason"], "nested");
    assert_eq!(top["h"]["reason"], "hidden");
    assert_eq!(top["t"]["reason"], "not-photo");
    assert_eq!(top["dup"]["reason"], "duplicate");
    let all = by_id(&plan(
        json!({"output": "/out", "base": "/in", "items": items}),
    ));
    assert_eq!(all["n"]["target"], "/out/sub/n.jpg.livephoto");
    assert_eq!(all["h"]["action"], "convert");
    assert_eq!(all["t"]["reason"], "not-photo");
}

#[test]
fn case_folded_clash_is_reported_on_the_plan_and_its_items() {
    let p = plan(json!({"output": "/out", "items": [
        item("1", "/in/A.jpg", json!({"motion": true})),
        item("2", "/in/a.jpg", json!({"motion": true})),
        item("3", "/in/b.jpg", json!({"motion": true})),
    ]}));
    assert_eq!(p["error"]["code"], "output-collision");
    assert_eq!(p["error"]["message"], batch::CLASH);
    let i = by_id(&p);
    assert_eq!(i["1"]["clash"], true);
    assert_eq!(i["2"]["clash"], true);
    assert!(i["3"].get("clash").is_none());
    // Per item, the same names land in separate folders.
    let p = plan(json!({"output": "/out", "layout": "per-item", "items": [
        item("1", "/in/A.jpg", json!({"motion": true})),
        item("2", "/in/x/a.jpg", json!({"motion": true})),
    ]}));
    assert!(p["error"].is_null());
    let i = by_id(&p);
    assert_eq!(i["1"]["target"], "/out/1/A.jpg.livephoto");
    assert_eq!(i["2"]["target"], "/out/2/a.jpg.livephoto");
    assert_eq!(i["2"]["relative"], "a.jpg");
}

#[test]
fn request_errors_are_codes_not_guesses() {
    let code = |req: Value| plan(req)["error"]["code"].as_str().unwrap_or("").to_owned();
    assert_eq!(
        code(
            json!({"output": "/out", "items": [{"id": "x", "path": "/a.jpg"}, {"id": "x", "path": "/b.jpg"}]})
        ),
        "duplicate-id"
    );
    assert_eq!(
        code(
            json!({"output": "/out", "items": [{"id": "x", "path": "/a.jpg", "row": {"source": "/b.jpg"}}]})
        ),
        "source-list-changed"
    );
    assert_eq!(
        code(
            json!({"output": "/out", "layout": "per-item", "items": [{"id": "../x", "path": "/a.jpg"}]})
        ),
        "invalid-id"
    );
    assert_eq!(
        code(
            json!({"output": "/out", "base": "/elsewhere", "items": [{"id": "x", "path": "/in/a.jpg"}]})
        ),
        "outside-base"
    );
    for bad in [
        json!({"mode": "batch-plan", "items": []}),
        json!({"mode": "batch-plan", "output": "/o", "layout": "tree"}),
        json!({"mode": "batch-plan", "output": "/o", "items": [{"id": "x"}]}),
    ] {
        assert!(request::handle(&NoNative, &request::NoEvents, &StopToken::new(), &bad).is_err());
    }
    let p =
        plan(json!({"output": "/out", "existing": "skip", "stop": "after-current", "items": []}));
    assert_eq!(
        (p["existing"].as_str(), p["stop"].as_str()),
        (Some("skip"), Some("after-current"))
    );
    assert_eq!(p["layout"], "mirror");
    assert_eq!(p["listing"], "recursive");
    assert_eq!(p["total"], 0);
}

#[test]
fn burst_groups_reserve_for_their_largest_member() {
    let row = |name: &str, index: u64| ScanRow {
        source: PathBuf::from(format!("/in/{name}")),
        relative: name.into(),
        burst: Some(json!({"group_id": "g", "index": index})),
        ..ScanRow::default()
    };
    let entries: Vec<PathBuf> = ["b1.jpg", "b2.jpg", "b3.jpg", "solo.jpg"]
        .iter()
        .map(|n| PathBuf::from(format!("/in/{n}")))
        .collect();
    let relatives: Vec<String> = entries
        .iter()
        .map(|e| e.file_name().unwrap().to_string_lossy().into())
        .collect();
    let options = ConversionOptions {
        burst_plans: vec![json!({"id": "g"})],
        ..Default::default()
    };
    let rows = vec![
        Some(row("b1.jpg", 1)),
        Some(row("b2.jpg", 2)),
        Some(row("b3.jpg", 3)),
        None,
    ];
    let p = batch::plan(
        entries.clone(),
        relatives,
        rows,
        &options,
        &vec![PathBuf::from("/out"); 4],
    );
    assert_eq!(
        p.kinds,
        [
            Kind::BurstLeader,
            Kind::BurstFollower,
            Kind::BurstFollower,
            Kind::Convert
        ]
    );
    assert_eq!(p.active, [0, 3]);
    assert_eq!(p.total, 4);
    fn sizes(m: &[(&str, u64)]) -> impl Fn(&Path) -> Option<u64> {
        let m: BTreeMap<String, u64> = m.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        move |f: &Path| m.get(f.file_name().unwrap().to_str().unwrap()).copied()
    }

    let s = sizes(&[
        ("b1.jpg", 10),
        ("b2.jpg", 30),
        ("b3.jpg", 20),
        ("solo.jpg", 99),
    ]);
    assert_eq!(
        p.admission_entry(0, &s),
        1,
        "largest member, not the leader"
    );
    assert_eq!(
        p.admission_entry(1, &s),
        3,
        "a single file reserves for itself"
    );
    // An unreadable member counts as the largest; the last of equals wins.
    let s = sizes(&[("b1.jpg", 10), ("b3.jpg", 20)]);
    assert_eq!(p.admission_entry(0, &s), 1);
    let s = sizes(&[("b1.jpg", 5), ("b2.jpg", 5), ("b3.jpg", 5)]);
    assert_eq!(p.admission_entry(0, &s), 2);
}
