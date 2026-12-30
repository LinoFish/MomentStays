//! Photo inspector beside the browser (macOS `focusedPreview` / `inspector`):
//! interactive motion preview with timeline scrubbing, burst filmstrip, manual
//! cover controls, this run's plan or review, and source details.

use super::motion_preview::MotionPreview;
use super::thumbs;
use super::Shared;
use crate::i18n::{fill, gettext};
use crate::model::flow::Step;
use crate::model::queue::{PhotoItem, PhotoState};
use crate::model::settings::{Direction, ExportMode};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

pub struct Inspector {
    /// Back row (narrow queues) + stack.
    pub root: gtk::Box,
    stack: gtk::Stack,
    name: gtk::Label,
    pub media: MotionPreview,
    strip_scroll: gtk::ScrolledWindow,
    strip_box: gtk::Box,
    strip_note: gtk::Label,
    status: gtk::Label,
    plan_title: gtk::Label,
    plan_main: gtk::Label,
    plan_detail: gtk::Label,
    anticipated_time: gtk::Label,
    extra: gtk::Label,
    original_delivery: gtk::Label,
    manual_box: gtk::Box,
    manual_note: gtk::Label,
    manual_button: gtk::Button,
    cover: gtk::Button,
    return_to_features: gtk::Button,
    show_output: gtk::Button,
    show_unchanged: gtk::Button,
    toggle: gtk::Button,
    relative: gtk::Label,
    detail: gtk::Label,
    showing: Rc<RefCell<(PathBuf, String)>>,
    index: Cell<Option<usize>>,
    manual_action_is_midpoint: Cell<bool>,
    output_path: RefCell<Option<PathBuf>>,
    unchanged_path: RefCell<Option<PathBuf>>,
}

fn text(class: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    for c in class {
        l.add_css_class(c);
    }
    l
}

