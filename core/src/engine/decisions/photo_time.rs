//! Second-stage photo capture-time planning, as the macOS app decides it
//! (formerly Swift `PhotoTimeRepair.planSecondStep`, `resolve` and the
//! ordering / fallback / record rules of `PhotoTimeOutputProcessor`,
//! apple/macos/Sources). Writing EXIF stays with the platform.
//!
//! Request modes:
//!
//! * `photo-time-plan`: which photos get a planned capture time, which keep
//!   their existing dates (never overwritten), which are refused, in the
//!   planning order.
//! * `photo-time-fallbacks`: the synthetic filename-order time each source
//!   photo without a capture date or filename time gets.
//! * `photo-time-output`: what happens to one converted output.
//! * `filename-time` with a `zone`: filename capture times resolved to
//!   instants (`resolved`, see [`resolve`]).
//!
//! The rules live here. The host supplies the facts they rest on:
//!
//! * Time zone offsets (`TimeZone.secondsFromGMT(for:)`). Apple
//!   ([`system`] on macOS / iOS): Foundation's own `NSTimeZone`, the object
//!   Swift's `TimeZone` bridges to. Elsewhere: UTC / GMT and fixed
//!   `GMT±hh[:mm]` zones only.
//! * Filename ordering: Apple compares with `CFStringCompareWithOptionsAndLocale`
//!   (case-insensitive, numeric, `en_US_POSIX`) — what Swift
//!   `String.compare(_:options:locale:)` calls — and breaks ties with Swift
//!   `String <` (NFC, then scalar order). Elsewhere: the Finder-like order
//!   of `engine::paths` and byte order.
//! * Per photo: whether it is a plain file, a supported single still, and
//!   its existing date strings (ImageIO), read by the host.
//!
//! Dates travel as Swift `Date.timeIntervalSinceReferenceDate` in Swift
//! `description` form (exact; `JSONSerialization` rounds doubles), and the
//! arithmetic is done in that domain, as Foundation does it.
//!
//! Wall-clock resolution follows Foundation's Gregorian `Calendar`: Julian
//! before 1582-10-15, a wall time the zone skips (DST gap) is rejected by
//! the components round trip, and a repeated wall time (DST overlap) takes
//! its first occurrence.
use super::filename_time::{Inferred, Source};
use super::settings::{double_text, swift_whitespace_or_newline};
use crate::engine::failure;
use crate::Result;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Seconds between 1970-01-01 and 2001-01-01 (Foundation's reference date).
pub const REFERENCE_1970: i64 = 978_307_200;

/// A time zone: seconds east of UTC at an instant.
pub trait Zone {
    /// Foundation `TimeZone.secondsFromGMT(for:)` at `reference` seconds
    /// since 2001-01-01 UTC.
    fn offset(&self, reference: f64) -> i64;
}

/// A zone with one fixed offset (Swift `TimeZone(secondsFromGMT:)`).
pub struct Fixed(pub i64);
impl Zone for Fixed {
    fn offset(&self, _reference: f64) -> i64 {
        self.0
    }
}

/// The facts the planning rules rest on (see module docs).
pub trait Host {
    /// Swift `TimeZone(identifier:)`; None for an unknown identifier.
    fn zone(&self, id: &str) -> Option<Box<dyn Zone>>;
    /// `a.compare(b, options: [.numeric, .caseInsensitive], locale: en_US_POSIX)`.
    fn compare_names(&self, a: &str, b: &str) -> Ordering;
    /// Swift `a < b` on `String`.
    fn path_less(&self, a: &str, b: &str) -> bool;
    /// A form equal for strings Swift's `String ==` (canonical equivalence)
    /// takes as equal, as a dictionary key.
    fn key(&self, s: &str) -> String;
}

/// Portable facts: fixed zones, Finder-like names, byte-ordered paths.
pub struct PortableHost;
impl Host for PortableHost {
    fn zone(&self, id: &str) -> Option<Box<dyn Zone>> {
        fixed_zone(id).map(|o| Box::new(Fixed(o)) as Box<dyn Zone>)
    }
    fn compare_names(&self, a: &str, b: &str) -> Ordering {
        crate::engine::paths::standard_compare(a, b)
    }
    fn path_less(&self, a: &str, b: &str) -> bool {
        a < b
    }
    fn key(&self, s: &str) -> String {
        s.to_string()
    }
}

/// `UTC`, `GMT`, `GMT+8`, `GMT+0800`, `GMT-05:30` (also with `UTC`).
pub fn fixed_zone(id: &str) -> Option<i64> {
    let rest = id.strip_prefix("GMT").or_else(|| id.strip_prefix("UTC"))?;
    if rest.is_empty() {
        return Some(0);
    }
    let sign = match rest.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits: String = rest[1..].chars().filter(|c| *c != ':').collect();
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m) = if digits.len() <= 2 {
        (digits.parse::<i64>().ok()?, 0)
    } else {
        let split = digits.len() - 2;
        (
            digits[..split].parse::<i64>().ok()?,
            digits[split..].parse::<i64>().ok()?,
        )
    };
    if h > 18 || m >= 60 {
        return None;
    }
    Some(sign * (h * 3600 + m * 60))
}

