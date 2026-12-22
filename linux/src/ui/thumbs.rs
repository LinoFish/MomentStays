//! Thumbnails: decoded off the main thread with GdkPixbuf (runtime library),
//! keyed by `(path, SourceVersion signature)` so in-place edits reload cleanly.
//! Falls back to the core's `libheif` codec backend for HEIC/HEIF photos when
//! GdkPixbuf has no loader installed.

use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

const SIZE: i32 = 320;
const PARALLEL: usize = 3;

/// Called with each finished thumbnail.
pub type ThumbCallback = dyn Fn(&Path, &str, &gdk::Texture);
type Listener = Weak<ThumbCallback>;
type CacheKey = (PathBuf, String);

#[derive(Default)]
pub struct Thumbnails {
    cache: RefCell<HashMap<CacheKey, gdk::Texture>>,
    failed: RefCell<HashSet<CacheKey>>,
    queued: RefCell<VecDeque<CacheKey>>,
    pending: RefCell<HashSet<CacheKey>>,
    running: Cell<usize>,
    listeners: RefCell<Vec<Listener>>,
}

struct Decoded {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

fn from_pixbuf(pixbuf: gdk_pixbuf::Pixbuf) -> Decoded {
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    Decoded {
        bytes: pixbuf.read_pixel_bytes(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride() as usize,
        alpha: pixbuf.has_alpha(),
    }
}

fn decode_heif_fallback(path: &Path, size: i32) -> Option<Decoded> {
    if !crate::config::NATIVE_CODECS {
        return None;
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "heic" | "heif") {
        return None;
    }
    use momentstays_core::engine::Native;
    let jpeg = momentstays_core::platform::SystemNative
        .reencode_jpeg(path, 0.78)
        .ok()?;
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(jpeg));
    let pixbuf =
        gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, size, size, true, gio::Cancellable::NONE)
            .ok()?;
    Some(from_pixbuf(pixbuf))
}

fn decode(path: &Path, size: i32) -> Option<Decoded> {
    if let Ok(pixbuf) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, size, size, true) {
        return Some(from_pixbuf(pixbuf));
    }
    decode_heif_fallback(path, size)
}

fn texture(d: Decoded) -> gdk::Texture {
    let format = if d.alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(d.width, d.height, format, &d.bytes, d.stride).upcast()
}

pub fn jpeg_bytes_to_texture(bytes: Vec<u8>) -> Option<gdk::Texture> {
    let gbytes = glib::Bytes::from_owned(bytes);
    gdk::Texture::from_bytes(&gbytes).ok()
}

impl Thumbnails {
    pub fn cached(&self, path: &Path, revision: &str) -> Option<gdk::Texture> {
        self.cache
            .borrow()
            .get(&(path.to_path_buf(), revision.to_string()))
            .cloned()
    }

    /// Called with each finished thumbnail while `listener` is alive.
    pub fn listen(&self, listener: &Rc<ThumbCallback>) {
        let mut listeners = self.listeners.borrow_mut();
        listeners.retain(|l| l.strong_count() > 0);
        listeners.push(Rc::downgrade(listener));
    }

    /// Ask for a thumbnail; listeners hear about it when it is ready.
    pub fn request(self: &Rc<Self>, path: &Path, revision: &str) {
        let key = (path.to_path_buf(), revision.to_string());
        if self.cache.borrow().contains_key(&key)
            || self.failed.borrow().contains(&key)
            || !self.pending.borrow_mut().insert(key.clone())
        {
            return;
        }
        self.queued.borrow_mut().push_back(key);
        self.pump();
    }

    fn pump(self: &Rc<Self>) {
        while self.running.get() < PARALLEL {
            let Some(key) = self.queued.borrow_mut().pop_front() else {
                return;
            };
            self.running.set(self.running.get() + 1);
            let this = self.clone();
            glib::spawn_future_local(async move {
                let p = key.0.clone();
                let decoded = gio::spawn_blocking(move || decode(&p, SIZE))
                    .await
                    .ok()
                    .flatten();
                this.running.set(this.running.get() - 1);
                this.pending.borrow_mut().remove(&key);
                match decoded {
                    Some(d) => {
                        let tex = texture(d);
                        this.cache.borrow_mut().insert(key.clone(), tex.clone());
                        let listeners: Vec<_> = this
                            .listeners
                            .borrow()
                            .iter()
                            .filter_map(Weak::upgrade)
                            .collect();
                        for l in listeners {
                            l(&key.0, &key.1, &tex);
                        }
                    }
                    None => {
                        this.failed.borrow_mut().insert(key);
                    }
                }
                this.pump();
            });
        }
    }
}

/// A larger preview for the inspector (decoded off the main thread).
pub async fn preview(path: PathBuf) -> Option<gdk::Texture> {
    gio::spawn_blocking(move || decode(&path, 720))
        .await
        .ok()
        .flatten()
        .map(texture)
}
