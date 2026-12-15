//! Golden corpus for `batch::run` (migration item 9, step 1).
//!
//! The snapshot below was recorded on main (d3c0f17) before `batch::run` was
//! split into `plan` + `execute`; the split must leave every outcome and
//! every progress event byte-identical. Each case runs the real engine on
//! synthesized files (motion, static, static HDR, time repair, unknown,
//! bursts, nested/hidden/symlinked files, case-folded name clashes, scan
//! rows fresh/stale/version-less/missing/mismatched, existing outputs under
//! every policy, every direction, cancellation) and records the outcome with
//! timings and temp paths stripped. `MOMENTSTAYS_CORPUS_DUMP=<file>` writes
//! the full snapshot for diffing.
use crate::engine_support;
use engine_support::{b64, motion};
use momentstays_core::engine::batch::{self, ExistingOutput, Progress, RunRequest};
use momentstays_core::engine::options::ConversionOptions;
use momentstays_core::engine::scanrow::ScanRow;
use momentstays_core::engine::{hdr, NoNative, StopToken};
use momentstays_core::model::{Cover, Vendor};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const BURST: [&str; 3] = [
    "IMG_20230108_205201_BURST001_COVER.JPG",
    "IMG_20230108_205201_BURST002.JPG",
    "IMG_20230108_205201_BURST003.JPG",
];

fn base() -> Vec<u8> {
    b64("tests/fixtures-pycli/base.jpg.b64")
}

/// The mixed folder: every classification plus nested, hidden and linked files.
fn mixed(dir: &Path) {
    std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
    let w = |p: &str, b: Vec<u8>| std::fs::write(dir.join(p), b).unwrap();
    w("google.jpg", motion(Cover::Time(800_000), Vendor::Google));
    w("samsung.jpg", motion(Cover::Time(600_000), Vendor::Samsung));
    w("huawei.jpg", motion(Cover::Frame(2), Vendor::Huawei));
    w("static.jpg", base());
    w("Static10.jpg", base());
    w("static2.jpg", base());
    w("hdr.jpg", hdr::ultra(&base(), &base(), 2.0).unwrap());
    w(
        "unknown.jpg",
        b"\xff\xd8\xff\xe0 not really a jpeg".to_vec(),
    );
    w(
        "sub/nested.jpg",
        motion(Cover::Time(700_000), Vendor::Google),
    );
    w("sub/deeper/still.jpg", base());
    w(".hidden.jpg", motion(Cover::Time(800_000), Vendor::Google));
    w("notes.txt", b"ignored".to_vec());
    for n in BURST {
        w(n, base());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("google.jpg"), dir.join("link.jpg")).unwrap();
}

struct Case {
    sources: Vec<PathBuf>,
    output: PathBuf,
    options: ConversionOptions,
    rows: Option<Vec<ScanRow>>,
    policy: Option<ExistingOutput>,
    cancel_after: Option<usize>,
}

fn case(sources: Vec<PathBuf>, output: &Path, options: ConversionOptions) -> Case {
    Case {
        sources,
        output: output.to_path_buf(),
        options,
        rows: None,
        policy: None,
        cancel_after: None,
    }
}

fn scan(sources: &[PathBuf], direction: &str) -> Vec<ScanRow> {
    batch::scan(
        &NoNative,
        sources,
        direction,
        &StopToken::new(),
        Some(2),
        |_| {},
        |_, _| {},
    )
    .unwrap()
}

