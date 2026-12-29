//! Single-photo capture-time facts reading, lossless EXIF time writing,
//! read-back verification, and atomic publication.
//!
//! On Apple platforms, ImageIO / CoreFoundation (`platform::apple_photo_time`)
//! handles JPEG, HEIC/HEIF, PNG, and TIFF directly in Rust with full parity to
//! the former Swift `PhotoTimeRepair`. Elsewhere, the portable pure-Rust
//! implementation reads JPEG/HEIC/PNG/TIFF facts and writes JPEG EXIF APP1
//! losslessly (preserving scan data, orientation, GPS, MakerNote, and MPF
//! pointers), refusing unsupported formats rather than risking corruption.
use super::decisions::photo_time::{self, Host, Zone, REFERENCE_1970};
use super::{failure, hash_file};
use crate::binary::be;
use crate::jpeg;
use crate::pyjpeg;
use crate::pyxml;
use crate::tiff::{self, entry, pack_u32, serialize, Tiff};
use crate::{hex, Error, ErrorKind, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const TAG_IMAGE_WIDTH: usize = 0x0100;
const TAG_IMAGE_LENGTH: usize = 0x0101;
const TAG_MODIFY_DATE: usize = 0x0132;
const TAG_XMP: usize = 0x02BC;
const TAG_IPTC: usize = 0x83BB;
const TAG_EXIF_IFD: usize = 0x8769;
const TAG_DATE_TIME_ORIGINAL: usize = 0x9003;
const TAG_DATE_TIME_DIGITIZED: usize = 0x9004;
const TAG_OFFSET_TIME: usize = 0x9010;
const TAG_OFFSET_TIME_ORIGINAL: usize = 0x9011;
const TAG_OFFSET_TIME_DIGITIZED: usize = 0x9012;

const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const PHOTOSHOP_HEADER: &[u8] = b"Photoshop 3.0\0";
const EXIF_NS: &str = "http://ns.adobe.com/exif/1.0/";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Facts read from one photo on disk.
#[derive(Clone, Debug, PartialEq)]
pub enum RawFacts {
    /// File-system or I/O error reading the photo.
    Error(String),
    /// Not a regular file, or a symbolic link.
    NotPlain,
    /// Not a readable single-frame still in a supported format.
    NotImage,
    /// Readable still: all existing date strings (IPTC, EXIF, TIFF, XMP)
    /// plus lowercase hex SHA-256 of the source file bytes.
    Readable { dates: Vec<String>, digest: String },
}

impl RawFacts {
    pub fn to_json(&self) -> Value {
        match self {
            RawFacts::Error(msg) => json!({"error": true, "message": msg}),
            RawFacts::NotPlain => json!({"plain": false}),
            RawFacts::NotImage => json!({"image": false}),
            RawFacts::Readable { dates, digest } => json!({"dates": dates, "digest": digest}),
        }
    }

    pub fn to_plan_facts(&self) -> photo_time::Facts {
        match self {
            RawFacts::Error(_) => photo_time::Facts::Error,
            RawFacts::NotPlain => photo_time::Facts::NotPlain,
            RawFacts::NotImage => photo_time::Facts::NotImage,
            RawFacts::Readable { dates, .. } => photo_time::Facts::Dates(dates.clone()),
        }
    }
}

/// Read single-photo time facts using the host's native backend on Apple,
/// or the portable pure-Rust parser elsewhere.
pub fn read_facts(path: &Path) -> RawFacts {
    #[cfg(target_vendor = "apple")]
    {
        crate::platform::apple_photo_time::read_facts(path)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        read_facts_portable(path)
    }
}

/// Fast check whether a single-frame image lacks any non-empty capture date
/// (Swift `SourcePhotoTimeFacts.missing(at:)`). Returns `None` when the file
/// is not a readable single-frame image.
pub fn capture_time_missing(path: &Path) -> Option<bool> {
    capture_time_missing_with_bytes(path, None)
}

/// Like [`capture_time_missing`], reusing already-mapped file bytes when
/// available: tries pure-Rust `exif_time::capture_time_from_bytes` first and
/// only falls back to ImageIO / XMP when EXIF capture time is absent.
pub fn capture_time_missing_with_bytes(path: &Path, bytes: Option<&[u8]>) -> Option<bool> {
    if let Some(data) = bytes {
        if has_positive_still_dimensions(data)
            && crate::exif_time::capture_time_from_bytes(data).is_some()
        {
            return Some(false);
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        crate::platform::apple_photo_time::capture_time_missing(path)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        capture_time_missing_portable(path, bytes)
    }
}

fn has_positive_still_dimensions(data: &[u8]) -> bool {
    if data.starts_with(&[0xFF, 0xD8]) {
        return jpeg::segments(data)
            .ok()
            .and_then(|segs| jpeg_dimensions(data, &segs))
            .is_some_and(|(w, h)| w > 0 && h > 0);
    }
    if crate::heif::matches(data) {
        return true;
    }
    false
}

/// Format EXIF stamp (`YYYY:MM:DD HH:MM:SS`), XMP ISO-8601 stamp
/// (`YYYY-MM-DDTHH:MM:SSXXXXX`), and EXIF offset (`±HH:MM`) in `zone`.
pub fn format_stamps(reference: f64, zone: &dyn Zone) -> Result<(String, String, String)> {
    if !(reference + REFERENCE_1970 as f64).is_finite() {
        return failure(photo_time::INVALID_TIME);
    }
    let Some(y) = photo_time::year(reference, zone) else {
        return failure(photo_time::OUT_OF_RANGE);
    };
    if !(1..=9999).contains(&y) {
        return failure(photo_time::OUT_OF_RANGE);
    }
    let offset_secs = zone.offset(reference);
    let local = reference.floor() as i64 + REFERENCE_1970 + offset_secs;
    let (days, sod) = (local.div_euclid(86400), local.rem_euclid(86400));
    let (year, month, day) = photo_time::civil(days);
    if !(1..=9999).contains(&year) {
        return failure(photo_time::OUT_OF_RANGE);
    }
    let (hh, mm, ss) = (sod / 3600, sod / 60 % 60, sod % 60);
    let stamp = format!("{year:04}:{month:02}:{day:02} {hh:02}:{mm:02}:{ss:02}");
    let sign = if offset_secs < 0 { '-' } else { '+' };
    let abs = offset_secs.abs();
    let offset = format!("{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60);
    let xmp_tz = if offset_secs == 0 {
        "Z".to_string()
    } else if abs % 60 == 0 {
        offset.clone()
    } else {
        format!(
            "{sign}{:02}:{:02}:{:02}",
            abs / 3600,
            (abs % 3600) / 60,
            abs % 60
        )
    };
    let xmp_stamp = format!("{year:04}-{month:02}-{day:02}T{hh:02}:{mm:02}:{ss:02}{xmp_tz}");
    Ok((stamp, xmp_stamp, offset))
}

struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl TempGuard {
    fn new(destination: &Path) -> Self {
        let dir = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let ext = destination
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let name = if ext.is_empty() {
            format!(".writing-{pid}-{seq}")
        } else {
            format!(".writing-{pid}-{seq}.{ext}")
        };
        Self {
            path: dir.join(name),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn write_metadata(
    source: &Path,
    temporary: &Path,
    stamp: &str,
    xmp_stamp: &str,
    offset: &str,
) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        crate::platform::apple_photo_time::write_metadata(
            source, temporary, stamp, xmp_stamp, offset,
        )
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        write_metadata_portable(source, temporary, stamp, xmp_stamp, offset)
    }
}

fn verify_written(temporary: &Path, stamp: &str, xmp_stamp: &str, offset: &str) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        crate::platform::apple_photo_time::verify_written(temporary, stamp, xmp_stamp, offset)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        verify_written_portable(temporary, stamp, xmp_stamp, offset)
    }
}

fn destination_exists(destination: &Path) -> bool {
    std::fs::symlink_metadata(destination).is_ok()
}

fn move_no_overwrite(staged: &Path, destination: &Path) -> Result<()> {
    if destination_exists(destination) {
        return failure("输出文件已存在，未覆盖。");
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let src =
            CString::new(staged.as_os_str().as_bytes()).map_err(|_| Error::new("文件路径无效"))?;
        let dst = CString::new(destination.as_os_str().as_bytes())
            .map_err(|_| Error::new("文件路径无效"))?;
        // RENAME_EXCL = 4 on macOS: atomically fails with EEXIST if dst exists.
        let rc = unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), 4) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EEXIST) {
            return failure("输出文件已存在，未覆盖。");
        }
        Err(Error::new(err.to_string()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::rename(staged, destination).map_err(|e| Error::new(e.to_string()))
    }
}

fn publish_inner(
    source: &Path,
    staged: &Path,
    destination: &Path,
    source_digest: &str,
) -> Result<()> {
    let current = hash_file(source)?;
    if !current.eq_ignore_ascii_case(source_digest) {
        return failure("写入期间来源发生变化，请重新生成计划。");
    }
    move_no_overwrite(staged, destination)
}

fn double(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        _ => v.as_f64(),
    }
}

