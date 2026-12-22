//! Choose Cover… (macOS cover editor) and legacy Huawei manual main-frame
//! selector (`ManualMainFrameEditor`).

use super::thumbs;
use super::Shared;
use crate::config::NATIVE_CODECS;
use crate::engine;
use crate::i18n::{core_field, fill, gettext};
use crate::model::queue::{format_manual_signature, PhotoItem};
use crate::model::settings::{ExportMode, VideoTrack};
use adw::prelude::*;
use gtk::{gio, glib};
use momentstays_core::engine::scanrow::SourceVersion;
use momentstays_core::engine::{Native, StopToken};
use momentstays_core::platform::SystemNative;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const MAX: usize = 12;

struct Candidate {
    index: i64,
    seconds: f64,
    image: Option<Vec<u8>>,
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn load_candidates(source: PathBuf, folder: PathBuf) -> Result<Vec<Candidate>, String> {
    let token = Arc::new(StopToken::new());
    let list = engine::run(
        &json!({"mode": "cover-candidates", "inputs": [source], "output": folder}),
        Arc::default(),
        token.clone(),
    )?;
    let mut out = Vec::new();
    for c in list["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX)
    {
        let Some(index) = c["index"].as_i64() else {
            continue;
        };
        let dir = folder.join(index.to_string());
        let image = engine::run(
            &json!({"mode": "cover-candidates", "inputs": [source], "output": dir, "index": index}),
            Arc::default(),
            token.clone(),
        )
        .ok()
        .and_then(|_| std::fs::read(dir.join("candidate.jpg")).ok());
        out.push(Candidate {
            index,
            seconds: c["timestamp_us"].as_f64().unwrap_or(0.0) / 1_000_000.0,
            image,
        });
    }
    Ok(out)
}

pub fn present(app: &Shared, index: usize) {
    if app.busy() {
        return;
    }
    let Some(item) = app.queue.borrow().get(index).cloned() else {
        return;
    };
    if item.requires_manual_frame {
        present_manual_frame(app, item);
    } else {
        present_candidates(app, item);
    }
}

fn present_candidates(app: &Shared, item: PhotoItem) {
    let key = item.id.clone();
    let expected_version = item.version;
    let dialog = adw::Dialog::builder()
        .title(gettext("Choose Cover"))
        .content_width(620)
        .content_height(520)
        .build();
    let header = adw::HeaderBar::new();
    let done = gtk::Button::with_label(&gettext("Done"));
    done.add_css_class("suggested-action");
    header.pack_end(&done);
    let d = dialog.clone();
    done.connect_clicked(move |_| {
        d.close();
    });
    let name = gtk::Label::builder()
        .label(&item.name)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.0)
        .build();
    name.add_css_class("dim-label");
    let loading = adw::StatusPage::builder()
        .title(gettext("Reading high-resolution cover…"))
        .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
        .vexpand(true)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_start(20);
    content.set_margin_end(20);
    content.set_margin_top(12);
    content.set_margin_bottom(20);
    content.append(&name);
    content.append(&loading);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build(),
    ));
    dialog.set_child(Some(&view));
    dialog.present(Some(&app.w.window));

    let folder = glib::tmp_dir().join(format!(
        "momentstays-covers-{}-{}",
        std::process::id(),
        glib::random_int()
    ));
    let source = item.source.clone();
    let a = app.clone();
    glib::spawn_future_local(async move {
        let f = folder.clone();
        let result = gio::spawn_blocking(move || {
            let _guard = TempDir(f.clone());
            load_candidates(source, f)
        })
        .await
        .unwrap_or_else(|_| Err(gettext("No other high-resolution covers found")));
        content.remove(&loading);
        let candidates = match result {
            Ok(c) if !c.is_empty() => c,
            Ok(_) | Err(_) => {
                let empty = adw::StatusPage::builder()
                    .icon_name("image-missing-symbolic")
                    .title(gettext("No other high-resolution covers found"))
                    .vexpand(true)
                    .build();
                content.append(&empty);
                return;
            }
        };
        let current = a.settings.borrow().cover_selections.get(&key).copied();
        let wrap = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(12)
            .line_homogeneous(true)
            .build();
        let mut first: Option<gtk::ToggleButton> = None;
        let src_sig = item.manual_signature();
        let source_media: gtk::Widget = if let Some(tex) = a.thumbs.cached(&item.source, &src_sig) {
            let pic = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Cover)
                .paintable(&tex)
                .build();
            pic.upcast()
        } else {
            let ph = gtk::Image::from_icon_name("image-x-generic-symbolic");
            ph.set_pixel_size(36);
            ph.add_css_class("dim-label");
            ph.set_halign(gtk::Align::Center);
            ph.set_valign(gtk::Align::Center);
            ph.upcast()
        };
        let mut options: Vec<(Option<i64>, gtk::Widget, String)> =
            vec![(None, source_media, gettext("Source cover"))];
        for c in candidates {
            let picture = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Cover)
                .build();
            if let Some(bytes) = c.image {
                if let Some(t) = thumbs::jpeg_bytes_to_texture(bytes) {
                    picture.set_paintable(Some(&t));
                }
            }
            options.push((
                Some(c.index),
                picture.upcast(),
                fill(
                    &gettext("Cover {seconds} s"),
                    &[("seconds", &format!("{:.2}", c.seconds))],
                ),
            ));
        }
        for (index, media, caption) in options {
            let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
            stage.add_css_class("media-stage");
            stage.set_height_request(100);
            stage.set_overflow(gtk::Overflow::Hidden);
            media.set_hexpand(true);
            media.set_vexpand(true);
            stage.append(&media);
            let label = gtk::Label::builder()
                .label(&caption)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .margin_start(8)
                .margin_end(8)
                .margin_top(6)
                .margin_bottom(8)
                .build();
            label.add_css_class("caption");
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            b.append(&stage);
            b.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            b.append(&label);
            let toggle = gtk::ToggleButton::builder()
                .child(&b)
                .width_request(136)
                .build();
            toggle.add_css_class("cover-option-card");
            toggle.set_overflow(gtk::Overflow::Hidden);
            if let Some(f) = &first {
                toggle.set_group(Some(f));
            } else {
                first = Some(toggle.clone());
            }
            toggle.set_active(index == current);
            let a = a.clone();
            let key = key.clone();
            let src = item.source.clone();
            toggle.connect_toggled(move |t| {
                if !t.is_active() {
                    return;
                }
                if let Some(expected) = expected_version {
                    if SourceVersion::read(&src) != Some(expected) {
                        a.toast(&gettext(
                            "Sources changed. Scan again before selecting a cover",
                        ));
                        return;
                    }
                }
                select_cover(&a, &key, index);
                super::sync(&a);
            });
            wrap.append(&toggle);
        }
        content.append(&wrap);
        let note = gtk::Label::builder()
            .label(gettext("Changing the cover does not affect the motion video. New covers are JPEG and do not preserve the original cover's HDR."))
            .wrap(true)
            .xalign(0.0)
            .build();
        note.add_css_class("caption");
        note.add_css_class("dim-label");
        content.append(&note);
    });
}

