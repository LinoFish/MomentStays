//! Apple ImageIO / CoreFoundation backend for single-photo time metadata
//! reading, lossless writing, and read-back verification.
//!
//! Mirrors Swift `PhotoTimeRepair.photoFacts`, `PhotoTimeRepair.write`, and
//! `PhotoTimeRepair.xmpDate` directly in Rust via CoreFoundation and ImageIO
//! so JPEG, HEIC/HEIF, PNG, and TIFF keep exact platform parity without
//! re-encoding lossy stills or stripping HDR/orientation/other metadata.
use crate::engine::photo_time_io::RawFacts;
use crate::{hex, Error, Result};
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::path::Path;
use std::ptr;

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: isize,
    length: isize,
}

const UTF8: u32 = 0x0800_0100;
const POSIX_STYLE: isize = 0;
const CF_NUMBER_SINT64: isize = 4;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFURLIsRegularFileKey: Ref;
    static kCFURLIsSymbolicLinkKey: Ref;
    static kCFBooleanTrue: Ref;

    fn CFRelease(v: Ref);
    fn CFGetTypeID(v: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;

    fn CFStringCreateWithBytes(a: Ref, p: *const u8, n: isize, enc: u32, ext: u8) -> Ref;
    fn CFStringGetLength(s: Ref) -> isize;
    fn CFStringGetBytes(
        s: Ref,
        range: CFRange,
        enc: u32,
        loss: u8,
        ext: u8,
        buf: *mut u8,
        max: isize,
        used: *mut isize,
    ) -> isize;
    fn CFDataCreate(a: Ref, p: *const u8, n: isize) -> Ref;
    fn CFURLCreateWithFileSystemPath(a: Ref, path: Ref, style: isize, dir: u8) -> Ref;
    fn CFURLCopyResourcePropertyForKey(url: Ref, key: Ref, value: *mut Ref, error: *mut Ref) -> u8;
    fn CFBooleanGetValue(b: Ref) -> u8;
    fn CFErrorCopyDescription(e: Ref) -> Ref;
    fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
    fn CFDictionaryCreateMutableCopy(a: Ref, cap: isize, dict: Ref) -> Ref;
    fn CFDictionarySetValue(dict: Ref, key: Ref, val: Ref);
    fn CFNumberCreate(a: Ref, kind: isize, p: *const c_void) -> Ref;
    fn CFNumberGetValue(num: Ref, kind: isize, out: *mut c_void) -> u8;
    fn CFPropertyListCreateWithData(
        a: Ref,
        data: Ref,
        options: usize,
        format: *mut isize,
        err: *mut Ref,
    ) -> Ref;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    static kCGImagePropertyPixelWidth: Ref;
    static kCGImagePropertyPixelHeight: Ref;
    static kCGImagePropertyExifDictionary: Ref;
    static kCGImagePropertyTIFFDictionary: Ref;
    static kCGImagePropertyIPTCDictionary: Ref;
    static kCGImagePropertyExifDateTimeOriginal: Ref;
    static kCGImagePropertyExifDateTimeDigitized: Ref;
    static kCGImagePropertyExifOffsetTime: Ref;
    static kCGImagePropertyExifOffsetTimeOriginal: Ref;
    static kCGImagePropertyExifOffsetTimeDigitized: Ref;
    static kCGImagePropertyTIFFDateTime: Ref;
    static kCGImagePropertyTIFFCompression: Ref;
    static kCGImageDestinationMetadata: Ref;
    static kCGImageDestinationMergeMetadata: Ref;

    fn CGImageSourceCreateWithData(data: Ref, opts: Ref) -> Ref;
    fn CGImageSourceCreateWithURL(url: Ref, opts: Ref) -> Ref;
    fn CGImageSourceGetCount(src: Ref) -> usize;
    fn CGImageSourceGetType(src: Ref) -> Ref;
    fn CGImageSourceCopyPropertiesAtIndex(src: Ref, index: usize, opts: Ref) -> Ref;
    fn CGImageSourceCopyMetadataAtIndex(src: Ref, index: usize, opts: Ref) -> Ref;
    fn CGImageMetadataCreateMutable() -> Ref;
    fn CGImageMetadataCopyTagMatchingImageProperty(meta: Ref, dict: Ref, prop: Ref) -> Ref;
    fn CGImageMetadataTagCopyValue(tag: Ref) -> Ref;
    fn CGImageMetadataSetValueMatchingImageProperty(
        meta: Ref,
        dict: Ref,
        prop: Ref,
        val: Ref,
    ) -> u8;
    fn CGImageDestinationCreateWithURL(url: Ref, uti: Ref, count: usize, opts: Ref) -> Ref;
    fn CGImageDestinationAddImageFromSource(dest: Ref, src: Ref, index: usize, props: Ref);
    fn CGImageDestinationFinalize(dest: Ref) -> u8;
    fn CGImageDestinationCopyImageSource(dest: Ref, src: Ref, opts: Ref, err: *mut Ref) -> u8;
}

