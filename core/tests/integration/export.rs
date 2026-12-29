use crate::engine_support;
use engine_support::{b64, files, motion, run, Dir};
use momentstays_core::{
    engine::{
        self,
        options::ConversionOptions,
        request::{self, Events, NoEvents},
        scanrow, Native, NoNative, StopToken,
    },
    model::{Cover, Vendor},
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
fn call(req: Value) -> Value {
    request::handle(&NoNative, &NoEvents, &StopToken::new(), &req).unwrap()
}
fn original(p: &Path) -> Value {
    json!({"source":p,"source_kind":"local","scan_row":request::row_json(&scanrow::scan_file(&NoNative,p,"",None))})
}
fn prepare(items: Vec<Value>) -> Value {
    call(json!({"mode":"export-plan","kind":"originals","folder_export":false,"items":items}))
}
fn execute(plan: &Value, out: &Path, policy: &str) -> Value {
    call(
        json!({"mode":"export","kind":plan["kind"],"plans":plan["plans"],"output":out,"existing_output":policy}),
    )
}
fn photo(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, b64("tests/fixtures-pycli/base.jpg.b64")).unwrap();
    p
}
fn result(dir: &Path, sidecars: bool) -> Value {
    let p = dir.join("in/source.jpg");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, motion(Cover::Time(800_000), Vendor::Google)).unwrap();
    let options = ConversionOptions {
        export_data_files: sidecars,
        ..Default::default()
    };
    let r = run(&[p], &dir.join("converted"), &options, None);
    assert_eq!(r.counts["converted"], 1, "{}", r.report_data);
    files(&r).remove(0)
}
fn result_plan(entry: &Value) -> Value {
    call(
        json!({"mode":"export-plan","kind":"results","folder_export":false,"items":[{"source":entry["output"],"verification":entry["verification"]}]}),
    )
}
fn output(r: &Value) -> PathBuf {
    PathBuf::from(r["report_data"]["files"][0]["output"].as_str().unwrap())
}
fn output_count(path: &std::path::Path) -> usize {
    std::fs::read_dir(path).unwrap().map(Result::unwrap).count()
}

#[test]
fn originals_job_exports_confirmed_and_failed_rows_and_reports_rejected_rows() {
    use momentstays_core::engine::export::OriginalExportJob;

    let dir = Dir::new("originals-job");
    let input = dir.0.join("input");
    let confirmed = photo(&input, "confirmed.jpg");
    let failed = photo(&input, "failed.jpg");
    let converted = photo(&input, "converted.jpg");
    let row = |path: &Path| original(path)["scan_row"].clone();
    let stale = photo(&input, "stale.jpg");
    let stale_row = row(&stale);
    std::fs::write(&stale, b"changed").unwrap();
    let job = OriginalExportJob {
        output: dir.0.join("output"),
        direction: "to-apple".into(),
        export_data_files: false,
        existing: engine::batch::ExistingOutput::Resume,
        unconverted_rows: vec![row(&confirmed), stale_row],
        conversion_rows: vec![row(&failed), row(&converted)],
    };
    let batch = json!({"report_data":{"files":[
        {"status":"failed","source":failed}, {"status":"converted","source":converted}
    ]}});
    let reply = job
        .run(&NoNative, &NoEvents, &StopToken::new(), Some(&batch))
        .unwrap();
    assert_eq!(reply["counts"]["copied"], 2);
    assert_eq!(reply["counts"]["failed"], 1);
    assert_eq!(reply["counts"], reply["report_data"]["counts"]);
    let sources: Vec<_> = reply["report_data"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["source"].clone())
        .collect();
    assert_eq!(sources.len(), 3);
    assert!(sources.contains(&json!(confirmed)));
    assert!(sources.contains(&json!(failed)));
    assert!(sources.contains(&json!(stale)));
    assert!(!sources.contains(&json!(converted)));
}

#[test]
fn filtering_frozen_originals_keeps_export_preferences_and_undelivered_items() {
    let pending =
        json!({"source":"/photos/pending.jpg","source_kind":"photos","scan_row": {"marker":1}});
    let reply = call(json!({
        "mode":"file-export-filter-originals",
        "request": {"mode":"export-plan","kind":"originals","export_data_files":true,
            "items":[{"source":"/photos/delivered.jpg"},pending]},
        "files":[{"status":"converted","source":"/photos/delivered.jpg"}]
    }));
    assert_eq!(reply["mode"], "export-plan");
    assert_eq!(reply["export_data_files"], true);
    assert_eq!(reply["items"], json!([pending]));
}