impl Inspector {
    pub fn new() -> Inspector {
        let heading = text(&["heading"]);
        heading.set_label(&gettext("Photo Inspector"));
        let name = text(&["heading"]);
        name.set_selectable(true);

        let media = MotionPreview::new(220);

        let strip_box = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let strip_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(52)
            .child(&strip_box)
            .visible(false)
            .build();
        let strip_note = text(&["caption", "dim-label"]);
        strip_note.set_label(&gettext("Click a frame to inspect the burst member"));
        strip_note.set_visible(false);

        let status = text(&["status-chip"]);
        status.set_halign(gtk::Align::Start);
        let plan_title = text(&["heading"]);
        let plan_main = text(&[]);
        let plan_detail = text(&["dim-label"]);
        let anticipated_time = text(&["caption", "dim-label"]);
        let extra = text(&["caption", "dim-label"]);
        let original_delivery = text(&["caption"]);
        original_delivery.set_selectable(true);

        let manual_note = text(&["caption", "dim-label"]);
        let manual_button = gtk::Button::new();
        manual_button.set_halign(gtk::Align::Start);
        let manual_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        manual_box.append(&manual_note);
        manual_box.append(&manual_button);
        manual_box.set_visible(false);

        let cover = gtk::Button::with_label(&gettext("Choose Cover…"));
        cover.set_halign(gtk::Align::Start);
        let return_to_features =
            gtk::Button::with_label(&gettext("Return to Choose Features to Confirm Cover"));
        return_to_features.set_halign(gtk::Align::Start);
        return_to_features.set_visible(false);

        let show_output = gtk::Button::with_label(&gettext("Show Output File"));
        show_output.set_halign(gtk::Align::Start);
        show_output.set_visible(false);
        let show_unchanged = gtk::Button::with_label(&gettext("Show Unchanged Output"));
        show_unchanged.set_halign(gtk::Align::Start);
        show_unchanged.set_visible(false);

        let toggle = gtk::Button::new();
        toggle.set_halign(gtk::Align::Start);

        let source_title = text(&["heading"]);
        source_title.set_label(&gettext("Source and Resources"));
        let relative = text(&["caption"]);
        relative.set_selectable(true);
        let detail = text(&["caption", "dim-label"]);
        detail.set_selectable(true);
        let note = text(&["caption", "dim-label"]);
        note.set_label(&gettext(
            "Previewing does not change global selection. Conversion and unchanged export create separate copies; sources stay unchanged.",
        ));

        let plan_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        plan_card.add_css_class("inspector-card");
        plan_card.set_margin_top(2);
        let plan_inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
        plan_inner.set_margin_start(14);
        plan_inner.set_margin_end(14);
        plan_inner.set_margin_top(12);
        plan_inner.set_margin_bottom(12);
        for w in [
            plan_title.upcast_ref::<gtk::Widget>(),
            plan_main.upcast_ref(),
            plan_detail.upcast_ref(),
            anticipated_time.upcast_ref(),
            extra.upcast_ref(),
            original_delivery.upcast_ref(),
            cover.upcast_ref(),
            manual_box.upcast_ref(),
            return_to_features.upcast_ref(),
            show_output.upcast_ref(),
            show_unchanged.upcast_ref(),
            toggle.upcast_ref(),
        ] {
            plan_inner.append(w);
        }
        plan_card.append(&plan_inner);

        let source_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        source_card.add_css_class("inspector-card");
        let source_inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
        source_inner.set_margin_start(14);
        source_inner.set_margin_end(14);
        source_inner.set_margin_top(12);
        source_inner.set_margin_bottom(12);
        for w in [
            source_title.upcast_ref::<gtk::Widget>(),
            relative.upcast_ref(),
            detail.upcast_ref(),
            note.upcast_ref(),
        ] {
            source_inner.append(w);
        }
        source_card.append(&source_inner);

        let head_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        head_box.append(&heading);
        head_box.append(&name);
        head_box.append(&status);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_start(14);
        content.set_margin_end(14);
        content.set_margin_top(14);
        content.set_margin_bottom(14);
        for w in [
            head_box.upcast_ref::<gtk::Widget>(),
            media.root.upcast_ref(),
            strip_scroll.upcast_ref(),
            strip_note.upcast_ref(),
            plan_card.upcast_ref(),
            source_card.upcast_ref(),
        ] {
            content.append(w);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&content)
            .build();

        let empty = adw::StatusPage::builder()
            .icon_name("image-x-generic-symbolic")
            .title(gettext("Photo Inspector"))
            .description(gettext(
                "Add sources, then open a photo preview to inspect features and the plan.",
            ))
            .vexpand(true)
            .build();
        empty.add_css_class("compact");

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&scroll, Some("photo"));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&stack);
        root.add_css_class("view");
        Inspector {
            root,
            stack,
            name,
            media,
            strip_scroll,
            strip_box,
            strip_note,
            status,
            plan_title,
            plan_main,
            plan_detail,
            anticipated_time,
            extra,
            original_delivery,
            manual_box,
            manual_note,
            manual_button,
            cover,
            return_to_features,
            show_output,
            show_unchanged,
            toggle,
            relative,
            detail,
            showing: Rc::default(),
            index: Cell::new(None),
            manual_action_is_midpoint: Cell::new(false),
            output_path: RefCell::default(),
            unchanged_path: RefCell::default(),
        }
    }
}

pub fn connect(app: &Shared) {
    let a = app.clone();
    app.w.inspector.media.set_on_choose_cover(move |choice| {
        if let Some(i) = a.w.inspector.index.get() {
            let key = a.queue.borrow().get(i).map(|it| it.id.clone());
            if let Some(k) = key {
                super::cover::select_cover(&a, &k, choice);
                super::sync(&a);
            }
        }
    });
    let a = app.clone();
    app.w.inspector.cover.connect_clicked(move |_| {
        if let Some(i) = a.w.inspector.index.get() {
            super::cover::present(&a, i);
        }
    });
    let a = app.clone();
    app.w.inspector.manual_button.connect_clicked(move |_| {
        if let Some(i) = a.w.inspector.index.get() {
            if a.w.inspector.manual_action_is_midpoint.get() {
                let id = a.queue.borrow().get(i).map(|it| it.id.clone());
                if let Some(id) = id {
                    a.update_settings(|s| {
                        s.manual_midpoints.insert(id, true);
                    });
                    super::sync(&a);
                }
            } else {
                super::cover::present(&a, i);
            }
        }
    });
    let a = app.clone();
    app.w
        .inspector
        .return_to_features
        .connect_clicked(move |_| {
            a.update_flow(|f| f.set_step(Step::Features));
            super::sync(&a);
        });
    let a = app.clone();
    app.w.inspector.show_output.connect_clicked(move |_| {
        if let Some(p) = a.w.inspector.output_path.borrow().clone() {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(p)));
            launcher.open_containing_folder(Some(&a.w.window), gio::Cancellable::NONE, |_| {});
        }
    });
    let a = app.clone();
    app.w.inspector.show_unchanged.connect_clicked(move |_| {
        if let Some(p) = a.w.inspector.unchanged_path.borrow().clone() {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(p)));
            launcher.open_containing_folder(Some(&a.w.window), gio::Cancellable::NONE, |_| {});
        }
    });
    let a = app.clone();
    app.w.inspector.toggle.connect_clicked(move |_| {
        if let Some(i) = a.w.inspector.index.get() {
            a.queue.borrow_mut().toggle(i);
            super::sync(&a);
        }
    });
}