#[link(name = "objc")]
extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

struct Pool(*mut c_void);
impl Pool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

fn cf_string(s: &str) -> Owned {
    Owned(unsafe { CFStringCreateWithBytes(ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
}

fn file_url(path: &Path) -> Owned {
    let s = cf_string(&path.to_string_lossy());
    Owned(unsafe { CFURLCreateWithFileSystemPath(ptr::null(), s.0, POSIX_STYLE, 0) })
}

unsafe fn rust_string(v: Ref) -> Option<String> {
    if v.is_null() || CFGetTypeID(v) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(v);
    let range = CFRange {
        location: 0,
        length: len,
    };
    let mut used = 0isize;
    CFStringGetBytes(v, range, UTF8, 0, 0, ptr::null_mut(), 0, &mut used);
    let mut buf = vec![0u8; used.max(0) as usize];
    CFStringGetBytes(v, range, UTF8, 0, 0, buf.as_mut_ptr(), used, &mut used);
    buf.truncate(used.max(0) as usize);
    String::from_utf8(buf).ok()
}

unsafe fn error_text(e: Ref) -> String {
    if e.is_null() {
        return String::new();
    }
    let d = Owned(CFErrorCopyDescription(e));
    rust_string(d.0).unwrap_or_default()
}

unsafe fn resource_flag(url: Ref, key: Ref) -> std::result::Result<bool, String> {
    let mut value: Ref = ptr::null();
    let mut error: Ref = ptr::null();
    if CFURLCopyResourcePropertyForKey(url, key, &mut value, &mut error) == 0 {
        let text = error_text(error);
        if !error.is_null() {
            CFRelease(error);
        }
        return Err(text);
    }
    if value.is_null() {
        return Ok(false);
    }
    let v = CFBooleanGetValue(value) != 0;
    CFRelease(value);
    Ok(v)
}

unsafe fn dict_subdict(dict: Ref, key: Ref) -> Ref {
    if dict.is_null() {
        return ptr::null();
    }
    let val = CFDictionaryGetValue(dict, key);
    if !val.is_null() && CFGetTypeID(val) == CFDictionaryGetTypeID() {
        val
    } else {
        ptr::null()
    }
}

unsafe fn dict_string(dict: Ref, key: Ref) -> Option<String> {
    if dict.is_null() {
        return None;
    }
    rust_string(CFDictionaryGetValue(dict, key))
}

unsafe fn dict_i64(dict: Ref, key: Ref) -> Option<i64> {
    if dict.is_null() {
        return None;
    }
    let val = CFDictionaryGetValue(dict, key);
    if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
        return None;
    }
    let mut out = 0i64;
    if CFNumberGetValue(val, CF_NUMBER_SINT64, (&mut out as *mut i64).cast()) != 0 {
        Some(out)
    } else {
        None
    }
}

unsafe fn xmp_date(src: Ref) -> Option<String> {
    let meta = Owned(CGImageSourceCopyMetadataAtIndex(src, 0, ptr::null()));
    if meta.0.is_null() {
        return None;
    }
    let tag = Owned(CGImageMetadataCopyTagMatchingImageProperty(
        meta.0,
        kCGImagePropertyExifDictionary,
        kCGImagePropertyExifDateTimeOriginal,
    ));
    if tag.0.is_null() {
        return None;
    }
    let val = Owned(CGImageMetadataTagCopyValue(tag.0));
    rust_string(val.0)
}

unsafe fn empty_mutable_dict() -> Result<Owned> {
    let xml = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>";
    let d = Owned(CFDataCreate(ptr::null(), xml.as_ptr(), xml.len() as isize));
    if d.0.is_null() {
        return Err(Error::new("无法设置拍摄时间元数据。"));
    }
    let base = Owned(CFPropertyListCreateWithData(
        ptr::null(),
        d.0,
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    ));
    if base.0.is_null() {
        return Err(Error::new("无法设置拍摄时间元数据。"));
    }
    let m = Owned(CFDictionaryCreateMutableCopy(ptr::null(), 0, base.0));
    if m.0.is_null() {
        return Err(Error::new("无法设置拍摄时间元数据。"));
    }
    Ok(m)
}

unsafe fn mutable_copy_or_empty(dict: Ref) -> Result<Owned> {
    if dict.is_null() {
        return empty_mutable_dict();
    }
    let m = Owned(CFDictionaryCreateMutableCopy(ptr::null(), 0, dict));
    if m.0.is_null() {
        return Err(Error::new("无法设置拍摄时间元数据。"));
    }
    Ok(m)
}

const SUPPORTED_UTIS: &[&str] = &[
    "public.jpeg",
    "public.heic",
    "public.heif",
    "public.png",
    "public.tiff",
];

/// Read single-photo facts (plain regular file check, supported still check,
/// IPTC/EXIF/TIFF/XMP capture dates, and SHA-256 hex digest) via ImageIO.
pub fn read_facts(path: &Path) -> RawFacts {
    let _pool = Pool::new();
    let url = file_url(path);
    if url.0.is_null() {
        return RawFacts::NotPlain;
    }
    unsafe {
        let is_regular = match resource_flag(url.0, kCFURLIsRegularFileKey) {
            Ok(v) => v,
            Err(e) => return RawFacts::Error(e),
        };
        let is_symlink = match resource_flag(url.0, kCFURLIsSymbolicLinkKey) {
            Ok(v) => v,
            Err(e) => return RawFacts::Error(e),
        };
        if !is_regular || is_symlink {
            return RawFacts::NotPlain;
        }
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return RawFacts::Error(e.to_string()),
    };
    let len = match isize::try_from(bytes.len()) {
        Ok(n) => n,
        Err(_) => return RawFacts::NotImage,
    };
    unsafe {
        let data = Owned(CFDataCreate(ptr::null(), bytes.as_ptr(), len));
        if data.0.is_null() {
            return RawFacts::NotImage;
        }
        let src = Owned(CGImageSourceCreateWithData(data.0, ptr::null()));
        if src.0.is_null() || CGImageSourceGetCount(src.0) != 1 {
            return RawFacts::NotImage;
        }
        let props = Owned(CGImageSourceCopyPropertiesAtIndex(src.0, 0, ptr::null()));
        if props.0.is_null() {
            return RawFacts::NotImage;
        }
        let width = dict_i64(props.0, kCGImagePropertyPixelWidth).unwrap_or(0);
        let height = dict_i64(props.0, kCGImagePropertyPixelHeight).unwrap_or(0);
        let uti = rust_string(CGImageSourceGetType(src.0));
        if width <= 0 || height <= 0 || !uti.as_deref().is_some_and(|t| SUPPORTED_UTIS.contains(&t))
        {
            return RawFacts::NotImage;
        }

        let exif = dict_subdict(props.0, kCGImagePropertyExifDictionary);
        let tiff = dict_subdict(props.0, kCGImagePropertyTIFFDictionary);
        let iptc = dict_subdict(props.0, kCGImagePropertyIPTCDictionary);

        let k_date_created = cf_string("DateCreated");
        let k_digital_created = cf_string("DigitalCreationDate");

        let candidates = [
            dict_string(iptc, k_date_created.0),
            dict_string(iptc, k_digital_created.0),
            dict_string(exif, kCGImagePropertyExifDateTimeOriginal),
            dict_string(exif, kCGImagePropertyExifDateTimeDigitized),
            dict_string(tiff, kCGImagePropertyTIFFDateTime),
            xmp_date(src.0),
        ];
        let dates: Vec<String> = candidates.into_iter().flatten().collect();
        let digest = hex(&Sha256::digest(&bytes));
        RawFacts::Readable { dates, digest }
    }
}

/// Fast single-photo capture-time presence check via ImageIO (`CGImageSourceCreateWithURL`),
/// matching Swift `SourcePhotoTimeFacts.missing(at:)` without hashing or copying the file.
/// Returns `None` when the file is not a readable single-frame image with positive dimensions.
pub fn capture_time_missing(path: &Path) -> Option<bool> {
    let _pool = Pool::new();
    let url = file_url(path);
    if url.0.is_null() {
        return None;
    }
    unsafe {
        let src = Owned(CGImageSourceCreateWithURL(url.0, ptr::null()));
        if src.0.is_null() || CGImageSourceGetCount(src.0) != 1 {
            return None;
        }
        let props = Owned(CGImageSourceCopyPropertiesAtIndex(src.0, 0, ptr::null()));
        if props.0.is_null() {
            return None;
        }
        let width = dict_i64(props.0, kCGImagePropertyPixelWidth).unwrap_or(0);
        let height = dict_i64(props.0, kCGImagePropertyPixelHeight).unwrap_or(0);
        if width <= 0 || height <= 0 {
            return None;
        }
        let exif = dict_subdict(props.0, kCGImagePropertyExifDictionary);
        let tiff = dict_subdict(props.0, kCGImagePropertyTIFFDictionary);
        let iptc = dict_subdict(props.0, kCGImagePropertyIPTCDictionary);

        let k_date_created = cf_string("DateCreated");
        let k_digital_created = cf_string("DigitalCreationDate");

        let has_prop_date = [
            dict_string(iptc, k_date_created.0),
            dict_string(iptc, k_digital_created.0),
            dict_string(exif, kCGImagePropertyExifDateTimeOriginal),
            dict_string(exif, kCGImagePropertyExifDateTimeDigitized),
            dict_string(tiff, kCGImagePropertyTIFFDateTime),
        ]
        .into_iter()
        .flatten()
        .any(|s| !s.trim().is_empty());
        if has_prop_date {
            return Some(false);
        }
        // Lazy XMP fallback: only pay `CGImageSourceCopyMetadataAtIndex` when
        // IPTC/EXIF/TIFF properties carried no non-empty capture date.
        let has_xmp_date = xmp_date(src.0).is_some_and(|s| !s.trim().is_empty());
        Some(!has_xmp_date)
    }
}

/// Write capture time metadata from `source` to `temporary` via ImageIO
/// (lossless metadata copy for JPEG/HEIC/HEIF; lossless re-wrap with explicit
/// EXIF/TIFF properties for PNG/TIFF to avoid Monterey's PNG copy bug).
pub fn write_metadata(
    source: &Path,
    temporary: &Path,
    stamp: &str,
    xmp_stamp: &str,
    offset: &str,
) -> Result<()> {
    let _pool = Pool::new();
    let src_url = file_url(source);
    let dst_url = file_url(temporary);
    if src_url.0.is_null() || dst_url.0.is_null() {
        return Err(Error::new("无法读取单张静态照片。"));
    }
    unsafe {
        let src = Owned(CGImageSourceCreateWithURL(src_url.0, ptr::null()));
        if src.0.is_null() || CGImageSourceGetCount(src.0) != 1 {
            return Err(Error::new("无法读取单张静态照片。"));
        }
        let uti_ref = CGImageSourceGetType(src.0);
        let Some(uti) = rust_string(uti_ref) else {
            return Err(Error::new("无法读取单张静态照片。"));
        };

        let metadata = Owned(CGImageMetadataCreateMutable());
        if metadata.0.is_null() {
            return Err(Error::new("无法设置拍摄时间元数据。"));
        }
        let cf_xmp = cf_string(xmp_stamp);
        let cf_off = cf_string(offset);
        let fields: [(Ref, Ref, Ref); 6] = [
            (
                kCGImagePropertyExifDictionary,
                kCGImagePropertyExifDateTimeOriginal,
                cf_xmp.0,
            ),
            (
                kCGImagePropertyExifDictionary,
                kCGImagePropertyExifDateTimeDigitized,
                cf_xmp.0,
            ),
            (
                kCGImagePropertyTIFFDictionary,
                kCGImagePropertyTIFFDateTime,
                cf_xmp.0,
            ),
            (
                kCGImagePropertyExifDictionary,
                kCGImagePropertyExifOffsetTimeOriginal,
                cf_off.0,
            ),
            (
                kCGImagePropertyExifDictionary,
                kCGImagePropertyExifOffsetTimeDigitized,
                cf_off.0,
            ),
            (
                kCGImagePropertyExifDictionary,
                kCGImagePropertyExifOffsetTime,
                cf_off.0,
            ),
        ];
        for (dict, prop, val) in fields {
            if CGImageMetadataSetValueMatchingImageProperty(metadata.0, dict, prop, val) == 0 {
                return Err(Error::new("无法设置拍摄时间元数据。"));
            }
        }

        let writer = Owned(CGImageDestinationCreateWithURL(
            dst_url.0,
            uti_ref,
            1,
            ptr::null(),
        ));
        if writer.0.is_null() {
            return Err(Error::new("系统不支持写入此图片格式。"));
        }

        if uti == "public.png" || uti == "public.tiff" {
            // On Monterey the copy API leaves existing PNG EXIF dates unchanged.
            // PNG/TIFF instead use lossless encoding with explicit EXIF properties.
            let orig_props = Owned(CGImageSourceCopyPropertiesAtIndex(src.0, 0, ptr::null()));
            let props = mutable_copy_or_empty(orig_props.0)?;

            let orig_exif = dict_subdict(props.0, kCGImagePropertyExifDictionary);
            let exif = mutable_copy_or_empty(orig_exif)?;
            let cf_stamp = cf_string(stamp);
            CFDictionarySetValue(exif.0, kCGImagePropertyExifDateTimeOriginal, cf_stamp.0);
            CFDictionarySetValue(exif.0, kCGImagePropertyExifDateTimeDigitized, cf_stamp.0);
            CFDictionarySetValue(exif.0, kCGImagePropertyExifOffsetTime, cf_off.0);
            CFDictionarySetValue(exif.0, kCGImagePropertyExifOffsetTimeOriginal, cf_off.0);
            CFDictionarySetValue(exif.0, kCGImagePropertyExifOffsetTimeDigitized, cf_off.0);
            CFDictionarySetValue(props.0, kCGImagePropertyExifDictionary, exif.0);

            let orig_tiff = dict_subdict(props.0, kCGImagePropertyTIFFDictionary);
            let tiff = mutable_copy_or_empty(orig_tiff)?;
            CFDictionarySetValue(tiff.0, kCGImagePropertyTIFFDateTime, cf_stamp.0);
            if uti == "public.tiff" {
                let lzw: i64 = 5;
                let num = Owned(CFNumberCreate(
                    ptr::null(),
                    CF_NUMBER_SINT64,
                    (&lzw as *const i64).cast(),
                ));
                if !num.0.is_null() {
                    CFDictionarySetValue(tiff.0, kCGImagePropertyTIFFCompression, num.0);
                }
            }
            CFDictionarySetValue(props.0, kCGImagePropertyTIFFDictionary, tiff.0);

            CGImageDestinationAddImageFromSource(writer.0, src.0, 0, props.0);
            if CGImageDestinationFinalize(writer.0) == 0 {
                return Err(Error::new("无损格式导出失败。"));
            }
        } else {
            let options = empty_mutable_dict()?;
            CFDictionarySetValue(options.0, kCGImageDestinationMetadata, metadata.0);
            CFDictionarySetValue(options.0, kCGImageDestinationMergeMetadata, kCFBooleanTrue);
            let mut cf_err: Ref = ptr::null();
            if CGImageDestinationCopyImageSource(writer.0, src.0, options.0, &mut cf_err) == 0 {
                let detail = if !cf_err.is_null() {
                    let text = error_text(cf_err);
                    CFRelease(cf_err);
                    text
                } else {
                    String::new()
                };
                if detail.is_empty() {
                    return Err(Error::new("系统不支持此格式的无损元数据写入。"));
                }
                return Err(Error::new(detail));
            }
        }
        Ok(())
    }
}

/// Read back the written output and verify DateTimeOriginal, DateTimeDigitized,
/// and OffsetTimeOriginal (or XMP date on Monterey HEIC).
pub fn verify_written(temporary: &Path, stamp: &str, xmp_stamp: &str, offset: &str) -> Result<()> {
    let _pool = Pool::new();
    let url = file_url(temporary);
    if url.0.is_null() {
        return Err(Error::new("写入后校验失败，未导出此照片。"));
    }
    unsafe {
        let check = Owned(CGImageSourceCreateWithURL(url.0, ptr::null()));
        if check.0.is_null() {
            return Err(Error::new("写入后校验失败，未导出此照片。"));
        }
        let props = Owned(CGImageSourceCopyPropertiesAtIndex(check.0, 0, ptr::null()));
        if props.0.is_null() {
            return Err(Error::new("写入后校验失败，未导出此照片。"));
        }
        let exif = dict_subdict(props.0, kCGImagePropertyExifDictionary);
        let dto = dict_string(exif, kCGImagePropertyExifDateTimeOriginal);
        let dtd = dict_string(exif, kCGImagePropertyExifDateTimeDigitized);
        if dto.as_deref() != Some(stamp) || dtd.as_deref() != Some(stamp) {
            return Err(Error::new("写入后校验失败，未导出此照片。"));
        }
        // Monterey's HEIC writer stores the offset in the XMP date, without exposing
        // EXIF OffsetTimeOriginal. Accept that representation only after reading it back.
        let exif_offset = dict_string(exif, kCGImagePropertyExifOffsetTimeOriginal);
        if exif_offset.as_deref() != Some(offset) && xmp_date(check.0).as_deref() != Some(xmp_stamp)
        {
            return Err(Error::new("时区写入校验失败，未导出此照片。"));
        }
        Ok(())
    }
}