#[test]
fn originals_selected_scope_copy_resume_skip_overwrite_and_source_readonly() {
    let d = Dir::new("export-original");
    let a = photo(&d.0.join("in"), "a.jpg");
    let _b = photo(&d.0.join("in"), "unselected.jpg");
    let before = std::fs::read(&a).unwrap();
    let p = prepare(vec![original(&a)]);
    assert_eq!(p["plans"].as_array().unwrap().len(), 1);
    let out = d.0.join("out");
    let r = execute(&p, &out, "cancel");
    assert_eq!(r["counts"]["copied"], 1);
    assert!(r["counts"].get("converted").is_none());
    let target = output(&r);
    assert_eq!(std::fs::read(target.join("a.jpg")).unwrap(), before);
    assert!(!target.join("unselected.jpg").exists());
    let old = std::fs::metadata(target.join("a.jpg"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(execute(&p, &out, "resume")["counts"]["resumed"], 1);
    assert_eq!(
        std::fs::metadata(target.join("a.jpg"))
            .unwrap()
            .modified()
            .unwrap(),
        old
    );
    assert_eq!(execute(&p, &out, "skip")["counts"]["skipped"], 1);
    std::fs::write(target.join("a.jpg"), b"bad").unwrap();
    assert_eq!(execute(&p, &out, "resume")["counts"]["failed"], 1);
    assert_eq!(execute(&p, &out, "overwrite")["counts"]["copied"], 1);
    assert_eq!(std::fs::read(&a).unwrap(), before);
}
#[test]
fn gapped_burst_originals_stay_together_without_added_markers_or_unselected_members() {
    let d = Dir::new("export-gaps");
    let a = photo(&d.0.join("in"), "IMG_20230108_205201_BURST003_COVER.JPG");
    let b = photo(&d.0.join("in"), "IMG_20230108_205201_BURST007.JPG");
    photo(&d.0.join("in"), "IMG_20230108_205201_BURST009.JPG");
    let p = prepare(vec![original(&a), original(&b)]);
    assert_eq!(p["plans"].as_array().unwrap().len(), 1);
    assert_eq!(p["plans"][0]["sources"].as_array().unwrap().len(), 2);
    let r = execute(&p, &d.0.join("out"), "cancel");
    assert_eq!(r["counts"]["copied"], 2);
    let target = output(&r);
    assert_eq!(output_count(&target), 3);
    for src in [a, b] {
        assert_eq!(
            std::fs::read(target.join(src.file_name().unwrap())).unwrap(),
            std::fs::read(src).unwrap()
        );
    }
}
#[test]
fn rejects_stale_version_changed_plan_source_overlap_and_corrupt_unreadable_image() {
    let d = Dir::new("export-stale");
    let a = photo(&d.0.join("in"), "a.jpg");
    let frozen = original(&a);
    let p = prepare(vec![frozen.clone()]);
    assert_eq!(
        execute(&p, &d.0.join("in/nested"), "overwrite")["counts"]["failed"],
        1
    );
    assert!(!d.0.join("in/nested").exists());
    let mut tampered = p.clone();
    tampered["plans"][0]["target_name"] = json!("../bad");
    assert_eq!(
        execute(&tampered, &d.0.join("out"), "overwrite")["counts"]["failed"],
        1
    );
    std::fs::write(&a, b"\xff\xd8\xff\xd9").unwrap();
    assert_eq!(
        execute(&p, &d.0.join("out"), "overwrite")["counts"]["failed"],
        1
    );
    assert_eq!(prepare(vec![frozen])["files"][0]["status"], "failed");
    assert!(prepare(vec![original(&a)])["plans"]
        .as_array()
        .unwrap()
        .is_empty());
}
#[test]
fn photos_static_and_native_decode_failure_are_not_copied() {
    let d = Dir::new("export-static");
    let a = photo(&d.0.join("in"), "a.jpg");
    let mut item = original(&a);
    item["source_kind"] = json!("photos");
    assert_eq!(prepare(vec![item])["files"][0]["status"], "failed");
    struct Reject;
    impl Native for Reject {
        fn image_decodes(&self, _: &[u8]) -> Option<bool> {
            Some(false)
        }
    }
    let r = request::handle(
        &Reject,
        &NoEvents,
        &StopToken::new(),
        &json!({"mode":"export-plan","kind":"originals","items":[original(&a)]}),
    )
    .unwrap();
    assert!(r["plans"].as_array().unwrap().is_empty());
    struct Accept;
    impl Native for Accept {
        fn image_decodes(&self, _: &[u8]) -> Option<bool> {
            Some(true)
        }
    }
    std::fs::write(&a, b"\xff\xd8\xff\xd9unknown tail").unwrap();
    let r = request::handle(
        &Accept,
        &NoEvents,
        &StopToken::new(),
        &json!({"mode":"export-plan","kind":"originals","items":[original(&a)]}),
    )
    .unwrap();
    assert!(
        r["plans"].as_array().unwrap().is_empty(),
        "codec success cannot prove an unknown resource container is complete"
    );
}
#[test]
fn complete_apple_pair_copied_but_missing_or_ambiguous_movie_rejected() {
    let d = Dir::new("export-pair");
    let entry = result(&d.0, true);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    let m = engine::output::verify(&folder).unwrap();
    let still = folder.join(m["output_files"]["still"].as_str().unwrap());
    let movie = folder.join(m["output_files"]["video"].as_str().unwrap());
    let item = || {
        let row = engine::live::pairing::scan_file_with_native(&NoNative, &still, "");
        let mut row = row;
        row.version = engine::identity::SourceVersion::read(&still);
        json!({"source":still,"source_kind":"local","scan_row":request::row_json(&row)})
    };
    let p = call(
        json!({"mode":"export-plan","kind":"originals","direction":"to-android","items":[item()]}),
    );
    assert_eq!(p["plans"][0]["resources"].as_array().unwrap().len(), 2);
    let r = execute(&p, &d.0.join("export"), "cancel");
    assert_eq!(r["counts"]["copied"], 1);
    std::fs::copy(&movie, folder.join("duplicate.mov")).unwrap();
    assert!(prepare(vec![item()])["plans"]
        .as_array()
        .unwrap()
        .is_empty());
    std::fs::remove_file(folder.join("duplicate.mov")).unwrap();
    std::fs::remove_file(movie).unwrap();
    assert_eq!(
        execute(&p, &d.0.join("export"), "overwrite")["counts"]["failed"],
        1
    );
    assert!(prepare(vec![item()])["plans"]
        .as_array()
        .unwrap()
        .is_empty());
}
#[test]
fn results_without_sidecars_use_persisted_verification_and_preserve_every_file() {
    let d = Dir::new("export-results");
    let entry = result(&d.0, false);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    assert!(!folder.join("manifest.json").exists());
    assert!(entry["verification"].is_object());
    let v = call(json!({"mode":"verify","input":folder,"verification":entry["verification"]}));
    assert_eq!(v, entry["verification"]);
    std::fs::write(folder.join("unknown-private.bin"), b"opaque data").unwrap();
    let p = result_plan(&entry);
    assert_eq!(p["plans"].as_array().unwrap().len(), 1);
    let r = execute(&p, &d.0.join("export"), "cancel");
    assert_eq!(r["counts"]["copied"], 1);
    let out = output(&r);
    assert_eq!(
        std::fs::read(out.join("unknown-private.bin")).unwrap(),
        b"opaque data"
    );
    assert!(!out.join("manifest.json").exists());
    assert_eq!(
        execute(&p, &d.0.join("export"), "resume")["counts"]["resumed"],
        1
    );
    let no = call(json!({"mode":"export-plan","kind":"results","items":[{"source":folder}]}));
    assert_eq!(no["files"][0]["status"], "failed");
}
#[test]
fn missing_result_attachment_or_changed_inventory_invalidates_plan_and_preserves_old_export() {
    let d = Dir::new("export-attachment");
    let entry = result(&d.0, true);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    let p = result_plan(&entry);
    let r = execute(&p, &d.0.join("export"), "cancel");
    let out = output(&r);
    let before = std::fs::read(out.join("manifest.json")).unwrap();
    std::fs::write(folder.join("added.bin"), b"added").unwrap();
    assert_eq!(
        execute(&p, &d.0.join("export"), "overwrite")["counts"]["failed"],
        1
    );
    assert_eq!(std::fs::read(out.join("manifest.json")).unwrap(), before);
    std::fs::remove_file(folder.join("added.bin")).unwrap();
    let m = &entry["verification"];
    std::fs::remove_file(folder.join(m["output_files"]["video"].as_str().unwrap())).unwrap();
    assert_eq!(result_plan(&entry)["files"][0]["status"], "failed");
}
#[test]
fn cancellation_before_work_and_between_items_does_not_continue_or_report_success() {
    let d = Dir::new("export-cancel");
    let a = photo(&d.0.join("in"), "a.jpg");
    let b = photo(&d.0.join("in"), "b.jpg");
    let p = prepare(vec![original(&a), original(&b)]);
    let token = StopToken::new();
    token.cancel();
    let req =
        json!({"mode":"export","kind":"originals","plans":p["plans"],"output":d.0.join("out")});
    let r = request::handle(&NoNative, &NoEvents, &token, &req).unwrap();
    assert_eq!(r["counts"]["copied"], 0);
    assert!(!d.0.join("out").exists());
    struct Cancel<'a>(&'a StopToken);
    impl Events for Cancel<'_> {
        fn progress(&self, _: &engine::batch::Progress) {
            self.0.cancel();
        }
    }
    let token = StopToken::new();
    let r = request::handle(&NoNative, &Cancel(&token), &token, &req).unwrap();
    assert_eq!(r["counts"]["copied"], 1);
    assert_eq!(r["cancelled"], true);
}
#[cfg(unix)]
#[test]
fn symlinks_and_case_collisions_are_refused() {
    use std::os::unix::fs::symlink;
    let d = Dir::new("export-links");
    let a = photo(&d.0.join("in"), "a.jpg");
    let link = d.0.join("in/link.jpg");
    symlink(&a, &link).unwrap();
    assert_eq!(
        prepare(vec![original(&link)])["files"][0]["status"],
        "failed"
    );
    let entry = result(&d.0.join("results"), true);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    symlink(&a, folder.join("alias.jpg")).unwrap();
    assert_eq!(result_plan(&entry)["files"][0]["status"], "failed");
}
#[test]
fn cancellation_during_copy_removes_stage_and_keeps_existing_result() {
    let d = Dir::new("export-cancel-stream");
    let entry = result(&d.0, true);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    let large = folder.join("large.bin");
    let f = std::fs::File::create(&large).unwrap();
    f.set_len(16 << 20).unwrap();
    let p = result_plan(&entry);
    let out = d.0.join("export");
    let first = execute(&p, &out, "cancel");
    let target = output(&first);
    let before = std::fs::read(target.join("manifest.json")).unwrap();
    let token = Arc::new(StopToken::new());
    let seen = Arc::new(AtomicBool::new(false));
    let token2 = token.clone();
    let seen2 = seen.clone();
    let watch = out.clone();
    let thread = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 15 {
            if std::fs::read_dir(&watch)
                .unwrap()
                .filter_map(Result::ok)
                .any(|e| {
                    e.file_name().to_string_lossy().starts_with(".motionlive-")
                        && e.path().join("large.bin").exists()
                })
            {
                seen2.store(true, Ordering::SeqCst);
                token2.cancel();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    let req = json!({"mode":"export","kind":"results","plans":p["plans"],"output":out,"existing_output":"overwrite"});
    let r = request::handle(&NoNative, &NoEvents, &token, &req).unwrap();
    thread.join().unwrap();
    assert!(seen.load(Ordering::SeqCst));
    assert_eq!(r["cancelled"], true);
    assert_eq!(r["counts"]["copied"], 0);
    assert_eq!(std::fs::read(target.join("manifest.json")).unwrap(), before);
    assert_eq!(output_count(&out), 1);
}

#[test]
fn c_abi_supports_export_plan_export_and_inline_verification() {
    use engine::cabi::{ms_core_engine, MsNative};
    use momentstays_core::ffi::{ms_core_bytes, ms_core_free};
    let invoke = |req: Value| unsafe {
        let data = req.to_string();
        let host = MsNative {
            context: std::ptr::null_mut(),
            progress: None,
            existing_output: None,
            rows_ready: None,
            prepare_output_times: None,
        };
        let r = ms_core_engine(&host, data.as_ptr(), data.len(), std::ptr::null());
        let mut n = 0;
        let bytes = ms_core_bytes(r, 0, &mut n);
        let v: Value = serde_json::from_slice(std::slice::from_raw_parts(bytes, n)).unwrap();
        ms_core_free(r);
        v
    };
    let d = Dir::new("export-cabi");
    let in_dir = d.0.join("in");
    std::fs::create_dir_all(&in_dir).unwrap();
    let a = in_dir.join("a.jpg");
    std::fs::write(&a, crate::common::valid_jpeg()).unwrap();
    let p = invoke(json!({"mode":"export-plan","kind":"originals","items":[original(&a)]}));
    assert_eq!(p["plans"].as_array().unwrap().len(), 1, "{p}");
    let r = invoke(
        json!({"mode":"export","kind":"originals","plans":p["plans"],"output":d.0.join("out")}),
    );
    assert_eq!(r["counts"]["copied"], 1, "{r}");
    let e = result(&d.0.join("result"), false);
    let v = invoke(json!({"mode":"verify","input":e["output"],"verification":e["verification"]}));
    assert_eq!(v, e["verification"]);
}
#[test]
fn burst_results_export_all_original_archives_and_count_source_photos() {
    let d = Dir::new("export-burst-result");
    let mut inputs = Vec::new();
    for name in [
        "IMG_20230108_205201_BURST003_COVER.JPG",
        "IMG_20230108_205201_BURST009.JPG",
    ] {
        inputs.push(photo(&d.0.join("in"), name));
    }
    let r = run(
        &inputs,
        &d.0.join("converted"),
        &ConversionOptions::default(),
        None,
    );
    assert_eq!(r.counts["converted"], 2);
    let e = files(&r).remove(0);
    let p = result_plan(&e);
    let r = execute(&p, &d.0.join("export"), "cancel");
    assert_eq!(r["counts"]["copied"], 2);
    let m = engine::output::verify(&output(&r)).unwrap();
    assert_eq!(m["burst"]["members"].as_array().unwrap().len(), 2);
    for src in inputs {
        assert!(m["output_sha256"]
            .as_object()
            .unwrap()
            .values()
            .any(|h| h == &momentstays_core::sha256_hex(&std::fs::read(&src).unwrap())));
    }
}
#[test]
fn adding_pair_candidate_after_plan_invalidates_it() {
    let d = Dir::new("export-pair-scope");
    let e = result(&d.0, true);
    let folder = PathBuf::from(e["output"].as_str().unwrap());
    let m = &e["verification"];
    let still = folder.join(m["output_files"]["still"].as_str().unwrap());
    let movie = folder.join(m["output_files"]["video"].as_str().unwrap());
    let p = prepare(vec![original(&still)]);
    assert_eq!(p["plans"].as_array().unwrap().len(), 1);
    std::fs::copy(&movie, folder.join("duplicate.mov")).unwrap();
    assert_eq!(
        execute(&p, &d.0.join("out"), "cancel")["counts"]["failed"],
        1
    );
}

#[test]
fn flat_originals_resolve_same_names_and_existing_files_per_group() {
    let d = Dir::new("flat-originals");
    let a = photo(&d.0.join("a"), "same.jpg");
    let b = photo(&d.0.join("b"), "same.jpg");
    let out = d.0.join("out");
    let items = vec![original(&a), original(&b)];
    let p = call(json!({"mode":"export-plan","kind":"originals","items":items}));
    assert_eq!(p["plans"].as_array().unwrap().len(), 2);
    assert!(p["plans"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["flat"] == true));
    let first = execute(&p, &out, "cancel");
    assert_eq!(first["counts"]["copied"], 2, "{first}");
    let mut contents: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|p| p.unwrap().path())
        .collect();
    contents.sort();
    assert_eq!(contents.len(), 2);
    assert!(contents
        .iter()
        .all(|p| p.is_file() && p.extension().unwrap() == "jpg"));
    assert!(!out.join(".momentstays-publish").exists());
    assert_eq!(execute(&p, &out, "resume")["counts"]["resumed"], 2);
    std::fs::write(&contents[0], b"existing").unwrap();
    let unrelated = out.join("same.jpg");
    std::fs::write(&unrelated, b"unrelated").unwrap();
    assert_eq!(execute(&p, &out, "skip")["counts"]["skipped"], 2);
    let res = execute(&p, &out, "resume");
    assert_eq!(res["counts"]["failed"], 1);
    assert_eq!(res["counts"]["resumed"], 1);
    assert_eq!(std::fs::read(&contents[0]).unwrap(), b"existing");
    assert_eq!(execute(&p, &out, "overwrite")["counts"]["copied"], 2);
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"unrelated");

    let with_data = call(
        json!({"mode":"export-plan","kind":"originals","items":items,"export_data_files":true}),
    );
    let out = d.0.join("with-data");
    assert_eq!(execute(&with_data, &out, "cancel")["counts"]["copied"], 2);
    assert_eq!(
        std::fs::read_dir(out)
            .unwrap()
            .filter(|p| p
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "json"))
            .count(),
        2
    );
}

