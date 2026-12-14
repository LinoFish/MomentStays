//! Low-level container, diagnostic and driver commands:
//! `inspect`, `extract`, `bench`, `to-live`, `boxes`, `driver`.

use crate::{err, usage, usage_err, Opts};
use momentstays_core::engine::request::{handle, NoEvents};
use momentstays_core::engine::{sorted, StopToken};
use momentstays_core::files::{self, Found, Mapped};
use momentstays_core::{mp4, output, platform::SystemNative, remux, Error, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

/// Explicit files are taken as given; directories are walked recursively
/// for JPEG/HEIF files.
fn expand(args: &[String]) -> Vec<Found> {
    let mut out = Vec::new();
    for a in args {
        let p = PathBuf::from(a);
        if p.is_dir() {
            out.extend(files::walk(&p));
        } else {
            out.push(Found::File(p));
        }
    }
    out
}

fn inspect_one(found: &Found) -> Value {
    let mut v = match found {
        Found::File(p) => match Mapped::open(p) {
            Ok(i) => momentstays_core::inspect(i.bytes()),
            Err(e) => json!({"ok": false, "error": e.to_string(), "error_kind": "io"}),
        },
        Found::Unreadable(_, e) => json!({"ok": false, "error": e, "error_kind": "io"}),
    };
    v["path"] = Value::String(found.path().display().to_string());
    v
}

pub(crate) fn cmd_inspect(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let mut jobs = files::default_jobs();
    if args.first().map(String::as_str) == Some("-j") {
        jobs = match args.get(1).and_then(|n| n.parse().ok()) {
            Some(n) if n > 0 => n,
            _ => {
                eprint!("{}", usage());
                return ExitCode::from(2);
            }
        };
        args.drain(0..2);
    }
    if args.is_empty() {
        eprint!("{}", usage());
        return ExitCode::from(2);
    }
    let found = expand(&args);
    let results = files::parallel_map(found.len(), jobs, |i| inspect_one(&found[i]));
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut code = ExitCode::SUCCESS;
    for v in results {
        if v["ok"] != true {
            code = ExitCode::from(1);
        }
        let _ = writeln!(out, "{v}");
    }
    code
}

pub(crate) fn cmd_extract(args: &[String]) -> ExitCode {
    if args.len() != 5 {
        eprint!("{}", usage());
        return ExitCode::from(2);
    }
    let (mut still, mut video) = (None, None);
    let mut i = 1;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--still" => still = Some(&args[i + 1]),
            "--video" => video = Some(&args[i + 1]),
            _ => {
                eprint!("{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    let (Some(still), Some(video)) = (still, video) else {
        eprint!("{}", usage());
        return ExitCode::from(2);
    };
    if let Err(e) = output::ensure_distinct(&[Path::new(still)], Path::new(video)) {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    let src = PathBuf::from(&args[0]);
    let input = match Mapped::open(&src) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let data = input.bytes();
    match momentstays_core::parse(data) {
        Ok(p) => {
            let write = |path: &String, bytes: &[u8]| {
                let path = Path::new(path);
                output::ensure_distinct(&[&src], path)?;
                let parts = [bytes];
                output::write_atomic(path, &parts, output::same_bytes(&parts))
            };
            if let Err(e) = write(still, &p.still).and_then(|_| write(video, p.video(data))) {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn bench_data(label: &str, d: &[u8], out: &mut Vec<Value>) {
    let mb = d.len() as f64 / 1048576.0;
    let runs = if mb > 100.0 { 3 } else { 10 };
    let time = |f: &dyn Fn()| {
        f();
        let t = Instant::now();
        for _ in 0..runs {
            f();
        }
        t.elapsed().as_secs_f64() / runs as f64
    };
    let parse = time(&|| {
        momentstays_core::parse(d).unwrap();
    });
    let inspect = time(&|| {
        std::hint::black_box(momentstays_core::inspect(d));
    });
    out.push(json!({
        "input": label,
        "mb": (mb * 10.0).round() / 10.0,
        "parse_ms": (parse * 1e4).round() / 10.0,
        "parse_mb_s": (mb / parse).round(),
        "inspect_ms": (inspect * 1e4).round() / 10.0,
        "inspect_mb_s": (mb / inspect).round(),
    }));
}

pub(crate) fn cmd_bench(args: &[String]) -> ExitCode {
    let mut rows = Vec::new();
    if args.is_empty() {
        for (s, v) in [(4, 8), (10, 40), (12, 188)] {
            let d = momentstays_core::bench::google_motion_photo(s, v);
            bench_data(
                &format!("synthetic still {s} MB + video {v} MB"),
                &d,
                &mut rows,
            );
        }
    } else {
        for f in expand(args) {
            let Found::File(f) = f else { continue };
            if let Ok(i) = Mapped::open(&f) {
                if momentstays_core::parse(i.bytes()).is_ok() {
                    bench_data(&f.display().to_string(), i.bytes(), &mut rows);
                }
            }
        }
    }
    for r in rows {
        println!("{r}");
    }
    ExitCode::SUCCESS
}

/// Rust JSON request driver (formerly `momentstays-driver`): one JSON request
/// on stdin, one key-sorted JSON line on stdout (`{"error": ...}` + exit 1 on
/// failure), calling `engine::request::handle` with `platform::SystemNative`.
pub(crate) fn cmd_driver(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("error: driver 不接受位置参数，请通过 stdin 传入 JSON 请求");
        return ExitCode::from(2);
    }
    let mut text = String::new();
    let parsed = std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| Error::new(e.to_string()))
        .and_then(|_| {
            serde_json::from_str::<Value>(&text).map_err(|_| Error::new("Missing request"))
        });
    match parsed.and_then(|req| handle(&SystemNative, &NoEvents, &StopToken::new(), &req)) {
        Ok(v) => {
            println!("{}", sorted(&v));
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("{}", sorted(&json!({"error": e.0})));
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn cmd_to_live(args: &[String]) -> Result<()> {
    let mut o = Opts::new(args);
    let recover = o.has("--recover-boxes");
    let uuid = o
        .take("--uuid")?
        .ok_or_else(|| usage_err("to-live 需要 --uuid <uuid>"))?;
    let output = o
        .take("-o")?
        .ok_or_else(|| usage_err("to-live 需要 -o <out.mov>"))?;
    let video_index = o
        .take("--video-index")?
        .map(|v| {
            v.parse::<usize>()
                .map_err(|_| usage_err("视频索引不是整数"))
        })
        .transpose()?
        .unwrap_or(0);
    let cover_time_us = o
        .take("--cover-time-us")?
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| usage_err("--cover-time-us 不是整数"))
        })
        .transpose()?;
    o.reject_unknown_flags()?;
    if o.rest.len() != 1 {
        return Err(usage_err("to-live 需要 <video.mp4>"));
    }
    output::ensure_distinct(&[Path::new(&o.rest[0])], Path::new(&output))?;
    let mapped =
        Mapped::open(Path::new(&o.rest[0])).map_err(|e| err(format!("读取输入失败: {e}")))?;
    // Opt-in recovery: a bounded fix of the last box's length only. It shows
    // its warnings and needs an explicit "yes"; EOF, blank and any other
    // answer refuse. It never replaces an existing output.
    let recovered: Vec<u8>;
    let data: &[u8] = if recover {
        let candidate = momentstays_core::recovery::prepare_conversion(mapped.bytes())?;
        for warning in &candidate.warnings {
            eprintln!("警告：{warning}");
        }
        eprintln!("容错转换仍可能失败；不会覆盖源文件。是否继续尝试？输入 yes 确认：");
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|e| err(e.to_string()))?;
        recovered = candidate.approve(answer.trim().eq_ignore_ascii_case("yes"))?;
        if Path::new(&output).exists() {
            return Err(err("容错转换输出已存在，未覆盖"));
        }
        &recovered
    } else {
        mapped.bytes()
    };
    let out = match cover_time_us {
        Some(t) => remux::remux_to_mov_with_identifier_and_mett(data, video_index, &uuid, t)?,
        None => remux::remux_to_mov_with_identifier(data, video_index, &uuid)?,
    };
    let parts: [&[u8]; 1] = [&out];
    output::write_atomic(Path::new(&output), &parts, output::same_bytes(&parts))?;
    println!(
        "{}",
        json!({"status": "ok", "output": output, "bytes": out.len(), "content_identifier": uuid})
    );
    if cover_time_us.is_none() {
        eprintln!("警告：still-image-time 标记尚未写入（未传 --cover-time-us），输出是有效且带内容标识的 MOV，尚不是完整的 Live Photo。");
    }
    Ok(())
}

/// Report the box framing of a video, strictly (`--strict`, errors on any
/// damage) or tolerantly (default: keeps what it can frame and warns).
pub(crate) fn cmd_boxes(args: &[String]) -> Result<()> {
    let mut opts = Opts::new(args);
    let strict = opts.has("--strict");
    opts.reject_unknown_flags()?;
    if opts.rest.len() != 1 {
        return Err(usage_err("boxes 需要 <video.mp4> [--strict]"));
    }
    let mapped =
        Mapped::open(Path::new(&opts.rest[0])).map_err(|e| err(format!("读取输入失败: {e}")))?;
    let mode = if strict {
        mp4::BoxParseMode::Strict
    } else {
        mp4::BoxParseMode::Tolerant
    };
    let (boxes, warnings) = momentstays_core::recovery::inspect_boxes(mapped.bytes(), mode)?;
    println!(
        "{}",
        json!({
            "warnings": warnings,
            "boxes": boxes
                .iter()
                .map(|b| json!({"type": b.type_str(), "start": b.start, "end": b.end}))
                .collect::<Vec<_>>(),
        })
    );
    Ok(())
}
