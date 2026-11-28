//! Facts for the photo-time planning rules (`engine::decisions::photo_time`)
//! read the way Swift reads them on Apple platforms:
//!
//! * zone offsets from Foundation's `NSTimeZone` (`timeZoneWithName:`,
//!   `secondsFromGMTForDate:`), the object Swift `TimeZone(identifier:)`
//!   bridges to, so the same zone database and rules answer;
//! * filename order from `CFStringCompareWithOptionsAndLocale` with
//!   case-insensitive, numeric, non-literal comparison in `en_US_POSIX`,
//!   which Swift `String.compare(_:options:locale:)` calls (NSString adds
//!   `kCFCompareNonliteral` unless `.literal` is given);
//! * Swift `String <` as CoreFoundation NFC normalization followed by
//!   Unicode scalar (UTF-8 byte) order, and Swift `String` equality
//!   (dictionary keys) as equal NFC forms.
use crate::engine::decisions::photo_time::{fixed_zone, Fixed, Host, Zone};
use std::cmp::Ordering;
use std::ffi::{c_char, c_void, CString};
use std::ptr;

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: isize,
    length: isize,
}

const UTF8: u32 = 0x0800_0100;
const CASE_INSENSITIVE: usize = 1;
const NUMERICALLY: usize = 64;
// NSString comparisons are non-literal unless NSLiteralSearch is given:
// canonically equivalent strings (NFC é, NFD e + U+0301) compare equal.
const NONLITERAL: usize = 16;
const NORMALIZATION_FORM_C: isize = 2;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(v: Ref);
    fn CFStringCreateWithBytes(a: Ref, p: *const u8, n: isize, enc: u32, ext: u8) -> Ref;
    fn CFStringCreateMutableCopy(a: Ref, max: isize, s: Ref) -> Ref;
    fn CFStringNormalize(s: Ref, form: isize);
    fn CFStringGetLength(s: Ref) -> isize;
    fn CFStringGetBytes(
        s: Ref,
        range: CFRange,
        enc: u32,
        loss: u8,
        external: u8,
        buf: *mut u8,
        max: isize,
        used: *mut isize,
    ) -> isize;
    fn CFStringCompareWithOptionsAndLocale(
        a: Ref,
        b: Ref,
        range: CFRange,
        options: usize,
        locale: Ref,
    ) -> isize;
    fn CFLocaleCreate(a: Ref, id: Ref) -> Ref;
}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Ref;
    fn sel_registerName(name: *const c_char) -> Ref;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_retain(obj: Ref) -> Ref;
    fn objc_release(obj: Ref);
}

struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cf_string(s: &str) -> Owned {
    Owned(unsafe { CFStringCreateWithBytes(ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
}

unsafe fn utf8(s: Ref) -> Vec<u8> {
    let range = CFRange {
        location: 0,
        length: CFStringGetLength(s),
    };
    let mut used = 0isize;
    CFStringGetBytes(s, range, UTF8, 0, 0, ptr::null_mut(), 0, &mut used);
    let mut buf = vec![0u8; used.max(0) as usize];
    CFStringGetBytes(s, range, UTF8, 0, 0, buf.as_mut_ptr(), used, &mut used);
    buf.truncate(used.max(0) as usize);
    buf
}

fn nfc(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        return s.as_bytes().to_vec();
    }
    unsafe {
        let source = cf_string(s);
        let copy = Owned(CFStringCreateMutableCopy(ptr::null(), 0, source.0));
        CFStringNormalize(copy.0, NORMALIZATION_FORM_C);
        utf8(copy.0)
    }
}

struct Pool(*mut c_void);
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

unsafe fn selector(name: &str) -> Ref {
    sel_registerName(CString::new(name).unwrap().as_ptr())
}

/// A retained `NSTimeZone`.
struct FoundationZone(Ref);
unsafe impl Send for FoundationZone {}
unsafe impl Sync for FoundationZone {}
impl Drop for FoundationZone {
    fn drop(&mut self) {
        unsafe { objc_release(self.0) }
    }
}
impl Zone for FoundationZone {
    fn offset(&self, reference: f64) -> i64 {
        unsafe {
            let _pool = Pool(objc_autoreleasePoolPush());
            let make: unsafe extern "C" fn(Ref, Ref, f64) -> Ref =
                std::mem::transmute(objc_msgSend as *const ());
            let date = make(
                objc_getClass(c"NSDate".as_ptr()),
                selector("dateWithTimeIntervalSinceReferenceDate:"),
                reference,
            );
            let seconds: unsafe extern "C" fn(Ref, Ref, Ref) -> isize =
                std::mem::transmute(objc_msgSend as *const ());
            seconds(self.0, selector("secondsFromGMTForDate:"), date) as i64
        }
    }
}

pub struct AppleTime;
impl Host for AppleTime {
    fn zone(&self, id: &str) -> Option<Box<dyn Zone>> {
        unsafe {
            let _pool = Pool(objc_autoreleasePoolPush());
            let name = cf_string(id);
            let make: unsafe extern "C" fn(Ref, Ref, Ref) -> Ref =
                std::mem::transmute(objc_msgSend as *const ());
            let zone = make(
                objc_getClass(c"NSTimeZone".as_ptr()),
                selector("timeZoneWithName:"),
                name.0,
            );
            if zone.is_null() {
                // Swift answers `GMT+0800` style identifiers of fixed zones too.
                return fixed_zone(id).map(|o| Box::new(Fixed(o)) as Box<dyn Zone>);
            }
            Some(Box::new(FoundationZone(objc_retain(zone))))
        }
    }

    fn compare_names(&self, a: &str, b: &str) -> Ordering {
        unsafe {
            let (x, y) = (cf_string(a), cf_string(b));
            let posix = cf_string("en_US_POSIX");
            let locale = Owned(CFLocaleCreate(ptr::null(), posix.0));
            let range = CFRange {
                location: 0,
                length: CFStringGetLength(x.0),
            };
            CFStringCompareWithOptionsAndLocale(
                x.0,
                y.0,
                range,
                CASE_INSENSITIVE | NUMERICALLY | NONLITERAL,
                locale.0,
            )
            .cmp(&0)
        }
    }

    fn path_less(&self, a: &str, b: &str) -> bool {
        nfc(a) < nfc(b)
    }

    fn key(&self, s: &str) -> String {
        String::from_utf8(nfc(s)).unwrap_or_else(|_| s.to_string())
    }
}
