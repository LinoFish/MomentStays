//! Engine-aligned CLI commands sharing `momentstays_core::engine` and
//! `platform::SystemNative` with the desktop/mobile apps:
//! `scan`, `batch`, `motion-to-live`, `to-motion`, `vendor`.

use crate::{err, run_result, usage_err, Opts};
use momentstays_core::cover;
use momentstays_core::engine::batch::{self, ExistingOutput, RunRequest};
use momentstays_core::engine::hdr;
use momentstays_core::engine::live::{motion, to_android};
use momentstays_core::engine::movie::{self, MovieRequest};
use momentstays_core::engine::options::{AndroidOptions, ConversionOptions};
use momentstays_core::engine::output::WorkDir;
use momentstays_core::engine::request::row_json;
use momentstays_core::engine::still;
use momentstays_core::engine::{Native, StopToken};
use momentstays_core::files::Mapped;
use momentstays_core::live::{self, TimeDomain};
use momentstays_core::live2motion;
use momentstays_core::model::{self, Cover, Vendor};
use momentstays_core::platform::SystemNative;
use momentstays_core::{format, heif, heifwrite, jpeg, mp4, output, Error, ErrorKind, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn parse_vendor(s: &str) -> Result<(&'static str, Vendor)> {
    match s {
        "google" => Ok(("google", Vendor::Google)),
        "xiaomi" => Ok(("xiaomi", Vendor::Google)),
        "honor" => Ok(("honor", Vendor::Google)),
        "samsung" => Ok(("samsung", Vendor::Samsung)),
        "huawei" => Ok(("huawei", Vendor::Huawei)),
        "oppo" => Ok(("oppo", Vendor::Oppo)),
        "vivo" => Ok(("vivo", Vendor::Vivo)),
        _ => Err(usage_err(format!("未知厂商: {s}"))),
    }
}

fn parse_direction(s: &str) -> Result<&'static str> {
    match s {
        "to-apple" => Ok("to-apple"),
        "to-android" => Ok("to-android"),
        "android-to-android" => Ok("android-to-android"),
        "honor-to-google" => Ok("honor-to-google"),
        _ => Err(usage_err(format!(
            "未知方向: {s}（to-apple、to-android、android-to-android 或 honor-to-google）"
        ))),
    }
}

fn parse_domain(v: Option<String>) -> Result<(&'static str, TimeDomain)> {
    match v.as_deref() {
        None | Some("auto") => Ok(("auto", TimeDomain::Auto)),
        Some("media") => Ok(("media", TimeDomain::Media)),
        Some("presentation") => Ok(("presentation", TimeDomain::Presentation)),
        Some(other) => Err(usage_err(format!(
            "未知时间线: {other}（auto、media 或 presentation）"
        ))),
    }
}

fn parse_jobs(v: Option<String>) -> Result<Option<usize>> {
    match v {
        None => Ok(None),
        Some(s) => {
            let n: usize = s.parse().map_err(|_| usage_err("--jobs 需要一个正整数"))?;
            if n == 0 {
                return Err(usage_err("--jobs 必须 >= 1"));
            }
            Ok(Some(n))
        }
    }
}

fn require_single_video(movie: &mp4::Movie) -> Result<()> {
    match movie
        .tracks
        .iter()
        .filter(|t| t.samples.handler == "vide")
        .count()
    {
        1 => Ok(()),
        0 => Err(err("视频没有视频轨，无法换算封面")),
        _ => Err(err("视频含多个视频轨，无法确定封面所在轨")),
    }
}