/// The host for this platform.
pub fn system() -> &'static dyn Host {
    #[cfg(target_vendor = "apple")]
    {
        &crate::platform::apple_time::AppleTime
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        &PortableHost
    }
}

// MARK: Calendar (Foundation's Gregorian calendar, Julian before the cutover)

/// Days from 1970-01-01 of 1582-10-15, the first Gregorian day.
const CUTOVER: i64 = -141_427;
const JDN_1970: i64 = 2_440_588;

fn gregorian_jdn(y: i64, m: i64, d: i64) -> i64 {
    let a = (14 - m) / 12;
    let (y, m) = (y + 4800 - a, m + 12 * a - 3);
    d + (153 * m + 2) / 5 + 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
        - 32045
}

fn julian_jdn(y: i64, m: i64, d: i64) -> i64 {
    let a = (14 - m) / 12;
    let (y, m) = (y + 4800 - a, m + 12 * a - 3);
    d + (153 * m + 2) / 5 + 365 * y + y.div_euclid(4) - 32083
}

/// Days from 1970-01-01 of a calendar date (Gregorian from the cutover,
/// Julian before it, as ICU and Foundation compute it from components).
pub fn local_days(y: i64, m: i64, d: i64) -> i64 {
    let g = gregorian_jdn(y, m, d) - JDN_1970;
    if g >= CUTOVER {
        g
    } else {
        julian_jdn(y, m, d) - JDN_1970
    }
}

/// Calendar date (astronomical year) of a day count from 1970-01-01.
pub fn civil(days: i64) -> (i64, i64, i64) {
    let j = days + JDN_1970;
    let (c, century) = if days >= CUTOVER {
        let a = j + 32044;
        let b = (4 * a + 3).div_euclid(146097);
        (a - (146097 * b).div_euclid(4), b)
    } else {
        (j + 32082, 0)
    };
    let d = (4 * c + 3).div_euclid(1461);
    let e = c - (1461 * d).div_euclid(4);
    let m = (5 * e + 2).div_euclid(153);
    let day = e - (153 * m + 2).div_euclid(5) + 1;
    let month = m + 3 - 12 * (m / 10);
    let year = 100 * century + d - 4800 + m / 10;
    (year, month, day)
}

/// Wall-clock components of local seconds since 1970-01-01.
fn components(local: i64) -> [i64; 6] {
    let (days, sod) = (local.div_euclid(86400), local.rem_euclid(86400));
    let (y, m, d) = civil(days);
    [y, m, d, sod / 3600, sod / 60 % 60, sod % 60]
}

/// Instants beyond this many seconds from 2001 are out of every EXIF year.
const FAR: f64 = 1e14;

/// Foundation `calendar.component(.year, from:)` (the year of its era).
pub fn year(reference: f64, zone: &dyn Zone) -> Option<i64> {
    if !reference.is_finite() || reference.abs() > FAR {
        return None;
    }
    let local = reference.floor() as i64 + REFERENCE_1970 + zone.offset(reference);
    let y = components(local)[0];
    Some(if y >= 1 { y } else { 1 - y })
}