/// The photo to inspect: the focused index if visible, else the first visible photo.
fn preview_index(app: &Shared) -> Option<usize> {
    let selected = super::queue::selected_queue_index(app);
    let visible = app.queue.borrow().visible(app.base());
    selected
        .filter(|s| visible.contains(s))
        .or_else(|| visible.first().copied())
}

fn rebuild_burst_strip(app: &Shared, item: &PhotoItem) {
    let ins = &app.w.inspector;
    while let Some(c) = ins.strip_box.first_child() {
        ins.strip_box.remove(&c);
    }
    let group = app
        .groups
        .borrow()
        .iter()
        .find(|g| g.members.iter().any(|m| m.source == item.id))
        .cloned();
    let Some(group) = group else {
        ins.strip_scroll.set_visible(false);
        ins.strip_note.set_visible(false);
        return;
    };
    let visible_set: std::collections::HashSet<usize> =
        app.queue.borrow().visible(app.base()).into_iter().collect();
    let mut shown = 0;
    for member in &group.members {
        let idx = app
            .queue
            .borrow()
            .position(std::path::Path::new(&member.source));
        let Some(idx) = idx.filter(|i| visible_set.contains(i)) else {
            continue;
        };
        let Some(mem_item) = app.queue.borrow().get(idx).cloned() else {
            continue;
        };
        let pic = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .width_request(56)
            .height_request(44)
            .build();
        let sig = mem_item.manual_signature();
        let weak = pic.downgrade();
        let listener: std::rc::Rc<super::thumbs::ThumbCallback> =
            std::rc::Rc::new(move |_, _, tex| {
                if let Some(pic) = weak.upgrade() {
                    pic.set_paintable(Some(tex));
                }
            });
        app.thumbs.watch(&mem_item.source, &sig, &listener);
        pic.connect_destroy(move |_| {
            let _keep = &listener;
        });
        let btn = gtk::Button::builder()
            .child(&pic)
            .tooltip_text(&mem_item.name)
            .build();
        btn.add_css_class("burst-thumb");
        btn.set_overflow(gtk::Overflow::Hidden);
        if mem_item.id == item.id {
            btn.add_css_class("current");
        }
        let a = app.clone();
        btn.connect_clicked(move |_| {
            super::queue::focus_index(&a, idx);
        });
        ins.strip_box.append(&btn);
        shown += 1;
    }
    ins.strip_scroll.set_visible(shown > 1);
    ins.strip_note.set_visible(shown > 1);
}

