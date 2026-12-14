//! Replaceable system codec boundary. Container decisions stay in `engine`.
//!
//! * Apple: ImageIO / CoreGraphics / AVFoundation (`apple.rs`).
//! * Linux with `--features linux-native`: libjpeg-turbo, lcms2, libheif and
//!   GStreamer (`linux/`), the libraries of the GNOME 50 Flatpak runtime.
//! * Anything else: codec steps are refused; byte-level work still runs.
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_vendor = "apple")]
pub(crate) mod apple_fs;
#[cfg(target_vendor = "apple")]
pub(crate) mod apple_photo_time;
#[cfg(target_vendor = "apple")]
pub(crate) mod apple_time;
#[cfg(target_vendor = "apple")]
pub use apple::SystemNative;

#[cfg(all(feature = "linux-native", target_os = "linux"))]
pub(crate) mod linux;
#[cfg(all(feature = "linux-native", target_os = "linux"))]
pub use linux::SystemNative;

pub mod portable;

#[cfg(not(any(
    target_vendor = "apple",
    all(feature = "linux-native", target_os = "linux")
)))]
pub struct SystemNative;
#[cfg(not(any(
    target_vendor = "apple",
    all(feature = "linux-native", target_os = "linux")
)))]
impl crate::engine::Native for SystemNative {
    fn image_decodes(&self, _data: &[u8]) -> Option<bool> {
        Some(false)
    }
}

/// Physical memory in bytes: Apple reads `hw.memsize` (Swift
/// `ProcessInfo.physicalMemory`), Linux `/proc/meminfo` `MemTotal`; `None`
/// on other hosts or when the read fails or says 0.
pub(crate) fn physical_memory() -> Option<u64> {
    #[cfg(target_vendor = "apple")]
    unsafe {
        let mut bytes = 0u64;
        let mut size = std::mem::size_of::<u64>();
        if libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) == 0
            && bytes > 0
        {
            return Some(bytes);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(bytes) = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| portable::physical_from_meminfo(&text))
    {
        return Some(bytes);
    }
    None
}

/// Weighted-work admission budget of this host
/// (`decisions::scheduling::memory_budget`): physical memory / 8, at least
/// 256 MiB; 1 GiB when [`physical_memory`] is unknown.
pub(crate) fn memory_budget() -> u64 {
    crate::engine::decisions::scheduling::memory_budget(physical_memory())
}
