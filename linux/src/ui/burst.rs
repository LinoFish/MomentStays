//! Burst review (macOS `BurstReviewSheet`): members, the representative
//! frame and independent export for each burst group, driven by `WorkspacePlan`.

use super::Shared;
use crate::i18n::{fill, gettext};
use crate::model::plan::{burst_choice_update, BurstChoice, BurstGroup};
use adw::prelude::*;
use gtk::glib;
use std::path::Path;

fn file_name(source: &str) -> String {
    Path::new(source)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.to_string())
}

fn update_choice(
    app: &Shared,
    group: &BurstGroup,
    representative: Option<&str>,
    independent: Option<bool>,
) {
    let groups = app.groups.borrow().clone();
    let choices = app.settings.borrow().burst_choices.clone();
    if let Some(updated) =
        burst_choice_update(group, &groups, &choices, representative, independent)
    {
        app.update_settings(|s| {
            s.burst_choices.insert(group.id.clone(), updated.json());
        });
    }
}

fn page(app: &Shared) -> adw::PreferencesPage {
    app.refresh_plan();
    let page = adw::PreferencesPage::new();
    let intro = adw::PreferencesGroup::builder()
        .description(glib::markup_escape_text(&gettext("Trusted HONOR JPEG → Apple only. Missing frames are allowed; existing frame indices are preserved. No frames or video are synthesized. Filenames cannot establish the camera's original total; only currently available members are checked.")))
        .build();
    page.add(&intro);
    let groups = app.groups.borrow().clone();
    let scope_ids: Vec<String> = app.with_plan(|p| {
        let q = app.queue.borrow();
        p.scope_indices()
            .iter()
            .filter_map(|&i| q.get(i).map(|it| it.id.clone()))
            .collect()
    });
    for group in &groups {
        let (selected, choice, reason) = app.with_plan(|p| match p.burst(&group.id) {
            Some(b) => (
                b.selected_count,
                b.choice.clone(),
                b.blocking_reason.clone(),
            ),
            None => (
                0,
                BurstChoice {
                    signature: group.signature.clone(),
                    representative: group.representative.clone(),
                    independent: false,
                },
                None,
            ),
        });
        let g = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(&fill(
                &gettext("{label} · {frames} frames · {selected} selected"),
                &[
                    ("label", &group.label),
                    ("frames", &group.members.len().to_string()),
                    ("selected", &selected.to_string()),
                ],
            )))
            .build();
        let desc = if let Some(r) = &reason {
            r.clone()
        } else if choice.independent {
            gettext("Independent photos · Originals preserved")
        } else if group.has_gaps {
            gettext("Missing frames allowed · Original indices preserved · Atomic group output")
        } else {
            gettext("Original frame order · Atomic group output")
        };
        g.set_description(Some(&glib::markup_escape_text(&desc)));
        let all = selected == group.members.len();
        let toggle_all = gtk::Button::builder()
            .label(gettext(if all {
                "Deselect Group"
            } else {
                "Select Group"
            }))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .sensitive(group.supported)
            .build();
        let a = app.clone();
        let members = group.member_ids();
        let sids = scope_ids.clone();
        toggle_all.connect_clicked(move |_| {
            a.queue.borrow_mut().select_burst(&sids, &members, !all);
            refresh(&a);
        });
        g.set_header_suffix(Some(&toggle_all));
        let mut radio_group: Option<gtk::CheckButton> = None;
        for (n, member) in group.members.iter().enumerate() {
            let sub = if member.source_cover {
                format!(
                    "{} · {}",
                    fill(
                        &gettext("Frame {index}"),
                        &[("index", &(n + 1).to_string())]
                    ),
                    gettext("Original COVER")
                )
            } else {
                fill(
                    &gettext("Frame {index}"),
                    &[("index", &(n + 1).to_string())],
                )
            };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&file_name(&member.source)))
                .subtitle(glib::markup_escape_text(&sub))
                .build();
            let index = app.queue.borrow().position(Path::new(&member.source));
            let checked = index.is_some_and(|i| app.queue.borrow().is_checked(i));
            let include = gtk::CheckButton::builder()
                .active(checked)
                .valign(gtk::Align::Center)
                .sensitive(group.supported)
                .tooltip_text(gettext("Select this photo"))
                .build();
            let a = app.clone();
            let mid = member.source.clone();
            let sids = scope_ids.clone();
            include.connect_toggled(move |c| {
                a.queue
                    .borrow_mut()
                    .set_burst_member(&sids, &mid, c.is_active());
                refresh(&a);
            });
            row.add_prefix(&include);
            let rep = gtk::CheckButton::builder()
                .active(choice.representative.as_deref() == Some(member.source.as_str()))
                .valign(gtk::Align::Center)
                .sensitive(!choice.independent && group.supported)
                .tooltip_text(fill(
                    &gettext("Set frame {index} as representative"),
                    &[("index", &(n + 1).to_string())],
                ))
                .build();
            if let Some(r) = &radio_group {
                rep.set_group(Some(r));
            } else {
                radio_group = Some(rep.clone());
            }
            let a = app.clone();
            let gr = group.clone();
            let m = member.source.clone();
            rep.connect_toggled(move |c| {
                if c.is_active() {
                    update_choice(&a, &gr, Some(&m), None);
                    refresh(&a);
                }
            });
            row.add_suffix(&rep);
            g.add(&row);
        }
        let independent = adw::SwitchRow::builder()
            .title(gettext(
                "Export selected photos independently (no burst markers)",
            ))
            .active(choice.independent)
            .sensitive(group.supported)
            .title_lines(0)
            .build();
        let a = app.clone();
        let gr = group.clone();
        independent.connect_active_notify(move |r| {
            update_choice(&a, &gr, None, Some(r.is_active()));
            refresh(&a);
        });
        g.add(&independent);
        page.add(&g);
    }
    page
}

thread_local! {
    static OPEN: std::cell::RefCell<Option<(adw::Dialog, adw::ToolbarView)>> = const { std::cell::RefCell::new(None) };
}

/// Rebuild the open dialog and the window after a change.
fn refresh(app: &Shared) {
    let a = app.clone();
    glib::idle_add_local_once(move || {
        OPEN.with(|o| {
            if let Some((_, view)) = o.borrow().as_ref() {
                view.set_content(Some(&page(&a)));
            }
        });
        super::sync(&a);
    });
}

pub fn present(app: &Shared) {
    if app.busy() || app.groups.borrow().is_empty() {
        return;
    }
    let dialog = adw::Dialog::builder()
        .title(gettext("Burst Conversion Plan"))
        .content_width(580)
        .content_height(600)
        .build();
    let header = adw::HeaderBar::new();
    let done = gtk::Button::with_label(&gettext("Done"));
    done.add_css_class("suggested-action");
    done.set_tooltip_text(Some(&gettext("Save selection and return to workspace")));
    let d = dialog.clone();
    done.connect_clicked(move |_| {
        d.close();
    });
    header.pack_end(&done);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page(app)));
    dialog.set_child(Some(&view));
    dialog.connect_closed(|_| {
        OPEN.with(|o| o.borrow_mut().take());
    });
    OPEN.with(|o| *o.borrow_mut() = Some((dialog.clone(), view)));
    dialog.present(Some(&app.w.window));
}
