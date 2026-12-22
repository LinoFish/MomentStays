//! In-app Processing Report dialog (macOS `ReportView.swift`).

use super::Shared;
use crate::i18n::gettext;
use crate::model::queue::PhotoState;
use crate::model::summary::ReportEntry;
use adw::prelude::*;
use gtk::gio;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn present(app: &Shared) {
    let Some(last) = app.last.borrow().clone() else {
        return;
    };
    let report = last.report;
    let dialog = adw::Dialog::builder()
        .title(gettext(if report.cancelled {
            "Stopped Task"
        } else {
            "Processing Report"
        }))
        .content_width(640)
        .content_height(520)
        .build();

    let header = adw::HeaderBar::new();
    let done = gtk::Button::with_label(&gettext("Done"));
    done.add_css_class("suggested-action");
    let d = dialog.clone();
    done.connect_clicked(move |_| {
        d.close();
    });
    header.pack_end(&done);

    let summary_lbl = gtk::Label::builder()
        .label(&report.summary)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    summary_lbl.add_css_class("dim-label");

    let filters: [(Option<PhotoState>, String); 7] = [
        (None, gettext("All")),
        (Some(PhotoState::Converted), gettext("Converted")),
        (Some(PhotoState::Copied), gettext("Unchanged export")),
        (Some(PhotoState::Resumed), gettext("Existing Result")),
        (Some(PhotoState::Static), gettext("Still Photo")),
        (Some(PhotoState::Skipped), gettext("Skipped")),
        (Some(PhotoState::Failed), gettext("Failed")),
    ];
    let filter_names: Vec<&str> = filters.iter().map(|(_, s)| s.as_str()).collect();
    let filter_dd = gtk::DropDown::new(
        Some(gtk::StringList::new(&filter_names)),
        gtk::Expression::NONE,
    );
    filter_dd.set_valign(gtk::Align::Center);

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    top.set_margin_start(16);
    top.set_margin_end(16);
    top.set_margin_top(12);
    top.set_margin_bottom(12);
    top.append(&summary_lbl);
    top.append(&filter_dd);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("boxed-list");
    list.set_margin_start(16);
    list.set_margin_end(16);
    list.set_margin_top(12);
    list.set_margin_bottom(12);
    let list_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    let empty = adw::StatusPage::builder()
        .icon_name("object-select-symbolic")
        .title(gettext("No files in this category"))
        .vexpand(true)
        .build();
    let list_stack = gtk::Stack::new();
    list_stack.set_vexpand(true);
    list_stack.add_named(&list_scroll, Some("list"));
    list_stack.add_named(&empty, Some("empty"));

    let detail_source = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    detail_source.add_css_class("heading");
    let detail_body = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    let detail_hint = gtk::Label::builder()
        .label(gettext(
            "Select a file to see the full reason and output location",
        ))
        .xalign(0.0)
        .build();
    detail_hint.add_css_class("dim-label");

    let copy_btn = gtk::Button::with_label(&gettext("Copy Details"));
    let reveal_btn = gtk::Button::with_label(&gettext("Show Result"));
    let json_btn = gtk::Button::with_label(&gettext("Show JSON Report"));
    json_btn.set_visible(report.url.is_some());
    let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    btn_row.append(&copy_btn);
    btn_row.append(&reveal_btn);
    btn_row.append(&json_btn);

    let detail_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    detail_card.add_css_class("inspector-card");
    let detail_inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
    detail_inner.set_margin_start(14);
    detail_inner.set_margin_end(14);
    detail_inner.set_margin_top(12);
    detail_inner.set_margin_bottom(12);
    detail_inner.append(&detail_hint);
    detail_inner.append(&detail_source);
    detail_inner.append(&detail_body);
    detail_inner.append(&btn_row);
    detail_card.append(&detail_inner);

    let detail_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    detail_box.set_margin_start(16);
    detail_box.set_margin_end(16);
    detail_box.set_margin_top(12);
    detail_box.set_margin_bottom(16);
    detail_box.append(&detail_card);

    let entries = Rc::new(report.entries);
    let shown: Rc<RefCell<Vec<ReportEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let selected_entry: Rc<RefCell<Option<ReportEntry>>> = Rc::new(RefCell::new(None));

    let show_detail = {
        let detail_source = detail_source.clone();
        let detail_body = detail_body.clone();
        let detail_hint = detail_hint.clone();
        let copy_btn = copy_btn.clone();
        let reveal_btn = reveal_btn.clone();
        let selected_entry = selected_entry.clone();
        move |entry: Option<ReportEntry>| {
            *selected_entry.borrow_mut() = entry.clone();
            match entry {
                Some(e) => {
                    detail_hint.set_visible(false);
                    detail_source.set_visible(true);
                    detail_body.set_visible(true);
                    copy_btn.set_visible(true);
                    reveal_btn.set_visible(e.output.is_some());
                    detail_source.set_label(&e.source);
                    detail_body.set_label(&if e.detail.is_empty() {
                        gettext(e.state.title())
                    } else {
                        e.detail
                    });
                }
                None => {
                    detail_hint.set_visible(true);
                    detail_source.set_visible(false);
                    detail_body.set_visible(false);
                    copy_btn.set_visible(false);
                    reveal_btn.set_visible(false);
                }
            }
        }
    };

    let rebuild = {
        let list = list.clone();
        let list_stack = list_stack.clone();
        let entries = entries.clone();
        let shown = shown.clone();
        let show_detail = show_detail.clone();
        move |filter: Option<PhotoState>| {
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            let filtered: Vec<ReportEntry> = entries
                .iter()
                .filter(|e| filter.is_none_or(|f| e.state == f))
                .cloned()
                .collect();
            if filtered.is_empty() {
                list_stack.set_visible_child_name("empty");
                show_detail(None);
                shown.borrow_mut().clear();
                return;
            }
            list_stack.set_visible_child_name("list");
            for entry in &filtered {
                let row = adw::ActionRow::builder()
                    .title(gtk::glib::markup_escape_text(&file_name(&entry.source)))
                    .tooltip_text(&entry.source)
                    .build();
                let status = gtk::Label::new(Some(&gettext(entry.state.title())));
                status.add_css_class("caption");
                if entry.state == PhotoState::Failed {
                    status.add_css_class("error");
                } else {
                    status.add_css_class("dim-label");
                }
                let icon = gtk::Image::from_icon_name(entry.state.symbol());
                if entry.state == PhotoState::Failed {
                    icon.add_css_class("error");
                } else if matches!(
                    entry.state,
                    PhotoState::Converted | PhotoState::Resumed | PhotoState::Copied
                ) {
                    icon.add_css_class("success");
                } else {
                    icon.add_css_class("dim-label");
                }
                row.add_suffix(&icon);
                row.add_suffix(&status);
                list.append(&row);
            }
            let default_idx = filtered
                .iter()
                .position(|e| e.state == PhotoState::Failed)
                .unwrap_or(0);
            if let Some(row) = list.row_at_index(default_idx as i32) {
                list.select_row(Some(&row));
            }
            show_detail(filtered.get(default_idx).cloned());
            *shown.borrow_mut() = filtered;
        }
    };

    rebuild(None);

    let shown_sel = shown.clone();
    let show_detail_sel = show_detail.clone();
    list.connect_row_selected(move |_, row| {
        let entry = row.and_then(|r| shown_sel.borrow().get(r.index() as usize).cloned());
        show_detail_sel(entry);
    });

    let filter_states: Vec<Option<PhotoState>> = filters.iter().map(|(s, _)| *s).collect();
    filter_dd.connect_selected_notify(move |dd| {
        let state = filter_states.get(dd.selected() as usize).copied().flatten();
        rebuild(state);
    });

    let sel_copy = selected_entry.clone();
    let a = app.clone();
    copy_btn.connect_clicked(move |_| {
        if let Some(e) = sel_copy.borrow().as_ref() {
            let text = format!("{}\n{}", e.source, e.detail);
            a.w.window.clipboard().set_text(&text);
            a.toast(&gettext("Copied to clipboard"));
        }
    });

    let sel_rev = selected_entry.clone();
    let a = app.clone();
    reveal_btn.connect_clicked(move |_| {
        if let Some(out) = sel_rev.borrow().as_ref().and_then(|e| e.output.clone()) {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(out)));
            launcher.open_containing_folder(Some(&a.w.window), gio::Cancellable::NONE, |_| {});
        }
    });

    let json_url = report.url.clone();
    let a = app.clone();
    json_btn.connect_clicked(move |_| {
        if let Some(url) = &json_url {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(url)));
            launcher.open_containing_folder(Some(&a.w.window), gio::Cancellable::NONE, |_| {});
        }
    });

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&top);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&list_stack);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&detail_box);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&body));
    dialog.set_child(Some(&view));
    dialog.present(Some(&app.w.window));
}
