//! C ABI for the engine: `ms_core_engine(native, request, token)`.
//!
//! The request is the same JSON as `momentstays driver` (see
//! [`crate::engine::request`]); the reply is a [`crate::ffi`] response
//! (slot 0 = JSON). Host codecs and events come in through [`MsNative`], a
//! table of optional C callbacks. Variable-length results are written into
//! Rust-owned [`MsBuffer`]s with [`ms_buffer_append`].
//!
//! Threads: batch and scan work runs on several Rust worker threads, so
//! codec callbacks may be called concurrently and must be thread-safe.
//! `progress` and `rows_ready` are serialized. `existing_output` is called
//! by one worker at a time and may block (it waits for the user).

use crate::engine::batch::{ExistingOutput, Progress};
use crate::engine::decisions::selection::Url;
use crate::engine::inspection_cache::InspectionCache;
use crate::engine::request::{self, row_json, Events};
use crate::engine::scanrow::ScanRow;
use crate::engine::workspace_state::WorkspaceSession;
use crate::engine::{Gray, HeicGain, Native, Rgba, StopToken};
use crate::{Error, Result};
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CString};
use std::path::Path;

/// A growable byte buffer owned by Rust, filled by host callbacks.
#[derive(Default)]
pub struct MsBuffer(Vec<u8>);

/// Append `len` bytes to `buffer`.
///
/// # Safety
/// `buffer` is a buffer passed to a callback during that callback, and
/// `data` points to `len` readable bytes (null only when `len` is 0).
#[no_mangle]
pub unsafe extern "C" fn ms_buffer_append(buffer: *mut MsBuffer, data: *const u8, len: usize) {
    if buffer.is_null() || (data.is_null() && len != 0) {
        return;
    }
    if len > 0 {
        (*buffer)
            .0
            .extend_from_slice(std::slice::from_raw_parts(data, len));
    }
}

/// A cancellation token for a running request.
#[no_mangle]
pub extern "C" fn ms_stop_new() -> *mut StopToken {
    Box::into_raw(Box::new(StopToken::new()))
}

/// Request cancellation; the running request stops at its next check.
///
/// # Safety
/// `token` is a live pointer from [`ms_stop_new`].
#[no_mangle]
pub unsafe extern "C" fn ms_stop_cancel(token: *const StopToken) {
    if let Some(t) = token.as_ref() {
        t.cancel();
    }
}

/// Release a token, after the request using it returned.
///
/// # Safety
/// Call once per token from [`ms_stop_new`]; null is a no-op.
#[no_mangle]
pub unsafe extern "C" fn ms_stop_free(token: *mut StopToken) {
    if !token.is_null() {
        drop(Box::from_raw(token));
    }
}

/// Callback status codes.
pub const MS_OK: i32 = 0;
/// The result is absent (Option::None), e.g. "not an 8-bit gray JPEG".
pub const MS_NONE: i32 = 1;
/// Failure; the error buffer holds a UTF-8 message.
pub const MS_ERROR: i32 = -1;

/// Host event callbacks. Any entry may be null (skipped). Paths are
/// NUL-terminated UTF-8. Codec work runs directly in Rust via `SystemNative`.
#[repr(C)]
pub struct MsNative {
    pub context: *mut c_void,
    /// (ctx, progress_json, len): {"index","total","relative","status","detail"}
    pub progress: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    /// (ctx, source, target) -> 0 skip, 1 overwrite, 2 cancel, 3 verify/resume, -1 use the request policy
    pub existing_output:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32>,
    /// (ctx, rows_json, len): a JSON array of scan rows
    pub rows_ready: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    pub prepare_output_times: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            *const u8,
            usize,
            *mut MsBuffer,
            *mut MsBuffer,
        ) -> i32,
    >,
}

/// The host table, and whether the request asked for message codes.
struct Host(*const MsNative, bool);
// SAFETY: the host promises (see module docs) that the table and its
// context stay valid for the call and that callbacks are thread-safe.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

fn cstring(p: &Path) -> Result<CString> {
    CString::new(p.to_string_lossy().into_owned()).map_err(|_| Error::new("路径包含 NUL 字符"))
}
fn status(code: i32, err: MsBuffer, what: &str) -> Result<bool> {
    match code {
        MS_OK => Ok(true),
        MS_NONE => Ok(false),
        _ => {
            let text = String::from_utf8_lossy(&err.0).into_owned();
            Err(Error::new(if text.is_empty() {
                format!("{what}失败")
            } else {
                text
            }))
        }
    }
}

impl Host {
    fn table(&self) -> &MsNative {
        // SAFETY: non-null, valid for the call (checked in ms_core_engine).
        unsafe { &*self.0 }
    }
}

