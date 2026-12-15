//! Unified cross-platform `momentstays` CLI.
//!
//! Low-level container / diagnostic tools (`inspect`, `extract`, `bench`,
//! `to-live`, `boxes`, `driver`) live in [`low_level`]; user-facing scan and
//! conversion commands (`scan`, `batch`, `motion-to-live`, `to-motion`,
//! `vendor`) share `momentstays_core::engine` and `platform::SystemNative` in
//! [`engine_cmds`]. All CLI argument handling stays in this binary crate so
//! `momentstays_core` (`rlib` / `staticlib`) remains pure for macOS/iOS/Linux apps.

mod engine_cmds;
mod low_level;

use momentstays_core::{Error, ErrorKind, Result};
use std::env;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(crate) fn err(msg: impl Into<String>) -> Error {
    Error::new(msg.into())
}

pub(crate) fn usage_err(msg: impl Into<String>) -> Error {
    Error::with_kind(ErrorKind::InvalidArgument, msg.into())
}

pub(crate) struct Opts {
    pub rest: Vec<String>,
}

impl Opts {
    pub fn new(args: &[String]) -> Self {
        Self {
            rest: args.to_vec(),
        }
    }

    pub fn take(&mut self, flag: &str) -> Result<Option<String>> {
        let prefix = format!("{flag}=");
        if let Some(i) = self
            .rest
            .iter()
            .position(|a| a == flag || a.starts_with(&prefix))
        {
            let arg = self.rest.remove(i);
            if let Some(val) = arg.strip_prefix(&prefix) {
                return Ok(Some(val.to_string()));
            }
            if i < self.rest.len() {
                return Ok(Some(self.rest.remove(i)));
            }
            return Err(usage_err(format!("{flag} 需要一个参数值")));
        }
        Ok(None)
    }

    pub fn take_any(&mut self, flags: &[&str]) -> Result<Option<String>> {
        for flag in flags {
            if let Some(v) = self.take(flag)? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }

    pub fn has(&mut self, flag: &str) -> bool {
        if let Some(i) = self.rest.iter().position(|a| a == flag) {
            self.rest.remove(i);
            true
        } else {
            false
        }
    }

    pub fn reject_unknown_flags(&self) -> Result<()> {
        if let Some(flag) = self.rest.iter().find(|a| a.starts_with('-')) {
            return Err(usage_err(format!("未知参数: {flag}")));
        }
        Ok(())
    }
}

pub(crate) fn usage() -> &'static str {
    concat!(
        "usage:\n",
        "  momentstays scan <file|dir>... [--direction to-apple|to-android|android-to-android|honor-to-google] [--jobs N]\n",
        "  momentstays batch <file|dir>... -o <dir> [--direction <dir>] [--to <vendor>] [--container jpeg|heic]\n",
        "                    [--time-domain auto|media|presentation] [--missing-time error|midpoint]\n",
        "                    [--video-track primary|secondary] [--output-mode <mode>] [--legacy-hdr] [--honor-ehdr]\n",
        "                    [--no-manifest] [--exif-file-times] [--existing resume|skip|overwrite|cancel] [--jobs N]\n",
        "  momentstays motion-to-live <motion.jpg|heic> -o <dir> [--uuid <uuid>] [--time-domain auto|media|presentation]\n",
        "                             [--video-index <n>] [--missing-time error|midpoint] [--legacy-hdr] [--honor-ehdr]\n",
        "  momentstays to-motion <still.jpg|heic> <movie.mov> --to <vendor> -o <out.jpg|heic>\n",
        "                        (--cover-time <us> | --cover-frame <n> | --cover-from-mett)\n",
        "                        [--time-domain auto|media|presentation] [--container jpeg|heic] [--legacy-hdr]\n",
        "                        [--image-quality <0.01..1>] [--gain-quality <0.01..1>] [--no-preserve-jpeg]\n",
        "  momentstays vendor <input> <output> --to <vendor> [--cover-time <us> | --cover-frame <n>]\n",
        "                     [--time-domain auto|media|presentation] [--legacy-hdr] [--honor-ehdr]\n",
        "  momentstays inspect [-j N] <file|dir>...\n",
        "  momentstays extract <file> --still <out> --video <out>\n",
        "  momentstays bench [<file|dir>...]   (no args: synthetic 12/50/200 MB)\n",
        "  momentstays to-live <video.mp4> --uuid <uuid> -o <out.mov> [--video-index <n>] [--cover-time-us <us>] [--recover-boxes]\n",
        "  momentstays boxes <video.mp4> [--strict]\n",
        "  momentstays driver                  (JSON request on stdin -> sorted JSON line on stdout)\n",
        "vendors: google, xiaomi, honor (= google layout), samsung, huawei, oppo, vivo\n",
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        eprint!("{}", usage());
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    match cmd {
        "-h" | "--help" | "help" => {
            print!("{}", usage());
            ExitCode::SUCCESS
        }
        "-V" | "--version" => {
            println!("momentstays {VERSION}");
            ExitCode::SUCCESS
        }
        "inspect" => low_level::cmd_inspect(rest),
        "extract" => low_level::cmd_extract(rest),
        "bench" => low_level::cmd_bench(rest),
        "driver" => low_level::cmd_driver(rest),
        "to-live" => run_result(low_level::cmd_to_live(rest)),
        "boxes" => run_result(low_level::cmd_boxes(rest)),
        "scan" => run_result(engine_cmds::cmd_scan(rest)),
        "batch" => engine_cmds::cmd_batch(rest),
        "motion-to-live" => run_result(engine_cmds::cmd_motion_to_live(rest)),
        "to-motion" => run_result(engine_cmds::cmd_to_motion(rest)),
        "vendor" => run_result(engine_cmds::cmd_vendor(rest)),
        other => {
            eprintln!("error: 未知命令: {other}");
            ExitCode::from(2)
        }
    }
}

pub(crate) fn run_result(res: Result<()>) -> ExitCode {
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            if e.kind() == ErrorKind::InvalidArgument {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