#[test]
fn folder_results_keep_apple_pair_and_gate_attachments() {
    let d = Dir::new("folder-live");
    let entry = result(&d.0, true);
    let folder = PathBuf::from(entry["output"].as_str().unwrap());
    std::fs::write(folder.join("extra.json"), b"{}").unwrap();
    let items = json!([{"source":folder,"verification":entry["verification"]}]);
    for data in [false, true] {
        let req =
            json!({"mode":"export-plan","kind":"results","items":items,"export_data_files":data});
        let plan = call(req);
        assert_eq!(plan["plans"][0]["flat"], false);
        let export = execute(&plan, &d.0.join(format!("live-{data}")), "cancel");
        assert_eq!(export["counts"]["copied"], 1, "{export}");
        let dir = output(&export);
        assert!(dir.join("source.jpg").is_file());
        assert!(dir.join("source.mov").is_file());
        assert_eq!(dir.join("manifest.json").exists(), data);
        assert_eq!(dir.join("extra.json").exists(), data);
        assert_eq!(dir.join(".momentstays-export.json").exists(), data);
    }
}

#[test]
fn flat_conversion_preview_and_publication_agree_and_history_is_scoped() {
    let d = Dir::new("flat-batch");
    let mut sources = Vec::new();
    for parent in ["a", "b"] {
        let source = photo(&d.0.join(parent), "same.jpg");
        std::fs::write(
            &source,
            engine::hdr::ultra(
                &std::fs::read(&source).unwrap(),
                &b64("tests/fixtures-pycli/base.jpg.b64"),
                2.0,
            )
            .unwrap(),
        )
        .unwrap();
        sources.push(source);
    }
    let rows = call(json!({"mode":"scan","inputs":sources,"full_rows":true}))["rows"].clone();
    let items: Vec<_> = rows.as_array().unwrap().iter().enumerate()
        .map(|(i, row)| json!({"id":i.to_string(),"path":row["source"],"row":row,"version":row["version"]})).collect();

    for data in [false, true] {
        let out =
            momentstays_core::engine::paths::normalized(&d.0.join(format!("converted-{data}")));
        let preview =
            call(json!({"mode":"batch-plan","items":items,"output":out,"export_data_files":data}));
        let req = json!({"mode":"batch","inputs":sources,"scan_rows":rows,"output":out,"include_report_data":true,"export_data_files":data});
        let result = call(req.clone());
        assert_eq!(result["counts"]["copied"], 2, "{result}");
        let files = result["report_data"]["files"].as_array().unwrap();
        assert_eq!(output_count(&out), if data { 5 } else { 2 });
        assert_eq!(result["report"].is_string(), data);
        for entry in files {
            let target = preview["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["path"] == entry["source"])
                .unwrap();
            let verification = &entry["verification"];
            assert_eq!(target["target"], entry["output"]);
            assert_eq!(target["flat_namespace"], verification["flat_namespace"]);
            assert_eq!(target["data_file"], verification["data_file"]);
            assert!(out
                .join(entry["output_files"]["static"].as_str().unwrap())
                .is_file());
            call(json!({"mode":"verify","input":out,"verification":verification}));
        }
        assert_eq!(call(req)["counts"]["copied"], 2); // unchanged static results count as copies
        let items: Vec<_> = files
            .iter()
            .map(|f| json!({"source":f["output"],"verification":f["verification"]}))
            .collect();
        let plan = call(json!({"mode":"export-plan","kind":"results","items":items}));
        let export = d.0.join(format!("history-{data}"));
        assert_eq!(execute(&plan, &export, "cancel")["counts"]["copied"], 2);
        assert_eq!(output_count(&export), 2);
        let plan = call(
            json!({"mode":"export-plan","kind":"results","items":items,"export_data_files":true}),
        );
        let export = d.0.join(format!("history-with-data-{data}"));
        assert_eq!(execute(&plan, &export, "cancel")["counts"]["copied"], 2);
        assert_eq!(output_count(&export), 4);
        for unit in plan["plans"].as_array().unwrap() {
            let manifest = export.join(unit["data_file"].as_str().unwrap());
            let verification: Value =
                serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
            call(json!({"mode":"verify","input":export,"verification":verification}));
        }
    }
}

#[test]
fn flat_burst_media_and_archives_publish_as_one_group() {
    let d = Dir::new("flat-burst");
    let a = photo(&d.0.join("in"), "IMG_20230108_205201_BURST003_COVER.JPG");
    let b = photo(&d.0.join("in"), "IMG_20230108_205201_BURST007.JPG");
    for data in [false, true] {
        let out = d.0.join(format!("burst-{data}"));
        let result = call(
            json!({"mode":"batch","inputs":[a,b],"output":out,"include_report_data":true,"export_data_files":data}),
        );
        assert_eq!(result["counts"]["converted"], 2, "{result}");
        let entry = &result["report_data"]["files"][0];
        let verification = &entry["verification"];
        assert_eq!(
            verification["output_files"].as_object().unwrap().len(),
            if data { 4 } else { 2 }
        );
        assert_eq!(output_count(&out), if data { 6 } else { 2 });
        call(json!({"mode":"verify","input":out,"verification":verification}));
        let name = entry["burst"]["members"][0]["file"].as_str().unwrap();
        std::fs::write(out.join(name), b"conflict").unwrap();
        let skip = call(
            json!({"mode":"batch","inputs":[a,b],"output":out,"existing_output":"skip","export_data_files":data}),
        );
        assert_eq!(skip["counts"]["skipped"], 2);
        assert_eq!(std::fs::read(out.join(name)).unwrap(), b"conflict");
    }
}

#[test]
fn overwrite_rolls_back_an_original_group_when_a_member_path_is_a_directory() {
    let d = Dir::new("flat-rollback");
    let a = photo(&d.0.join("in"), "IMG_20230108_205201_BURST003_COVER.JPG");
    let b = photo(&d.0.join("in"), "IMG_20230108_205201_BURST007.JPG");
    let plan =
        call(json!({"mode":"export-plan","kind":"originals","items":[original(&a),original(&b)]}));
    let out = d.0.join("out");
    std::fs::create_dir(&out).unwrap();
    let names = plan["plans"][0]["output_names"].as_array().unwrap();
    let first = out.join(names[0].as_str().unwrap());
    let second = out.join(names[1].as_str().unwrap());
    std::fs::write(&first, b"original destination").unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::write(second.join("unrelated"), b"keep").unwrap();
    assert_eq!(execute(&plan, &out, "overwrite")["counts"]["failed"], 2);
    assert_eq!(std::fs::read(first).unwrap(), b"original destination");
    assert_eq!(std::fs::read(second.join("unrelated")).unwrap(), b"keep");
    assert_eq!(output_count(&out), 2);
}

#[test]
fn folder_batch_converts_apple_pair_to_flat_android_media() {
    let d = Dir::new("flat-android");
    let entry = result(&d.0, false);
    let out = d.0.join("android");
    let request = json!({"mode":"batch","inputs":[entry["output"]],"output":out,
        "direction":"to-android","include_report_data":true});
    let reply = call(request.clone());
    assert_eq!(reply["counts"]["converted"], 1, "{reply}");
    assert!(reply["report"].is_null());
    let file = &reply["report_data"]["files"][0];
    let output = out.join(file["output_files"]["motionphoto"].as_str().unwrap());
    assert_eq!(output_count(&out), 1);
    assert!(momentstays_core::format::parse(&std::fs::read(output).unwrap()).is_ok());
    assert_eq!(call(request)["counts"]["resumed"], 1);
}

#[test]
fn originals_job_exports_skipped_conversion_rows_and_leaves_clean_folder() {
    use momentstays_core::engine::export::OriginalExportJob;

    let dir = Dir::new("originals-job-skipped");
    let input = dir.0.join("input");
    let unconverted = photo(&input, "static.jpg");
    let skipped = photo(&input, "skipped_hdr.jpg");
    let converted = photo(&input, "converted.jpg");
    let row = |path: &Path| original(path)["scan_row"].clone();
    let out = dir.0.join("output");
    let job = OriginalExportJob {
        output: out.clone(),
        direction: "to-apple".into(),
        export_data_files: false,
        existing: engine::batch::ExistingOutput::Resume,
        unconverted_rows: vec![row(&unconverted)],
        conversion_rows: vec![row(&skipped), row(&converted)],
    };
    let batch = json!({"report_data":{"files":[
        {"status":"skipped","source":skipped},
        {"status":"converted","source":converted}
    ]}});
    let reply = job
        .run(&NoNative, &NoEvents, &StopToken::new(), Some(&batch))
        .unwrap();
    assert_eq!(reply["counts"]["copied"], 2);
    assert_eq!(reply["counts"]["failed"], 0);
    let entries: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .all(|p| p.is_file() && p.extension().is_some_and(|e| e == "jpg")));
    assert!(!out.join(".momentstays-publish").exists());
}