/// Resolve `(time_us, frame_index)` needed by `model::plan_swift` /
/// `engine::live::motion::assemble`, refusing ambiguous or out-of-range covers.
fn resolve_android_cover(
    video: &[u8],
    movie: Option<&mp4::Movie>,
    cover: Cover,
    target: Vendor,
    domain: TimeDomain,
) -> Result<(i64, i64)> {
    match (cover, target == Vendor::Huawei) {
        (Cover::Time(t), false) => Ok((t, 0)),
        (Cover::Time(t), true) => {
            let owned;
            let parsed = match movie {
                Some(m) => m,
                None => {
                    owned = mp4::Movie::parse(video)?;
                    &owned
                }
            };
            require_single_video(parsed)?;
            let m = live::resolve_cover_in(video, parsed, Cover::Time(t), domain, 0)?;
            Ok((t, m.frame as i64))
        }
        (Cover::Frame(f), true) => {
            if f < 0 {
                return Err(Error::with_kind(ErrorKind::Cover, "封面帧号不能为负"));
            }
            let time = match movie {
                Some(m) => m
                    .video(0)
                    .ok()
                    .and_then(|v| cover::frame_to_time_us(&v.samples, f as usize).ok()),
                None => mp4::Movie::parse(video).ok().and_then(|m| {
                    m.video(0)
                        .ok()
                        .and_then(|v| cover::frame_to_time_us(&v.samples, f as usize).ok())
                }),
            }
            .unwrap_or(0);
            Ok((time, f))
        }
        (Cover::Frame(f), false) => {
            if f < 0 {
                return Err(Error::with_kind(ErrorKind::Cover, "封面帧号不能为负"));
            }
            let owned;
            let parsed = match movie {
                Some(m) => m,
                None => {
                    owned = mp4::Movie::parse(video)?;
                    &owned
                }
            };
            require_single_video(parsed)?;
            let track = &parsed.video(0)?.samples;
            let t = cover::frame_to_time_us(track, f as usize)?;
            Ok((t, f))
        }
    }
}

/// App-aligned scan (`engine::batch::scan` + `platform::SystemNative`), printing
/// a JSON array of `engine::request::row_json` rows.
pub(crate) fn cmd_scan(args: &[String]) -> Result<()> {
    let mut o = Opts::new(args);
    let jobs = parse_jobs(o.take_any(&["--jobs", "-j"])?)?;
    let direction = match o.take("--direction")? {
        Some(d) => parse_direction(&d)?,
        None => "to-apple",
    };
    o.reject_unknown_flags()?;
    if o.rest.is_empty() {
        return Err(usage_err(
            "scan 需要 <文件或目录>... [--direction <dir>] [--jobs N]",
        ));
    }
    let sources: Vec<PathBuf> = o.rest.iter().map(PathBuf::from).collect();
    let rows = batch::scan(
        &SystemNative,
        &sources,
        direction,
        &StopToken::new(),
        jobs,
        |_| {},
        |_, _| {},
    )?;
    let out: Vec<Value> = rows.iter().map(row_json).collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Array(out)).map_err(|e| err(e.to_string()))?
    );
    Ok(())
}