impl Native for Host {
    fn prepare_output_times(&self, stage: &Path, source: &Path, manifest: &Value) -> Result<Value> {
        let t = self.table();
        let Some(f) = t.prepare_output_times else {
            return Ok(Value::Null);
        };
        let stage = cstring(stage)?;
        let source = cstring(source)?;
        let input = manifest.to_string();
        let (mut out, mut err) = (MsBuffer::default(), MsBuffer::default());
        let code = unsafe {
            f(
                t.context,
                stage.as_ptr(),
                source.as_ptr(),
                input.as_ptr(),
                input.len(),
                &mut out,
                &mut err,
            )
        };
        if !status(code, err, "补全照片拍摄时间")? {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out.0).map_err(|_| Error::new("照片时间处理返回无效记录"))
    }

    fn audio_decodes(&self, path: &Path, expected_tracks: usize) -> Result<Option<bool>> {
        crate::platform::SystemNative.audio_decodes(path, expected_tracks)
    }
    fn image_decodes(&self, data: &[u8]) -> Option<bool> {
        crate::platform::SystemNative.image_decodes(data)
    }
    fn srgb_icc(&self) -> Result<Vec<u8>> {
        crate::platform::SystemNative.srgb_icc()
    }
    fn decode_gray_jpeg(&self, jpeg: &[u8]) -> Result<Option<Gray>> {
        crate::platform::SystemNative.decode_gray_jpeg(jpeg)
    }
    fn decode_srgb_jpeg(&self, jpeg: &[u8]) -> Result<Option<Rgba>> {
        crate::platform::SystemNative.decode_srgb_jpeg(jpeg)
    }
    fn encode_gray_jpeg(&self, image: &Gray, quality: f64) -> Result<Vec<u8>> {
        crate::platform::SystemNative.encode_gray_jpeg(image, quality)
    }
    fn reencode_jpeg(&self, path: &Path, quality: f64) -> Result<Vec<u8>> {
        crate::platform::SystemNative.reencode_jpeg(path, quality)
    }
    fn heic_gain_map(&self, path: &Path) -> Result<Option<HeicGain>> {
        crate::platform::SystemNative.heic_gain_map(path)
    }
    fn frame_jpeg(
        &self,
        video: &Path,
        track: usize,
        time_seconds: f64,
    ) -> Result<(Vec<u8>, u32, u32)> {
        crate::platform::SystemNative.frame_jpeg(video, track, time_seconds)
    }
}

impl Events for Host {
    fn progress(&self, p: &Progress) {
        let t = self.table();
        if let Some(f) = t.progress {
            let mut v = json!({"index": p.index, "total": p.total, "relative": p.relative, "status": p.status, "detail": p.detail});
            if self.1 {
                crate::messages::annotate(&mut v);
            }
            let text = v.to_string();
            unsafe { f(t.context, text.as_ptr(), text.len()) };
        }
    }
    fn existing_output(&self, source: &Path, target: &Path) -> Option<ExistingOutput> {
        let t = self.table();
        let f = t.existing_output?;
        let (s, d) = (cstring(source).ok()?, cstring(target).ok()?);
        match unsafe { f(t.context, s.as_ptr(), d.as_ptr()) } {
            0 => Some(ExistingOutput::Skip),
            1 => Some(ExistingOutput::Overwrite),
            2 => Some(ExistingOutput::Cancel),
            3 => Some(ExistingOutput::Resume),
            _ => None,
        }
    }
    fn rows_ready(&self, rows: &[ScanRow]) {
        let t = self.table();
        if let Some(f) = t.rows_ready {
            let mut v = Value::from(rows.iter().map(row_json).collect::<Vec<_>>());
            if self.1 {
                crate::messages::annotate(&mut v);
            }
            let text = v.to_string();
            unsafe { f(t.context, text.as_ptr(), text.len()) };
        }
    }
}

/// Run one engine request (JSON, see `engine::request`).
///
/// # Safety
/// `native` is null or points to a table valid (with its context) until
/// this call returns, whose callbacks follow the contracts above.
/// `request` points to `len` readable bytes. `token` is null or a live
/// token from [`ms_stop_new`]. The response is owned by the caller and
/// released with [`crate::ffi::ms_core_free`].
#[no_mangle]
pub unsafe extern "C" fn ms_core_engine(
    native: *const MsNative,
    request: *const u8,
    len: usize,
    token: *const StopToken,
) -> *mut crate::ffi::Response {
    run_json_cabi_raw(request, len, false, |req| {
        let own = StopToken::new();
        let token = token.as_ref().unwrap_or(&own);
        if native.is_null() {
            return request::handle(
                &crate::platform::SystemNative,
                &request::NoEvents,
                token,
                req,
            );
        }
        let host = Host(native, req["messages"] == true);
        request::handle(&host, &host, token, req)
    })
}

