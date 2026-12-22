//! Unified `momentstays` CLI integration tests.
//!
//! Runs the real binary via `CARGO_BIN_EXE_momentstays`.

use crate::common;

use base64::Engine;
use common::{valid_heic, valid_jpeg};
use momentstays_core::engine::live::motion as engine_motion;
use momentstays_core::engine::options::AndroidOptions;
use momentstays_core::format;
use momentstays_core::heifwrite::assemble_heic;
use momentstays_core::live2motion::mett_cover_time;
use momentstays_core::model::{self, Cover, MotionModel, Vendor};
use momentstays_core::remux::{read_content_identifier, remux_to_mov};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_momentstays"))
}

fn fixture(name: &str) -> Vec<u8> {
    let text = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures-pycli")
            .join(name),
    )
    .unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(text.trim_ascii())
        .unwrap()
}

fn real_mp4() -> Vec<u8> {
    let text = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures-samples/real.mp4.b64"),
    )
    .unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(text.trim_ascii())
        .unwrap()
}

/// `real.mp4` without its edit list: 5 frames at 0.4, 0.6, ..., 1.2 s (unambiguous in Auto).
fn real_mp4_no_edts() -> Vec<u8> {
    let mut d = real_mp4();
    let i = d.windows(4).position(|w| w == b"edts").unwrap();
    d[i..i + 4].copy_from_slice(b"free");
    d
}

/// Valid decodable Google Motion Photo JPEG (1x1 real JPEG + real MP4 video).
fn valid_motion_jpeg(timestamp_us: i64) -> Vec<u8> {
    let m = MotionModel {
        still: valid_jpeg(),
        video: real_mp4_no_edts(),
        cover: Cover::Time(timestamp_us),
        source_format: "test".into(),
    };
    model::write(&m, Vendor::Google).unwrap()
}

fn run(args: &[&str]) -> Output {
    Command::new(bin()).args(args).output().unwrap()
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ms-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn test_fixtures_decode_under_system_native() {
    use momentstays_core::engine::Native;
    use momentstays_core::platform::SystemNative;
    let jpg = valid_jpeg();
    let heic = valid_heic();
    #[cfg(any(
        target_vendor = "apple",
        all(feature = "linux-native", target_os = "linux")
    ))]
    {
        assert_eq!(SystemNative.image_decodes(&jpg), Some(true), "valid_jpeg");
        assert_eq!(SystemNative.image_decodes(&heic), Some(true), "valid_heic");
    }
    #[cfg(not(any(
        target_vendor = "apple",
        all(feature = "linux-native", target_os = "linux")
    )))]
    {
        assert_eq!(SystemNative.image_decodes(&jpg), None, "fallback jpeg");
        assert_eq!(SystemNative.image_decodes(&heic), None, "fallback heic");
    }
}

#[test]
fn version_and_help_flags() {
    let v = run(&["--version"]);
    assert!(v.status.success());
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("momentstays "));
    let h = run(&["--help"]);
    assert!(h.status.success());
    let help = String::from_utf8_lossy(&h.stdout);
    for cmd in [
        "scan",
        "batch",
        "motion-to-live",
        "to-motion",
        "vendor",
        "inspect",
        "extract",
        "bench",
        "to-live",
        "boxes",
        "driver",
    ] {
        assert!(help.contains(cmd), "help missing {cmd}:\n{help}");
    }
}

#[test]
fn vendor_google_to_samsung() {
    let input = tmp("in-google.jpg");
    let output = tmp("out-samsung.jpg");
    let input_bytes = valid_motion_jpeg(800_000);
    std::fs::write(&input, &input_bytes).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "samsung",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["status"], "ok");
    assert!(reply["hdr"].is_object());
    let bytes = std::fs::read(&output).unwrap();
    let parsed = format::parse(&bytes).expect("output parses");
    let src = format::parse(&input_bytes).expect("input parses");
    assert_eq!(parsed.video(&bytes), src.video(&input_bytes));
}