#[test]
fn non_live_folder_exports_leave_no_subfolders_or_data_files() {
    let d = Dir::new("non-live-clean");
    let hdr_source = photo(&d.0.join("in"), "hdr.jpg");
    std::fs::write(
        &hdr_source,
        engine::hdr::ultra(
            &std::fs::read(&hdr_source).unwrap(),
            &b64("tests/fixtures-pycli/base.jpg.b64"),
            2.0,
        )
        .unwrap(),
    )
    .unwrap();
    let static_source = photo(&d.0.join("in"), "plain.jpg");
    let out = d.0.join("out");

    // 1. Static HDR exported to folder (default export_data_files = false).
    let hdr_reply = call(json!({
        "mode": "batch",
        "inputs": [&hdr_source],
        "output": &out,
        "folder_export": true,
        "export_data_files": false,
        "include_report_data": true
    }));
    assert_eq!(hdr_reply["counts"]["copied"], 1, "{hdr_reply}");

    // 2. Unmodified static photo exported to the same folder.
    let plan = call(json!({
        "mode": "export-plan",
        "kind": "originals",
        "folder_export": true,
        "export_data_files": false,
        "items": [original(&static_source)]
    }));
    let orig_reply = execute(&plan, &out, "resume");
    assert_eq!(orig_reply["counts"]["copied"], 1, "{orig_reply}");

    // Folder must contain strictly the two clean JPEG files: no subdirectories, no JSON/lock files.
    let entries: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 2, "unexpected entries: {entries:?}");
    assert!(entries
        .iter()
        .all(|p| p.is_file() && p.extension().is_some_and(|e| e == "jpg")));
    assert!(!out.join(".momentstays-publish").exists());
}