pub fn select_cover(app: &Shared, key: &str, index: Option<i64>) {
    let mut req = json!({
        "op": "settings-transition",
        "action": "select_cover",
        "direction": app.settings.borrow().direction.engine(),
    });
    if let Some(i) = index {
        req["index"] = json!(i);
    }
    let Ok(reply) = engine::workspace_call(&req) else {
        return;
    };
    if reply["allowed"] != true {
        return;
    }
    let set_primary = reply["set_track_primary"] == true;
    app.update_settings(|s| {
        match index {
            Some(i) => {
                s.cover_selections.insert(key.to_string(), i);
            }
            None => {
                s.cover_selections.remove(key);
            }
        }
        if set_primary {
            s.track = VideoTrack::Primary;
        }
    });
}

// ---- Legacy Huawei Manual Main-Frame Selector -----------------------------

#[derive(Clone, Debug)]
struct FramePoint {
    frame_index: i64,
    presented_us: i64,
    media_us: i64,
}

#[derive(Clone, Debug)]
struct SourceHint {
    frame_index: i64,
    presented_us: i64,
    verified: bool,
}

struct ManualSession {
    _temp: TempDir,
    movie: PathBuf,
    source_sha256: String,
    source_version: String,
    track_index: i64,
    frames: Vec<FramePoint>,
    hints: Vec<SourceHint>,
    raw_hint: String,
    has_hint_issues: bool,
}