/// `photo-time-facts`: `{"path"}` -> `{"dates", "digest"}` | `{"plain": false}` |
/// `{"image": false}` | `{"error": true, "message"}`.
pub fn facts_request(req: &Value) -> Result<Value> {
    let Some(path) = req["path"].as_str() else {
        return failure("Missing path");
    };
    Ok(read_facts(Path::new(path)).to_json())
}

/// `photo-time-write`: `{"source", "destination", "date", "zone",
/// "source_digest", "publish": true|false}`.
pub fn write_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let Some(source_str) = req["source"].as_str() else {
        return failure("Missing source");
    };
    let Some(dest_str) = req["destination"].as_str() else {
        return failure("Missing destination");
    };
    let Some(date) = double(&req["date"]) else {
        return failure("Missing date");
    };
    let zone_id = req["zone"].as_str().unwrap_or_default();
    let Some(zone) = host.zone(zone_id) else {
        return failure(format!("Unknown time zone {zone_id:?}"));
    };
    let Some(source_digest) = req["source_digest"].as_str() else {
        return failure("Missing source_digest");
    };
    let publish = req["publish"].as_bool().unwrap_or(true);

    let source = Path::new(source_str);
    let destination = Path::new(dest_str);

    if destination_exists(destination) {
        return failure("输出文件已存在，未覆盖。");
    }

    let (stamp, xmp_stamp, offset) = format_stamps(date, zone.as_ref())?;

    // Check source is a readable single still, digest matches the plan, and
    // existing non-empty dates are never overwritten.
    let raw = read_facts(source);
    match raw {
        RawFacts::Readable { dates, digest } => {
            if !digest.eq_ignore_ascii_case(source_digest) {
                return failure("照片在计划后发生变化，请重新生成计划。");
            }
            if photo_time::has_date(&dates) {
                return failure("照片已有非空拍摄时间，未覆盖。");
            }
        }
        RawFacts::NotImage | RawFacts::NotPlain | RawFacts::Error(_) => {
            // If source bytes changed to non-image after planning, still check
            // whether the file is readable as a single still first, matching Swift.
            return failure("无法读取单张静态照片。");
        }
    }

    let mut temp = TempGuard::new(destination);
    write_metadata(source, &temp.path, &stamp, &xmp_stamp, &offset)?;
    verify_written(&temp.path, &stamp, &xmp_stamp, &offset)?;

    if !publish {
        let staged = temp.path.to_string_lossy().into_owned();
        temp.disarm();
        return Ok(json!({
            "staged": staged,
            "stamp": stamp,
            "offset": offset,
            "xmp_stamp": xmp_stamp,
        }));
    }

    publish_inner(source, &temp.path, destination, source_digest)?;
    temp.disarm();
    Ok(json!({
        "published": true,
        "destination": destination.to_string_lossy(),
        "stamp": stamp,
        "offset": offset,
        "xmp_stamp": xmp_stamp,
    }))
}