#[test]
fn same_location_photos_delivers_converted_and_unmodified_with_safe_retry() {
    let dir = Dir::new("photos-delivery");
    let converted = result(&dir.0, false);
    let input = dir.0.join("originals");
    let still = photo(&input, "still.jpg");
    let duplicate = photo(&input, "duplicate.jpg");
    let broken = photo(&input, "broken.jpg");
    let broken_row = original(&broken);
    std::fs::write(&broken, b"changed").unwrap();
    let mut results = json!([converted]);
    let source = results[0]["source"].clone();
    results.as_array_mut().unwrap().push(json!({
        "status":"converted", "source": input.join("missing.jpg"),
        "output": dir.0.join("missing"), "output_files":{"static":"missing.jpg"}
    }));
    let history = dir.0.join("history");
    let task = call(json!({
        "mode":"delivery", "action":"initialize", "root":history, "scratch_root":dir.0.join("scratch"),
        "task":{"settings":{"direction":"to-apple","destination":"photos"},"output":""},
        "choice":"sameLocation","originals":{
            "kind":"originals","items":[original(Path::new(source.as_str().unwrap())),
                                       original(&still),original(&duplicate),broken_row],
        }
    }))["task"]
        .clone();
    assert!(task["originalExport"].is_null());
    assert!(task["originalStaging"].is_object());
    let batch = call(json!({
        "mode":"delivery","action":"finish-batch","root":history,"task":task,
        "settings":{"direction":"to-apple"},"counts":{"converted":2},
        "report_data":{"files":results}
    }))["task"]
        .clone();
    assert_eq!(batch["results"].as_array().unwrap().len(), 1);
    assert!(batch["preparationError"].is_string());

    let stop = StopToken::new();
    stop.cancel();
    let stopped = request::handle(
        &NoNative,
        &NoEvents,
        &stop,
        &json!({
            "mode":"delivery","action":"deliver","root":history,"task":batch
        }),
    )
    .unwrap()["task"]
        .clone();
    assert!(stopped["originalResults"].is_null());
    assert_eq!(stopped["originalStaging"]["state"], "待继续（本轮已停止）");

    let staged =
        call(json!({"mode":"delivery","action":"retry-staging","root":history,"task":stopped}))
            ["task"]
            .clone();
    assert_eq!(staged["originalStaging"]["counts"]["failed"], 1);
    assert_eq!(staged["originalStaging"]["counts"]["copied"], 2);
    let items = call(json!({"mode":"delivery","action":"photos-items","task":staged}));
    assert_eq!(items["files"].as_array().unwrap().len(), 2);
    assert_eq!(items["files"][0]["files"].as_array().unwrap().len(), 2);
    let unchanged = &items["files"][1];
    assert_eq!(unchanged["unchanged"], true);
    let path = unchanged["files"][0].as_str().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), std::fs::read(&still).unwrap());
    assert_eq!(
        call(json!({"mode":"delivery","action":"photos-resources","file":unchanged,"create":true}))
            ["standalone"],
        true
    );
    let view = call(json!({"mode":"delivery","action":"task-view","task":staged}));
    assert_eq!(view["automatic"], "photos");
    assert_eq!(view["retry"], "photos");

    std::fs::remove_file(still).unwrap();
    std::fs::remove_file(duplicate).unwrap();
    let retried =
        call(json!({"mode":"delivery","action":"retry-staging","root":history,"task":staged}))
            ["task"]
            .clone();
    assert_eq!(retried["originalResults"], staged["originalResults"]);
    assert_eq!(retried["originalStaging"]["counts"]["resumed"], 2);
    assert_eq!(retried["originalStaging"]["counts"]["failed"], 1);

    let key = &unchanged["key"];
    let token = StopToken::new();
    let saved = engine::delivery_store::handle_request(
        &token,
        &json!({
            "action":"claim-import","root":history,
            "record":{"key":key,"assetID":"first","state":"submitting"}
        }),
    )
    .unwrap();
    assert_eq!(saved["ok"], true);
    let claim = engine::delivery_store::handle_request(
        &token,
        &json!({
            "action":"claim-import","root":history,
            "record":{"key":key,"assetID":"second","state":"submitting"}
        }),
    );
    assert!(claim.is_err());
    let record = engine::delivery_store::handle_request(
        &token,
        &json!({
            "action":"record","root":history,"key":key
        }),
    )
    .unwrap();
    assert_eq!(record["record"]["assetID"], "first");
}