fn load_manual_session(source: PathBuf) -> Result<ManualSession, String> {
    let dir = glib::tmp_dir().join(format!(
        "momentstays-manual-{}-{}",
        std::process::id(),
        glib::random_int()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let temp = TempDir(dir.clone());
    let movie = dir.join("source.mp4");
    let reply = engine::run(
        &json!({
            "mode": "manual-cover-frames",
            "input": source,
            "output": movie,
        }),
        Arc::default(),
        Arc::new(StopToken::new()),
    )?;
    let frames: Vec<FramePoint> = reply["frames"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|f| {
                    Some(FramePoint {
                        frame_index: f["frame_index"].as_i64()?,
                        presented_us: f["presented_us"].as_i64()?,
                        media_us: f["media_us"].as_i64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if frames.is_empty() {
        return Err(gettext("No selectable main-video frames found"));
    }
    let hints: Vec<SourceHint> = reply["source_hints"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|h| {
                    let frame_index = h["frame_index"].as_i64()?;
                    let presented_us = h["presented_us"].as_i64()?;
                    frames
                        .iter()
                        .any(|f| f.frame_index == frame_index && f.presented_us == presented_us)
                        .then_some(SourceHint {
                            frame_index,
                            presented_us,
                            verified: h["verified"] == true,
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ManualSession {
        _temp: temp,
        movie,
        source_sha256: reply["source_sha256"].as_str().unwrap_or("").to_string(),
        source_version: reply["source_version"].as_str().unwrap_or("").to_string(),
        track_index: reply["track_index"].as_i64().unwrap_or(0),
        frames,
        hints,
        raw_hint: reply["raw_hint_field"].as_str().unwrap_or("").to_string(),
        has_hint_issues: reply["hint_issues"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
    })
}

fn present_manual_frame(app: &Shared, item: PhotoItem) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Select Dynamic Cover Manually"))
        .content_width(620)
        .content_height(620)
        .build();
    let header = adw::HeaderBar::new();
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let confirm = gtk::Button::with_label(&gettext("Confirm This Frame"));
    confirm.add_css_class("suggested-action");
    confirm.set_sensitive(false);
    header.pack_start(&cancel);
    header.pack_end(&confirm);
    let d = dialog.clone();
    cancel.connect_clicked(move |_| {
        d.close();
    });

    let name = gtk::Label::builder()
        .label(&item.name)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.0)
        .build();
    name.add_css_class("heading");
    let intro = gtk::Label::builder()
        .label(gettext("The original cover timestamp could not be determined. Choose a motion marker frame and confirm it; the original camera still remains unchanged."))
        .wrap(true)
        .xalign(0.0)
        .build();
    intro.add_css_class("dim-label");

    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .height_request(240)
        .build();
    let frame_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame_box.add_css_class("inspector-card");
    frame_box.add_css_class("media-stage");
    frame_box.set_overflow(gtk::Overflow::Hidden);
    frame_box.append(&picture);

    let hints_box = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .build();
    hints_box.set_visible(false);
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.001);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_sensitive(false);
    let prev_btn = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("go-previous-symbolic")
                .label(gettext("Previous Frame"))
                .build(),
        )
        .sensitive(false)
        .build();
    let next_btn = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("go-next-symbolic")
                .label(gettext("Next Frame"))
                .build(),
        )
        .sensitive(false)
        .build();
    let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    nav_row.add_css_class("linked");
    nav_row.set_halign(gtk::Align::Start);
    nav_row.append(&prev_btn);
    nav_row.append(&next_btn);

    let message = gtk::Label::builder()
        .label(gettext("Reading main video sample table…"))
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    message.add_css_class("caption");
    message.add_css_class("numeric");
    let raw_note = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    raw_note.add_css_class("caption");
    raw_note.add_css_class("dim-label");
    raw_note.set_visible(false);

    let info_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    info_card.add_css_class("inspector-card");
    let info_inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
    info_inner.set_margin_start(12);
    info_inner.set_margin_end(12);
    info_inner.set_margin_top(10);
    info_inner.set_margin_bottom(10);
    info_inner.append(&message);
    info_inner.append(&raw_note);
    info_card.append(&info_inner);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_start(20);
    content.set_margin_end(20);
    content.set_margin_top(12);
    content.set_margin_bottom(20);
    content.append(&name);
    content.append(&intro);
    content.append(&frame_box);
    content.append(&hints_box);
    content.append(&scale);
    content.append(&nav_row);
    content.append(&info_card);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build(),
    ));
    dialog.set_child(Some(&view));
    dialog.present(Some(&app.w.window));

    let session_cell: Rc<RefCell<Option<Arc<ManualSession>>>> = Rc::new(RefCell::new(None));
    let pos = Rc::new(Cell::new(0usize));
    let rendered_pos = Rc::new(Cell::new(None::<usize>));
    let render_gen = Rc::new(Cell::new(0u64));
    let syncing_scale = Rc::new(Cell::new(false));
    let expected_version = item.version;
    let source = item.source.clone();

    let move_to: Rc<dyn Fn(usize)> = {
        let session_cell = session_cell.clone();
        let pos = pos.clone();
        let rendered_pos = rendered_pos.clone();
        let render_gen = render_gen.clone();
        let syncing_scale = syncing_scale.clone();
        let picture = picture.clone();
        let message = message.clone();
        let scale = scale.clone();
        let prev_btn = prev_btn.clone();
        let next_btn = next_btn.clone();
        let confirm = confirm.clone();
        let source = source.clone();
        Rc::new(move |idx: usize| {
            let Some(session) = session_cell.borrow().clone() else {
                return;
            };
            if SourceVersion::read(&source) != expected_version {
                confirm.set_sensitive(false);
                message.set_label(&gettext(
                    "Sources changed. Close this dialog and scan again",
                ));
                return;
            }
            let Some(fp) = session.frames.get(idx).cloned() else {
                return;
            };
            pos.set(idx);
            rendered_pos.set(None);
            confirm.set_sensitive(false);
            prev_btn.set_sensitive(idx > 0);
            next_btn.set_sensitive(idx + 1 < session.frames.len());
            syncing_scale.set(true);
            scale.set_value(fp.presented_us as f64 / 1e6);
            syncing_scale.set(false);
            let secs = fp.presented_us as f64 / 1e6;
            message.set_label(&fill(
                &gettext("Frame {frame} · {time} s (true PTS mapping)"),
                &[
                    ("frame", &(fp.frame_index + 1).to_string()),
                    ("time", &format!("{secs:.6}")),
                ],
            ));
            if !NATIVE_CODECS {
                return;
            }
            let g = render_gen.get().wrapping_add(1);
            render_gen.set(g);
            let movie = session.movie.clone();
            let picture = picture.clone();
            let rendered_pos = rendered_pos.clone();
            let confirm = confirm.clone();
            let message = message.clone();
            let render_gen = render_gen.clone();
            glib::spawn_future_local(async move {
                let res = gio::spawn_blocking(move || {
                    SystemNative.frame_jpeg(&movie, 0, fp.media_us as f64 / 1e6)
                })
                .await
                .unwrap_or_else(|_| Err(momentstays_core::Error::new("decode failed")));
                if render_gen.get() != g {
                    return;
                }
                match res {
                    Ok((bytes, _, _)) => {
                        if let Some(tex) = thumbs::jpeg_bytes_to_texture(bytes) {
                            picture.set_paintable(Some(&tex));
                            rendered_pos.set(Some(idx));
                            confirm.set_sensitive(true);
                        }
                    }
                    Err(e) => {
                        message.set_label(&crate::i18n::core_error(&e.to_string()));
                    }
                }
            });
        })
    };

    {
        let pos = pos.clone();
        let mt = move_to.clone();
        prev_btn.connect_clicked(move |_| {
            if pos.get() > 0 {
                mt(pos.get() - 1);
            }
        });
    }
    {
        let pos = pos.clone();
        let sc = session_cell.clone();
        let mt = move_to.clone();
        next_btn.connect_clicked(move |_| {
            let len = sc.borrow().as_ref().map_or(0, |s| s.frames.len());
            if pos.get() + 1 < len {
                mt(pos.get() + 1);
            }
        });
    }
    {
        let sc = session_cell.clone();
        let mt = move_to.clone();
        let syncing = syncing_scale.clone();
        scale.connect_value_changed(move |s| {
            if syncing.get() {
                return;
            }
            let t = s.value();
            if let Some(session) = sc.borrow().as_ref() {
                let nearest = session
                    .frames
                    .iter()
                    .enumerate()
                    .min_by(|a, b| {
                        let da = (a.1.presented_us as f64 / 1e6 - t).abs();
                        let db = (b.1.presented_us as f64 / 1e6 - t).abs();
                        da.total_cmp(&db)
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                mt(nearest);
            }
        });
    }

    {
        let a = app.clone();
        let d = dialog.clone();
        let item_id = item.id.clone();
        let src = item.source.clone();
        let sc = session_cell.clone();
        let pos = pos.clone();
        let rendered_pos = rendered_pos.clone();
        confirm.connect_clicked(move |_| {
            let Some(session) = sc.borrow().clone() else {
                return;
            };
            if rendered_pos.get() != Some(pos.get()) {
                return;
            }
            let Some(fp) = session.frames.get(pos.get()).cloned() else {
                return;
            };
            let current_ver = SourceVersion::read(&src);
            let ver_match = current_ver.is_some() && current_ver == expected_version;
            let sig_match = current_ver
                .map(|v| format_manual_signature(v) == session.source_version)
                .unwrap_or(false);
            let sha_ok = engine::hash_file(&src).is_ok_and(|h| h == session.source_sha256);
            let check = engine::workspace_call(&json!({
                "op": "settings-transition",
                "action": "confirm_manual_frame",
                "direction": a.settings.borrow().direction.engine(),
                "requires_manual_frame": true,
                "track_index": session.track_index,
                "frame_index": fp.frame_index,
                "version_matches": ver_match && sha_ok,
                "signature_matches": sig_match,
            }));
            match check {
                Ok(reply) if reply["allowed"] == true => {
                    let choice = json!({
                        "source_sha256": session.source_sha256,
                        "source_version": session.source_version,
                        "track_index": session.track_index,
                        "frame_index": fp.frame_index,
                    });
                    a.update_settings(|s| {
                        s.manual_covers.insert(item_id.clone(), choice);
                        if reply["clear_cover_selection"] == true {
                            s.cover_selections.remove(&item_id);
                        }
                        if reply["clear_manual_midpoint"] == true {
                            s.manual_midpoints.remove(&item_id);
                        }
                        if reply["track"].as_str() == Some("primary") {
                            s.track = VideoTrack::Primary;
                        }
                        if reply["export_mode"].as_str() == Some("livephoto") {
                            s.export_mode = ExportMode::LivePhoto;
                        }
                    });
                    d.close();
                    super::sync(&a);
                }
                Ok(reply) => {
                    a.toast(&core_field(&reply, "notice"));
                }
                Err(e) => a.toast(&e),
            }
        });
    }

    let confirmed = app.settings.borrow().manual_covers.get(&item.id).cloned();
    glib::spawn_future_local(async move {
        let res = gio::spawn_blocking(move || load_manual_session(source))
            .await
            .unwrap_or_else(|_| Err(gettext("No selectable main-video frames found")));
        match res {
            Ok(session) => {
                if SourceVersion::read(&item.source) != expected_version
                    || Some(session.source_version.as_str())
                        != expected_version.map(format_manual_signature).as_deref()
                {
                    message.set_label(&gettext(
                        "Sources changed. Close this dialog and scan again",
                    ));
                    return;
                }
                let end = session
                    .frames
                    .iter()
                    .map(|f| f.presented_us as f64 / 1e6)
                    .fold(0.0_f64, f64::max)
                    .max(0.001);
                scale.set_range(0.0, end);
                scale.set_sensitive(session.frames.len() > 1);
                if !session.hints.is_empty() {
                    hints_box.set_visible(true);
                    for h in &session.hints {
                        let lbl = fill(
                            &gettext("{kind} {seconds} s"),
                            &[
                                (
                                    "kind",
                                    &gettext(if h.verified {
                                        "Source cover"
                                    } else {
                                        "Possible"
                                    }),
                                ),
                                ("seconds", &format!("{:.3}", h.presented_us as f64 / 1e6)),
                            ],
                        );
                        let b = gtk::Button::with_label(&lbl);
                        b.add_css_class("caption");
                        let fi = h.frame_index;
                        let sc = session_cell.clone();
                        let mt = move_to.clone();
                        b.connect_clicked(move |_| {
                            if let Some(s) = sc.borrow().as_ref() {
                                if let Some(idx) = s.frames.iter().position(|f| f.frame_index == fi)
                                {
                                    mt(idx);
                                }
                            }
                        });
                        hints_box.append(&b);
                    }
                }
                if !session.raw_hint.is_empty() {
                    let mut text = fill(
                        &gettext("Source trailer: {raw}"),
                        &[("raw", &session.raw_hint)],
                    );
                    if session.hints.is_empty() {
                        text.push(' ');
                        text.push_str(&gettext(
                            "Source hints could not be placed; step through frames manually.",
                        ));
                    } else if session.has_hint_issues {
                        text.push(' ');
                        text.push_str(&gettext(
                            "Some source hints could not be placed in the visible sample range.",
                        ));
                    }
                    raw_note.set_label(&text);
                    raw_note.set_visible(true);
                }
                let start_idx = confirmed
                    .as_ref()
                    .and_then(|c| {
                        (c["source_sha256"].as_str() == Some(session.source_sha256.as_str())
                            && c["source_version"].as_str()
                                == Some(session.source_version.as_str()))
                        .then(|| c["frame_index"].as_i64())
                        .flatten()
                    })
                    .and_then(|fi| session.frames.iter().position(|f| f.frame_index == fi))
                    .unwrap_or(0);
                *session_cell.borrow_mut() = Some(Arc::new(session));
                move_to(start_idx);
            }
            Err(e) => {
                message.set_label(&e);
            }
        }
    });
}
