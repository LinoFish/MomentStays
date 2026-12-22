//! Read-only interactive motion preview for the inspector and cover editor
//! (macOS `PhotoMotionPreview` / `MotionPreviewSession`).
//!
//! Extracts the clip into a private temp directory, reads exact sample timing
//! from `momentstays_core::engine::decisions::track_info`, and scrubs frames
//! off the main thread via `SystemNative::frame_jpeg` (GStreamer system plugins).

use super::thumbs;
use crate::config::NATIVE_CODECS;
use crate::engine;
use crate::i18n::{core_field_opt, fill, gettext};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use momentstays_core::engine::decisions::track_info;
use momentstays_core::engine::{Native, StopToken};
use momentstays_core::platform::SystemNative;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug)]
struct SamplePoint {
    rel_time: f64,
    media_time: f64,
}

#[derive(Clone, Debug)]
pub struct PreviewCandidate {
    pub index: i64,
    pub timestamp_us: i64,
    pub time: Option<f64>,
    pub issue: Option<String>,
}

struct PreparedSession {
    movie: PathBuf,
    _temp: Option<TempDir>,
    duration: f64,
    cover_time: Option<f64>,
    cover_issue: Option<String>,
    samples: Vec<SamplePoint>,
    candidates: Vec<PreviewCandidate>,
    candidate_issue: Option<String>,
}

impl PreparedSession {
    fn sample_at(&self, fraction: f64) -> Option<&SamplePoint> {
        if self.samples.is_empty() || self.duration <= 0.0 {
            return None;
        }
        let target = fraction.clamp(0.0, 1.0) * self.duration;
        let idx = self.samples.partition_point(|s| s.rel_time <= target);
        Some(&self.samples[idx.saturating_sub(1)])
    }
}