#[test]
fn folder_and_photos_same_location_keeps_flat_stills_and_live_pairs() {
    let dir = Dir::new("folder-photos-delivery");
    let pair = result(&dir.0, false);
    let folder = Path::new(pair["output"].as_str().unwrap());
    let still = folder.join(pair["output_files"]["still"].as_str().unwrap());
    let movie = folder.join(pair["output_files"]["video"].as_str().unwrap());
    let static_file = photo(&dir.0.join("static"), "static.jpg");
    let history = dir.0.join("history");
    let output = dir.0.join("public");
    let task = call(json!({
        "mode":"delivery","action":"initialize","root":history,"scratch_root":dir.0.join("scratch"),
        "task":{"settings":{"direction":"to-apple","destination":"folderAndPhotos"},"output":output},
        "choice":"sameLocation","originals":{
            "kind":"originals","folder_export":true,"items":[original(&static_file),original(&still)],
        }
    }))["task"].clone();
    let task = call(json!({"mode":"delivery","action":"deliver","root":history,"task":task}))
        ["task"]
        .clone();
    assert_eq!(task["originalExport"]["counts"]["copied"], 2);
    assert_eq!(task["originalStaging"]["counts"]["copied"], 2);
    let entries: Vec<_> = std::fs::read_dir(&output)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 2);
    let static_copy = entries.iter().find(|p| p.is_file()).unwrap();
    assert_eq!(
        std::fs::read(static_copy).unwrap(),
        std::fs::read(static_file).unwrap()
    );
    let published_pair = entries.iter().find(|p| p.is_dir()).unwrap();
    assert!(published_pair.join(still.file_name().unwrap()).is_file());
    assert!(published_pair.join(movie.file_name().unwrap()).is_file());
    let original_pair = task["originalResults"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["files"].as_array().unwrap().len() == 2)
        .unwrap();
    for (staged, source) in original_pair["files"]
        .as_array()
        .unwrap()
        .iter()
        .zip([still, movie])
    {
        assert_eq!(
            std::fs::read(staged.as_str().unwrap()).unwrap(),
            std::fs::read(source).unwrap()
        );
    }
    let other = dir.0.join("separate");
    let task = call(json!({
        "mode":"delivery","action":"initialize","root":history,"scratch_root":dir.0.join("scratch"),
        "task":{"settings":{"direction":"to-apple","destination":"photos"},"output":""},
        "choice":"separateLocation","original_output":other,"originals_only":true,
        "originals":{"kind":"originals","items":[]}
    }))["task"]
        .clone();
    assert_eq!(task["originalExport"]["output"], json!(other));
    assert!(task["originalStaging"].is_null());
}