/// Strips what legitimately varies between runs (timings, temp roots,
/// report stamps, hashes of outputs whose bytes carry wall-clock times).
fn clean(v: &mut Value, roots: &[String]) {
    match v {
        Value::Object(m) => {
            let old = std::mem::take(m);
            for (k, x) in old {
                let mut key = Value::String(k);
                clean(&mut key, roots);
                m.insert(key.as_str().unwrap().to_owned(), x);
            }
            m.retain(|k, _| {
                !(k.ends_with("_seconds")
                    || k == "verification"
                    || k == "output_sha256"
                    || k == "identifier"
                    || k == "created"
                    || k == "created_at")
            });
            for x in m.values_mut() {
                clean(x, roots);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| clean(x, roots)),
        Value::String(s) => {
            let mut t = s.replace('\\', "/");
            for r in roots {
                t = t.replace(r.as_str(), "<T>");
            }
            *s = t;
        }
        _ => {}
    }
}

fn execute(name: &str, c: &Case, roots: &[String]) -> Value {
    let token = StopToken::new();
    let events = Mutex::new(Vec::<Value>::new());
    let decide = c.policy.map(|p| move |_: &Path, _: &Path| p);
    let result = batch::run(
        &NoNative,
        &RunRequest {
            sources: &c.sources,
            output: &c.output,
            options: &c.options,
            scan_rows: c.rows.as_deref(),
            concurrency: Some(1),
        },
        &token,
        decide
            .as_ref()
            .map(|d| d as &(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)),
        |p: &Progress| {
            let mut e = events.lock().unwrap();
            e.push(json!([p.index, p.total, p.relative, p.status, p.detail]));
            if c.cancel_after.is_some_and(|n| e.len() >= n) {
                token.cancel();
            }
        },
    );
    let mut out = match result {
        Ok(o) => {
            let mut data = o.report_data.clone();
            if let Some(p) = data.get_mut("performance").and_then(Value::as_object_mut) {
                p.retain(|k, _| {
                    [
                        "worker_limit",
                        "peak_in_flight",
                        "peak_reserved_bytes",
                        "static_skipped",
                        "conversion_entries",
                        "completed_entries",
                    ]
                    .contains(&k.as_str())
                });
            }
            json!({"counts": o.counts, "cancelled": o.cancelled, "report": o.report.is_some(), "data": data})
        }
        Err(e) => json!({"error": e.0}),
    };
    out["case"] = json!(name);
    out["events"] = Value::Array(events.into_inner().unwrap());
    out["output_exists"] = json!(c.output.exists());
    clean(&mut out, roots);
    out
}

/// Fixed folders: burst group ids and photo identifiers derive from the
/// source paths, so the corpus lives at the same place on every run.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let p = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("batch-corpus")
            .join(name);
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn roots(d: &Dir) -> Vec<String> {
    let mut r = vec![];
    if let Ok(c) = std::fs::canonicalize(&d.0) {
        r.push(c.to_string_lossy().replace('\\', "/"));
    }
    r.push(d.0.to_string_lossy().replace('\\', "/"));
    r
}

fn corpus() -> Vec<Value> {
    let mut snaps = Vec::new();
    let to_apple = ConversionOptions::default;
    let with = |direction: &str| ConversionOptions {
        direction: direction.into(),
        ..Default::default()
    };

    // 1. The mixed folder, every scan-row state, to Apple.
    {
        let d = Dir::new("corpus-mixed");
        let r = roots(&d);
        let src = d.0.join("in");
        mixed(&src);
        let sources = vec![src.clone()];
        let fresh = scan(&sources, "to-apple");
        snaps.push(execute(
            "mixed/no-rows",
            &case(sources.clone(), &d.0.join("o1"), to_apple()),
            &r,
        ));
        let mut c = case(sources.clone(), &d.0.join("o2"), to_apple());
        c.rows = Some(fresh.clone());
        snaps.push(execute("mixed/fresh-rows", &c, &r));
        // Fresh rows that lie: reused while the version holds.
        let mut lying = fresh.clone();
        for row in &mut lying {
            if row.relative == "static.jpg" {
                row.confirmed_static = false;
                row.is_motion = true;
            }
            if row.relative == "unknown.jpg" {
                row.confirmed_static = true;
            }
        }
        let mut c = case(sources.clone(), &d.0.join("o3"), to_apple());
        c.rows = Some(lying.clone());
        snaps.push(execute("mixed/reused-rows", &c, &r));
        let mut versionless = lying.clone();
        for row in &mut versionless {
            row.version = None;
        }
        let mut c = case(sources.clone(), &d.0.join("o4"), to_apple());
        c.rows = Some(versionless);
        snaps.push(execute("mixed/versionless-rows", &c, &r));
        let mut c = case(sources.clone(), &d.0.join("o5"), to_apple());
        c.rows = Some(lying[1..].to_vec());
        snaps.push(execute("mixed/missing-row", &c, &r));
        let mut extra = lying.clone();
        let mut ghost = lying[0].clone();
        ghost.source = src.join("ghost.jpg");
        extra.push(ghost);
        let mut c = case(sources.clone(), &d.0.join("o6"), to_apple());
        c.rows = Some(extra);
        snaps.push(execute("mixed/extra-row", &c, &r));
        // Stale: a file changes after the scan, so its lying row is not reused.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut bytes = std::fs::read(src.join("static.jpg")).unwrap();
        bytes.extend(b"\0\0");
        std::fs::write(src.join("static.jpg"), bytes).unwrap();
        let mut c = case(sources.clone(), &d.0.join("o7"), to_apple());
        c.rows = Some(lying);
        snaps.push(execute("mixed/stale-row", &c, &r));

        // Time repair, auxiliary-only, covers (heavy), burst plans and choices.
        let mut timed = to_apple();
        timed.photo_time = Some(json!({"mode": "fill"}));
        snaps.push(execute(
            "mixed/time-repair",
            &case(sources.clone(), &d.0.join("o8"), timed),
            &r,
        ));
        let mut aux = to_apple();
        aux.output_mode = "auxiliary-only".into();
        snaps.push(execute(
            "mixed/auxiliary-only",
            &case(sources.clone(), &d.0.join("o9"), aux),
            &r,
        ));
        let mut cover = to_apple();
        cover.cover_index = Some(1);
        snaps.push(execute(
            "mixed/cover-index",
            &case(sources.clone(), &d.0.join("o10"), cover),
            &r,
        ));
        let rows = scan(&sources, "to-apple");
        let plans = momentstays_core::engine::burst::plans(&rows);
        let mut planned = to_apple();
        planned.burst_plans = plans.clone();
        snaps.push(execute(
            "mixed/burst-plans-given",
            &case(sources.clone(), &d.0.join("o11"), planned.clone()),
            &r,
        ));
        let mut stale_choice = planned.clone();
        if let Some(id) = plans.first().and_then(|p| p["id"].as_str()) {
            stale_choice.burst_choices.insert(
                id.into(),
                json!({"signature": "old", "representative": null, "independent": false}),
            );
        }
        snaps.push(execute(
            "mixed/burst-choice-stale",
            &case(sources.clone(), &d.0.join("o12"), stale_choice),
            &r,
        ));
        let mut chosen = planned.clone();
        if let Some(p) = plans.first() {
            chosen.burst_choices.insert(
                p["id"].as_str().unwrap().into(),
                json!({"signature": p["signature"], "representative": src.join(BURST[1]), "independent": false}),
            );
        }
        snaps.push(execute(
            "mixed/burst-choice",
            &case(sources.clone(), &d.0.join("o13"), chosen),
            &r,
        ));
        let mut empty_plans = to_apple();
        empty_plans.burst_plans = vec![json!({"id": "unrelated"})];
        snaps.push(execute(
            "mixed/burst-plans-unrelated",
            &case(sources.clone(), &d.0.join("o14"), empty_plans),
            &r,
        ));

        // Existing outputs: a second pass over o1 under every policy.
        let o1 = d.0.join("o1");
        for (label, policy) in [
            ("none", None),
            ("resume", Some(ExistingOutput::Resume)),
            ("skip", Some(ExistingOutput::Skip)),
            ("overwrite", Some(ExistingOutput::Overwrite)),
            ("cancel", Some(ExistingOutput::Cancel)),
        ] {
            let mut c = case(sources.clone(), &o1, to_apple());
            c.policy = policy;
            snaps.push(execute(&format!("mixed/existing-{label}"), &c, &r));
        }
        let mut changed = to_apple();
        changed.time_domain = "media".into();
        snaps.push(execute(
            "mixed/existing-changed-settings",
            &case(sources.clone(), &o1, changed),
            &r,
        ));

        // Cancellation after the first and after the fourth event.
        for n in [1usize, 4] {
            let mut c = case(sources.clone(), &d.0.join(format!("oc{n}")), to_apple());
            c.cancel_after = Some(n);
            snaps.push(execute(&format!("mixed/cancel-after-{n}"), &c, &r));
        }

        // Explicit file selections: single file, files across folders,
        // a hidden file named directly, a symlink named directly, duplicates.
        let files = |names: &[&str]| names.iter().map(|n| src.join(n)).collect::<Vec<_>>();
        snaps.push(execute(
            "files/single",
            &case(files(&["google.jpg"]), &d.0.join("f1"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "files/across-folders",
            &case(
                files(&["sub/nested.jpg", "static.jpg", "sub/deeper/still.jpg"]),
                &d.0.join("f2"),
                to_apple(),
            ),
            &r,
        ));
        snaps.push(execute(
            "files/hidden-named",
            &case(files(&[".hidden.jpg"]), &d.0.join("f3"), to_apple()),
            &r,
        ));
        #[cfg(unix)]
        snaps.push(execute(
            "files/symlink-named",
            &case(files(&["link.jpg"]), &d.0.join("f4"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "files/duplicates",
            &case(
                files(&["google.jpg", "google.jpg", "sub/../google.jpg"]),
                &d.0.join("f5"),
                to_apple(),
            ),
            &r,
        ));
        snaps.push(execute(
            "files/folder-and-member",
            &case(
                vec![src.join("sub"), src.join("sub/nested.jpg")],
                &d.0.join("f6"),
                to_apple(),
            ),
            &r,
        ));
        snaps.push(execute(
            "files/not-a-photo",
            &case(files(&["notes.txt"]), &d.0.join("f7"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "files/missing",
            &case(files(&["absent.jpg"]), &d.0.join("f8"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "files/none",
            &case(vec![], &d.0.join("f9"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "output/inside-source",
            &case(sources.clone(), &src.join("out"), to_apple()),
            &r,
        ));
        snaps.push(execute(
            "output/is-source",
            &case(sources.clone(), &src, to_apple()),
            &r,
        ));

        // Other directions over the same folder.
        for direction in ["android-to-android", "honor-to-google", "to-android"] {
            let mut c = case(
                sources.clone(),
                &d.0.join(format!("d-{direction}")),
                with(direction),
            );
            c.rows = Some(scan(&sources, direction));
            snaps.push(execute(&format!("mixed/{direction}"), &c, &r));
            snaps.push(execute(
                &format!("mixed/{direction}/no-rows"),
                &case(
                    sources.clone(),
                    &d.0.join(format!("e-{direction}")),
                    with(direction),
                ),
                &r,
            ));
        }

        // Live pairs back to Android, from the o1 packages.
        let pair = o1.join("google.jpg.livephoto");
        for vendor in ["google", "huawei", "samsung"] {
            let mut o = with("to-android");
            o.android.vendor = vendor.into();
            snaps.push(execute(
                &format!("live/{vendor}"),
                &case(
                    vec![pair.clone()],
                    &d.0.join(format!("l-{vendor}")),
                    o.clone(),
                ),
                &r,
            ));
            snaps.push(execute(
                &format!("live/{vendor}/again"),
                &case(vec![pair.clone()], &d.0.join(format!("l-{vendor}")), o),
                &r,
            ));
        }
        snaps.push(execute(
            "live/folder-of-pairs",
            &case(vec![o1.clone()], &d.0.join("l-all"), with("to-android")),
            &r,
        ));
        snaps.push(execute(
            "live/movie-named",
            &case(
                vec![pair.join("google.mov")],
                &d.0.join("l-mov"),
                with("to-android"),
            ),
            &r,
        ));
    }

    // 2. Static only: no conversion entries, the output folder is not made.
    {
        let d = Dir::new("corpus-static");
        let r = roots(&d);
        let src = d.0.join("in");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.jpg"), base()).unwrap();
        std::fs::write(src.join("b.jpg"), base()).unwrap();
        snaps.push(execute(
            "static-only",
            &case(
                vec![src.clone()],
                &d.0.join("out"),
                ConversionOptions::default(),
            ),
            &r,
        ));
        let empty = d.0.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        snaps.push(execute(
            "empty-folder",
            &case(vec![empty], &d.0.join("out2"), ConversionOptions::default()),
            &r,
        ));
    }

    // 3. Case-folded name clash (only where the file system keeps both).
    {
        let d = Dir::new("corpus-clash");
        let r = roots(&d);
        let src = d.0.join("in");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("Clash.jpg"),
            motion(Cover::Time(800_000), Vendor::Google),
        )
        .unwrap();
        let sensitive = !src.join("clash.jpg").exists();
        if sensitive {
            std::fs::write(
                src.join("clash.jpg"),
                motion(Cover::Time(600_000), Vendor::Google),
            )
            .unwrap();
            std::fs::write(src.join("plain.jpg"), base()).unwrap();
            snaps.push(execute(
                "clash/case-folded",
                &case(
                    vec![src.clone()],
                    &d.0.join("out"),
                    ConversionOptions::default(),
                ),
                &r,
            ));
        } else {
            snaps.push(
                json!({"case": "clash/case-folded", "skipped": "case-insensitive file system"}),
            );
        }
        // A burst package colliding with a plain file's mirrored target.
        let b = d.0.join("burst");
        std::fs::create_dir_all(&b).unwrap();
        for n in BURST {
            std::fs::write(b.join(n), base()).unwrap();
        }
        snaps.push(execute(
            "clash/burst-only",
            &case(
                vec![b.clone()],
                &d.0.join("bout"),
                ConversionOptions::default(),
            ),
            &r,
        ));
    }
    snaps
}

fn digest(snaps: &[Value]) -> String {
    let text = serde_json::to_string(snaps).unwrap();
    momentstays_core::sha256_hex(text.as_bytes())
}

/// Snapshot digests of `batch::run` on main before the plan/execute split,
/// per CI platform (rust-core run 46262974617 on 9b132c3, merged with main
/// d3c0f17). The corpus differs by platform (symlinks need unix, the clash
/// needs a case-sensitive file system) and burst ids and photo identifiers
/// derive from the corpus path, so the pins hold on the GitHub runners'
/// checkout; elsewhere compare `MOMENTSTAYS_CORPUS_DUMP` files instead.
const PINNED: &[(&str, usize, &str)] = &[
    (
        "linux",
        51,
        "05c72ba5dfe44ffc569d8f7b975ea5171335a2d697a80a38c5e8d5cbd4be30b2",
    ),
    (
        "macos",
        51,
        "873fbf7842471b0a6d17b441da6dd516183b050b7b2014aadd133050232a45dd",
    ),
    (
        "windows",
        50,
        "5c0d3e6632d410986f7eda231b65f249ee845a5d85475742d9e0b55aa3835ea7",
    ),
];

#[test]
fn batch_run_outcomes_match_the_pre_refactor_snapshot() {
    let snaps = corpus();
    let got = digest(&snaps);
    if let Ok(path) = std::env::var("MOMENTSTAYS_CORPUS_DUMP") {
        std::fs::write(path, serde_json::to_string_pretty(&snaps).unwrap()).unwrap();
    }
    // Written past the test harness capture so CI logs carry it.
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "batch corpus {}: {} cases, digest {got}",
        std::env::consts::OS,
        snaps.len()
    );
    // Stable within a process: the corpus itself is deterministic.
    assert_eq!(digest(&corpus()), got, "corpus is not deterministic");
    let ci = std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true");
    if let Some((_, count, want)) = PINNED
        .iter()
        .find(|(os, _, _)| ci && *os == std::env::consts::OS)
    {
        assert_eq!(snaps.len(), *count);
        assert_eq!(&got, want, "batch::run outcomes changed");
    }
}