fn prepare_session(
    source: PathBuf,
    direction: String,
    time_domain: String,
    token: Arc<StopToken>,
) -> Result<PreparedSession, String> {
    if token.is_cancelled() {
        return Err(gettext("Preview cancelled"));
    }
    let temp_dir = glib::tmp_dir().join(format!(
        "momentstays-preview-{}-{}",
        std::process::id(),
        glib::random_int()
    ));
    std::fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
    let temp = TempDir(temp_dir.clone());
    let movie = if direction == "to-android" {
        let pair = engine::run(
            &json!({
                "mode": "android-pair",
                "input": source,
                "time_domain": time_domain,
            }),
            Arc::default(),
            token.clone(),
        )?;
        PathBuf::from(pair["movie"].as_str().unwrap_or(""))
    } else {
        let out_movie = temp_dir.join("source.mp4");
        if direction == "to-apple" {
            engine::run(
                &json!({
                    "mode": "extract-to-apple",
                    "input": source,
                    "output": out_movie,
                }),
                Arc::default(),
                token.clone(),
            )?;
        } else {
            let data = std::fs::read(&source).map_err(|e| e.to_string())?;
            let photo = momentstays_core::format::parse(&data)
                .map_err(|e| crate::i18n::core_error(&e.to_string()))?;
            std::fs::write(&out_movie, photo.video(&data)).map_err(|e| e.to_string())?;
        }
        out_movie
    };
    if token.is_cancelled() {
        return Err(gettext("Preview cancelled"));
    }

    let movie_bytes = std::fs::read(&movie).map_err(|e| e.to_string())?;
    let tracks = track_info::track_info(&movie_bytes)
        .map_err(|e| crate::i18n::core_error(&e.to_string()))?;
    let Some(video_info) = tracks.iter().find(|t| t.handler == "vide") else {
        return Err(gettext("No previewable video track"));
    };
    let pts_scale = video_info.presented_timescale.max(1) as f64;
    let media_scale = video_info.timescale.max(1) as f64;
    let mut visible: Vec<(f64, f64, f64)> = video_info
        .presented_pts
        .iter()
        .zip(&video_info.media_pts)
        .zip(&video_info.durations)
        .filter_map(|((p, m), d)| {
            let p = (*p)?;
            Some((
                p as f64 / pts_scale,
                *m as f64 / media_scale,
                *d as f64 / media_scale,
            ))
        })
        .collect();
    visible.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (Some(first), Some(last)) = (visible.first(), visible.last()) else {
        return Err(gettext("The video has no previewable frames"));
    };
    let mut last_dur = last.2;
    if !last_dur.is_finite() || last_dur <= 0.0 {
        if visible.len() > 1 {
            last_dur = (last.0 - visible[visible.len() - 2].0).max(0.0);
        } else {
            return Err(gettext("Could not determine preview frame duration"));
        }
    }
    let start = first.0;
    let duration = (last.0 + last_dur - start).max(0.0);
    if !duration.is_finite() || duration <= 0.0 {
        return Err(gettext("Invalid video duration; preview unavailable"));
    }
    let samples: Vec<SamplePoint> = visible
        .into_iter()
        .filter_map(|(p, m, _)| {
            let rel = p - start;
            (rel.is_finite() && rel >= -0.000_002 && rel < duration).then_some(SamplePoint {
                rel_time: rel.max(0.0),
                media_time: m,
            })
        })
        .collect();
    if samples.is_empty() {
        return Err(gettext("The video has no previewable frames"));
    }

    let resolved = engine::run(
        &json!({
            "mode": "preview-cover",
            "input": source,
            "direction": direction,
            "time_domain": time_domain,
        }),
        Arc::default(),
        token,
    )?;
    let cover_issue = resolved
        .get("cover")
        .and_then(|c| core_field_opt(c, "issue"));
    let cover_time = resolved["cover"]["presented_us"]
        .as_f64()
        .map(|us| (us / 1e6 - start).max(0.0));
    let candidate_issue = core_field_opt(&resolved, "candidate_issue");
    let candidates = resolved["candidates"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    let index = c["index"].as_i64()?;
                    let timestamp_us = c["timestamp_us"].as_i64()?;
                    let time = c["presented_us"]
                        .as_f64()
                        .map(|us| (us / 1e6 - start).max(0.0));
                    let issue = core_field_opt(c, "issue");
                    Some(PreviewCandidate {
                        index,
                        timestamp_us,
                        time,
                        issue,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(PreparedSession {
        movie,
        _temp: Some(temp),
        duration,
        cover_time,
        cover_issue,
        samples,
        candidates,
        candidate_issue,
    })
}

fn decode_candidate_texture(source: PathBuf, index: i64) -> Option<gdk::Texture> {
    let folder = glib::tmp_dir().join(format!(
        "momentstays-cand-{}-{}",
        std::process::id(),
        glib::random_int()
    ));
    let _guard = TempDir(folder.clone());
    let token = Arc::new(StopToken::new());
    engine::run(
        &json!({
            "mode": "cover-candidates",
            "inputs": [source],
            "output": folder,
            "index": index,
        }),
        Arc::default(),
        token,
    )
    .ok()?;
    let jpg = folder.join("candidate.jpg");
    let bytes = std::fs::read(jpg).ok()?;
    thumbs::jpeg_bytes_to_texture(bytes)
}

#[derive(Clone)]
pub struct MotionPreview {
    pub root: gtk::Box,
    picture: gtk::Picture,
    type_pill: gtk::Label,
    time_pill: gtk::Label,
    timeline_box: gtk::Box,
    timeline: gtk::DrawingArea,
    cover_label: gtk::Label,
    duration_label: gtk::Label,
    candidates_bar: gtk::Box,
    status_label: gtk::Label,
    state: Rc<PreviewState>,
}

type ChooseCoverCb = Rc<dyn Fn(Option<i64>)>;

struct PreviewState {
    key: RefCell<String>,
    source: RefCell<PathBuf>,
    direction: RefCell<String>,
    generation: Cell<u64>,
    token: RefCell<Option<Arc<StopToken>>>,
    session: RefCell<Option<Arc<PreparedSession>>>,
    still_tex: RefCell<Option<gdk::Texture>>,
    candidate_tex: RefCell<Option<gdk::Texture>>,
    scrub_tex: RefCell<Option<gdk::Texture>>,
    hover_fraction: Cell<Option<f64>>,
    selected_cover: Cell<Option<i64>>,
    rendering: Cell<bool>,
    pending_fraction: Cell<Option<f64>>,
    choose_cover_cb: RefCell<Option<ChooseCoverCb>>,
}

impl MotionPreview {
    pub fn new(height: i32) -> MotionPreview {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .height_request(height)
            .build();
        let type_pill = gtk::Label::new(Some(&gettext("Motion Photo")));
        type_pill.add_css_class("osd");
        type_pill.add_css_class("caption");
        type_pill.add_css_class("media-pill");
        type_pill.set_margin_start(8);
        type_pill.set_margin_top(8);
        type_pill.set_halign(gtk::Align::Start);
        type_pill.set_valign(gtk::Align::Start);

        let time_pill = gtk::Label::new(None);
        time_pill.add_css_class("osd");
        time_pill.add_css_class("caption");
        time_pill.add_css_class("media-pill");
        time_pill.add_css_class("numeric");
        time_pill.set_margin_end(8);
        time_pill.set_margin_top(8);
        time_pill.set_halign(gtk::Align::End);
        time_pill.set_valign(gtk::Align::Start);
        time_pill.set_visible(false);

        let overlay = gtk::Overlay::builder()
            .child(&picture)
            .overflow(gtk::Overflow::Hidden)
            .build();
        overlay.add_overlay(&type_pill);
        overlay.add_overlay(&time_pill);

        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("inspector-card");
        frame.add_css_class("media-stage");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.append(&overlay);

        let timeline = gtk::DrawingArea::builder()
            .content_height(24)
            .hexpand(true)
            .focusable(true)
            .build();
        timeline.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Original motion photo timeline",
        ))]);

        let cover_label = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        cover_label.add_css_class("caption");
        cover_label.add_css_class("dim-label");
        cover_label.add_css_class("numeric");

        let duration_label = gtk::Label::builder().xalign(1.0).build();
        duration_label.add_css_class("caption");
        duration_label.add_css_class("dim-label");
        duration_label.add_css_class("numeric");

        let times_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        times_row.append(&cover_label);
        times_row.append(&duration_label);

        let candidates_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        candidates_bar.set_margin_top(2);
        let candidates_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&candidates_bar)
            .build();

        let status_label = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        status_label.add_css_class("caption");
        status_label.add_css_class("dim-label");

        let timeline_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        timeline_box.set_margin_start(10);
        timeline_box.set_margin_end(10);
        timeline_box.set_margin_top(6);
        timeline_box.set_margin_bottom(8);
        timeline_box.append(&timeline);
        timeline_box.append(&times_row);
        timeline_box.append(&candidates_scroll);
        timeline_box.append(&status_label);

        let timeline_sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        timeline_box
            .bind_property("visible", &timeline_sep, "visible")
            .sync_create()
            .build();
        frame.append(&timeline_sep);
        frame.append(&timeline_box);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&frame);

        let state = Rc::new(PreviewState {
            key: RefCell::new(String::new()),
            source: RefCell::new(PathBuf::new()),
            direction: RefCell::new(String::new()),
            generation: Cell::new(0),
            token: RefCell::new(None),
            session: RefCell::new(None),
            still_tex: RefCell::new(None),
            candidate_tex: RefCell::new(None),
            scrub_tex: RefCell::new(None),
            hover_fraction: Cell::new(None),
            selected_cover: Cell::new(None),
            rendering: Cell::new(false),
            pending_fraction: Cell::new(None),
            choose_cover_cb: RefCell::new(None),
        });

        let preview = MotionPreview {
            root,
            picture,
            type_pill,
            time_pill,
            timeline_box,
            timeline,
            cover_label,
            duration_label,
            candidates_bar,
            status_label,
            state,
        };
        preview.connect_timeline();
        preview
    }

    pub fn set_on_choose_cover(&self, cb: impl Fn(Option<i64>) + 'static) {
        *self.state.choose_cover_cb.borrow_mut() = Some(Rc::new(cb));
    }

    fn connect_timeline(&self) {
        let st = self.state.clone();
        self.timeline.set_draw_func(move |_, cr, width, height| {
            let w = width as f64;
            let h = height as f64;
            let cy = h / 2.0;
            let dark = adw::StyleManager::default().is_dark();
            let (ar, ag, ab) = if dark {
                (0.957, 0.722, 0.376) // #F4B860
            } else {
                (0.941, 0.643, 0.235) // #F0A43C
            };
            // Track bar.
            cr.set_source_rgba(0.5, 0.5, 0.5, 0.32);
            cr.set_line_width(4.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.move_to(6.0, cy);
            cr.line_to((w - 6.0).max(6.0), cy);
            let _ = cr.stroke();

            if let Some(session) = st.session.borrow().as_ref() {
                if session.duration > 0.0 {
                    let span = (w - 12.0).max(1.0);
                    let x_of = |t: f64| 6.0 + (t / session.duration).clamp(0.0, 1.0) * span;
                    // Candidate ticks.
                    cr.set_source_rgba(0.5, 0.5, 0.5, 0.65);
                    for c in &session.candidates {
                        if let Some(t) = c.time {
                            let cx = x_of(t);
                            cr.arc(cx, cy, 3.0, 0.0, std::f64::consts::TAU);
                            let _ = cr.fill();
                        }
                    }
                    // Active cover bar.
                    let active_cover = st
                        .selected_cover
                        .get()
                        .and_then(|idx| {
                            session
                                .candidates
                                .iter()
                                .find(|c| c.index == idx)
                                .and_then(|c| c.time)
                        })
                        .or(session.cover_time);
                    if let Some(ct) = active_cover {
                        let cx = x_of(ct);
                        cr.set_source_rgba(ar, ag, ab, 1.0);
                        cr.set_line_width(3.0);
                        cr.move_to(cx, (cy - 7.0).max(1.0));
                        cr.line_to(cx, (cy + 7.0).min(h - 1.0));
                        let _ = cr.stroke();
                    }
                    // Scrub indicator dot.
                    if let Some(frac) = st.hover_fraction.get() {
                        let sx = 6.0 + frac.clamp(0.0, 1.0) * span;
                        cr.set_source_rgba(ar, ag, ab, 1.0);
                        cr.arc(sx, cy, 5.5, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    }
                }
            }
        });

        let motion = gtk::EventControllerMotion::new();
        let p = self.clone();
        motion.connect_motion(move |_, x, _| {
            let w = p.timeline.width().max(1) as f64;
            p.hover(Some(((x - 6.0) / (w - 12.0).max(1.0)).clamp(0.0, 1.0)));
        });
        let p = self.clone();
        motion.connect_leave(move |_| p.hover(None));
        self.timeline.add_controller(motion);

        let drag = gtk::GestureDrag::new();
        let start_x = Rc::new(Cell::new(0.0));
        let p = self.clone();
        let sx_begin = start_x.clone();
        drag.connect_drag_begin(move |_, x, _| {
            sx_begin.set(x);
            let w = p.timeline.width().max(1) as f64;
            p.hover(Some(((x - 6.0) / (w - 12.0).max(1.0)).clamp(0.0, 1.0)));
        });
        let p = self.clone();
        let sx = start_x;
        drag.connect_drag_update(move |_, dx, _| {
            let w = p.timeline.width().max(1) as f64;
            let x = sx.get() + dx;
            p.hover(Some(((x - 6.0) / (w - 12.0).max(1.0)).clamp(0.0, 1.0)));
        });
        self.timeline.add_controller(drag);

        let key = gtk::EventControllerKey::new();
        let p = self.clone();
        key.connect_key_pressed(move |_, k, _, _| {
            let delta = if k == gdk::Key::Left {
                -0.05
            } else if k == gdk::Key::Right {
                0.05
            } else {
                return glib::Propagation::Proceed;
            };
            let current = p.state.hover_fraction.get().unwrap_or_else(|| {
                p.state
                    .session
                    .borrow()
                    .as_ref()
                    .and_then(|s| s.cover_time.map(|t| t / s.duration.max(0.001)))
                    .unwrap_or(0.0)
            });
            p.hover(Some((current + delta).clamp(0.0, 1.0)));
            glib::Propagation::Stop
        });
        self.timeline.add_controller(key);
    }

    pub fn cancel(&self) {
        self.state
            .generation
            .set(self.state.generation.get().wrapping_add(1));
        if let Some(t) = self.state.token.borrow_mut().take() {
            t.cancel();
        }
        *self.state.session.borrow_mut() = None;
        *self.state.candidate_tex.borrow_mut() = None;
        *self.state.scrub_tex.borrow_mut() = None;
        self.state.hover_fraction.set(None);
        self.state.rendering.set(false);
        self.state.pending_fraction.set(None);
        self.time_pill.set_visible(false);
        self.timeline.queue_draw();
    }

    pub fn set_still_texture(&self, tex: Option<&gdk::Texture>) {
        *self.state.still_tex.borrow_mut() = tex.cloned();
        self.update_displayed_texture();
    }

    fn update_displayed_texture(&self) {
        if let Some(t) = self.state.scrub_tex.borrow().as_ref() {
            self.picture.set_paintable(Some(t));
        } else if let Some(t) = self.state.candidate_tex.borrow().as_ref() {
            self.picture.set_paintable(Some(t));
        } else {
            self.picture
                .set_paintable(self.state.still_tex.borrow().as_ref());
        }
    }

    pub fn show_static(&self, label: &str, still: Option<&gdk::Texture>) {
        self.cancel();
        self.state.key.borrow_mut().clear();
        self.type_pill.set_label(label);
        self.timeline_box.set_visible(false);
        self.set_still_texture(still);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_motion(
        &self,
        source: PathBuf,
        revision: &str,
        direction: &str,
        still: Option<&gdk::Texture>,
        selected_cover: Option<i64>,
        allows_cover_selection: bool,
    ) {
        self.type_pill.set_label(&gettext("Motion Photo"));
        self.set_still_texture(still);
        self.timeline_box.set_visible(true);
        let key = format!("{source:?}|{direction}|{revision}");
        if *self.state.key.borrow() == key {
            if self.state.selected_cover.get() != selected_cover {
                self.state.selected_cover.set(selected_cover);
                self.load_selected_candidate();
                self.rebuild_candidates(allows_cover_selection);
                self.timeline.queue_draw();
            }
            return;
        }
        self.cancel();
        *self.state.key.borrow_mut() = key;
        *self.state.source.borrow_mut() = source.clone();
        *self.state.direction.borrow_mut() = direction.to_string();
        self.state.selected_cover.set(selected_cover);
        self.cover_label.set_label(&gettext("Reading video…"));
        self.duration_label.set_label("");
        self.status_label.set_label("");
        while let Some(c) = self.candidates_bar.first_child() {
            self.candidates_bar.remove(&c);
        }

        if !NATIVE_CODECS {
            self.cover_label
                .set_label(&gettext("Video preview unavailable"));
            return;
        }
        let gen = self.state.generation.get();
        let token = Arc::new(StopToken::new());
        *self.state.token.borrow_mut() = Some(token.clone());
        let dir = direction.to_string();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || prepare_session(source, dir, "auto".into(), token))
                    .await
                    .unwrap_or_else(|_| Err(gettext("Video preview unavailable")));
            if this.state.generation.get() != gen {
                return;
            }
            this.state.token.borrow_mut().take();
            match result {
                Ok(session) => {
                    let duration = session.duration;
                    let cover_text = match session.cover_time {
                        Some(ct) => fill(
                            &gettext("Cover {seconds} s"),
                            &[("seconds", &format!("{ct:.2}"))],
                        ),
                        None => gettext("Cover position unavailable"),
                    };
                    let status_text = session
                        .candidate_issue
                        .clone()
                        .or_else(|| session.cover_issue.clone())
                        .unwrap_or_else(|| {
                            if this.state.direction.borrow().as_str() == "to-apple" {
                                if session.candidates.is_empty() {
                                    gettext("No other high-resolution covers found")
                                } else {
                                    gettext("Changing the cover does not affect the motion video")
                                }
                            } else {
                                gettext("Move pointer to preview; amber bar marks the cover")
                            }
                        });
                    *this.state.session.borrow_mut() = Some(Arc::new(session));
                    this.cover_label.set_label(&cover_text);
                    this.duration_label.set_label(&format!("{duration:.2} s"));
                    this.status_label.set_label(&status_text);
                    this.rebuild_candidates(allows_cover_selection);
                    this.load_selected_candidate();
                    this.timeline.queue_draw();
                }
                Err(err) => {
                    this.cover_label
                        .set_label(&gettext("Video preview unavailable"));
                    this.status_label.set_label(&err);
                }
            }
        });
    }

    fn rebuild_candidates(&self, allows_cover_selection: bool) {
        while let Some(c) = self.candidates_bar.first_child() {
            self.candidates_bar.remove(&c);
        }
        if self.state.direction.borrow().as_str() != "to-apple" {
            self.candidates_bar.set_visible(false);
            return;
        }
        let candidates = self
            .state
            .session
            .borrow()
            .as_ref()
            .map(|s| s.candidates.clone())
            .unwrap_or_default();
        if candidates.is_empty() {
            self.candidates_bar.set_visible(false);
            return;
        }
        self.candidates_bar.set_visible(true);
        let selected = self.state.selected_cover.get();
        let make_pill = |label: String, choice: Option<i64>, enabled: bool, tip: Option<String>| {
            let b = gtk::ToggleButton::with_label(&label);
            b.add_css_class("caption");
            b.set_active(selected == choice);
            b.set_sensitive(allows_cover_selection && enabled);
            if let Some(t) = tip {
                b.set_tooltip_text(Some(&t));
            }
            let p = self.clone();
            b.connect_toggled(move |btn| {
                if !btn.is_active() {
                    return;
                }
                if p.state.selected_cover.get() == choice {
                    return;
                }
                p.state.selected_cover.set(choice);
                p.load_selected_candidate();
                p.timeline.queue_draw();
                if let Some(cb) = p.state.choose_cover_cb.borrow().clone() {
                    cb(choice);
                }
            });
            b
        };
        let orig = make_pill(
            gettext("Original"),
            None,
            true,
            Some(gettext("Source cover")),
        );
        self.candidates_bar.append(&orig);
        for c in &candidates {
            let title = fill(
                &gettext("HD {index}"),
                &[("index", &(c.index + 1).to_string())],
            );
            let tip = c.issue.clone().unwrap_or_else(|| {
                fill(
                    &gettext("Cover {seconds} s"),
                    &[("seconds", &format!("{:.3}", c.timestamp_us as f64 / 1e6))],
                )
            });
            let pill = make_pill(title, Some(c.index), c.issue.is_none(), Some(tip));
            pill.set_group(Some(&orig));
            self.candidates_bar.append(&pill);
        }
    }

    fn load_selected_candidate(&self) {
        let choice = self.state.selected_cover.get();
        let Some(index) = choice else {
            *self.state.candidate_tex.borrow_mut() = None;
            self.update_displayed_texture();
            return;
        };
        let source = self.state.source.borrow().clone();
        let gen = self.state.generation.get();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let tex = gio::spawn_blocking(move || decode_candidate_texture(source, index))
                .await
                .ok()
                .flatten();
            if this.state.generation.get() != gen || this.state.selected_cover.get() != Some(index)
            {
                return;
            }
            *this.state.candidate_tex.borrow_mut() = tex;
            this.update_displayed_texture();
        });
    }

    fn hover(&self, fraction: Option<f64>) {
        self.state.hover_fraction.set(fraction);
        self.timeline.queue_draw();
        let Some(frac) = fraction else {
            self.state.pending_fraction.set(None);
            *self.state.scrub_tex.borrow_mut() = None;
            self.time_pill.set_visible(false);
            self.update_displayed_texture();
            return;
        };
        if !NATIVE_CODECS || self.state.session.borrow().is_none() {
            return;
        }
        if self.state.rendering.get() {
            self.state.pending_fraction.set(Some(frac));
            return;
        }
        self.render_frame(frac);
    }

    fn render_frame(&self, fraction: f64) {
        let Some(session) = self.state.session.borrow().clone() else {
            return;
        };
        let Some(sample) = session.sample_at(fraction).cloned() else {
            return;
        };
        let gen = self.state.generation.get();
        self.state.rendering.set(true);
        self.state.pending_fraction.set(None);
        let movie = session.movie.clone();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let decoded = gio::spawn_blocking(move || {
                SystemNative
                    .frame_jpeg(&movie, 0, sample.media_time)
                    .ok()
                    .map(|(bytes, _, _)| bytes)
            })
            .await
            .ok()
            .flatten();
            this.state.rendering.set(false);
            if this.state.generation.get() != gen {
                return;
            }
            if let Some(next) = this.state.pending_fraction.take() {
                this.render_frame(next);
            }
            if this.state.hover_fraction.get().is_none() {
                return;
            }
            if let Some(bytes) = decoded {
                if let Some(tex) = thumbs::jpeg_bytes_to_texture(bytes) {
                    *this.state.scrub_tex.borrow_mut() = Some(tex);
                    this.time_pill.set_label(&fill(
                        &gettext("Preview {seconds} s"),
                        &[("seconds", &format!("{:.2}", sample.rel_time))],
                    ));
                    this.time_pill.set_visible(true);
                    this.update_displayed_texture();
                }
            }
        });
    }
}