/// `photo-time-publish`: `{"source", "staged", "destination", "source_digest"}`.
pub fn publish_request(req: &Value) -> Result<Value> {
    let Some(source) = req["source"].as_str() else {
        return failure("Missing source");
    };
    let Some(staged) = req["staged"].as_str() else {
        return failure("Missing staged");
    };
    let Some(destination) = req["destination"].as_str() else {
        return failure("Missing destination");
    };
    let Some(source_digest) = req["source_digest"].as_str() else {
        return failure("Missing source_digest");
    };
    publish_inner(
        Path::new(source),
        Path::new(staged),
        Path::new(destination),
        source_digest,
    )?;
    Ok(json!({
        "published": true,
        "destination": destination,
    }))
}

// MARK: Portable pure-Rust metadata reader & JPEG EXIF writer

#[allow(dead_code)]
fn ascii_tag(t: &Tiff, fields: &[tiff::Field], tag: usize) -> Option<String> {
    let f = tiff::find(fields, tag)?;
    if f.count == 0 {
        return None;
    }
    let bytes = if f.count <= 4 {
        f.value[..f.count].to_vec()
    } else {
        let off = f.offset(t.little).ok()?;
        t.data.get(off..off.saturating_add(f.count))?.to_vec()
    };
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => &bytes[..pos],
        None => &bytes[..],
    };
    String::from_utf8(trimmed.to_vec()).ok()
}

#[allow(dead_code)]
fn tiff_dates(
    tiff_bytes: &[u8],
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let Ok(t) = Tiff::new(tiff_bytes) else {
        return (None, None, None, None);
    };
    let Ok((root, _)) = t.root() else {
        return (None, None, None, None);
    };
    let dt = ascii_tag(&t, &root, TAG_MODIFY_DATE);
    let (dto, dtd, off_orig) = if let Some(ptr) = tiff::find(&root, TAG_EXIF_IFD) {
        if let Ok((exif, _)) = t.directory(ptr.value_u32(t.little)) {
            (
                ascii_tag(&t, &exif, TAG_DATE_TIME_ORIGINAL),
                ascii_tag(&t, &exif, TAG_DATE_TIME_DIGITIZED),
                ascii_tag(&t, &exif, TAG_OFFSET_TIME_ORIGINAL),
            )
        } else {
            (None, None, None)
        }
    } else {
        (None, None, None)
    };
    (dto, dtd, dt, off_orig)
}

#[allow(dead_code)]
fn xmp_datetime_original(xml_bytes: &[u8]) -> Option<String> {
    let root = pyxml::parse(xml_bytes).ok()?;
    fn walk(el: &pyxml::Element) -> Option<String> {
        if let Some(v) = el.get_attr(EXIF_NS, "DateTimeOriginal") {
            return Some(v.to_string());
        }
        if el.ns == EXIF_NS && el.local == "DateTimeOriginal" {
            if let Some(t) = el.text.as_deref().filter(|s| !s.is_empty()) {
                return Some(t.to_string());
            }
        }
        for child in &el.children {
            if let Some(v) = walk(child) {
                return Some(v);
            }
        }
        None
    }
    walk(&root)
}