#[test]
fn vendor_google_to_vivo_keeps_time() {
    let input = tmp("in-google2.jpg");
    let output = tmp("out-vivo.jpg");
    let input_bytes = valid_motion_jpeg(800_000);
    std::fs::write(&input, &input_bytes).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "vivo",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output).unwrap();
    let parsed = format::parse(&bytes).expect("output parses");
    let src = format::parse(&input_bytes).expect("input parses");
    assert_eq!(parsed.timestamp, src.timestamp);
}

#[test]
fn to_live_writes_identifier() {
    let input = tmp("in.mp4");
    let output = tmp("out.mov");
    std::fs::write(&input, real_mp4()).unwrap();
    let uuid = "123E4567-E89B-12D3-A456-426614174000";
    let out = run(&[
        "to-live",
        input.to_str().unwrap(),
        "--uuid",
        uuid,
        "-o",
        output.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(
        read_content_identifier(&bytes).unwrap(),
        Some(uuid.to_string())
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("still-image-time"));
}

#[test]
fn to_live_with_cover_time_writes_mett() {
    let input = tmp("in-mett.mp4");
    let output = tmp("out-mett.mov");
    std::fs::write(&input, real_mp4()).unwrap();
    let uuid = "123E4567-E89B-12D3-A456-426614174000";
    let out = run(&[
        "to-live",
        input.to_str().unwrap(),
        "--uuid",
        uuid,
        "--cover-time-us",
        "1420000",
        "-o",
        output.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(
        read_content_identifier(&bytes).unwrap(),
        Some(uuid.to_string())
    );
    assert_eq!(mett_cover_time(&bytes).unwrap(), Some(1_420_000));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("尚不是完整的"));
}

#[test]
fn to_motion_google_and_huawei_frame() {
    let still = tmp("still.jpg");
    let movie = tmp("movie.mov");
    std::fs::write(&still, valid_jpeg()).unwrap();
    let mov = remux_to_mov(&real_mp4(), 0).unwrap();
    std::fs::write(&movie, &mov).unwrap();
    let output = tmp("out-motion.jpg");
    let out = run(&[
        "to-motion",
        still.to_str().unwrap(),
        movie.to_str().unwrap(),
        "--to",
        "google",
        "--cover-time",
        "800000",
        "-o",
        output.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["container"], "jpeg");
    assert!(reply["hdr"].is_object());
    assert!(reply["timing"].is_object());
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(format::parse(&bytes).unwrap().timestamp, Some(800000));
    // Same pair, Huawei target: 800000us is frame 2 on the media timeline
    // (raw PTS 8192 @10240) but frame 4 on the presentation timeline (the
    // edit list starts at media 0.4 s). Auto refuses; media picks frame 2.
    let output_hw = tmp("out-motion-hw.jpg");
    let hw = |extra: &[&str]| {
        let mut args = vec![
            "to-motion",
            still.to_str().unwrap(),
            movie.to_str().unwrap(),
            "--to",
            "huawei",
            "--cover-time",
            "800000",
            "-o",
            output_hw.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let refused = hw(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("歧义"));
    let out = hw(&["--time-domain", "media"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output_hw).unwrap();
    assert_eq!(format::parse(&bytes).unwrap().cover_frame, Some(2));
}

#[test]
fn vendor_samsung_heic_to_google_heic() {
    let still = valid_heic();
    let input_bytes = assemble_heic(&still, &real_mp4(), Vendor::Samsung, 1_420_000).unwrap();
    let input = tmp("in-samsung.heic");
    let output = tmp("out-google.heic");
    std::fs::write(&input, &input_bytes).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "google",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output).unwrap();
    let parsed = format::parse(&bytes).expect("output parses");
    assert_eq!(parsed.format, "google-heic");
    assert_eq!(parsed.timestamp, Some(1_420_000));
    assert_eq!(parsed.video(&bytes), real_mp4().as_slice());
}

#[test]
fn vendor_google_heic_to_samsung_heic() {
    let still = valid_heic();
    let input_bytes = assemble_heic(&still, &real_mp4(), Vendor::Google, 1_420_000).unwrap();
    let input = tmp("in-google.heic");
    let output = tmp("out-samsung.heic");
    std::fs::write(&input, &input_bytes).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "samsung",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&output).unwrap();
    let parsed = format::parse(&bytes).expect("output parses");
    assert_eq!(parsed.format, "samsung-heic-sef");
    assert_eq!(parsed.timestamp, Some(1_420_000));
    assert_eq!(parsed.video(&bytes), real_mp4().as_slice());
}

#[test]
fn bad_usage_exits_2() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["vendor", "only-one-arg"]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["scan", "--direction", "invalid", "x.jpg"]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["batch"]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["driver", "unexpected-arg"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn scan_dir_rows_match_engine_shape() {
    let dir = tmp("scan-dir");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a-motion.jpg"), valid_motion_jpeg(400_000)).unwrap();
    std::fs::write(dir.join("b-static.jpg"), valid_jpeg()).unwrap();
    let out = run(&["scan", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["relative"], "a-motion.jpg");
    assert_eq!(rows[0]["motion"], true);
    assert_eq!(rows[0]["hdr"], "SDR / 其他");
    assert_eq!(rows[0]["hdr_kind"], "sdr");
    assert_eq!(rows[0]["cover"], "0.400000 秒");
    assert_eq!(rows[0]["manufacturer"], "未知");
    assert!(rows[0].get("confirmed_static").is_none());
    assert!(rows[0]["version"].is_object());
    assert_eq!(rows[1]["relative"], "b-static.jpg");
    assert_eq!(rows[1]["motion"], false);
    assert_eq!(rows[1]["static"], true);
    assert_eq!(rows[1]["needs_inspection"], false);
    assert!(rows[1].get("confirmed_static").is_none());
    assert_eq!(rows[1]["detail"], "静态照片，不含动态内容，不参与转换");
}

#[test]
fn scan_single_file_and_usage_error() {
    let input = tmp("in-scan.jpg");
    std::fs::write(&input, valid_motion_jpeg(800_000)).unwrap();
    let out = run(&["scan", input.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["relative"], "in-scan.jpg");
    assert_eq!(rows[0]["motion"], true);
    assert_eq!(rows[0]["static"], false);
    assert!(rows[0].get("confirmed_static").is_none());
    let out = run(&["scan"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn vendor_output_matches_engine_assemble_bytes() {
    // The CLI streams head + video + tail via `model::plan_swift`; the bytes
    // must match `engine::live::motion::assemble` byte-for-byte.
    let input = tmp("in-google-bytes.jpg");
    let output = tmp("out-samsung-bytes.jpg");
    let data = valid_motion_jpeg(800_000);
    std::fs::write(&input, &data).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "samsung",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed = format::parse(&data).unwrap();
    let want = engine_motion::assemble(
        &parsed.still,
        parsed.video(&data),
        &AndroidOptions::vendor("samsung"),
        800_000,
        0,
    )
    .unwrap();
    assert_eq!(std::fs::read(&output).unwrap(), want);
}

#[test]
fn vendor_refuses_to_overwrite_its_input() {
    let input = tmp("in-place.jpg");
    let data = valid_motion_jpeg(800_000);
    std::fs::write(&input, &data).unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        input.to_str().unwrap(),
        "--to",
        "samsung",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("输出路径不能与输入相同"));
    assert_eq!(std::fs::read(&input).unwrap(), data);
}

#[test]
fn failed_conversion_leaves_existing_output_untouched() {
    // A still photo is not a Motion Photo, so the conversion fails; the
    // pre-existing output must survive unchanged.
    let input = tmp("in-not-motion.jpg");
    let output = tmp("out-existing.jpg");
    std::fs::write(&input, valid_jpeg()).unwrap();
    std::fs::write(&output, b"keep me").unwrap();
    let out = run(&[
        "vendor",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--to",
        "google",
    ]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read(&output).unwrap(), b"keep me");
}

#[test]
fn inspect_walks_directories_like_scan() {
    let d = std::env::temp_dir().join(format!("ms-inspect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("sub")).unwrap();
    std::fs::write(d.join("sub").join("m.jpg"), fixture("motion.jpg.b64")).unwrap();
    std::fs::write(d.join("readme.txt"), b"not a photo").unwrap();
    let out = run(&["inspect", d.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("\"ok\":true") && lines[0].contains("m.jpg"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn extract_refuses_one_path_for_still_and_video() {
    let d = std::env::temp_dir().join(format!("ms-extract-same-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let input = d.join("m.jpg");
    std::fs::write(&input, fixture("motion.jpg.b64")).unwrap();
    let both = d.join("out.bin");
    let out = Command::new(bin())
        .args(["extract", input.to_str().unwrap(), "--still"])
        .arg(&both)
        .arg("--video")
        .arg(&both)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!both.exists());
    let (still, video) = (d.join("s.jpg"), d.join("v.mp4"));
    let out = Command::new(bin())
        .args(["extract", input.to_str().unwrap(), "--still"])
        .arg(&still)
        .arg("--video")
        .arg(&video)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(still.exists() && video.exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn driver_subcommand_handles_request_json() {
    let invoke = |req: &str| {
        let mut child = Command::new(bin())
            .arg("driver")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(req.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let ok = invoke(&json!({"mode": "hdr-kinds"}).to_string());
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let v: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert!(v.as_array().is_some_and(|a| !a.is_empty()), "{v}");
    let bad = invoke(&json!({"mode": "no-such-mode"}).to_string());
    assert!(!bad.status.success());
    let err: Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(err["error"], "Unknown mode");
}

#[test]
fn to_motion_heic_samsung_preserves_heic_container() {
    let still = tmp("still-samsung.heic");
    let movie = tmp("movie-samsung.mov");
    let output = tmp("out-samsung-motion.heic");
    std::fs::write(&still, valid_heic()).unwrap();
    let mov = remux_to_mov(&real_mp4_no_edts(), 0).unwrap();
    std::fs::write(&movie, &mov).unwrap();
    let out = run(&[
        "to-motion",
        still.to_str().unwrap(),
        movie.to_str().unwrap(),
        "--to",
        "samsung",
        "--cover-time",
        "800000",
        "-o",
        output.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["container"], "heic");
    assert!(reply["hdr"].is_object());
    let bytes = std::fs::read(&output).unwrap();
    let parsed = format::parse(&bytes).expect("output parses as HEIC motion photo");
    assert_eq!(parsed.format, "samsung-heic-sef");
    assert_eq!(parsed.timestamp, Some(800_000));
}

#[test]
fn batch_subcommand_converts_resumes_and_scans_to_android() {
    let root = tmp("batch-flow");
    let _ = std::fs::remove_dir_all(&root);
    let src = root.join("src");
    let out_dir = root.join("out");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("m.jpg"), valid_motion_jpeg(800_000)).unwrap();
    std::fs::write(src.join("s.jpg"), valid_jpeg()).unwrap();

    // First batch run converts motion photo and skips static photo.
    let first = run(&[
        "batch",
        "--data-files",
        src.to_str().unwrap(),
        "-o",
        out_dir.to_str().unwrap(),
    ]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let v1: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(v1["counts"]["converted"], 1, "{v1}");
    assert_eq!(v1["counts"]["skipped"], 1, "{v1}");
    assert_eq!(v1["cancelled"], false);
    let pkg = out_dir.join("m.jpg.livephoto");
    assert!(pkg.join("manifest.json").exists());
    assert!(pkg.join("m.jpg").exists());
    assert!(pkg.join("m.mov").exists());

    // Second run with same options resumes cleanly.
    let second = run(&[
        "batch",
        "--data-files",
        src.to_str().unwrap(),
        "-o",
        out_dir.to_str().unwrap(),
    ]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let v2: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(v2["counts"]["resumed"], 1, "{v2}");

    // `scan --direction to-android` recognizes the generated Live Photo pair.
    let scan_back = run(&["scan", "--direction", "to-android", pkg.to_str().unwrap()]);
    assert!(
        scan_back.status.success(),
        "{}",
        String::from_utf8_lossy(&scan_back.stderr)
    );
    let rows: Value = serde_json::from_slice(&scan_back.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["motion"], true);
    assert_eq!(rows[0]["manufacturer"], "苹果");
    assert!(rows[0].get("confirmed_static").is_none());

    let _ = std::fs::remove_dir_all(&root);
}