/// The instant (Unix seconds) of wall time `p` in `zone`, as Swift's
/// `calendar.date(from:)` plus the components round trip: None for a wall
/// time the zone skips or a date the calendar does not have.
pub fn wall_time(p: [u32; 6], zone: &dyn Zone) -> Option<i64> {
    let parts = p.map(i64::from);
    let local = local_days(parts[0], parts[1], parts[2]) * 86400
        + parts[3] * 3600
        + parts[4] * 60
        + parts[5];
    let at = |unix: i64| zone.offset((unix - REFERENCE_1970) as f64);
    let mut offsets: Vec<i64> = Vec::new();
    for probe in [0, -43200, 43200, -86400, 86400, -129600, 129600] {
        let o = at(local + probe);
        if !offsets.contains(&o) {
            offsets.push(o);
        }
    }
    let t = offsets
        .iter()
        .map(|o| local - o)
        .filter(|t| at(*t) == local - t)
        .min()?;
    (components(t + at(t)) == parts).then_some(t)
}

/// Swift `PhotoTimeRepair.resolve`: the instant of a filename time in
/// `zone`, as `timeIntervalSinceReferenceDate`.
pub fn resolve(i: &Inferred, zone: &dyn Zone) -> Option<f64> {
    match i.source {
        Source::UnixTimestamp => {
            let token = i.digits.as_deref()?;
            let number: f64 = token.parse().ok()?;
            let since1970 = number / 10f64.powi(token.len() as i32 - 10);
            Some(since1970 - REFERENCE_1970 as f64)
        }
        Source::FilenameDateTime => {
            let p = i.local?;
            let t = match i.offset_seconds {
                Some(o) => wall_time(p, &Fixed(o as i64))?,
                None => wall_time(p, zone)?,
            };
            let fraction = i
                .digits
                .as_ref()
                .map_or(0.0, |d| format!("0.{d}").parse().unwrap_or(0.0));
            Some((t - REFERENCE_1970) as f64 + fraction)
        }
    }
}

/// Swift `PhotoTimeRepair.TimeSource` raw values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    FilenameDateTime,
    UnixTimestamp,
    FilenameOrder,
}
impl TimeSource {
    pub fn code(self) -> &'static str {
        match self {
            TimeSource::FilenameDateTime => "filenameDateTime",
            TimeSource::UnixTimestamp => "unixTimestamp",
            TimeSource::FilenameOrder => "filenameOrder",
        }
    }
    fn from_code(code: &str) -> Option<TimeSource> {
        [
            TimeSource::FilenameDateTime,
            TimeSource::UnixTimestamp,
            TimeSource::FilenameOrder,
        ]
        .into_iter()
        .find(|s| s.code() == code)
    }
}

/// A filename's capture time in `zone`: `(reference date, source)`.
pub fn inferred(stem: &str, zone: &dyn Zone) -> Option<(f64, TimeSource)> {
    let i = super::filename_time::infer_stem(stem)?;
    let source = match i.source {
        Source::FilenameDateTime => TimeSource::FilenameDateTime,
        Source::UnixTimestamp => TimeSource::UnixTimestamp,
    };
    Some((resolve(&i, zone)?, source))
}

// MARK: Ordering