#[test]
fn cache_share_keeps_completed_originals_after_mid_delivery_cancellation() {
    struct StopAfterFirst<'a>(&'a StopToken);
    impl Events for StopAfterFirst<'_> {
        fn progress(&self, _: &engine::batch::Progress) {
            self.0.cancel();
        }
    }
    let dir = Dir::new("share-originals-retry");
    let input = dir.0.join("input");
    let still = photo(&input, "a.jpg");
    let motion = input.join("b.jpg");
    std::fs::write(
        &motion,
        engine_support::motion(Cover::Time(800_000), Vendor::Google),
    )
    .unwrap();
    let history = dir.0.join("history");
    let task = call(json!({
        "mode":"delivery","action":"initialize","root":history,"scratch_root":dir.0.join("scratch"),
        "task":{"settings":{"direction":"android-to-android","destination":"share"},"output":""},
        "choice":"sameLocation","originals_only":true,
        "originals":{"kind":"originals","direction":"android-to-android","items":[original(&still),original(&motion)]}
    }))["task"].clone();
    let token = StopToken::new();
    let stopped = request::handle(
        &NoNative,
        &StopAfterFirst(&token),
        &token,
        &json!({
            "mode":"delivery","action":"deliver","root":history,"task":task
        }),
    )
    .unwrap()["task"]
        .clone();
    assert_eq!(stopped["originalStaging"]["state"], "已停止");
    assert_eq!(stopped["originalResults"].as_array().unwrap().len(), 1);
    let original = &stopped["originalResults"][0];
    let task =
        call(json!({"mode":"delivery","action":"retry-staging","root":history,"task":stopped}))
            ["task"]
            .clone();
    assert_eq!(task["originalResults"].as_array().unwrap().len(), 2);
    assert_eq!(task["originalResults"][0], *original);
    let share = engine::delivery_store::handle_request(
        &StopToken::new(),
        &json!({
            "action":"stage-share","root":history,"task":task,"scratch_root":dir.0.join("share")
        }),
    )
    .unwrap();
    let staged = share["files"].as_array().unwrap();
    assert_eq!(staged.len(), 2);
    for (staged, source) in staged.iter().zip([still, motion]) {
        assert_eq!(
            std::fs::read(staged.as_str().unwrap()).unwrap(),
            std::fs::read(source).unwrap()
        );
    }
}