#[allow(dead_code)]
fn iptc_dates_from_iim(data: &[u8]) -> (Option<String>, Option<String>) {
    let (mut created, mut digital) = (None, None);
    let mut i = 0;
    while i + 5 <= data.len() {
        if data[i] != 0x1C {
            break;
        }
        let record = data[i + 1];
        let dataset = data[i + 2];
        let size = u16::from_be_bytes([data[i + 3], data[i + 4]]) as usize;
        i += 5;
        if size & 0x8000 != 0 || i + size > data.len() {
            break;
        }
        let val = &data[i..i + size];
        i += size;
        if record == 2 && dataset == 55 && created.is_none() {
            created = String::from_utf8(val.to_vec()).ok();
        } else if record == 2 && dataset == 62 && digital.is_none() {
            digital = String::from_utf8(val.to_vec()).ok();
        }
    }
    (created, digital)
}

#[allow(dead_code)]
fn iptc_dates_from_photoshop(payload: &[u8]) -> (Option<String>, Option<String>) {
    let Some(mut rest) = payload.strip_prefix(PHOTOSHOP_HEADER) else {
        return (None, None);
    };
    while rest.len() >= 12 && &rest[..4] == b"8BIM" {
        let id = u16::from_be_bytes([rest[4], rest[5]]);
        let name_len = rest[6] as usize;
        let name_padded = (name_len + 1 + 1) & !1; // 1 length byte + name, padded to even
        let size_at = 6 + name_padded;
        if size_at + 4 > rest.len() {
            break;
        }
        let size = u32::from_be_bytes([
            rest[size_at],
            rest[size_at + 1],
            rest[size_at + 2],
            rest[size_at + 3],
        ]) as usize;
        let data_at = size_at + 4;
        if data_at + size > rest.len() {
            break;
        }
        if id == 0x0404 {
            return iptc_dates_from_iim(&rest[data_at..data_at + size]);
        }
        let next = data_at + ((size + 1) & !1);
        if next > rest.len() {
            break;
        }
        rest = &rest[next..];
    }
    (None, None)
}

#[allow(dead_code)]
fn jpeg_dimensions(data: &[u8], segs: &[jpeg::Segment]) -> Option<(usize, usize)> {
    for s in segs {
        let is_sof = matches!(
            s.marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            let p = s.payload(data);
            if p.len() >= 5 {
                let h = u16::from_be_bytes([p[1], p[2]]) as usize;
                let w = u16::from_be_bytes([p[3], p[4]]) as usize;
                return Some((w, h));
            }
        }
    }
    None
}

#[allow(dead_code)]
fn png_facts(data: &[u8]) -> Option<Vec<String>> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut pos = 8usize;
    let (mut w, mut h) = (0usize, 0usize);
    let mut dates = Vec::new();
    while pos + 12 <= data.len() {
        let len = be(data, pos, 4).ok()?;
        let kind = &data[pos + 4..pos + 8];
        let body_start = pos + 8;
        let body_end = body_start.checked_add(len)?;
        if body_end + 4 > data.len() {
            return None;
        }
        let body = &data[body_start..body_end];
        match kind {
            b"IHDR" if body.len() >= 8 => {
                w = be(body, 0, 4).ok()?;
                h = be(body, 4, 4).ok()?;
            }
            b"acTL" => return None, // animated PNG (multi-frame)
            b"eXIf" => {
                let (dto, dtd, dt, _) = tiff_dates(body);
                for d in [dto, dtd, dt].into_iter().flatten() {
                    dates.push(d);
                }
            }
            b"iTXt" => {
                if let Some(rest) = body.strip_prefix(b"XML:com.adobe.xmp\0") {
                    // compression_flag (1), compression_method (1), lang\0, translated\0, text
                    if rest.len() >= 2 && rest[0] == 0 {
                        let mut parts = rest[2..].splitn(3, |&b| b == 0);
                        let _ = parts.next();
                        let _ = parts.next();
                        if let Some(xml) = parts.next() {
                            if let Some(d) = xmp_datetime_original(xml) {
                                dates.push(d);
                            }
                        }
                    }
                }
            }
            b"IEND" => break,
            _ => {}
        }
        pos = body_end + 4;
    }
    (w > 0 && h > 0).then_some(dates)
}

#[allow(dead_code)]
fn tiff_u32_field(t: &Tiff, fields: &[tiff::Field], tag: usize) -> Option<usize> {
    let f = tiff::find(fields, tag)?;
    match f.ty {
        3 => Some(tiff::u16_at(&f.value, 0, t.little) as usize),
        4 => Some(f.value_u32(t.little)),
        _ => None,
    }
}