/// App-level batch workflow (`engine::batch::run` + `platform::SystemNative`):
/// Apple Live Photo packages, flat media, optional manifests, resume, bursts,
/// static HDR and bidirectional pairing.
pub(crate) fn cmd_batch(args: &[String]) -> ExitCode {
    let res = (|| -> Result<ExitCode> {
        let mut o = Opts::new(args);
        let output = o
            .take_any(&["-o", "--output"])?
            .ok_or_else(|| usage_err("batch 需要 -o <输出目录>"))?;
        let direction = match o.take("--direction")? {
            Some(d) => parse_direction(&d)?,
            None => "to-apple",
        };
        let vendor = match o.take_any(&["--to", "--vendor"])? {
            Some(v) => parse_vendor(&v)?.0,
            None => "google",
        };
        let container = match o.take("--container")?.as_deref() {
            None | Some("jpeg") => "jpeg",
            Some("heic") => "heic",
            Some(other) => return Err(usage_err(format!("未知容器格式: {other}（jpeg 或 heic）"))),
        };
        let (time_domain, _) = parse_domain(o.take("--time-domain")?)?;
        let missing_time = match o.take("--missing-time")?.as_deref() {
            None | Some("error") => "error",
            Some("midpoint") => "midpoint",
            Some(other) => {
                return Err(usage_err(format!(
                    "未知缺失封面策略: {other}（error 或 midpoint）"
                )))
            }
        };
        let video_track = match o.take("--video-track")?.as_deref() {
            None | Some("primary") => "primary",
            Some("secondary") => "secondary",
            Some(other) => {
                return Err(usage_err(format!(
                    "未知视频轨: {other}（primary 或 secondary）"
                )))
            }
        };
        let output_mode = match o.take("--output-mode")?.as_deref() {
            None | Some("livephoto") => "livephoto",
            Some("livephoto+auxiliary") => "livephoto+auxiliary",
            Some("auxiliary-only") => "auxiliary-only",
            Some("livephoto+candidates") => "livephoto+candidates",
            Some(other) => return Err(usage_err(format!("未知导出模式: {other}"))),
        };
        let existing = match o.take("--existing")?.as_deref() {
            None => None,
            Some("resume") => Some(ExistingOutput::Resume),
            Some("skip") => Some(ExistingOutput::Skip),
            Some("overwrite") => Some(ExistingOutput::Overwrite),
            Some("cancel") => Some(ExistingOutput::Cancel),
            Some(other) => {
                return Err(usage_err(format!(
                    "未知已有输出策略: {other}（resume、skip、overwrite 或 cancel）"
                )))
            }
        };
        let jobs = parse_jobs(o.take_any(&["--jobs", "-j"])?)?;
        let legacy_hdr = o.has("--legacy-hdr");
        let honor_ehdr = o.has("--honor-ehdr");
        let data = o.has("--data-files");
        let no_manifest = o.has("--no-manifest");
        let no_data = o.has("--no-data-files");
        let export_data_files = data && !no_manifest && !no_data;
        let exif_file_times = o.has("--exif-file-times");
        o.reject_unknown_flags()?;
        if o.rest.is_empty() {
            return Err(usage_err("batch 需要至少一个输入文件或目录"));
        }
        let sources: Vec<PathBuf> = o.rest.iter().map(PathBuf::from).collect();
        let options = ConversionOptions {
            direction: direction.into(),
            android: AndroidOptions {
                vendor: vendor.into(),
                container: container.into(),
                ..AndroidOptions::default()
            },
            legacy_hdr,
            honor_ehdr,
            missing_time: missing_time.into(),
            time_domain: time_domain.into(),
            video_track: video_track.into(),
            output_mode: output_mode.into(),
            export_data_files,
            folder_export: true,
            exif_file_times,
            ..ConversionOptions::default()
        };
        let decide = existing.map(|p| move |_: &Path, _: &Path| p);
        let outcome = batch::run(
            &SystemNative,
            &RunRequest {
                sources: &sources,
                output: Path::new(&output),
                options: &options,
                scan_rows: None,
                concurrency: jobs,
            },
            &StopToken::new(),
            decide
                .as_ref()
                .map(|d| d as &(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)),
            |_| {},
        )?;
        let summary = json!({
            "counts": outcome.counts,
            "report": outcome.report.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "cancelled": outcome.cancelled,
            "report_data": outcome.report_data,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|e| err(e.to_string()))?
        );
        let failed = outcome.counts.get("failed").copied().unwrap_or(0);
        if outcome.cancelled || failed > 0 {
            Ok(ExitCode::FAILURE)
        } else {
            Ok(ExitCode::SUCCESS)
        }
    })();
    match res {
        Ok(code) => code,
        Err(e) => run_result(Err(e)),
    }
}