/// Telemetry counters of an [`InspectionCache`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MsInspectionCacheStats {
    pub enumeration_count: u64,
    pub parse_count: u64,
    pub pair_validation_count: u64,
    pub transfer_validation_count: u64,
    pub source_read_count: u64,
    pub projection_hit_count: u64,
}

/// Create a stateful incremental source-inspection cache.
/// Release with [`ms_inspection_cache_free`].
#[no_mangle]
pub extern "C" fn ms_inspection_cache_new() -> *mut InspectionCache {
    Box::into_raw(Box::new(InspectionCache::new()))
}

/// Release a cache created by [`ms_inspection_cache_new`]; removes its private
/// temporary snapshot folder. Null is a no-op.
///
/// # Safety
/// Call once per cache pointer after all in-flight calls on it have returned.
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_free(cache: *mut InspectionCache) {
    if !cache.is_null() {
        drop(Box::from_raw(cache));
    }
}

/// Clear all cached entries, folder inventories, directory listings, movie
/// selections, and remove the private temporary snapshot folder.
///
/// # Safety
/// `cache` is null or a live pointer from [`ms_inspection_cache_new`].
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_clear(cache: *mut InspectionCache) {
    if let Some(c) = cache.as_ref() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.clear()));
    }
}

/// Synchronously remove the cache's private temporary snapshot folder without
/// acquiring the cache mutex (safe from any thread during app termination).
///
/// # Safety
/// `cache` is null or a live pointer from [`ms_inspection_cache_new`].
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_remove_folder(cache: *const InspectionCache) {
    if let Some(c) = cache.as_ref() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.remove_folder()));
    }
}

/// Return the cache's private temporary snapshot folder path as JSON
/// `{"folder": "..."}` (slot 0; release with [`crate::ffi::ms_core_free`]).
///
/// # Safety
/// `cache` is null or a live pointer from [`ms_inspection_cache_new`].
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_folder(
    cache: *const InspectionCache,
) -> *mut crate::ffi::Response {
    let value = match cache.as_ref() {
        Some(c) => json!({"folder": c.folder().to_string_lossy()}),
        None => json!({"error": "Rust bridge: missing inspection cache"}),
    };
    Box::into_raw(Box::new(crate::ffi::Response::json(value)))
}

/// Read lock-free telemetry counters into `out`. Returns `MS_OK` (0) or `MS_ERROR` (-1).
///
/// # Safety
/// `cache` is a live pointer from [`ms_inspection_cache_new`] and `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_stats(
    cache: *const InspectionCache,
    out: *mut MsInspectionCacheStats,
) -> i32 {
    let (Some(c), Some(dst)) = (cache.as_ref(), out.as_mut()) else {
        return MS_ERROR;
    };
    let s = c.stats();
    *dst = MsInspectionCacheStats {
        enumeration_count: s.enumeration_count,
        parse_count: s.parse_count,
        pair_validation_count: s.pair_validation_count,
        transfer_validation_count: s.transfer_validation_count,
        source_read_count: s.source_read_count,
        projection_hit_count: s.projection_hit_count,
    };
    MS_OK
}

/// Incrementally inspect sources using `cache`.
///
/// Request JSON:
/// `{"sources": [path | {"path": ..., "dir": bool}], "direction": "to-apple" | ...,
///   "stream_only": bool (optional), "messages": bool (optional)}`.
///
/// Reply JSON (slot 0, freed with [`crate::ffi::ms_core_free`]):
/// `{"count": N}` when `stream_only` is true, else `{"rows": [...], "count": N}`,
/// or `{"error": ..., "error_kind": ..., "error_message": ...}`.
///
/// # Safety
/// `cache` is a live pointer from [`ms_inspection_cache_new`]. `native` is null
/// or points to a table valid for the duration of the call. `request` points to
/// `len` readable bytes. `token` is null or a live pointer from [`ms_stop_new`].
#[no_mangle]
pub unsafe extern "C" fn ms_inspection_cache_rows(
    cache: *mut InspectionCache,
    native: *const MsNative,
    request: *const u8,
    len: usize,
    token: *const StopToken,
) -> *mut crate::ffi::Response {
    run_json_cabi(request, len, |req| {
        let Some(cache) = cache.as_ref() else {
            return Err(Error::new("Rust bridge: missing inspection cache"));
        };
        let sources: Vec<Url> = req["sources"]
            .as_array()
            .map(|a| a.iter().filter_map(Url::from_json).collect())
            .unwrap_or_default();
        let direction = req["direction"].as_str().unwrap_or("to-apple");
        let stream_only = req["stream_only"].as_bool().unwrap_or(false);
        let annotate_messages = req["messages"] == true;
        let own = StopToken::new();
        let token = token.as_ref().unwrap_or(&own);

        let (rows, count) = if native.is_null() {
            cache.scan_rows(
                &crate::platform::SystemNative,
                &request::NoEvents,
                token,
                &sources,
                direction,
                stream_only,
            )?
        } else {
            let host = Host(native, annotate_messages);
            cache.scan_rows(&host, &host, token, &sources, direction, stream_only)?
        };

        Ok(if stream_only {
            json!({"count": count})
        } else {
            json!({
                "rows": rows.iter().map(row_json).collect::<Vec<_>>(),
                "count": count,
            })
        })
    })
}