#[test]
fn conversion_history_is_opt_in_and_transient_delivery_survives_retry() {
    let dir = Dir::new("transient-delivery");
    let history = dir.0.join("history");
    let scratch = dir.0.join("scratch");
    let source = photo(&dir.0.join("sources"), "keep.jpg");
    let request = |record_history: Option<bool>| {
        let mut request = json!({
            "mode":"delivery","action":"initialize","root":history,"scratch_root":scratch,
            "task":{"settings":{"direction":"to-apple","destination":"photos"},"output":""},
            "choice":"sameLocation","originals_only":true,
            "originals":{"kind":"originals","items":[original(&source)]},
        });
        if let Some(enabled) = record_history {
            request["record_history"] = json!(enabled);
        }
        call(request)["task"].clone()
    };
    let task = request(None);
    let durable = request(Some(true));
    let store = engine::delivery_store::DeliveryStore::new(&history);
    assert_eq!(task["recordHistory"], false);
    assert_eq!(durable["recordHistory"], true);
    assert!(Path::new(task["output"].as_str().unwrap()).starts_with(&scratch));
    assert!(Path::new(durable["output"].as_str().unwrap()).starts_with(&history));
    assert_eq!(store.tasks().len(), 1);
    assert_eq!(store.tasks()[0].id, durable["id"].as_str().unwrap());

    let run = |action: &str, task: &Value| {
        json!({
            "mode":"delivery","action":action,"root":history,"task":task,"scratch_root":scratch,
        })
    };
    let staged = call(run("deliver", &task))["task"].clone();
    let file = Path::new(staged["originalResults"][0]["files"][0].as_str().unwrap());
    assert!(file.is_file() && file.starts_with(&scratch));
    let key = staged["originalResults"][0]["key"].as_str().unwrap();
    let mut report = run("photos-report", &staged);
    report["imported"] = json!([]);
    report["existing"] = json!([]);
    report["failures"] = json!({(key):"Retry required"});
    let failed = call(report.clone())["task"].clone();
    assert!(file.is_file());
    let retried = call(run("retry-staging", &failed))["task"].clone();
    assert_eq!(retried["originalResults"], failed["originalResults"]);
    report["task"] = retried;
    report["failures"] = json!({});
    report["existing"] = json!([key]);
    let completed = call(report)["task"].clone();
    assert!(completed["originalStaging"].is_null());
    assert!(completed["libraryOriginalReport"].is_string());
    assert!(!file.exists());
    assert!(source.exists());
    assert_eq!(store.tasks().len(), 1);
}

#[test]
fn temporary_share_cleans_partial_files_on_failure_or_stop() {
    let dir = Dir::new("transient-share");
    let history = dir.0.join("history");
    let scratch = dir.0.join("share");
    let source = photo(&dir.0.join("sources"), "keep.jpg");
    let hash = engine::hash_file(&source).unwrap();
    let id = "00000000-0000-4000-8000-123456789123";
    let task = json!({
        "id":id,"settings":{"direction":"to-android"},"output":dir.0,
        "recordHistory": false,
        "results":[{
            "source": source,"folder":source.parent(),"files":[source],"key":"a",
            "hashes":{(source.to_str().unwrap()):hash}
        }],
    });
    let req = json!({"action":"stage-share","root":history,"scratch_root":scratch,"task":task});
    let stopped = StopToken::new();
    stopped.cancel();
    assert!(engine::delivery_store::handle_request(&stopped, &req).is_err());
    assert!(!scratch.join("Tasks").join(id).exists());
    let mut broken = req.clone();
    broken["task"]["results"][0]["hashes"][source.to_str().unwrap()] = json!("invalid");
    assert!(engine::delivery_store::handle_request(&StopToken::new(), &broken).is_err());
    assert!(!scratch.join("Tasks").join(id).exists());
    let ready = engine::delivery_store::handle_request(&StopToken::new(), &req).unwrap();
    let shared = Path::new(ready["files"][0].as_str().unwrap());
    assert!(shared.starts_with(&scratch) && shared.is_file());
    assert_eq!(ready["task"]["shareFiles"], json!([]));
    assert!(!history.exists());
    engine::delivery_store::DeliveryStore::new(&scratch)
        .remove_task(id, &Default::default())
        .unwrap();
    assert!(!shared.exists());
    assert!(source.is_file());
}