#[allow(dead_code)]
fn extract_dates_portable(data: &[u8]) -> Option<Vec<String>> {
    // JPEG
    if data.starts_with(&[0xFF, 0xD8]) {
        let segs = jpeg::segments(data).ok()?;
        let (w, h) = jpeg_dimensions(data, &segs)?;
        if w == 0 || h == 0 {
            return None;
        }
        let mut dates = Vec::new();
        for s in &segs {
            if s.marker == 0xED {
                let (c, d) = iptc_dates_from_photoshop(s.payload(data));
                if let Some(v) = c {
                    dates.push(v);
                }
                if let Some(v) = d {
                    dates.push(v);
                }
            }
        }
        if let Some(exif_seg) = segs
            .iter()
            .find(|s| s.marker == 0xE1 && s.payload(data).starts_with(jpeg::EXIF))
        {
            let (dto, dtd, dt, _) = tiff_dates(&exif_seg.payload(data)[jpeg::EXIF.len()..]);
            for d in [dto, dtd, dt].into_iter().flatten() {
                dates.push(d);
            }
        }
        if let Some(xmp_seg) = segs
            .iter()
            .find(|s| s.marker == 0xE1 && s.payload(data).starts_with(XMP_HEADER))
        {
            if let Some(d) = xmp_datetime_original(&xmp_seg.payload(data)[XMP_HEADER.len()..]) {
                dates.push(d);
            }
        }
        return Some(dates);
    }

    // HEIC / HEIF
    if crate::heif::matches(data) {
        let layout = crate::heif::layout(data).ok()?;
        let mut dates = Vec::new();
        if let Ok(exif) = crate::heif::exif(data) {
            if let Some(tiff_bytes) = exif.strip_prefix(jpeg::EXIF) {
                let (dto, dtd, dt, _) = tiff_dates(tiff_bytes);
                for d in [dto, dtd, dt].into_iter().flatten() {
                    dates.push(d);
                }
            }
        }
        for item in &layout.items {
            if item.ty == "mime" && item.mime == "application/rdf+xml" {
                let bytes = crate::heif::item_bytes(data, item);
                if let Some(d) = xmp_datetime_original(&bytes) {
                    dates.push(d);
                }
            }
        }
        return Some(dates);
    }

    // PNG
    if let Some(dates) = png_facts(data) {
        return Some(dates);
    }

    // TIFF (single-frame only)
    if let Ok(t) = Tiff::new(data) {
        if let Ok((root, next_ifd)) = t.root() {
            let w = tiff_u32_field(&t, &root, TAG_IMAGE_WIDTH).unwrap_or(0);
            let h = tiff_u32_field(&t, &root, TAG_IMAGE_LENGTH).unwrap_or(0);
            if next_ifd == 0 && w > 0 && h > 0 {
                let mut dates = Vec::new();
                if let Some(iptc_f) = tiff::find(&root, TAG_IPTC) {
                    if let Ok(off) = iptc_f.offset(t.little) {
                        if let Some(slice) = data.get(off..off.saturating_add(iptc_f.count)) {
                            let (c, d) = iptc_dates_from_iim(slice);
                            if let Some(v) = c {
                                dates.push(v);
                            }
                            if let Some(v) = d {
                                dates.push(v);
                            }
                        }
                    }
                }
                let (dto, dtd, dt, _) = tiff_dates(data);
                for d in [dto, dtd, dt].into_iter().flatten() {
                    dates.push(d);
                }
                if let Some(xmp_f) = tiff::find(&root, TAG_XMP) {
                    if let Ok(off) = xmp_f.offset(t.little) {
                        if let Some(slice) = data.get(off..off.saturating_add(xmp_f.count)) {
                            if let Some(d) = xmp_datetime_original(slice) {
                                dates.push(d);
                            }
                        }
                    }
                }
                return Some(dates);
            }
        }
    }

    None
}

#[allow(dead_code)]
fn capture_time_missing_portable(path: &Path, bytes: Option<&[u8]>) -> Option<bool> {
    let owned;
    let data = match bytes {
        Some(b) => b,
        None => {
            let meta = std::fs::symlink_metadata(path).ok()?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return None;
            }
            owned = std::fs::read(path).ok()?;
            &owned
        }
    };
    let dates = extract_dates_portable(data)?;
    Some(!dates.iter().any(|s| !s.trim().is_empty()))
}

#[allow(dead_code)]
pub(crate) fn read_facts_portable(path: &Path) -> RawFacts {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return RawFacts::Error(e.to_string()),
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return RawFacts::NotPlain;
    }
    let data = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return RawFacts::Error(e.to_string()),
    };
    let Some(dates) = extract_dates_portable(&data) else {
        return RawFacts::NotImage;
    };
    let digest = hex(&Sha256::digest(&data));
    RawFacts::Readable { dates, digest }
}