unsafe fn run_json_cabi<F>(request: *const u8, len: usize, f: F) -> *mut crate::ffi::Response
where
    F: FnOnce(&Value) -> Result<Value>,
{
    run_json_cabi_raw(request, len, true, f)
}

unsafe fn run_json_cabi_raw<F>(
    request: *const u8,
    len: usize,
    annotate: bool,
    f: F,
) -> *mut crate::ffi::Response
where
    F: FnOnce(&Value) -> Result<Value>,
{
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Value> {
        if len > isize::MAX as usize || (request.is_null() && len != 0) {
            return Err(Error::new("Rust bridge: invalid input buffer"));
        }
        let bytes = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(request, len)
        };
        let req: Value =
            serde_json::from_slice(bytes).map_err(|_| Error::new("Missing request"))?;
        let mut reply = f(&req)?;
        if annotate && req["messages"] == true {
            crate::messages::annotate(&mut reply);
        }
        Ok(reply)
    }));
    let value = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            json!({"error": e.0, "error_kind": e.kind().code(), "error_message": crate::messages::encode(&e.0)})
        }
        Err(_) => json!({"error": "Rust core panic; request rejected"}),
    };
    Box::into_raw(Box::new(crate::ffi::Response::json(value)))
}

/// Run one delivery-store request (JSON, see `engine::delivery_store`).
///
/// # Safety
/// `request` points to `len` readable bytes (null only when `len` is 0).
/// `token` is null or a live token from [`ms_stop_new`]. The response is
/// owned by the caller and released with [`crate::ffi::ms_core_free`].
#[no_mangle]
pub unsafe extern "C" fn ms_delivery_store_call(
    request: *const u8,
    len: usize,
    token: *const StopToken,
) -> *mut crate::ffi::Response {
    run_json_cabi(request, len, |req| {
        let own = StopToken::new();
        let token = token.as_ref().unwrap_or(&own);
        crate::engine::delivery_store::handle_request(token, req)
    })
}

/// Run one workspace state-machine request (JSON, see `engine::workspace_state`).
///
/// # Safety
/// `request` points to `len` readable bytes (null only when `len` is 0).
/// The response is owned by the caller and released with [`crate::ffi::ms_core_free`].
#[no_mangle]
pub unsafe extern "C" fn ms_workspace_call(
    request: *const u8,
    len: usize,
) -> *mut crate::ffi::Response {
    run_json_cabi(request, len, crate::engine::workspace_state::handle_request)
}

/// Create a stateful workspace session holding scanned items and burst groups.
/// Release with [`ms_workspace_session_free`].
#[no_mangle]
pub extern "C" fn ms_workspace_session_new() -> *mut WorkspaceSession {
    Box::into_raw(Box::new(WorkspaceSession::new()))
}

/// Release a workspace session created by [`ms_workspace_session_new`]. Null is a no-op.
///
/// # Safety
/// Call once per session pointer after all in-flight calls on it have returned.
#[no_mangle]
pub unsafe extern "C" fn ms_workspace_session_free(session: *mut WorkspaceSession) {
    if !session.is_null() {
        drop(Box::from_raw(session));
    }
}

/// Run one stateful workspace session request (`sync_items`, incremental `plan`, etc.).
///
/// # Safety
/// `session` is a live pointer from [`ms_workspace_session_new`].
/// `request` points to `len` readable bytes (null only when `len` is 0).
/// The response is owned by the caller and released with [`crate::ffi::ms_core_free`].
#[no_mangle]
pub unsafe extern "C" fn ms_workspace_session_call(
    session: *mut WorkspaceSession,
    request: *const u8,
    len: usize,
) -> *mut crate::ffi::Response {
    run_json_cabi(request, len, |req| {
        let Some(session) = session.as_ref() else {
            return Err(Error::new("Rust bridge: missing workspace session"));
        };
        session.handle_request(req)
    })
}