/// Motion Photo -> flat Live Photo pair (`<dir>/<stem>.jpg|.heic` + `<dir>/<stem>.mov`)
/// powered by `engine::hdr::process`, `engine::still::live_still`,
/// `engine::movie::movie` and `platform::SystemNative`.
pub(crate) fn cmd_motion_to_live(args: &[String]) -> Result<()> {
    let mut o = Opts::new(args);
    let dir = o
        .take("-o")?
        .ok_or_else(|| usage_err("motion-to-live 需要 -o <输出目录>"))?;
    let uuid = match o.take("--uuid")? {
        Some(u) if !u.is_empty() => u,
        Some(_) => return Err(usage_err("--uuid 不能为空")),
        None => live::new_content_identifier()?,
    };
    let (domain_name, _) = parse_domain(o.take("--time-domain")?)?;
    let video_index = o
        .take("--video-index")?
        .map(|v| {
            v.parse::<usize>()
                .map_err(|_| usage_err("视频索引不是整数"))
        })
        .transpose()?
        .unwrap_or(0);
    let video_track = match video_index {
        0 => "primary",
        1 => "secondary",
        _ => return Err(err("仅支持主视频轨 (0) 或辅助视频轨 (1)")),
    };
    let missing_time = match o.take("--missing-time")?.as_deref() {
        None | Some("error") => "error",
        Some("midpoint") => "midpoint",
        Some(other) => {
            return Err(usage_err(format!(
                "未知缺失封面策略: {other}（error 或 midpoint）"
            )))
        }
    };
    let legacy_hdr = o.has("--legacy-hdr");
    let honor_ehdr = o.has("--honor-ehdr");
    o.reject_unknown_flags()?;
    if o.rest.len() != 1 {
        return Err(usage_err("motion-to-live 需要 <动态照片>"));
    }
    let input = PathBuf::from(&o.rest[0]);
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("输入文件名无效"))?;
    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        return Err(err(format!("输出目录不存在: {}", dir.display())));
    }
    let mapped = Mapped::open(&input).map_err(|e| err(format!("读取输入失败: {e}")))?;
    let data = mapped.bytes();
    let photo = format::parse(data)?;
    let video = photo.video(data);

    // Shared HDR pipeline (same as `engine::live::to_apple::convert`).
    let processed = hdr::process(
        &SystemNative,
        photo.still.to_vec(),
        hdr::Options {
            try_private_hdr: legacy_hdr,
            try_honor_ehdr: honor_ehdr,
            already_ultra_hdr: photo.ultra,
            allow_legacy_conversion: true,
        },
    )?;
    let image = processed.image;
    let hdr_value = Value::Object(processed.report);
    let mut warnings = processed.warnings;
    let honor = processed.honor_extension;

    // Shared still packaging + read-back integrity checks.
    let is_heic = heif::matches(&image);
    let live_still = still::live_still(&image, &uuid, true)?;
    if hdr::honor_private(&live_still)? != honor {
        return Err(err("荣耀私有 HDR 静态扩展字节校验失败"));
    }
    let static_ok = if is_heic {
        heif::layout(&live_still)?
            .boxes
            .iter()
            .all(|b| !b.is(b"mpvd") && !b.is(b"moov"))
    } else {
        jpeg::static_only(&live_still)? == live_still
    };
    if !static_ok {
        return Err(err("导出静态图片仍包含图片范围之外的数据"));
    }
    if format::coding_hash(&live_still)? != format::coding_hash(&image)?
        || format::auxiliary_hashes(&live_still)? != format::auxiliary_hashes(&image)?
    {
        return Err(err("静态主图压缩数据发生变化"));
    }

    let still_path = dir.join(format!("{stem}.{}", if is_heic { "heic" } else { "jpg" }));
    let movie_path = dir.join(format!("{stem}.mov"));
    for out in [&still_path, &movie_path] {
        output::ensure_distinct(&[&input], out)?;
    }

    // Shared movie remux + cover verification (`engine::movie::movie`).
    let mut request = MovieRequest {
        still: Some(&live_still),
        identifier: &uuid,
        video_track,
        timestamp_us: photo.timestamp,
        cover_frame_index: photo.cover_frame,
        timestamp_source: None,
        missing_time,
        time_domain: domain_name,
    };
    if photo.timestamp_tag.as_deref() == Some("MP4:motionphoto-image-meta") {
        request.timestamp_source = Some("video-metadata");
        warnings.push("主 XMP 缺失；已从内嵌视频元数据恢复原始封面时间".into());
    }
    let (mov, mut timing) = movie::movie(video, &request)?;

    // Native audio decode check before publishing either output file.
    let expected_audio = timing["tracks"]
        .as_array()
        .map_or(0, |v| v.iter().filter(|t| t["type"] == "soun").count());
    let audio_status = if expected_audio == 0 {
        "not-applicable"
    } else {
        let work = WorkDir::new()?;
        let probe = work.path().join("audio-check.mov");
        std::fs::write(&probe, &mov).map_err(|e| Error::with_kind(ErrorKind::Io, e.to_string()))?;
        let checked = SystemNative.audio_decodes(&probe, expected_audio)?;
        if checked == Some(false) {
            return Err(err("Apple 原生音频解码校验失败；未发布可能无声的实况结果"));
        }
        if checked == Some(true) {
            "completed"
        } else {
            "unavailable"
        }
    };
    timing["audio_native_decode"] = json!(audio_status);

    let still_parts: [&[u8]; 1] = [&live_still];
    let movie_parts: [&[u8]; 1] = [&mov];
    output::write_atomic_many(
        &[(&still_path, &still_parts), (&movie_path, &movie_parts)],
        |i, written| output::same_bytes(if i == 0 { &still_parts } else { &movie_parts })(written),
    )?;

    // Build cover summary from the verified MOV marker so existing CLI consumers
    // keep exact frame/time fields alongside the full engine `timing` & `hdr`.
    let marker_us = live2motion::mett_cover_time(&mov)?
        .ok_or_else(|| err("实况视频读回校验失败：缺少封面标记"))?;
    let cover_match =
        live::resolve_cover(&mov, Cover::Time(marker_us), TimeDomain::Presentation, 0)?;
    let source = match (photo.cover_frame, photo.timestamp) {
        (Some(f), _) => json!({"frame": f}),
        (None, Some(t)) => json!({"time_us": t, "tag": photo.timestamp_tag}),
        (None, None) => json!({"policy": timing["timing_policy"]}),
    };
    let error_us = timing["snap_error_seconds"]
        .as_f64()
        .map(|s| (s * 1e6).round() as i64);
    println!(
        "{}",
        json!({
            "status": "ok",
            "still": still_path.to_string_lossy(),
            "movie": movie_path.to_string_lossy(),
            "content_identifier": uuid,
            "source_format": photo.format,
            "ultra_hdr": photo.ultra,
            "cover": {
                "source": source,
                "domain": timing["timestamp_domain"],
                "frame": cover_match.frame,
                "frame_time_us": cover_match.frame_time_us,
                "marker_us": marker_us,
                "error_us": error_us,
            },
            "hdr": hdr_value,
            "timing": timing,
            "warnings": warnings,
        })
    );
    Ok(())
}