pub fn show(app: &Shared) {
    let ins = &app.w.inspector;
    let index = preview_index(app);
    ins.index.set(index);
    let item: Option<PhotoItem> = index.and_then(|i| app.queue.borrow().get(i).cloned());
    let Some(item) = item else {
        ins.media.cancel();
        ins.stack.set_visible_child_name("empty");
        *ins.showing.borrow_mut() = (PathBuf::new(), String::new());
        return;
    };
    ins.stack.set_visible_child_name("photo");
    ins.name.set_label(&item.name);
    let step = app.flow.get().step();
    let reviews = matches!(step, Step::Preview | Step::Results);
    let planned = app.with_plan(|p| p.item(&item.id).cloned());
    let category = planned.as_ref().map_or(PhotoState::Inspect, |p| p.category);

    for cls in ["ready", "warning", "error", "success"] {
        ins.status.remove_css_class(cls);
    }
    if reviews {
        let (status, _, is_err) = super::queue::review_text(app, &item);
        ins.status.set_label(&status);
        let chip_cls = if is_err {
            Some("error")
        } else if step == Step::Results {
            match app.queue.borrow().result(&item).map(|(st, _)| st) {
                Some(
                    crate::model::queue::ResultState::Converted
                    | crate::model::queue::ResultState::Resumed
                    | crate::model::queue::ResultState::Copied,
                ) => Some("success"),
                Some(crate::model::queue::ResultState::Failed) => Some("error"),
                _ => None,
            }
        } else {
            match app.with_plan(|p| p.bucket(&item.id)) {
                crate::model::plan::Bucket::Ready => Some("ready"),
                crate::model::plan::Bucket::Risk => Some("warning"),
                crate::model::plan::Bucket::NotConverted => None,
            }
        };
        if let Some(cls) = chip_cls {
            ins.status.add_css_class(cls);
        }
    } else {
        let disp = planned
            .as_ref()
            .map_or(PhotoState::Inspect, |p| p.display_state);
        ins.status.set_label(&gettext(disp.title()));
        let chip_cls = match disp {
            PhotoState::Ready => Some("ready"),
            PhotoState::Manual | PhotoState::Inspect => Some("warning"),
            PhotoState::Converted | PhotoState::Resumed | PhotoState::Copied => Some("success"),
            PhotoState::Failed => Some("error"),
            PhotoState::Skipped | PhotoState::Static => None,
        };
        if let Some(cls) = chip_cls {
            ins.status.add_css_class(cls);
        }
    }

    let summary = planned
        .as_ref()
        .map(|p| p.plan_summary.clone())
        .unwrap_or_default();
    if step == Step::Results {
        ins.plan_title.set_label(&gettext("Result"));
        let queue = app.queue.borrow();
        match queue.result(&item) {
            Some((state, detail)) => {
                ins.plan_main.set_label(&super::queue::result_title(state));
                ins.plan_detail
                    .set_label(if detail.is_empty() { &summary } else { detail });
            }
            None => {
                ins.plan_main
                    .set_label(&gettext("Not converted in this run"));
                ins.plan_detail.set_label(&summary);
            }
        }
        ins.anticipated_time.set_visible(false);
        ins.return_to_features.set_visible(false);
        *ins.output_path.borrow_mut() = item.result_output.clone();
        ins.show_output.set_visible(item.result_output.is_some());
        *ins.unchanged_path.borrow_mut() = item.original_export_output.clone();
        ins.show_unchanged
            .set_visible(item.original_export_output.is_some());
    } else if step == Step::Preview {
        ins.plan_title.set_label(&gettext("Planned Output"));
        ins.plan_main.set_label(
            planned
                .as_ref()
                .map_or("", |p| p.expected_resources.as_str()),
        );
        ins.plan_detail.set_label(&summary);
        if let Some(t) = planned.as_ref().and_then(|p| p.anticipated_time.as_deref()) {
            ins.anticipated_time.set_label(t);
            ins.anticipated_time.set_visible(true);
        } else {
            ins.anticipated_time.set_visible(false);
        }
        ins.return_to_features
            .set_visible(category == PhotoState::Manual && !app.busy());
        ins.show_output.set_visible(false);
        ins.show_unchanged.set_visible(false);
    } else {
        ins.plan_title
            .set_label(&gettext("Features and This Run's Plan"));
        ins.plan_main.set_label(&summary);
        ins.plan_detail.set_label("");
        ins.anticipated_time.set_visible(false);
        ins.return_to_features.set_visible(false);
        ins.show_output.set_visible(false);
        ins.show_unchanged.set_visible(false);
    }

    if let Some(orig) = &item.original_delivery {
        ins.original_delivery.set_label(orig);
        ins.original_delivery.set_visible(true);
    } else {
        ins.original_delivery.set_visible(false);
    }

    let extra = if let Some(b) = &item.burst {
        b.index
            .map(|i| {
                fill(
                    &gettext(
                        "Original burst index: {index}; the camera's original total is unknown.",
                    ),
                    &[("index", &i.to_string())],
                )
            })
            .unwrap_or_default()
    } else if !item.is_motion {
        gettext("Still image: no video, motion cover, or Live Photo pair is generated.")
    } else if let Some(i) = app.settings.borrow().cover_selections.get(&item.id) {
        fill(
            &gettext("High-resolution cover selected: candidate {index}"),
            &[("index", &(i + 1).to_string())],
        )
    } else {
        String::new()
    };
    ins.extra.set_label(&extra);
    ins.extra.set_visible(!extra.is_empty() && !reviews);
    ins.plan_detail
        .set_visible(!ins.plan_detail.label().is_empty());

    // Manual cover / midpoint controls (macOS `manualControls`).
    let s = app.settings.borrow();
    if !reviews && item.requires_manual_frame {
        ins.manual_box.set_visible(true);
        ins.manual_action_is_midpoint.set(false);
        ins.manual_note.set_label(&gettext("Legacy Huawei original cover position is undetermined. Choose a main video frame; the camera's original still is kept unchanged."));
        let lbl = s
            .manual_covers
            .get(&item.id)
            .and_then(|v| v["frame_index"].as_i64())
            .map(|fi| {
                fill(
                    &gettext("Confirmed frame {frame} · Choose Again…"),
                    &[("frame", &(fi + 1).to_string())],
                )
            })
            .unwrap_or_else(|| gettext("Choose Main Video Frame…"));
        ins.manual_button.set_label(&lbl);
        ins.manual_button.set_visible(true);
        ins.manual_button.set_sensitive(!app.busy());
    } else if !reviews && category == PhotoState::Manual {
        ins.manual_box.set_visible(true);
        ins.manual_action_is_midpoint.set(true);
        ins.manual_note.set_label(&gettext("The original cover timestamp is undetermined. Choose an available high-resolution cover or confirm using the video midpoint."));
        ins.manual_button.set_label(&gettext(
            "Confirm Using Video Midpoint (Keep Original Still)",
        ));
        ins.manual_button.set_visible(true);
        ins.manual_button.set_sensitive(!app.busy());
    } else if !reviews && s.manual_midpoints.get(&item.id) == Some(&true) {
        ins.manual_box.set_visible(true);
        ins.manual_note.set_label(&gettext("Manual policy: using video midpoint while keeping the original still; original cover timestamp remains undetermined."));
        ins.manual_button.set_visible(false);
    } else {
        ins.manual_box.set_visible(false);
    }

    let can_cover = !reviews
        && item.is_motion
        && !item.requires_manual_frame
        && s.direction == Direction::ToApple
        && s.export_mode != ExportMode::AuxiliaryOnly
        && app.has_cover_candidates_for(item);
    ins.cover.set_visible(can_cover);
    ins.cover.set_sensitive(!app.busy());
    let selected_cover = s.cover_selections.get(&item.id).copied();
    let direction_str = s.direction.engine();
    let allows_cover = !reviews
        && !app.busy()
        && s.export_mode != ExportMode::AuxiliaryOnly
        && s.direction == Direction::ToApple;
    drop(s);

    ins.toggle.set_visible(!reviews);
    ins.toggle.set_sensitive(!app.busy());
    let checked = index.is_some_and(|i| app.queue.borrow().is_checked(i));
    ins.toggle.set_label(&gettext(if checked {
        "Deselect this photo"
    } else {
        "Select this photo"
    }));
    ins.relative.set_label(&item.relative);
    ins.detail.set_label(&item.detail);

    rebuild_burst_strip(app, &item);

    // Media preview: cached thumbnail immediately, then higher-res decode & motion timeline.
    let path = item.source.clone();
    let key = (path.clone(), sig.clone());
    let still = app.thumbs.cached(&path, &sig);
    if !app.busy() && item.is_motion && !item.requires_manual_frame {
        ins.media.show_motion(
            path.clone(),
            &sig,
            direction_str,
            still.as_ref(),
            selected_cover,
            allows_cover,
        );
    } else {
        let lbl = gettext(if item.is_motion {
            "Motion Photo"
        } else if item.burst.is_some() {
            "Burst"
        } else if item.is_static_hdr {
            "Static HDR"
        } else if item.confirmed_static {
            "Still Photo"
        } else {
            "Needs Check"
        });
        ins.media.show_static(&lbl, still.as_ref());
    }

    if *ins.showing.borrow() == key {
        return;
    }
    *ins.showing.borrow_mut() = key.clone();
    let media = ins.media.clone();
    let showing = ins.showing.clone();
    glib::spawn_future_local(async move {
        if let Some(tex) = thumbs::preview(path).await {
            if *showing.borrow() == key {
                media.set_still_texture(Some(&tex));
            }
        }
    });
}
