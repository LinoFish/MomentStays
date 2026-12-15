//! Request modes `batch-outcome` and `batch-job-settings`
//! (core/src/engine/decisions/batch_outcome.rs).
use momentstays_core::engine::request::{handle, NoEvents};
use momentstays_core::engine::{NoNative, StopToken};
use serde_json::{json, Value};

fn call(req: Value) -> Value {
    handle(&NoNative, &NoEvents, &StopToken::new(), &req).unwrap()
}

#[test]
fn categories_counts_and_summary() {
    let files = json!([
        {"source":"/in/a.jpg","status":"converted","output":"/out/a.jpg.livephoto","detail":"ok"},
        {"source":"/in/b.jpg","status":"skipped","classification":"static","detail":"静态照片，已跳过"},
        {"source":"/in/c.jpg","status":"converted","processing_kind":"original-copy"},
        {"source":"/in/d.jpg","status":"resumed","burst":{"independent":true}},
        {"source":"/in/e.jpg","status":"failed","error":"bad"},
        {"source":"/in/f.jpg","status":"cancelled"},
        {"source":"/in/g.jpg","status":"skipped"},
        {"source":"/in/h.jpg","status":"converted","processing_kind":"future-kind","burst":{"uuid":null,"members":[{}]}},
    ]);
    let v = call(json!({"mode":"batch-outcome","files":files,
        "counts":{"converted":3,"copied":2,"resumed":0,"skipped":2,"failed":2},"cancelled":false}));
    let cats: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["category"].as_str().unwrap())
        .collect();
    assert_eq!(
        cats,
        [
            "converted",
            "static",
            "copied",
            "copied",
            "failed",
            "failed",
            "skipped",
            "converted"
        ]
    );
    assert_eq!(v["items"][4]["detail"], "bad");
    assert_eq!(v["static"], 1);
    assert_eq!(v["skipped_other"], 1);
    assert_eq!(
        v["summary"],
        "转换 3 · 原样输出 2 · 已有 0 · 静态 1 · 跳过 1 · 失败 2"
    );
    assert_eq!(v["status"], "已完成，部分文件需要检查");
    let stopped = call(json!({"mode":"batch-outcome","files":[],"counts":{},"cancelled":true}));
    assert_eq!(stopped["status"], "任务已停止");
    assert_eq!(
        stopped["summary"],
        "转换 0 · 原样输出 0 · 已有 0 · 静态 0 · 跳过 0 · 失败 0"
    );
    let done = call(json!({"mode":"batch-outcome","files":[],"counts":{"converted":1}}));
    assert_eq!(done["status"], "处理完成");
}

#[test]
fn historical_reports_count_unchanged_copies() {
    let files = json!([{"source":"a","status":"converted","burst":{"independent":true}},
                       {"source":"b","status":"converted"}]);
    let v = call(json!({"mode":"batch-outcome","files":files,"counts":{"converted":2}}));
    assert_eq!(v["counts"], json!({"converted":1,"copied":1}));
    // A list with a non-object element is not a list of rows (Swift `as? [[String:Any]]`).
    let v = call(json!({"mode":"batch-outcome","files":[{"source":"a"}, 3],"counts":{}}));
    assert_eq!(v["items"], json!([]));
}

#[test]
fn result_files() {
    let files = json!([
        {"source":"/in/IMG 1.HEIC","status":"converted"},
        {"source":"/in/b.jpg","status":"converted","output_files":{"still":"b.jpg","video":"b.mov",
            "original":"o.jpg","original_video":"o.mov","candidate_1":"c1.jpg","candidate_video_1":"c1.mov","candidate_x":"x.jpg","candidate_-1":"n.jpg"}},
        {"source":"/in/c.jpg","status":"converted","output_files":{"still":3}},
    ]);
    let v = call(
        json!({"mode":"batch-outcome","files":files,"output_mode":"livephoto+auxiliary","cover_sources":["/in/IMG 1.HEIC"]}),
    );
    assert_eq!(
        v["items"][0]["files"],
        json!({"still":"IMG 1.jpg","video":"IMG 1.mov","auxiliary":"IMG 1.auxiliary.mov"})
    );
    assert_eq!(
        v["items"][1]["candidates"],
        json!([
        {"role":"candidate_1","photo":"c1.jpg","video":"c1.mov"},
        {"role":"original","photo":"o.jpg","video":"o.mov"}])
    );
    assert_eq!(
        v["items"][2]["files"],
        json!({"still":"c.jpg","video":"c.mov","auxiliary":"c.auxiliary.mov"})
    );
    let aux = call(
        json!({"mode":"batch-outcome","files":[{"source":"/in/a.b.jpg"}],"output_mode":"auxiliary-only"}),
    );
    assert_eq!(
        aux["items"][0]["files"],
        json!({"auxiliary":"a.b.auxiliary.mov"})
    );
}

#[test]
fn plan_ids() {
    let files = json!([{"source":"/in/a.jpg","status":"converted"}]);
    let plan = json!({"items":[{"id":"u1","path":"/in/a.jpg"},{"id":"u2","path":"/in/b.jpg"}],"active":["u1","u2"]});
    let v = call(json!({"mode":"batch-outcome","files":files,"plan":plan}));
    assert_eq!(v["items"][0]["id"], "u1");
    assert_eq!(v["unreported"], json!(["u2"]));
}

#[test]
fn job_settings() {
    let s = |targets: Value| call(json!({"mode":"batch-job-settings","targets":targets}));
    let plain = s(json!([{"motion":false},{"motion":true,"burst":true}]));
    assert_eq!(
        plain,
        json!({"export_mode":"livephoto","track":"primary","clear_covers":true,"missing_time":null})
    );
    let motion = s(json!([{"motion":true},{"manual_midpoint":true}]));
    assert_eq!(
        motion,
        json!({"export_mode":null,"track":null,"clear_covers":false,"missing_time":"midpoint"})
    );
    assert_eq!(s(json!([]))["clear_covers"], true);
}

#[test]
fn texts_carry_message_codes() {
    let mut v = call(json!({"mode":"batch-outcome","files":[],"counts":{"failed":1}}));
    momentstays_core::messages::annotate(&mut v);
    assert_eq!(v["summary_message"]["code"], "batch_outcome.summary");
    assert_eq!(
        v["status_message"]["code"],
        "batch_outcome.finished_some_files_need_attention"
    );
}