/// Rewrite or create a JPEG EXIF APP1 payload with DateTime, DateTimeOriginal,
/// DateTimeDigitized, OffsetTime, OffsetTimeOriginal, OffsetTimeDigitized,
/// appending new directories so all existing offsets (GPS, MakerNote,
/// thumbnail, Orientation, etc.) remain untouched.
#[allow(dead_code)]
pub(crate) fn rewrite_exif_time_payload(
    payload: Option<&[u8]>,
    stamp: &str,
    offset: &str,
) -> Result<Vec<u8>> {
    let raw: Vec<u8> = match payload {
        Some(p) if p.starts_with(jpeg::EXIF) => p[jpeg::EXIF.len()..].to_vec(),
        _ => b"MM\0*\0\0\0\x08\0\0\0\0\0\0".to_vec(),
    };
    let t = Tiff::new(&raw)?;
    let (root, root_next) = t.root()?;
    let (exif, exif_next) = match tiff::find(&root, TAG_EXIF_IFD) {
        Some(p) => t.directory(p.value_u32(t.little))?,
        None => (Vec::new(), 0),
    };

    let mut out = raw.clone();
    let append_ascii = |buf: &mut Vec<u8>, text: &str| -> (usize, usize) {
        if buf.len() % 2 == 1 {
            buf.push(0);
        }
        let at = buf.len();
        buf.extend_from_slice(text.as_bytes());
        buf.push(0);
        (at, text.len() + 1)
    };

    let (stamp_at, stamp_len) = append_ascii(&mut out, stamp);
    let (off_at, off_len) = append_ascii(&mut out, offset);

    if out.len() % 2 == 1 {
        out.push(0);
    }
    let exif_at = out.len();
    let mut kept_exif: Vec<[u8; 12]> = exif
        .iter()
        .filter(|e| {
            !matches!(
                e.tag,
                TAG_DATE_TIME_ORIGINAL
                    | TAG_DATE_TIME_DIGITIZED
                    | TAG_OFFSET_TIME
                    | TAG_OFFSET_TIME_ORIGINAL
                    | TAG_OFFSET_TIME_DIGITIZED
            )
        })
        .map(|e| e.raw)
        .collect();
    kept_exif.push(entry(
        t.little,
        TAG_DATE_TIME_ORIGINAL,
        2,
        stamp_len,
        stamp_at,
    ));
    kept_exif.push(entry(
        t.little,
        TAG_DATE_TIME_DIGITIZED,
        2,
        stamp_len,
        stamp_at,
    ));
    kept_exif.push(entry(t.little, TAG_OFFSET_TIME, 2, off_len, off_at));
    kept_exif.push(entry(
        t.little,
        TAG_OFFSET_TIME_ORIGINAL,
        2,
        off_len,
        off_at,
    ));
    kept_exif.push(entry(
        t.little,
        TAG_OFFSET_TIME_DIGITIZED,
        2,
        off_len,
        off_at,
    ));
    out.extend_from_slice(&serialize(t.little, &kept_exif, exif_next));

    let root_at = out.len();
    let mut kept_root: Vec<[u8; 12]> = root
        .iter()
        .filter(|e| e.tag != TAG_EXIF_IFD && e.tag != TAG_MODIFY_DATE)
        .map(|e| e.raw)
        .collect();
    kept_root.push(entry(t.little, TAG_MODIFY_DATE, 2, stamp_len, stamp_at));
    kept_root.push(entry(t.little, TAG_EXIF_IFD, 4, 1, exif_at));
    out.extend_from_slice(&serialize(t.little, &kept_root, root_next));
    out[4..8].copy_from_slice(&pack_u32(t.little, root_at));

    let mut result = jpeg::EXIF.to_vec();
    result.extend_from_slice(&out);
    Ok(result)
}

#[allow(dead_code)]
pub(crate) fn write_metadata_portable(
    source: &Path,
    temporary: &Path,
    stamp: &str,
    _xmp_stamp: &str,
    offset: &str,
) -> Result<()> {
    let data = std::fs::read(source).map_err(|_| Error::new("无法读取单张静态照片。"))?;
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(Error::with_kind(
            ErrorKind::Unsupported,
            "系统不支持写入此图片格式。",
        ));
    }
    let segs = jpeg::segments(&data).map_err(|_| Error::new("无法读取单张静态照片。"))?;
    let exif_seg = segs
        .iter()
        .find(|s| s.marker == 0xE1 && s.payload(&data).starts_with(jpeg::EXIF));
    let new_payload = rewrite_exif_time_payload(exif_seg.map(|s| s.payload(&data)), stamp, offset)?;
    let new_seg = jpeg::app(0xE1, &new_payload)?;
    let rewritten = match exif_seg {
        Some(seg) => {
            let mut replacements = HashMap::new();
            replacements.insert(seg.start, new_seg);
            pyjpeg::edit_header(&data, &replacements, &[])?
        }
        None => pyjpeg::edit_header(&data, &HashMap::new(), &new_seg)?,
    };
    std::fs::write(temporary, rewritten).map_err(|e| Error::new(e.to_string()))
}