/// Swift's planning order: original filenames compared numerically and
/// case-insensitively (`en_US_POSIX`), ties by photo path. Indices into
/// `items` (`(original filename, path)`); stable, like Swift's sort.
pub fn order(host: &dyn Host, items: &[(&str, &str)]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..items.len()).collect();
    idx.sort_by(|&a, &b| {
        let (x, y) = (items[a], items[b]);
        host.compare_names(x.0, y.0).then_with(|| {
            if host.path_less(x.1, y.1) {
                Ordering::Less
            } else if host.path_less(y.1, x.1) {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
    });
    idx
}

// MARK: Planning

/// What the host read of one photo, in the order Swift reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum Facts {
    /// A Foundation error reading resource values or contents (the host
    /// keeps its text).
    Error,
    /// Not a regular file, or a symbolic link.
    NotPlain,
    /// Not a supported single still (JPEG, HEIC/HEIF, PNG, TIFF) with a
    /// pixel size, or not decodable.
    NotImage,
    /// A readable still and its existing date strings (IPTC DateCreated and
    /// DigitalCreationDate, EXIF DateTimeOriginal and DateTimeDigitized,
    /// TIFF DateTime, XMP exif:DateTimeOriginal; absent ones left out).
    Dates(Vec<String>),
}

pub struct Input {
    /// Original source basename (ordering).
    pub name: String,
    /// Its stem as Foundation computes it (filename time).
    pub stem: String,
    /// `photo.path` (ordering ties).
    pub path: String,
    /// Equal for inputs whose `standardizedFileURL`s are equal.
    pub key: i64,
    pub facts: Facts,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Plan {
        date: f64,
        source: TimeSource,
    },
    Preserved,
    /// The host's own error text.
    FactsError,
    Rejected(&'static str),
}

pub const NOT_PLAIN: &str = "仅支持普通照片文件。";
pub const NOT_IMAGE: &str = "不支持的格式、损坏或多帧照片。";
pub const INVALID_TIME: &str = "时间无效。";
pub const OUT_OF_RANGE: &str = "时间超出 EXIF 日期范围。";

/// Whether any existing date is nonempty: those photos are never given a
/// new date, even when the text is malformed or only XMP has it.
pub fn has_date(dates: &[String]) -> bool {
    dates
        .iter()
        .any(|d| !d.chars().all(swift_whitespace_or_newline))
}

/// Swift `planSecondStep(inputs:now:zone:)`: each distinct photo once, in
/// planning order, with its outcome. `now` is a reference date; photos
/// without a filename time get `now`, `now + 1`, ... in order.
pub fn plan(host: &dyn Host, inputs: &[Input], now: f64, zone: &dyn Zone) -> Vec<(usize, Outcome)> {
    let items: Vec<(&str, &str)> = inputs
        .iter()
        .map(|i| (i.name.as_str(), i.path.as_str()))
        .collect();
    let mut seen = HashSet::new();
    let mut fallback = 0u64;
    let mut out = Vec::new();
    for index in order(host, &items) {
        let input = &inputs[index];
        if !seen.insert(input.key) {
            continue;
        }
        let outcome = match &input.facts {
            Facts::Error => Outcome::FactsError,
            Facts::NotPlain => Outcome::Rejected(NOT_PLAIN),
            Facts::NotImage => Outcome::Rejected(NOT_IMAGE),
            Facts::Dates(dates) if has_date(dates) => Outcome::Preserved,
            Facts::Dates(_) => {
                let found = inferred(&input.stem, zone);
                let (date, source) =
                    found.unwrap_or((now + fallback as f64, TimeSource::FilenameOrder));
                if !(date + REFERENCE_1970 as f64).is_finite() {
                    Outcome::Rejected(INVALID_TIME)
                } else if !year(date, zone).is_some_and(|y| (1..=9999).contains(&y)) {
                    Outcome::Rejected(OUT_OF_RANGE)
                } else {
                    if found.is_none() {
                        fallback += 1;
                    }
                    Outcome::Plan { date, source }
                }
            }
        };
        out.push((index, outcome));
    }
    out
}

/// `PhotoTimeOutputProcessor`'s synthetic times: in planning order, each
/// source photo known to lack every capture date (`missing == Some(true)`)
/// and without a filename time gets `base + n`, n counting the distinct
/// keys given one before it (keys equal as Swift `String`s are one key).
/// Answered per file (by its key).
pub fn fallbacks(
    host: &dyn Host,
    files: &[(String, String, String, String, Option<bool>)],
    base: f64,
    zone: &dyn Zone,
) -> Vec<Option<f64>> {
    let items: Vec<(&str, &str)> = files.iter().map(|f| (f.0.as_str(), f.2.as_str())).collect();
    // Keys compare as Swift `String`s (canonically equivalent paths are one key).
    let keys: Vec<String> = files.iter().map(|f| host.key(&f.3)).collect();
    let mut assigned: HashMap<&str, f64> = HashMap::new();
    for index in order(host, &items) {
        let (_, stem, _, _, missing) = &files[index];
        if *missing == Some(true) && inferred(stem, zone).is_none() {
            let date = base + assigned.len() as f64;
            assigned.insert(keys[index].as_str(), date);
        }
    }
    keys.iter()
        .map(|k| assigned.get(k.as_str()).copied())
        .collect()
}

/// What `PhotoTimeOutputProcessor` does with one converted still.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Fail with the planning rejection's own text.
    Rejected,
    /// Existing dates kept.
    Preserved,
    /// No reliable time and synthetic times off: nothing written.
    Unrecognized,
    Write,
    Fail(&'static str),
}

pub const NO_PLAN: &str = "无法生成照片时间计划";
pub const SOURCE_HAS_TIME: &str =
    "原片已有非空时间，但当前输出未完整传递；未使用文件名或合成时间覆盖，请检查此处理组合";
pub const MOTION_CONTAINER: &str =
    "当前目标动态容器的时间重封装尚未支持；未拆成静态照片或发布不完整结果";

/// `outcome` is the output's planning outcome (None: no outcome),
/// `source_missing` whether its source photo lacked every capture date
/// (None: not known), `motion` whether the output is the `motionphoto`
/// role. Never writes over a date the source had.
pub fn output_action(
    outcome: Option<&Outcome>,
    source_missing: Option<bool>,
    synthetic: bool,
    motion: bool,
) -> Action {
    let source = match outcome {
        Some(Outcome::FactsError) | Some(Outcome::Rejected(_)) => return Action::Rejected,
        Some(Outcome::Preserved) => return Action::Preserved,
        Some(Outcome::Plan { source, .. }) => *source,
        None => return Action::Fail(NO_PLAN),
    };
    if source_missing == Some(false) {
        return Action::Fail(SOURCE_HAS_TIME);
    }
    if source == TimeSource::FilenameOrder && !synthetic {
        return Action::Unrecognized;
    }
    if motion {
        return Action::Fail(MOTION_CONTAINER);
    }
    Action::Write
}

// MARK: Requests

fn double(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        _ => v.as_f64(),
    }
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn request_zone(host: &dyn Host, req: &Value) -> Result<Box<dyn Zone>> {
    let id = req["zone"].as_str().unwrap_or_default();
    host.zone(id)
        .map_or_else(|| failure(format!("Unknown time zone {id:?}")), Ok)
}

fn facts(v: &Value) -> Facts {
    if v["error"].as_bool() == Some(true) {
        Facts::Error
    } else if v["plain"].as_bool() == Some(false) {
        Facts::NotPlain
    } else if v["image"].as_bool() == Some(false) {
        Facts::NotImage
    } else {
        Facts::Dates(
            v["dates"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|d| d.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        )
    }
}

fn outcome_json(index: usize, o: &Outcome) -> Value {
    match o {
        Outcome::Plan { date, source } => {
            json!({"input": index, "kind": "plan", "date": double_text(*date), "source": source.code()})
        }
        Outcome::Preserved => json!({"input": index, "kind": "preserved"}),
        Outcome::FactsError => json!({"input": index, "kind": "rejected", "facts_error": true}),
        Outcome::Rejected(r) => json!({"input": index, "kind": "rejected", "reason": r}),
    }
}

/// `photo-time-plan`: {"zone", "now": date, "inputs": [{"name", "stem",
/// "path", "key", optional "file", optional "facts": {"error": true} |
/// {"plain": false} | {"image": false} | {"dates": [string]}}]} →
/// {"outcomes": [{"input", "kind": "plan" | "preserved" | "rejected",
/// "date", "source", "digest", "reason", "facts_error"}]} in planning order.
/// When an input omits `facts`, the core reads the photo facts itself once
/// per distinct `key` (from `file` if given, else `path`) and returns each
/// planned photo's `digest` (hex SHA-256) and any I/O error `reason`.
pub fn plan_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let zone = request_zone(host, req)?;
    let Some(now) = double(&req["now"]) else {
        return failure("Missing now");
    };
    let mut cached: HashMap<i64, crate::engine::photo_time_io::RawFacts> = HashMap::new();
    let inputs: Vec<Input> = req["inputs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| {
                    let key = v["key"].as_i64().unwrap_or_default();
                    let path = text(v, "path");
                    let input_facts = if v.get("facts").is_some_and(|f| !f.is_null()) {
                        facts(&v["facts"])
                    } else {
                        let file = v["file"].as_str().unwrap_or(&path);
                        let raw = cached.entry(key).or_insert_with(|| {
                            crate::engine::photo_time_io::read_facts(std::path::Path::new(file))
                        });
                        raw.to_plan_facts()
                    };
                    Input {
                        name: text(v, "name"),
                        stem: text(v, "stem"),
                        path,
                        key,
                        facts: input_facts,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let outcomes: Vec<Value> = plan(host, &inputs, now, zone.as_ref())
        .iter()
        .map(|(i, o)| {
            let mut val = outcome_json(*i, o);
            if let Some(raw) = cached.get(&inputs[*i].key) {
                match (o, raw) {
                    (
                        Outcome::Plan { .. },
                        crate::engine::photo_time_io::RawFacts::Readable { digest, .. },
                    ) => {
                        val["digest"] = json!(digest);
                    }
                    (Outcome::FactsError, crate::engine::photo_time_io::RawFacts::Error(msg)) => {
                        val["reason"] = json!(msg);
                    }
                    _ => {}
                }
            }
            val
        })
        .collect();
    Ok(json!({ "outcomes": outcomes }))
}

/// `photo-time-fallbacks`: {"zone", "base": date, "files": [{"name",
/// "stem", "path", "key", "missing": bool | null}]} → {"fallbacks":
/// [date | null]} per file.
pub fn fallbacks_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let zone = request_zone(host, req)?;
    let Some(base) = double(&req["base"]) else {
        return failure("Missing base");
    };
    let files: Vec<_> = req["files"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| {
                    (
                        text(v, "name"),
                        text(v, "stem"),
                        text(v, "path"),
                        text(v, "key"),
                        v["missing"].as_bool(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let out: Vec<Value> = fallbacks(host, &files, base, zone.as_ref())
        .into_iter()
        .map(|d| d.map_or(Value::Null, |d| json!(double_text(d))))
        .collect();
    Ok(json!({ "fallbacks": out }))
}

/// `photo-time-output`: {"kind": "plan" | "preserved" | "rejected" |
/// null, "source", "source_missing": bool | null, "synthetic", "role"} →
/// {"action": "rejected" | "preserved" | "unrecognized" | "write" |
/// "fail", "reason"}.
pub fn output_request(req: &Value) -> Result<Value> {
    let outcome = match req["kind"].as_str() {
        Some("plan") => {
            let Some(source) = req["source"].as_str().and_then(TimeSource::from_code) else {
                return failure("Missing source");
            };
            Some(Outcome::Plan { date: 0.0, source })
        }
        Some("preserved") => Some(Outcome::Preserved),
        Some("rejected") => Some(Outcome::FactsError),
        _ => None,
    };
    let action = output_action(
        outcome.as_ref(),
        req["source_missing"].as_bool(),
        req["synthetic"].as_bool().unwrap_or(false),
        req["role"].as_str() == Some("motionphoto"),
    );
    Ok(match action {
        Action::Rejected => json!({"action": "rejected"}),
        Action::Preserved => json!({"action": "preserved"}),
        Action::Unrecognized => json!({"action": "unrecognized"}),
        Action::Write => json!({"action": "write"}),
        Action::Fail(r) => json!({"action": "fail", "reason": r}),
    })
}

/// `filename-time`'s `resolved` answers: per stem, null or {"source",
/// "date"} in `zone`.
pub fn resolved_json(host: &dyn Host, req: &Value, stems: &[Option<&str>]) -> Result<Value> {
    let zone = request_zone(host, req)?;
    Ok(Value::Array(
        stems
            .iter()
            .map(|s| {
                s.and_then(|s| inferred(s, zone.as_ref())).map_or(
                    Value::Null,
                    |(date, source)| json!({"source": source.code(), "date": double_text(date)}),
                )
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// America/Los_Angeles 2024: PDT from 2024-03-10 10:00 UTC to
    /// 2024-11-03 09:00 UTC (a two-rule stand-in for the zone database).
    struct La;
    impl Zone for La {
        fn offset(&self, reference: f64) -> i64 {
            let unix = reference + REFERENCE_1970 as f64;
            if (1_710_064_800.0..1_730_624_400.0).contains(&unix) {
                -7 * 3600
            } else {
                -8 * 3600
            }
        }
    }

    fn unix(p: [u32; 6], zone: &dyn Zone) -> Option<i64> {
        wall_time(p, zone)
    }

    #[test]
    fn calendar_matches_foundation() {
        assert_eq!(local_days(1970, 1, 1), 0);
        assert_eq!(local_days(1582, 10, 15), CUTOVER);
        // 1582-10-04 (Julian) is the day before 1582-10-15 (Gregorian).
        assert_eq!(local_days(1582, 10, 4), CUTOVER - 1);
        assert_eq!(civil(CUTOVER - 1), (1582, 10, 4));
        assert_eq!(civil(local_days(1200, 2, 29)), (1200, 2, 29));
        for days in [-800_000, -141_428, -141_427, 0, 19_782, 2_932_896] {
            let (y, m, d) = civil(days);
            assert_eq!(local_days(y, m, d), days, "{days}");
        }
        // Days the cutover skipped do not exist.
        assert_eq!(unix([1582, 10, 10, 0, 0, 0], &Fixed(0)), None);
        assert_eq!(
            unix([2024, 2, 29, 4, 34, 56], &Fixed(0)),
            Some(1_709_181_296)
        );
    }

    #[test]
    fn dst_gap_and_overlap() {
        // Gap: 02:30 does not exist on 2024-03-10.
        assert_eq!(unix([2024, 3, 10, 2, 30, 0], &La), None);
        assert_eq!(unix([2024, 3, 10, 3, 0, 0], &La), Some(1_710_064_800));
        // Overlap: 01:30 on 2024-11-03 is taken in PDT, its first occurrence.
        assert_eq!(unix([2024, 11, 3, 1, 30, 0], &La), Some(1_730_622_600));
        assert_eq!(unix([2024, 11, 3, 2, 0, 0], &La), Some(1_730_628_000));
    }

    #[test]
    fn fixed_zones() {
        assert_eq!(fixed_zone("UTC"), Some(0));
        assert_eq!(fixed_zone("GMT+0800"), Some(28800));
        assert_eq!(fixed_zone("GMT-05:30"), Some(-19800));
        assert_eq!(fixed_zone("GMT+8"), Some(28800));
        assert_eq!(fixed_zone("Asia/Shanghai"), None);
    }

    fn dates(d: &[&str]) -> Facts {
        Facts::Dates(d.iter().map(|s| s.to_string()).collect())
    }

    fn input(name: &str, path: &str, key: i64, facts: Facts) -> Input {
        Input {
            name: name.into(),
            stem: name.rsplit_once('.').map_or(name, |p| p.0).into(),
            path: path.into(),
            key,
            facts,
        }
    }

    #[test]
    fn planning_order_preserve_and_fallback() {
        let zone = Fixed(8 * 3600);
        let inputs = vec![
            input("IMG_10.jpg", "/b", 1, dates(&[])),
            input("IMG_2.jpg", "/a", 2, dates(&[" \u{200B}\n"])),
            input("img_2.jpg", "/0", 3, dates(&["\u{FEFF}"])),
            input("20240229_123456.jpg", "/c", 4, dates(&[])),
            input("x.jpg", "/d", 5, Facts::NotImage),
            input("IMG_10.jpg", "/b", 1, dates(&[])),
        ];
        let p = plan(&PortableHost, &inputs, 100.0, &zone);
        let kinds: Vec<(usize, Outcome)> = p;
        assert_eq!(kinds[0].0, 3);
        assert_eq!(
            kinds[0].1,
            Outcome::Plan {
                date: (1_709_181_296 - REFERENCE_1970) as f64,
                source: TimeSource::FilenameDateTime
            }
        );
        // "img_2" == "IMG_2" case-insensitively: the tie goes by path.
        assert_eq!(kinds[1].0, 2);
        assert_eq!(kinds[1].1, Outcome::Preserved);
        assert_eq!(
            kinds[2].1,
            Outcome::Plan {
                date: 100.0,
                source: TimeSource::FilenameOrder
            }
        );
        assert_eq!(
            kinds[3].1,
            Outcome::Plan {
                date: 101.0,
                source: TimeSource::FilenameOrder
            }
        );
        assert_eq!(kinds[4].1, Outcome::Rejected(NOT_IMAGE));
        assert_eq!(kinds.len(), 5, "duplicate photo planned once");
    }

    #[test]
    fn year_range() {
        let inputs = vec![input("a.jpg", "/a", 1, dates(&[]))];
        let end = (253_402_300_800 - REFERENCE_1970) as f64; // 10000-01-01 UTC
        let p = plan(&PortableHost, &inputs, end - 1.0, &Fixed(0));
        assert!(matches!(p[0].1, Outcome::Plan { .. }));
        let p = plan(&PortableHost, &inputs, end, &Fixed(0));
        assert_eq!(p[0].1, Outcome::Rejected(OUT_OF_RANGE));
        let p = plan(&PortableHost, &inputs, end - 1.0, &Fixed(3600));
        assert_eq!(p[0].1, Outcome::Rejected(OUT_OF_RANGE));
        let p = plan(&PortableHost, &inputs, f64::INFINITY, &Fixed(0));
        assert_eq!(p[0].1, Outcome::Rejected(INVALID_TIME));
    }

    #[test]
    fn output_actions() {
        let order = Outcome::Plan {
            date: 0.0,
            source: TimeSource::FilenameOrder,
        };
        assert_eq!(
            output_action(None, None, true, false),
            Action::Fail(NO_PLAN)
        );
        assert_eq!(
            output_action(Some(&order), Some(false), true, false),
            Action::Fail(SOURCE_HAS_TIME)
        );
        assert_eq!(
            output_action(Some(&order), Some(true), false, false),
            Action::Unrecognized
        );
        assert_eq!(
            output_action(Some(&order), None, true, true),
            Action::Fail(MOTION_CONTAINER)
        );
        assert_eq!(
            output_action(Some(&order), None, true, false),
            Action::Write
        );
    }

    /// Foundation's own zone database answers on Apple platforms.
    #[cfg(target_vendor = "apple")]
    #[test]
    fn foundation_zones() {
        let host = system();
        let la = host.zone("America/Los_Angeles").unwrap();
        assert_eq!(unix([2024, 3, 10, 2, 30, 0], la.as_ref()), None);
        assert_eq!(
            unix([2024, 11, 3, 1, 30, 0], la.as_ref()),
            Some(1_730_622_600)
        );
        assert_eq!(host.zone("GMT+0530").unwrap().offset(0.0), 19800);
        assert!(host.zone("Not/AZone").is_none());
        assert_eq!(
            host.compare_names("IMG_2.jpg", "img_10.JPG"),
            Ordering::Less
        );
        assert_eq!(host.compare_names("a.jpg", "A.jpg"), Ordering::Equal);
        assert_eq!(
            host.compare_names("\u{e9}.jpg", "e\u{301}.jpg"),
            Ordering::Equal
        );
        assert_eq!(host.key("/v/e\u{301}.jpg"), host.key("/v/\u{e9}.jpg"));
        assert!(!host.path_less("/e\u{301}", "/\u{e9}") && !host.path_less("/\u{e9}", "/e\u{301}"));
    }

    #[test]
    fn fallback_times() {
        let f = |n: &str, k: &str, m: Option<bool>| {
            (
                n.to_string(),
                n.trim_end_matches(".jpg").to_string(),
                k.to_string(),
                k.to_string(),
                m,
            )
        };
        let files = vec![
            f("b.jpg", "/b", Some(true)),
            f("a.jpg", "/a", Some(true)),
            f("1709181296.jpg", "/c", Some(true)),
            f("c.jpg", "/d", Some(false)),
            f("d.jpg", "/e", None),
        ];
        let got = fallbacks(&PortableHost, &files, 5.0, &Fixed(0));
        assert_eq!(got, vec![Some(6.0), Some(5.0), None, None, None]);
    }
}