/// Live Photo pair -> single-file vendor Motion Photo using `engine::live::to_android::prepare_still`,
/// `engine::live::motion::remux` and `engine::live::motion::assemble` (`model::plan_swift`).
pub(crate) fn cmd_to_motion(args: &[String]) -> Result<()> {
    let mut o = Opts::new(args);
    let to = o
        .take("--to")?
        .ok_or_else(|| usage_err("to-motion 需要 --to <厂商>"))?;
    let (vendor_name, target) = parse_vendor(&to)?;
    let output = o
        .take("-o")?
        .ok_or_else(|| usage_err("to-motion 需要 -o <out.jpg|heic>"))?;
    let container = match o.take("--container")?.as_deref() {
        Some("jpeg") => "jpeg",
        Some("heic") => "heic",
        Some(other) => return Err(usage_err(format!("未知容器格式: {other}（jpeg 或 heic）"))),
        None => match Path::new(&output)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("heic" | "heif") => "heic",
            _ => "jpeg",
        },
    };
    if container == "heic" && !["google", "xiaomi", "samsung"].contains(&vendor_name) {
        return Err(err("此厂商的 HEIC 动态封装尚无可验证方案；请选择 JPEG"));
    }
    let from_mett = o.has("--cover-from-mett");
    let (_, domain) = parse_domain(o.take("--time-domain")?)?;
    let legacy_hdr = o.has("--legacy-hdr");
    let preserve_jpeg = !o.has("--no-preserve-jpeg");
    let image_quality = o
        .take("--image-quality")?
        .map(|s| {
            s.parse::<f64>()
                .map_err(|_| usage_err("--image-quality 不是数字"))
        })
        .transpose()?
        .unwrap_or(0.95);
    let gain_quality = o
        .take("--gain-quality")?
        .map(|s| {
            s.parse::<f64>()
                .map_err(|_| usage_err("--gain-quality 不是数字"))
        })
        .transpose()?
        .unwrap_or(0.95);
    let cover = match (o.take("--cover-time")?, o.take("--cover-frame")?, from_mett) {
        (Some(t), None, false) => Some(Cover::Time(
            t.parse::<i64>()
                .map_err(|_| usage_err("封面时间不是整数"))?,
        )),
        (None, Some(f), false) => Some(Cover::Frame(
            f.parse::<i64>()
                .map_err(|_| usage_err("封面帧号不是整数"))?,
        )),
        (None, None, true) => None,
        _ => {
            return Err(usage_err(
                "--cover-time、--cover-frame、--cover-from-mett 只能三选一",
            ))
        }
    };
    o.reject_unknown_flags()?;
    if o.rest.len() != 2 {
        return Err(usage_err("to-motion 需要 <still.jpg|heic> <movie.mov>"));
    }
    let (still_path, movie_path) = (o.rest[0].clone(), o.rest[1].clone());
    output::ensure_distinct(
        &[Path::new(&still_path), Path::new(&movie_path)],
        Path::new(&output),
    )?;
    let movie_map =
        Mapped::open(Path::new(&movie_path)).map_err(|e| err(format!("读取视频失败: {e}")))?;
    let movie_mov = movie_map.bytes();
    let parsed = mp4::Movie::parse(movie_mov)?;
    let (time_us, frame) = match cover {
        Some(c) => resolve_android_cover(movie_mov, Some(&parsed), c, target, domain)?,
        None => {
            let t = live2motion::mett_cover_time_in(movie_mov, &parsed)?.ok_or_else(|| {
                err("MOV 没有 still-image-time 标记，请用 --cover-time 或 --cover-frame 指定封面")
            })?;
            let m = live::resolve_cover_in(
                movie_mov,
                &parsed,
                Cover::Time(t),
                TimeDomain::Presentation,
                0,
            )?;
            (m.frame_time_us, m.frame as i64)
        }
    };
    let android_opts = AndroidOptions {
        vendor: vendor_name.into(),
        container: container.into(),
        hdr: "ultra".into(),
        image_quality,
        gain_quality,
        preserve_jpeg,
    };
    let (still_bytes, hdr_report) = to_android::prepare_still(
        &SystemNative,
        Path::new(&still_path),
        &android_opts,
        legacy_hdr,
    )?;
    let (video, timing) = motion::remux(movie_mov)?;
    let assembled = motion::assemble(&still_bytes, &video, &android_opts, time_us, frame)?;
    let decoded = format::parse(&assembled)?;
    if decoded.video(&assembled) != video.as_slice()
        || format::coding_hash(&decoded.still)? != format::coding_hash(&still_bytes)?
        || format::auxiliary_hashes(&decoded.still)? != format::auxiliary_hashes(&still_bytes)?
    {
        return Err(err("安卓封装读回校验失败：图像或视频数据不同"));
    }
    if target == Vendor::Huawei {
        if decoded.cover_frame != Some(frame) {
            return Err(err("厂商封面帧号校验失败"));
        }
    } else if decoded.timestamp != Some(time_us) {
        return Err(err("安卓封面时间校验失败"));
    }
    let parts: [&[u8]; 1] = [&assembled];
    let out_len = output::write_atomic(Path::new(&output), &parts, output::same_bytes(&parts))?;
    println!(
        "{}",
        json!({
            "status": "ok",
            "output": output,
            "vendor": target.label(),
            "container": container,
            "bytes": out_len,
            "hdr": hdr_report,
            "timing": timing,
        })
    );
    Ok(())
}