#[allow(dead_code)]
pub(crate) fn verify_written_portable(
    temporary: &Path,
    stamp: &str,
    xmp_stamp: &str,
    offset: &str,
) -> Result<()> {
    let data =
        std::fs::read(temporary).map_err(|_| Error::new("写入后校验失败，未导出此照片。"))?;
    if !data.starts_with(&[0xFF, 0xD8]) {
        return failure("写入后校验失败，未导出此照片。");
    }
    let segs = jpeg::segments(&data).map_err(|_| Error::new("写入后校验失败，未导出此照片。"))?;
    let Some(exif_seg) = segs
        .iter()
        .find(|s| s.marker == 0xE1 && s.payload(&data).starts_with(jpeg::EXIF))
    else {
        return failure("写入后校验失败，未导出此照片。");
    };
    let (dto, dtd, _, off_orig) = tiff_dates(&exif_seg.payload(&data)[jpeg::EXIF.len()..]);
    if dto.as_deref() != Some(stamp) || dtd.as_deref() != Some(stamp) {
        return failure("写入后校验失败，未导出此照片。");
    }
    let xmp_ok = segs
        .iter()
        .find(|s| s.marker == 0xE1 && s.payload(&data).starts_with(XMP_HEADER))
        .and_then(|s| xmp_datetime_original(&s.payload(&data)[XMP_HEADER.len()..]))
        .as_deref()
        == Some(xmp_stamp);
    if off_orig.as_deref() != Some(offset) && !xmp_ok {
        return failure("时区写入校验失败，未导出此照片。");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::decisions::photo_time::Fixed;

    fn minimal_jpeg(extra_segments: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        for seg in extra_segments {
            out.extend_from_slice(seg);
        }
        // Minimal SOF0 (8x6, 3 components)
        out.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x06, 0x00, 0x08, 0x03, 0x01, 0x11, 0x00, 0x02,
            0x11, 0x00, 0x03, 0x11, 0x00,
        ]);
        // Minimal SOS + EOI
        out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0xFF, 0xD9,
        ]);
        out
    }

    #[test]
    fn format_stamps_matches_swift_icu() {
        // 2024-02-29T04:34:56Z
        let ref_secs = (1_709_181_296 - REFERENCE_1970) as f64;
        let (s, x, o) = format_stamps(ref_secs, &Fixed(8 * 3600)).unwrap();
        assert_eq!(s, "2024:02:29 12:34:56");
        assert_eq!(x, "2024-02-29T12:34:56+08:00");
        assert_eq!(o, "+08:00");

        let (s, x, o) = format_stamps(ref_secs, &Fixed(0)).unwrap();
        assert_eq!(s, "2024:02:29 04:34:56");
        assert_eq!(x, "2024-02-29T04:34:56Z");
        assert_eq!(o, "+00:00");

        let (s, x, o) = format_stamps(ref_secs, &Fixed(-5 * 3600 - 30 * 60)).unwrap();
        assert_eq!(s, "2024:02:28 23:04:56");
        assert_eq!(x, "2024-02-28T23:04:56-05:30");
        assert_eq!(o, "-05:30");
    }

    #[test]
    fn portable_jpeg_write_preserves_coding_hash_and_verifies() {
        let dir =
            std::env::temp_dir().join(format!("ms-photo-time-io-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("no-exif.jpg");
        let dst = dir.join("written.jpg");
        let bytes = minimal_jpeg(&[]);
        std::fs::write(&src, &bytes).unwrap();

        let before_coding = jpeg::coding_hash(&bytes).unwrap();
        let facts = read_facts_portable(&src);
        let RawFacts::Readable { dates, .. } = facts else {
            panic!("expected readable JPEG, got {facts:?}");
        };
        assert!(dates.is_empty());

        write_metadata_portable(
            &src,
            &dst,
            "2024:02:29 12:34:56",
            "2024-02-29T12:34:56+08:00",
            "+08:00",
        )
        .unwrap();
        verify_written_portable(
            &dst,
            "2024:02:29 12:34:56",
            "2024-02-29T12:34:56+08:00",
            "+08:00",
        )
        .unwrap();

        let after = std::fs::read(&dst).unwrap();
        assert_eq!(jpeg::coding_hash(&after).unwrap(), before_coding);
        let RawFacts::Readable {
            dates: after_dates, ..
        } = read_facts_portable(&dst)
        else {
            panic!("expected readable output");
        };
        assert!(after_dates.iter().any(|d| d == "2024:02:29 12:34:56"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_reader_detects_xmp_and_iptc_dates() {
        let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:DateTimeOriginal="2020-01-01T10:00:00+08:00"/></rdf:RDF></x:xmpmeta>"#;
        let mut xmp_payload = XMP_HEADER.to_vec();
        xmp_payload.extend_from_slice(xmp);
        let xmp_seg = jpeg::app(0xE1, &xmp_payload).unwrap();

        let dir = std::env::temp_dir().join(format!("ms-photo-time-io-xmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("xmp.jpg");
        std::fs::write(&src, minimal_jpeg(&[xmp_seg])).unwrap();
        let RawFacts::Readable { dates, .. } = read_facts_portable(&src) else {
            panic!("expected readable XMP JPEG");
        };
        assert_eq!(dates, vec!["2020-01-01T10:00:00+08:00".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_roundtrip_facts_plan_write_publish_and_guards() {
        use crate::engine::native::{Gray, Native};
        use crate::engine::request::{handle, NoEvents};
        use crate::engine::StopToken;
        use crate::platform::SystemNative;

        let dir = std::env::temp_dir().join(format!("ms-photo-time-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Build a real decodable JPEG (using SystemNative on Apple, or minimal JPEG elsewhere).
        let jpeg_bytes = SystemNative
            .encode_gray_jpeg(
                &Gray {
                    width: 16,
                    height: 12,
                    stride: 16,
                    pixels: vec![128u8; 16 * 12],
                },
                0.9,
            )
            .unwrap_or_else(|_| minimal_jpeg(&[]));
        let src = dir.join("stage-0.jpg");
        std::fs::write(&src, &jpeg_bytes).unwrap();
        let before_coding = jpeg::coding_hash(&jpeg_bytes).unwrap();

        let run = |req: Value| handle(&SystemNative, &NoEvents, &StopToken::new(), &req);

        // 1. photo-time-facts
        let facts = run(json!({"mode": "photo-time-facts", "path": src})).unwrap();
        assert_eq!(facts["dates"], json!([]));
        let digest = facts["digest"].as_str().unwrap().to_string();
        assert_eq!(digest.len(), 64);

        let missing =
            run(json!({"mode": "photo-time-facts", "path": dir.join("missing.jpg")})).unwrap();
        assert_eq!(missing["error"], json!(true));

        let broken = dir.join("broken.jpg");
        std::fs::write(&broken, b"not an image").unwrap();
        let broken_facts = run(json!({"mode": "photo-time-facts", "path": broken})).unwrap();
        assert_eq!(broken_facts["image"], json!(false));

        // 2. photo-time-plan reading facts directly in Rust (no "facts" field passed)
        let plan = run(json!({
            "mode": "photo-time-plan",
            "zone": "UTC",
            "now": "730000000.0",
            "inputs": [
                {"name": "2024-02-29_12-34-56.jpg", "stem": "2024-02-29_12-34-56", "path": src, "key": 0},
                {"name": "broken.jpg", "stem": "broken", "path": broken, "key": 1}
            ]
        }))
        .unwrap();
        let outcomes = plan["outcomes"].as_array().unwrap();
        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[0]["kind"], "plan");
        assert_eq!(outcomes[0]["digest"], digest);
        assert_eq!(outcomes[1]["kind"], "rejected");
        assert_eq!(outcomes[1]["reason"], photo_time::NOT_IMAGE);
        let planned_date = outcomes[0]["date"].as_str().unwrap().to_string();

        // 3. photo-time-write (publish: true)
        let out1 = dir.join("out1.jpg");
        let written = run(json!({
            "mode": "photo-time-write",
            "source": src,
            "destination": out1,
            "date": planned_date,
            "zone": "UTC",
            "source_digest": digest,
            "publish": true
        }))
        .unwrap();
        assert_eq!(written["published"], json!(true));
        assert_eq!(written["stamp"], json!("2024:02:29 12:34:56"));
        assert_eq!(
            jpeg::coding_hash(&std::fs::read(&out1).unwrap()).unwrap(),
            before_coding
        );

        // 4. Existing output must never be overwritten
        let conflict = run(json!({
            "mode": "photo-time-write",
            "source": src,
            "destination": out1,
            "date": planned_date,
            "zone": "UTC",
            "source_digest": digest,
            "publish": true
        }));
        assert!(conflict.is_err());

        // 5. Idempotency & never overwriting existing non-empty date
        let out1_facts = run(json!({"mode": "photo-time-facts", "path": out1})).unwrap();
        let out1_digest = out1_facts["digest"].as_str().unwrap().to_string();
        assert!(!out1_facts["dates"].as_array().unwrap().is_empty());
        let out2 = dir.join("out2.jpg");
        let overwrite_dated = run(json!({
            "mode": "photo-time-write",
            "source": out1,
            "destination": out2,
            "date": planned_date,
            "zone": "UTC",
            "source_digest": out1_digest,
            "publish": true
        }));
        assert!(overwrite_dated.is_err());
        assert!(!out2.exists());

        // 6. Staged write (publish: false) + photo-time-publish
        let staged_reply = run(json!({
            "mode": "photo-time-write",
            "source": src,
            "destination": out2,
            "date": planned_date,
            "zone": "UTC",
            "source_digest": digest,
            "publish": false
        }))
        .unwrap();
        let staged_path = staged_reply["staged"].as_str().unwrap();
        assert!(Path::new(staged_path).exists());
        assert!(!out2.exists());
        let pub_reply = run(json!({
            "mode": "photo-time-publish",
            "source": src,
            "staged": staged_path,
            "destination": out2,
            "source_digest": digest
        }))
        .unwrap();
        assert_eq!(pub_reply["published"], json!(true));
        assert!(out2.exists());
        assert!(!Path::new(staged_path).exists());

        // 7. Stale source digest rejected
        let out3 = dir.join("out3.jpg");
        let stale = run(json!({
            "mode": "photo-time-write",
            "source": src,
            "destination": out3,
            "date": planned_date,
            "zone": "UTC",
            "source_digest": "0".repeat(64),
            "publish": true
        }));
        assert!(stale.is_err());
        assert!(!out3.exists());

        // No leftover .writing-* temporary files
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".writing-"), "leftover temp file: {name}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