/// Motion Photo -> single-file vendor Motion Photo, sharing `engine::hdr::process`,
/// `engine::still::live_still` and `model::plan_swift` (streaming video zero-copy).
pub(crate) fn cmd_vendor(args: &[String]) -> Result<()> {
    let mut o = Opts::new(args);
    let to = o
        .take("--to")?
        .ok_or_else(|| usage_err("vendor 需要 --to <厂商>"))?;
    let (_, target) = parse_vendor(&to)?;
    let (_, domain) = parse_domain(o.take("--time-domain")?)?;
    let legacy_hdr = o.has("--legacy-hdr");
    let honor_ehdr = o.has("--honor-ehdr");
    let cover = match (o.take("--cover-time")?, o.take("--cover-frame")?) {
        (Some(t), None) => Some(Cover::Time(
            t.parse::<i64>()
                .map_err(|_| usage_err("封面时间不是整数"))?,
        )),
        (None, Some(f)) => Some(Cover::Frame(
            f.parse::<i64>()
                .map_err(|_| usage_err("封面帧号不是整数"))?,
        )),
        (Some(_), Some(_)) => return Err(usage_err("--cover-time 与 --cover-frame 只能二选一")),
        (None, None) => None,
    };
    o.reject_unknown_flags()?;
    if o.rest.len() != 2 {
        return Err(usage_err("vendor 需要 <input> <output>"));
    }
    let (input, output) = (o.rest[0].clone(), o.rest[1].clone());
    output::ensure_distinct(&[Path::new(&input)], Path::new(&output))?;
    let mapped = Mapped::open(Path::new(&input)).map_err(|e| err(format!("读取输入失败: {e}")))?;
    let data = mapped.bytes();
    let parsed = format::parse(data)?;
    let video = parsed.video(data);
    let cover = match cover {
        Some(c) => c,
        None => model::cover_of(&parsed)?,
    };
    let (time_us, frame) = resolve_android_cover(video, None, cover, target, domain)?;
    if target == Vendor::Google
        && honor_ehdr
        && !parsed.ultra
        && momentstays_core::honor_ehdr::preflight(data).is_ok()
    {
        let ehdr_opts = momentstays_core::honor_ehdr::Options {
            preserve_motion_photo: true,
            motion_photo_timestamp_us: time_us,
            ..Default::default()
        };
        let converted =
            momentstays_core::honor_ehdr::convert_with_options(&SystemNative, data, &ehdr_opts)?;
        if !converted.motion_photo_preserved {
            return Err(err("荣耀 → Google 读回失败：缺少内嵌动态视频"));
        }
        let after = format::parse(&converted.bytes)?;
        if after.format != "google-compatible"
            || !after.ultra
            || after.timestamp != Some(time_us)
            || after.video(&converted.bytes) != video
            || format::coding_hash(&after.still)? != format::coding_hash(&parsed.still)?
            || hdr::honor_private(&after.still)?.is_some()
        {
            return Err(err("荣耀 → Google 读回失败：主图/HDR/视频或封面不一致"));
        }
        let mut hdr_report = momentstays_core::honor_ehdr::report(&converted);
        if let Some(ext) = hdr::honor_private(&parsed.still)? {
            hdr_report["private_extension_sha256"] = json!(momentstays_core::sha256_hex(&ext));
        }
        hdr::annotate(&mut hdr_report);
        let parts: [&[u8]; 1] = [&converted.bytes];
        let bytes = output::write_atomic(Path::new(&output), &parts, output::same_bytes(&parts))?;
        println!(
            "{}",
            json!({
                "status": "ok",
                "output": output,
                "vendor": target.label(),
                "bytes": bytes,
                "hdr": hdr_report,
                "warnings": converted.warnings,
            })
        );
        return Ok(());
    }
    let processed = hdr::process(
        &SystemNative,
        parsed.still.to_vec(),
        hdr::Options {
            try_private_hdr: legacy_hdr,
            try_honor_ehdr: honor_ehdr,
            already_ultra_hdr: parsed.ultra,
            allow_legacy_conversion: true,
        },
    )?;
    let hdr_report = Value::Object(processed.report);
    let plan = if heif::matches(&processed.image) {
        if target != Vendor::Google && target != Vendor::Samsung {
            return Err(err("HEIC 动态照片仅支持 Google 与三星目标"));
        }
        heifwrite::plan_heic(&processed.image, video, target, time_us)?
    } else {
        let cleaned = still::live_still(&processed.image, "", false)?;
        if hdr::honor_private(&cleaned)? != processed.honor_extension {
            return Err(err("荣耀私有 HDR 静态扩展字节校验失败"));
        }
        model::plan_swift(&cleaned, video, time_us, frame, target)?
    };
    let bytes = output::write_atomic(
        Path::new(&output),
        &[&plan.head, video, &plan.tail],
        |written| plan.verify(written, video),
    )?;
    println!(
        "{}",
        json!({
            "status": "ok",
            "output": output,
            "vendor": target.label(),
            "bytes": bytes,
            "hdr": hdr_report,
            "warnings": processed.warnings,
        })
    );
    Ok(())
}
