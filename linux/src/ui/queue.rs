//! The photo queue (macOS `PhotoQueueView`): incremental scanning via
//! `InspectionCache`, drag-and-drop import, Step 4 bucket sections via
//! `GtkSectionModel`, burst grouping in grid/list, lazy cover-candidate probes,
//! right-click context menus, and macOS click semantics (click = inspect;
//! check mark or Ctrl-click = include).

use super::{thumbs::ThumbCallback, Shared};
use crate::config::NATIVE_CODECS;
use crate::engine;
use crate::i18n::{fill, gettext};
use crate::model::flow::Step;
use crate::model::plan::{import_scope_description, prune_burst_choices, Bucket, BurstGroup};
use crate::model::queue::{Feature, PhotoItem, PhotoState, ResultState, Tab};
use crate::model::settings::ExportMode;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use momentstays_core::engine::StopToken;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

// ---- DisplayEntry & SectionListModel -------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayEntry {
    Photo(usize),
    Section {
        bucket: Bucket,
        title: String,
        count: usize,
    },
    BurstCard {
        group_id: String,
        member_indices: Vec<usize>,
        rep_index: usize,
    },
    BurstHeader {
        group_id: String,
        member_indices: Vec<usize>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SectionSpan {
    start: u32,
    end: u32,
    bucket: Option<Bucket>,
    title: Option<String>,
    count: usize,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct QueueModel {
        pub items: RefCell<Vec<glib::BoxedAnyObject>>,
        pub(super) spans: RefCell<Vec<SectionSpan>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QueueModel {
        const NAME: &'static str = "MomentStaysQueueModel";
        type Type = super::QueueModel;
        type Interfaces = (gio::ListModel, gtk::SectionModel);
    }

    impl ObjectImpl for QueueModel {}

    impl ListModelImpl for QueueModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }
        fn n_items(&self) -> u32 {
            self.items.borrow().len() as u32
        }
        fn item(&self, position: u32) -> Option<glib::Object> {
            self.items
                .borrow()
                .get(position as usize)
                .map(|o| o.clone().upcast())
        }
    }

    impl SectionModelImpl for QueueModel {
        fn section(&self, position: u32) -> (u32, u32) {
            let spans = self.spans.borrow();
            for s in spans.iter() {
                if position >= s.start && position < s.end {
                    return (s.start, s.end);
                }
            }
            let len = self.items.borrow().len() as u32;
            (0, len)
        }
    }
}

glib::wrapper! {
    pub struct QueueModel(ObjectSubclass<imp::QueueModel>)
        @implements gio::ListModel, gtk::SectionModel;
}

impl QueueModel {
    pub fn new() -> Self {
        glib::Object::new()
    }

    fn set_data(&self, entries: &[DisplayEntry], spans: Vec<SectionSpan>) {
        let (start, removed, added) = {
            let mut items = self.imp().items.borrow_mut();
            let same = |item: &glib::BoxedAnyObject, entry: &DisplayEntry| {
                *item.borrow::<DisplayEntry>() == *entry
            };
            let (start, old_end, new_end) =
                super::queue_delta::changed_middle(&items, entries, same);
            items.splice(
                start..old_end,
                entries[start..new_end]
                    .iter()
                    .cloned()
                    .map(glib::BoxedAnyObject::new),
            );
            (
                start as u32,
                (old_end - start) as u32,
                (new_end - start) as u32,
            )
        };
        let sections_changed = *self.imp().spans.borrow() != spans;
        *self.imp().spans.borrow_mut() = spans;
        if removed != 0 || added != 0 {
            self.items_changed(start, removed, added);
        }
        if sections_changed && !entries.is_empty() {
            self.sections_changed(0, entries.len() as u32);
        }
    }

    fn entry(&self, position: u32) -> Option<DisplayEntry> {
        self.imp()
            .items
            .borrow()
            .get(position as usize)
            .map(|o| o.borrow::<DisplayEntry>().clone())
    }

    fn section_info(&self, position: u32) -> Option<(Option<Bucket>, String, usize)> {
        let spans = self.imp().spans.borrow();
        spans
            .iter()
            .find(|s| position >= s.start && position < s.end)
            .and_then(|s| s.title.clone().map(|t| (s.bucket, t, s.count)))
    }
}

// ---- QueueView -----------------------------------------------------------

pub struct QueueView {
    pub heading: gtk::Box,
    tabs: adw::ToggleGroup,
    tab_key: RefCell<String>,
    filter_menu: gtk::MenuButton,
    filter_checks: Vec<(Feature, gtk::CheckButton)>,
    burst_button: gtk::Button,
    search_toggle: gtk::Button,
    pub search_inline: gtk::Revealer,
    pub search_below: gtk::Revealer,
    search_entry: gtk::SearchEntry,
    search_entry_below: gtk::SearchEntry,
    pub inspector_toggle: gtk::ToggleButton,
    view_toggle: gtk::Button,
    more_menu: gtk::MenuButton,
    pub inspector_split: adw::OverlaySplitView,
    pub inspector_back: gtk::Box,
    browser: gtk::Stack,
    list_headings: gtk::Box,
    grid: gtk::GridView,
    cells: RefCell<Vec<std::rc::Weak<Cell_>>>,
    list: gtk::ListView,
    back: gtk::Button,
    empty_page: adw::StatusPage,
    empty_review_page: adw::StatusPage,
    clear_filters_btn: gtk::Button,
    model: QueueModel,
    pub selection: gtk::SingleSelection,
    focused_index: Cell<Option<usize>>,
    entries_cache: RefCell<Vec<DisplayEntry>>,
    context_popover: gtk::PopoverMenu,
    context_target: Cell<Option<usize>>,
}

fn tool(icon: &str, tooltip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tooltip));
    b
}

fn feature_title(f: Feature) -> String {
    gettext(match f {
        Feature::Live => "Live Photo",
        Feature::Hdr => "HDR",
        Feature::Burst => "Burst",
        Feature::MissingTime => "Missing Date",
    })
}

pub fn result_title(s: ResultState) -> String {
    gettext(match s {
        ResultState::Converted => "Converted",
        ResultState::Resumed => "Existing Result",
        ResultState::Copied => "Unchanged export",
        ResultState::Failed => "Failed",
        ResultState::Skipped => "Skipped",
    })
}

impl QueueView {
    pub fn new(window: &adw::ApplicationWindow) -> QueueView {
        let tabs = adw::ToggleGroup::new();
        let tab_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .hexpand(true)
            .child(&tabs)
            .build();
        tabs.set_halign(gtk::Align::Start);

        let filter_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        filter_box.set_margin_start(6);
        filter_box.set_margin_end(6);
        filter_box.set_margin_top(6);
        filter_box.set_margin_bottom(6);
        let mut filter_checks = Vec::new();
        for f in Feature::ALL {
            let c = gtk::CheckButton::with_label(&feature_title(f));
            filter_box.append(&c);
            filter_checks.push((f, c));
        }
        filter_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let clear = gtk::Button::with_label(&gettext("Clear Feature Filters"));
        clear.add_css_class("flat");
        clear.set_action_name(Some("win.clear-feature-filters"));
        filter_box.append(&clear);
        let popover = gtk::Popover::builder().child(&filter_box).build();
        let filter_menu = gtk::MenuButton::builder()
            .label(gettext("Filter"))
            .popover(&popover)
            .always_show_arrow(true)
            .tooltip_text(gettext(
                "Filter by photo features. Multiple choices show photos matching all selected features without changing task scope",
            ))
            .css_classes(["flat"])
            .build();

        let burst_button = tool("view-paged-symbolic", &gettext("Inspect Burst Groups"));
        burst_button.set_action_name(Some("win.burst-review"));
        let search_toggle = tool("system-search-symbolic", &gettext("Search Photos"));
        search_toggle.set_action_name(Some("win.search"));

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search filenames, sources, or devices"))
            .width_request(200)
            .build();
        let search_inline = gtk::Revealer::builder()
            .child(&search_entry)
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .build();
        let search_entry_below = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search filenames, sources, or devices"))
            .hexpand(true)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .build();
        search_entry
            .bind_property("text", &search_entry_below, "text")
            .bidirectional()
            .build();
        let search_below = gtk::Revealer::builder()
            .child(&search_entry_below)
            .visible(false)
            .build();
        search_entry.set_key_capture_widget(Some(window));

        let inspector_toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text(gettext("Show or hide the photo inspector (Ctrl+Alt+P)"))
            .css_classes(["flat"])
            .build();
        inspector_toggle.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Photo Inspector",
        ))]);
        let view_toggle = tool("view-list-bullet-symbolic", &gettext("Switch to List"));
        let more = gio::Menu::new();
        let selection_menu = gio::Menu::new();
        selection_menu.append(
            Some(&gettext("Select Filtered Photos")),
            Some("win.select-shown"),
        );
        selection_menu.append(Some(&gettext("Deselect All")), Some("win.deselect-all"));
        selection_menu.append(
            Some(&gettext("Restore Default Processing Scope")),
            Some("win.restore-scope"),
        );
        more.append_section(None, &selection_menu);
        let filters = gio::Menu::new();
        filters.append(
            Some(&gettext("Clear Filters and View All")),
            Some("win.clear-filters"),
        );
        more.append_section(None, &filters);
        let more_menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .menu_model(&more)
            .tooltip_text(gettext("Selection and filtering actions"))
            .css_classes(["flat"])
            .build();

        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tools.set_halign(gtk::Align::End);
        tools.append(&filter_menu);
        tools.append(&burst_button);
        tools.append(&search_inline);
        tools.append(&search_toggle);
        tools.append(&inspector_toggle);
        tools.append(&view_toggle);
        tools.append(&more_menu);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        heading.set_margin_start(12);
        heading.set_margin_end(12);
        heading.set_margin_top(6);
        heading.set_margin_bottom(6);
        heading.append(&tab_scroll);
        heading.append(&tools);

        let model = QueueModel::new();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let grid = gtk::GridView::builder()
            .model(&selection)
            .max_columns(12)
            .min_columns(1)
            .build();
        grid.add_css_class("photo-grid");
        let list = gtk::ListView::builder().model(&selection).build();
        list.add_css_class("rich-list");

        let list_headings = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        list_headings.add_css_class("list-headings");
        list_headings.set_margin_start(74);
        list_headings.set_margin_end(16);
        let h_name = gtk::Label::builder()
            .label(gettext("Filename"))
            .xalign(0.0)
            .hexpand(true)
            .build();
        let h_hdr = gtk::Label::builder()
            .label(gettext("Format / HDR"))
            .xalign(0.0)
            .width_request(128)
            .build();
        let h_cover = gtk::Label::builder()
            .label(gettext("Cover Time"))
            .xalign(0.0)
            .width_request(104)
            .build();
        let h_status = gtk::Label::builder()
            .label(gettext("Status"))
            .xalign(0.0)
            .width_request(116)
            .build();
        for l in [&h_name, &h_hdr, &h_cover, &h_status] {
            l.add_css_class("caption");
            l.add_css_class("dim-label");
            list_headings.append(l);
        }

        let scroll = |child: &gtk::Widget| {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(child)
                .build()
        };
        let list_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_page.append(&list_headings);
        list_page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        list_page.append(&scroll(list.upcast_ref()));

        // Empty state: matches macOS `emptyState` with honest local-file import buttons.
        let import_folder = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("folder-symbolic")
                    .label(gettext("Import from Folder"))
                    .build(),
            )
            .action_name("win.add-folder")
            .build();
        import_folder.add_css_class("pill");
        import_folder.add_css_class("suggested-action");
        let import_files = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("image-x-generic-symbolic")
                    .label(gettext("Import Photo Files"))
                    .build(),
            )
            .action_name("win.add-files")
            .build();
        import_files.add_css_class("pill");
        let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        btn_row.set_halign(gtk::Align::Center);
        btn_row.append(&import_folder);
        btn_row.append(&import_files);
        let lock_icon = gtk::Image::from_icon_name("security-high-symbolic");
        lock_icon.add_css_class("dim-label");
        let lock_lbl = gtk::Label::new(Some(&gettext(
            "Processed locally; originals stay read-only",
        )));
        lock_lbl.add_css_class("caption");
        lock_lbl.add_css_class("dim-label");
        let lock_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        lock_row.set_halign(gtk::Align::Center);
        lock_row.append(&lock_icon);
        lock_row.append(&lock_lbl);
        let empty_child = gtk::Box::new(gtk::Orientation::Vertical, 14);
        empty_child.set_halign(gtk::Align::Center);
        empty_child.append(&btn_row);
        empty_child.append(&lock_row);
        let empty_page = adw::StatusPage::builder()
            .icon_name(crate::config::APP_ID)
            .title(gettext("Import Photos to Process"))
            .child(&empty_child)
            .vexpand(true)
            .build();

        let back_to_import = gtk::Button::with_label(&gettext("Back to Import Photos"));
        back_to_import.add_css_class("pill");
        back_to_import.set_halign(gtk::Align::Center);
        let empty_review_page = adw::StatusPage::builder()
            .icon_name("folder-pictures-symbolic")
            .title(gettext("No photos selected for this run"))
            .child(&back_to_import)
            .vexpand(true)
            .build();

        let scanning = adw::StatusPage::builder()
            .title(gettext("Recognizing photos"))
            .description(gettext("Photos will appear here as they are scanned"))
            .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
            .build();

        let clear_filters_btn = gtk::Button::with_label(&gettext("Clear Filters and View All"));
        clear_filters_btn.add_css_class("pill");
        clear_filters_btn.set_halign(gtk::Align::Center);
        clear_filters_btn.set_action_name(Some("win.clear-filters"));
        let no_match_page = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .title(gettext("No Matching Photos"))
            .description(gettext("Try another filter or search."))
            .child(&clear_filters_btn)
            .build();

        let browser = gtk::Stack::new();
        browser.set_transition_type(gtk::StackTransitionType::Crossfade);
        browser.add_named(&empty_page, Some("empty"));
        browser.add_named(&empty_review_page, Some("empty-review"));
        browser.add_named(&scanning, Some("scanning"));
        browser.add_named(&no_match_page, Some("no-match"));
        browser.add_named(&scroll(grid.upcast_ref()), Some("grid"));
        browser.add_named(&list_page, Some("list"));

        let back = gtk::Button::with_label(&gettext("Back to Photo List"));
        back.add_css_class("flat");
        let back_title = gtk::Label::new(Some(&gettext("Photo Inspector")));
        back_title.add_css_class("heading");
        back_title.set_hexpand(true);
        back_title.set_xalign(1.0);
        let inspector_back = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inspector_back.set_margin_start(6);
        inspector_back.set_margin_end(10);
        inspector_back.set_margin_top(6);
        inspector_back.set_visible(false);
        inspector_back.append(&back);
        inspector_back.append(&back_title);

        let inspector_split = adw::OverlaySplitView::builder()
            .content(&browser)
            .sidebar_position(gtk::PackType::End)
            .sidebar_width_fraction(0.38)
            .min_sidebar_width(260.0)
            .max_sidebar_width(360.0)
            .show_sidebar(false)
            .build();

        let context_popover = gtk::PopoverMenu::from_model(None::<&gio::MenuModel>);
        context_popover.set_has_arrow(false);
        context_popover.set_parent(&browser);

        let back_btn_clone = back_to_import;
        back_btn_clone.set_action_name(Some("win.back-to-import"));

        QueueView {
            heading,
            tabs,
            tab_key: RefCell::default(),
            filter_menu,
            filter_checks,
            burst_button,
            search_toggle,
            search_inline,
            search_below,
            search_entry,
            search_entry_below,
            inspector_toggle,
            view_toggle,
            more_menu,
            inspector_split,
            inspector_back,
            browser,
            list_headings,
            grid,
            cells: RefCell::default(),
            list,
            back,
            empty_page,
            empty_review_page,
            clear_filters_btn,
            model,
            selection,
            focused_index: Cell::new(None),
            entries_cache: RefCell::default(),
            context_popover,
            context_target: Cell::new(None),
        }
    }
}

pub fn selected_queue_index(app: &Shared) -> Option<usize> {
    app.w.queue.focused_index.get()
}

pub fn focus_index(app: &Shared, queue_idx: usize) {
    app.w.queue.focused_index.set(Some(queue_idx));
    if !app.w.queue.inspector_split.is_collapsed() {
        app.w.queue.inspector_split.set_show_sidebar(true);
    }
    super::inspector::show(app);
    super::sync(app);
}

fn show_context_menu(
    app: &Shared,
    item: &PhotoItem,
    index: usize,
    x: f64,
    y: f64,
    src: &gtk::Widget,
) {
    let q = &app.w.queue;
    let step = app.flow.get().step();
    let is_results = step == Step::Results;
    let has_burst = item.burst.is_some();
    let can_cover = !is_results
        && item.is_motion
        && !app.busy()
        && app.settings.borrow().export_mode != ExportMode::AuxiliaryOnly
        && (item.requires_manual_frame || app.has_cover_candidates_for(item));

    q.context_target.set(Some(index));

    let menu = gio::Menu::new();
    if !is_results && has_burst {
        menu.append(
            Some(&gettext("Inspect Burst Group and Representative…")),
            Some("win.burst-review"),
        );
    }
    if can_cover {
        let lbl = if item.requires_manual_frame {
            gettext("Choose Main Video Frame…")
        } else {
            gettext("Choose High-Resolution Cover…")
        };
        menu.append(Some(&lbl), Some("win.ctx-choose-cover"));
    }
    menu.append(
        Some(&gettext("Preview and Plan")),
        Some("win.ctx-preview-item"),
    );
    menu.append(Some(&gettext("Copy File Path")), Some("win.ctx-copy-path"));
    menu.append(
        Some(&gettext("Show Original File")),
        Some("win.ctx-reveal-source"),
    );
    menu.append(Some(&gettext("Copy Details")), Some("win.ctx-copy-detail"));

    q.context_popover.set_menu_model(Some(&menu));
    let pt = gtk::graphene::Point::new(x as f32, y as f32);
    if let Some(p) = src.compute_point(&q.browser, &pt) {
        q.context_popover.set_pointing_to(Some(&gdk::Rectangle::new(
            p.x() as i32,
            p.y() as i32,
            1,
            1,
        )));
    }
    q.context_popover.popup();
}

pub fn connect(app: &Shared) {
    let q = &app.w.queue;
    q.grid.set_factory(Some(&item_factory(app, true)));
    q.list.set_factory(Some(&item_factory(app, false)));
    q.list.set_header_factory(Some(&header_factory(app)));

    // Drag & drop files and folders onto the photo browser.
    let drop_target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let a = app.clone();
    drop_target.connect_enter(move |_, _, _| {
        let step = a.flow.get().step();
        let allowed =
            !matches!(step, Step::Preview | Step::Results) && !a.busy() && a.target_confirmed.get();
        if allowed {
            a.w.queue.browser.add_css_class("drop-target");
            gdk::DragAction::COPY
        } else {
            gdk::DragAction::empty()
        }
    });
    let a = app.clone();
    drop_target.connect_leave(move |_| {
        a.w.queue.browser.remove_css_class("drop-target");
    });
    let a = app.clone();
    drop_target.connect_drop(move |_, value, _, _| {
        a.w.queue.browser.remove_css_class("drop-target");
        let step = a.flow.get().step();
        if matches!(step, Step::Preview | Step::Results) || a.busy() || !a.target_confirmed.get() {
            return false;
        }
        let Ok(file_list) = value.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<PathBuf> = file_list
            .files()
            .into_iter()
            .filter_map(|f| f.path())
            .collect();
        if paths.is_empty() {
            return false;
        }
        super::sources::add_paths(&a, paths);
        true
    });
    q.browser.add_controller(drop_target);

    // Back-to-import action (empty review state).
    let back_import = gio::SimpleAction::new("back-to-import", None);
    let a = app.clone();
    back_import.connect_activate(move |_, _| {
        a.update_flow(|f| f.set_step(Step::Import));
        super::sync(&a);
    });
    app.w.window.add_action(&back_import);

    // Context menu actions.
    let add_ctx = |name: &str, f: fn(&Shared, usize)| {
        let act = gio::SimpleAction::new(name, None);
        let a = app.clone();
        act.connect_activate(move |_, _| {
            if let Some(idx) = a.w.queue.context_target.get() {
                f(&a, idx);
            }
        });
        app.w.window.add_action(&act);
    };
    add_ctx("ctx-choose-cover", super::cover::present);
    add_ctx("ctx-preview-item", |a, idx| {
        focus_index(a, idx);
        a.w.queue.inspector_split.set_show_sidebar(true);
    });
    add_ctx("ctx-copy-path", |a, idx| {
        if let Some(it) = a.queue.borrow().get(idx) {
            a.w.window.clipboard().set_text(&it.id);
            a.toast(&gettext("Copied to clipboard"));
        }
    });
    add_ctx("ctx-reveal-source", |a, idx| {
        if let Some(src) = a.queue.borrow().get(idx).map(|it| it.source.clone()) {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(src)));
            launcher.open_containing_folder(Some(&a.w.window), gio::Cancellable::NONE, |_| {});
        }
    });
    add_ctx("ctx-copy-detail", |a, idx| {
        if let Some(it) = a.queue.borrow().get(idx) {
            a.w.window.clipboard().set_text(&it.detail);
            a.toast(&gettext("Copied to clipboard"));
        }
    });

    let a = app.clone();
    q.tabs.connect_active_name_notify(move |g| {
        if a.binding.get() {
            return;
        }
        let name = g.active_name().map(|n| n.to_string()).unwrap_or_default();
        {
            let mut queue = a.queue.borrow_mut();
            let results = a.flow.get().step() == Step::Results;
            let mut tab = queue.tab.clone();
            if results {
                tab.result = ResultState::ALL
                    .iter()
                    .find(|s| format!("{s:?}") == name)
                    .copied();
            } else {
                tab.features = Feature::ALL
                    .iter()
                    .find(|f| format!("{f:?}") == name)
                    .map(|f| [*f].into())
                    .unwrap_or_default();
            }
            queue.tab = tab;
        }
        super::sync(&a);
    });
    for (feature, check) in &q.filter_checks {
        let a = app.clone();
        let feature = *feature;
        check.connect_toggled(move |c| {
            if a.binding.get() {
                return;
            }
            {
                let mut queue = a.queue.borrow_mut();
                if c.is_active() {
                    queue.tab.features.insert(feature);
                } else {
                    queue.tab.features.remove(&feature);
                }
            }
            super::sync(&a);
        });
    }
    let clear = gio::SimpleAction::new("clear-feature-filters", None);
    let a = app.clone();
    clear.connect_activate(move |_, _| {
        a.queue.borrow_mut().tab.features.clear();
        super::sync(&a);
    });
    app.w.window.add_action(&clear);

    let a = app.clone();
    q.search_entry.connect_search_changed(move |e| {
        a.queue.borrow_mut().set_search(&e.text());
        if !e.text().is_empty() && !a.search_expanded.get() {
            a.search_expanded.set(true);
        }
        super::sync(&a);
    });
    for entry in [&q.search_entry, &q.search_entry_below] {
        let a = app.clone();
        entry.connect_stop_search(move |_| close_search(&a));
    }

    let a = app.clone();
    q.inspector_toggle.connect_toggled(move |t| {
        a.w.queue.inspector_split.set_show_sidebar(t.is_active());
    });
    let a = app.clone();
    q.inspector_split.connect_show_sidebar_notify(move |s| {
        if a.w.queue.inspector_toggle.is_active() != s.shows_sidebar() {
            a.w.queue.inspector_toggle.set_active(s.shows_sidebar());
        }
    });
    let a = app.clone();
    q.back
        .connect_clicked(move |_| a.w.queue.inspector_split.set_show_sidebar(false));
    let a = app.clone();
    q.view_toggle.connect_clicked(move |_| {
        a.prefers_grid.set(!a.prefers_grid.get());
        super::sync(&a);
    });

    let a = app.clone();
    q.selection.connect_selected_item_notify(move |s| {
        if a.binding.get() {
            return;
        }
        let pos = s.selected();
        let queue_idx = (pos != gtk::INVALID_LIST_POSITION)
            .then(|| a.w.queue.model.entry(pos))
            .flatten()
            .and_then(|e| match e {
                DisplayEntry::Photo(i) => Some(i),
                DisplayEntry::Section { .. } => None,
                DisplayEntry::BurstCard { rep_index, .. } => Some(rep_index),
                DisplayEntry::BurstHeader { member_indices, .. } => member_indices.first().copied(),
            });
        a.w.queue.focused_index.set(queue_idx);
        if queue_idx.is_some() && !a.w.queue.inspector_split.is_collapsed() {
            a.w.queue.inspector_split.set_show_sidebar(true);
        }
        super::inspector::show(&a);
        super::sync(&a);
    });
}

pub fn toggle_search(app: &Shared) {
    if app.search_expanded.get() {
        close_search(app);
    } else {
        app.search_expanded.set(true);
        super::sync(app);
        let q = &app.w.queue;
        if q.search_inline.is_visible() {
            q.search_entry.grab_focus();
        } else {
            q.search_entry_below.grab_focus();
        }
    }
}

fn close_search(app: &Shared) {
    app.search_expanded.set(false);
    app.w.queue.search_entry.set_text("");
    super::sync(app);
}

pub fn clear_filters(app: &Shared) {
    {
        let mut q = app.queue.borrow_mut();
        q.tab = Tab::all();
        q.set_source(None);
        q.set_search("");
    }
    app.w.queue.search_entry.set_text("");
    super::sync(app);
}

/// Incrementally scan all sources via `InspectionCache` (off the main thread).
pub fn scan(app: &Shared, preserving_results: bool) {
    let generation = app.scan_generation.get() + 1;
    app.scan_generation.set(generation);
    if let Some(t) = app.scan_token.borrow_mut().take() {
        t.cancel();
    }
    let sources = app.sources.borrow().paths();
    if sources.is_empty() {
        app.scanning.set(false);
        app.progress.borrow_mut().take();
        app.scan_complete.set(false);
        app.queue.borrow_mut().clear();
        app.groups.borrow_mut().clear();
        app.groups_revision
            .set(app.groups_revision.get().wrapping_add(1));
        app.w.queue.focused_index.set(None);
        let f = app.facts();
        app.update_flow(|flow| flow.sources_emptied(&f));
        super::sync(app);
        return;
    }
    app.scanning.set(true);
    app.scan_complete.set(false);
    super::sync(app);
    let direction = app.settings.borrow().direction;
    let cache = app.cache.clone();
    let token = Arc::new(StopToken::new());
    *app.scan_token.borrow_mut() = Some(token.clone());
    let progress = Arc::new(engine::SharedProgress::default());
    *app.progress.borrow_mut() = Some(Default::default());
    let a = app.clone();
    let scan_progress = progress.clone();
    let had_rows = !app.queue.borrow().is_empty();
    let poll = glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
        if a.scan_generation.get() != generation {
            return glib::ControlFlow::Continue;
        }
        if let Some(rows) = scan_progress.take_scan_preview() {
            if !had_rows {
                a.queue.borrow_mut().replace(rows, direction, false);
                super::sync(&a);
            }
        }
        let snap = scan_progress.snapshot();
        if a.progress.borrow().as_ref() != Some(&snap) {
            *a.progress.borrow_mut() = Some(snap);
            super::window::sync(&a);
        }
        glib::ControlFlow::Continue
    });
    let a = app.clone();
    glib::spawn_future_local(async move {
        let tok = token.clone();
        let reply = gio::spawn_blocking(move || -> Result<(Vec<Value>, Vec<Value>), String> {
            let rows =
                engine::scan_cached(&cache, &sources, direction.engine(), progress, tok.clone())?;
            let groups = if !tok.is_cancelled()
                && direction.supports_burst()
                && rows.iter().any(|r| r["burst"].is_object())
            {
                engine::run(
                    &json!({"mode": "burst-plan", "scan_rows": rows}),
                    Arc::default(),
                    tok,
                )
                .map(|v| v["groups"].as_array().cloned().unwrap_or_default())?
            } else {
                Vec::new()
            };
            Ok((rows, groups))
        })
        .await
        .unwrap_or_else(|_| Err(gettext("The scan stopped unexpectedly.")));
        poll.remove();
        if a.scan_generation.get() != generation {
            return;
        }
        a.scanning.set(false);
        a.progress.borrow_mut().take();
        a.scan_token.borrow_mut().take();
        let cancelled = token.is_cancelled();
        match reply {
            Ok(_) if cancelled && had_rows => {
                a.scan_complete.set(false);
            }
            Ok((rows, groups)) => {
                a.scan_complete.set(!cancelled);
                a.queue
                    .borrow_mut()
                    .replace(rows, direction, preserving_results);
                let parsed_groups: Vec<BurstGroup> =
                    groups.iter().filter_map(BurstGroup::from_json).collect();
                // Prune stale burst choices against new group signatures.
                let pruned =
                    prune_burst_choices(&parsed_groups, &a.settings.borrow().burst_choices);
                a.settings.borrow_mut().burst_choices = pruned;
                *a.groups.borrow_mut() = parsed_groups;
                a.groups_revision
                    .set(a.groups_revision.get().wrapping_add(1));
                // Drop stale cover capability entries when sources vanished.
                let valid: HashSet<String> = a
                    .queue
                    .borrow()
                    .items()
                    .iter()
                    .map(|it| it.id.clone())
                    .collect();
                a.cover_caps.borrow_mut().retain(|k, _| valid.contains(k));
                if let Some(fi) = a.w.queue.focused_index.get() {
                    if fi >= a.queue.borrow().len() {
                        a.w.queue.focused_index.set(None);
                    }
                }
            }
            Err(message) => {
                a.scan_complete.set(false);
                if !cancelled {
                    a.toast(&message);
                }
            }
        }
        super::sync(&a);
    });
}

pub fn stop_scan(app: &Shared) {
    if let Some(t) = app.scan_token.borrow_mut().take() {
        t.cancel();
    }
}

/// Lazily check if a `to-apple` motion photo has HD cover candidates.
/// Skips `preview-cover` file reads when the shared scan row already computed
/// `has_cover_candidates`; only legacy/unpopulated rows fall back to async probing.
fn request_cover_caps(app: &Shared, item: &PhotoItem) {
    if item.has_cover_candidates.is_some() {
        return;
    }
    if !NATIVE_CODECS
        || !item.is_motion
        || item.requires_manual_frame
        || app.settings.borrow().direction != crate::model::settings::Direction::ToApple
    {
        return;
    }
    let sig = item.manual_signature();
    {
        let mut caps = app.cover_caps.borrow_mut();
        if caps.get(&item.id).is_some_and(|(s, _)| s == &sig) {
            return;
        }
        caps.insert(item.id.clone(), (sig.clone(), None));
    }
    let id = item.id.clone();
    let src = item.source.clone();
    let a = app.clone();
    glib::spawn_future_local(async move {
        let available = gio::spawn_blocking(move || {
            let token = Arc::new(StopToken::new());
            engine::run(
                &json!({"mode": "preview-cover", "input": src, "direction": "to-apple"}),
                Arc::default(),
                token,
            )
            .ok()
            .and_then(|v| v["candidates"].as_array().map(|arr| !arr.is_empty()))
            .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        let matches = a
            .cover_caps
            .borrow()
            .get(&id)
            .is_some_and(|(s, _)| s == &sig);
        if matches {
            a.cover_caps
                .borrow_mut()
                .insert(id.clone(), (sig, Some(available)));
            if available {
                super::queue::refresh(&a);
                super::inspector::show(&a);
            }
        }
    });
}

fn build_entries(app: &Shared, indices: &[usize], grid: bool) -> Vec<DisplayEntry> {
    let queue = app.queue.borrow();
    let groups = app.groups.borrow();
    let expanded = app.expanded_burst_groups.borrow();
    let mut membership: HashMap<&str, &BurstGroup> = HashMap::new();
    for g in groups.iter() {
        for m in &g.members {
            membership.entry(m.source.as_str()).or_insert(g);
        }
    }
    let visible_by_id: HashMap<&str, usize> = indices
        .iter()
        .filter_map(|&i| queue.get(i).map(|it| (it.id.as_str(), i)))
        .collect();
    let mut seen_groups: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for &idx in indices {
        let Some(item) = queue.get(idx) else {
            continue;
        };
        let Some(group) = membership.get(item.id.as_str()).copied() else {
            out.push(DisplayEntry::Photo(idx));
            continue;
        };
        if !seen_groups.insert(group.id.as_str()) {
            continue;
        }
        let members: Vec<usize> = group
            .members
            .iter()
            .filter_map(|m| visible_by_id.get(m.source.as_str()).copied())
            .collect();
        if grid {
            let rep_id = app
                .with_plan(|p| {
                    p.burst(&group.id)
                        .and_then(|b| b.choice.representative.clone())
                })
                .or_else(|| group.representative.clone());
            let rep_index = rep_id
                .as_deref()
                .and_then(|r| visible_by_id.get(r).copied())
                .or_else(|| members.first().copied())
                .unwrap_or(idx);
            out.push(DisplayEntry::BurstCard {
                group_id: group.id.clone(),
                member_indices: members,
                rep_index,
            });
        } else {
            out.push(DisplayEntry::BurstHeader {
                group_id: group.id.clone(),
                member_indices: members.clone(),
            });
            if expanded.contains(&group.id) {
                for m in members {
                    out.push(DisplayEntry::Photo(m));
                }
            }
        }
    }
    out
}

/// Refill the browser, tabs, section headers, and tools from the queue & plan.
pub fn refresh(app: &Shared) {
    let q = &app.w.queue;
    let step = app.flow.get().step();
    let reviews = matches!(step, Step::Preview | Step::Results);
    sync_tabs(app);

    q.filter_menu.set_visible(step == Step::Results);
    {
        let queue = app.queue.borrow();
        let n = queue.tab.features.len();
        q.filter_menu.set_label(&if n == 0 {
            gettext("Filter")
        } else {
            fill(&gettext("Filter {count}"), &[("count", &n.to_string())])
        });
        app.binding.set(true);
        for (f, c) in &q.filter_checks {
            c.set_active(queue.tab.features.contains(f));
        }
        app.binding.set(false);
    }
    let groups = app.groups.borrow().clone();
    q.burst_button.set_visible(!reviews && !groups.is_empty());
    q.burst_button.set_sensitive(!app.busy());
    q.burst_button.set_tooltip_text(Some(&fill(
        &gettext("Inspect burst groups: {groups} groups · {frames} frames"),
        &[
            ("groups", &groups.len().to_string()),
            (
                "frames",
                &groups
                    .iter()
                    .map(|g| g.members.len())
                    .sum::<usize>()
                    .to_string(),
            ),
        ],
    )));
    let expanded = app.search_expanded.get();
    q.search_inline.set_reveal_child(expanded);
    q.search_below.set_reveal_child(expanded);
    q.search_toggle
        .set_visible(!expanded || !q.search_inline.is_visible());
    q.inspector_toggle
        .set_sensitive(!app.queue.borrow().is_empty());
    let grid = app.prefers_grid.get();
    q.view_toggle.set_icon_name(if grid {
        "view-list-bullet-symbolic"
    } else {
        "view-grid-symbolic"
    });
    q.view_toggle.set_tooltip_text(Some(&gettext(if grid {
        "Switch to List"
    } else {
        "Switch to Grid"
    })));
    q.more_menu.set_visible(!reviews);

    let dir = app.settings.borrow().direction;
    let desc = if app.target_confirmed.get() {
        import_scope_description(dir)
    } else {
        gettext("Choose a conversion direction first")
    };
    q.empty_page.set_description(Some(&desc));
    q.empty_review_page
        .set_title(&gettext(if step == Step::Preview {
            "No photos selected for this run"
        } else {
            "No photo results for this run"
        }));
    let total_items = app.queue.borrow().len();
    let has_filters = {
        let queue = app.queue.borrow();
        !queue.tab.features.is_empty()
            || queue.tab.result.is_some()
            || queue.source().is_some()
            || !queue.search().is_empty()
    };
    q.clear_filters_btn.set_label(&fill(
        &gettext(if has_filters {
            "Clear Filters and View All {count} Photos"
        } else {
            "View All {count} Photos"
        }),
        &[("count", &total_items.to_string())],
    ));

    let base = app.base();
    let base_count = app.queue.borrow().base_count(base);
    let visible = app.queue.borrow().visible(base);

    let (entries, spans) = if step == Step::Preview {
        let mut buckets: [Vec<usize>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        app.with_plan(|p| {
            let queue = app.queue.borrow();
            for &i in &visible {
                let b = queue
                    .get(i)
                    .map_or(Bucket::NotConverted, |it| p.bucket(&it.id));
                buckets[b as usize].push(i);
            }
        });
        let mut all_entries = Vec::new();
        let mut spans = Vec::new();
        for (bucket, subset) in [Bucket::Ready, Bucket::Risk, Bucket::NotConverted]
            .into_iter()
            .zip(buckets)
        {
            if subset.is_empty() {
                continue;
            }
            let start = all_entries.len() as u32;
            if grid {
                // GtkGridView only gained full-width section headers in 4.26.
                // Keep bucket markers in the virtual model on supported GTK.
                all_entries.push(DisplayEntry::Section {
                    bucket,
                    title: gettext(bucket.heading()),
                    count: subset.len(),
                });
            }
            let built = build_entries(app, &subset, grid);
            all_entries.extend(built);
            let end = all_entries.len() as u32;
            spans.push(SectionSpan {
                start,
                end,
                bucket: Some(bucket),
                title: Some(gettext(bucket.heading())),
                count: subset.len(),
            });
        }
        (all_entries, spans)
    } else {
        let built = build_entries(app, &visible, grid);
        let len = built.len() as u32;
        (
            built,
            if len > 0 {
                vec![SectionSpan {
                    start: 0,
                    end: len,
                    bucket: None,
                    title: None,
                    count: len as usize,
                }]
            } else {
                Vec::new()
            },
        )
    };

    app.binding.set(true);
    q.model.set_data(&entries, spans);
    *q.entries_cache.borrow_mut() = entries;
    if let Some(fi) = q.focused_index.get() {
        let pos = q.entries_cache.borrow().iter().position(|e| match e {
            DisplayEntry::Photo(i) => *i == fi,
            DisplayEntry::BurstCard { rep_index, .. } => *rep_index == fi,
            DisplayEntry::BurstHeader { .. } | DisplayEntry::Section { .. } => false,
        });
        q.selection
            .set_selected(pos.map_or(gtk::INVALID_LIST_POSITION, |p| p as u32));
    } else {
        q.selection.set_selected(gtk::INVALID_LIST_POSITION);
    }
    app.binding.set(false);

    let queue_empty = total_items == 0;
    let page = if app.scanning.get() && queue_empty {
        "scanning"
    } else if reviews && base_count == 0 {
        "empty-review"
    } else if queue_empty {
        "empty"
    } else if visible.is_empty() {
        "no-match"
    } else if grid {
        "grid"
    } else {
        "list"
    };
    q.browser.set_visible_child_name(page);
    let cells: Vec<_> = {
        let mut cells = q.cells.borrow_mut();
        cells.retain(|cell| cell.strong_count() > 0);
        cells.iter().filter_map(std::rc::Weak::upgrade).collect()
    };
    for cell in cells {
        if cell.root.is_mapped() {
            let entry = cell.entry.borrow().clone();
            cell.show(app, entry, cell.grid);
        }
    }
    q.list_headings
        .set_visible(!grid && !visible.is_empty() && !queue_empty);
    if queue_empty {
        q.inspector_split.set_show_sidebar(false);
    }
}

fn sync_tabs(app: &Shared) {
    let q = &app.w.queue;
    let step = app.flow.get().step();
    let base = app.base();
    let queue = app.queue.borrow();
    let mut entries: Vec<(String, String, usize)> = Vec::new();
    entries.push((
        "All".into(),
        gettext("All"),
        queue.tab_count(base, &Tab::all()),
    ));
    let active = if step == Step::Results {
        for s in ResultState::ALL {
            let n = queue.tab_count(base, &Tab::result(s));
            if n > 0 {
                entries.push((format!("{s:?}"), result_title(s), n));
            }
        }
        queue
            .tab
            .result
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| "All".into())
    } else {
        for f in Feature::ALL {
            let n = queue.tab_count(base, &Tab::feature(f));
            if n > 0 || f == Feature::MissingTime {
                entries.push((format!("{f:?}"), feature_title(f), n));
            }
        }
        if queue.tab.features.len() == 1 {
            queue
                .tab
                .features
                .iter()
                .next()
                .map(|f| format!("{f:?}"))
                .unwrap_or_else(|| "All".into())
        } else {
            "All".into()
        }
    };
    let key = format!("{entries:?}|{active}");
    if *q.tab_key.borrow() == key {
        return;
    }
    *q.tab_key.borrow_mut() = key;
    app.binding.set(true);
    q.tabs.remove_all();
    for (name, title, count) in &entries {
        let label = gtk::Label::new(Some(title));
        let n = gtk::Label::new(Some(&count.to_string()));
        n.add_css_class("dim-label");
        n.add_css_class("numeric");
        let child = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        child.set_margin_start(6);
        child.set_margin_end(6);
        child.append(&label);
        child.append(&n);
        let toggle = adw::Toggle::builder()
            .name(name.as_str())
            .child(&child)
            .tooltip(gettext(
                "Filter the view only, without changing this run's scope",
            ))
            .build();
        q.tabs.add(toggle);
    }
    if entries.iter().any(|(n, _, _)| *n == active) {
        q.tabs.set_active_name(Some(&active));
    } else {
        q.tabs.set_active_name(Some("All"));
    }
    app.binding.set(false);
}

// ---- Section Header Factory ----------------------------------------------

fn make_bucket_header(bucket: Option<Bucket>, title: &str, count: usize) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("bucket-header");
    let (icon_name, class) = match bucket {
        Some(Bucket::Ready) => ("object-select-symbolic", "accent"),
        Some(Bucket::Risk) => ("dialog-warning-symbolic", "warning"),
        Some(Bucket::NotConverted) | None => ("action-unavailable-symbolic", "dim-label"),
    };
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class(class);
    let lbl = gtk::Label::builder().label(title).xalign(0.0).build();
    lbl.add_css_class("heading");
    let count_lbl = gtk::Label::new(Some(&count.to_string()));
    count_lbl.add_css_class("tag-muted");
    count_lbl.add_css_class("numeric");
    row.append(&icon);
    row.append(&lbl);
    row.append(&count_lbl);
    row
}

fn header_factory(app: &Shared) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let Some(header) = obj.downcast_ref::<gtk::ListHeader>() else {
            return;
        };
        let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        box_.set_margin_start(14);
        box_.set_margin_end(14);
        box_.set_margin_top(6);
        box_.set_margin_bottom(2);
        header.set_child(Some(&box_));
    });
    let a = app.clone();
    factory.connect_bind(move |_, obj| {
        let Some(header) = obj.downcast_ref::<gtk::ListHeader>() else {
            return;
        };
        let Some(box_) = header.child().and_downcast::<gtk::Box>() else {
            return;
        };
        while let Some(c) = box_.first_child() {
            box_.remove(&c);
        }
        match a.w.queue.model.section_info(header.start()) {
            Some((bucket, title, count)) => {
                box_.append(&make_bucket_header(bucket, &title, count));
                box_.set_visible(true);
            }
            None => box_.set_visible(false),
        }
    });
    factory
}

// ---- Cells ---------------------------------------------------------------

pub fn status_icon(state: Option<ResultState>, bucket: Option<Bucket>) -> &'static str {
    match (state, bucket) {
        (Some(ResultState::Converted), _) => "object-select-symbolic",
        (Some(ResultState::Resumed), _) => "checkbox-checked-symbolic",
        (Some(ResultState::Copied), _) => "edit-copy-symbolic",
        (Some(ResultState::Failed), _) => "dialog-error-symbolic",
        (Some(ResultState::Skipped), _) => "action-unavailable-symbolic",
        (None, Some(Bucket::Ready)) => "view-reveal-symbolic",
        (None, Some(Bucket::Risk)) => "dialog-warning-symbolic",
        (None, _) => "action-unavailable-symbolic",
    }
}

pub fn review_text(app: &Shared, item: &PhotoItem) -> (String, &'static str, bool) {
    let step = app.flow.get().step();
    if step == Step::Results {
        let queue = app.queue.borrow();
        if item.original_export_state == Some(ResultState::Copied)
            && item.result_state == Some(ResultState::Failed)
        {
            return (
                gettext("Conversion failed · Exported unchanged"),
                status_icon(Some(ResultState::Copied), None),
                false,
            );
        }
        if let Some((state, _)) = queue.result(item) {
            return (
                result_title(state),
                status_icon(Some(state), None),
                state == ResultState::Failed,
            );
        }
        return (
            gettext("Not converted in this run"),
            status_icon(None, None),
            false,
        );
    }
    app.with_plan(|p| {
        let status = p
            .item(&item.id)
            .map(|it| it.anticipated_status.clone())
            .unwrap_or_else(|| gettext("Not converted in this run"));
        let bucket = p.bucket(&item.id);
        (status, status_icon(None, Some(bucket)), false)
    })
}

fn group_review_text(app: &Shared, members: &[usize]) -> String {
    let q = app.queue.borrow();
    let mut titles = HashSet::new();
    for &m in members {
        if let Some(it) = q.get(m) {
            titles.insert(review_text(app, it).0);
        }
    }
    if titles.len() == 1 {
        titles.into_iter().next().unwrap_or_default()
    } else if app.flow.get().step() == Step::Preview {
        gettext("Partly executable; expand to inspect")
    } else {
        gettext("Mixed results; expand to inspect")
    }
}

struct Cell_ {
    root: gtk::Box,
    frame: gtk::Overlay,
    picture: gtk::Picture,
    check: gtk::CheckButton,
    expand_btn: gtk::Button,
    badges: adw::WrapBox,
    state_pill: gtk::Label,
    cover: gtk::Button,
    name: gtk::Label,
    caption: gtk::Label,
    hdr_col: gtk::Label,
    cover_col: gtk::Label,
    status_icon: gtk::Image,
    entry: RefCell<Option<DisplayEntry>>,
    path_sig: RefCell<(PathBuf, String)>,
    updating: Cell<bool>,
    grid: bool,
    visual: RefCell<Option<CellVisual>>,
    listener: RefCell<Option<Rc<ThumbCallback>>>,
}

#[derive(PartialEq)]
struct CellVisual {
    entry: DisplayEntry,
    photo: Option<PhotoItem>,
    step: Step,
    busy: bool,
    focused: bool,
    checked: bool,
    status: Option<(String, &'static str, bool)>,
    states: Option<(PhotoState, PhotoState)>,
    cover_available: bool,
    cover_route: bool,
    burst_selection: Option<(usize, usize, bool)>,
    group_review: Option<String>,
}

fn badge(text: Option<&str>, icon: Option<&str>, tooltip: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    b.add_css_class("osd");
    b.add_css_class("media-pill");
    b.set_valign(gtk::Align::Center);
    if let Some(icon) = icon {
        let i = gtk::Image::from_icon_name(icon);
        i.set_pixel_size(12);
        b.append(&i);
    }
    if let Some(text) = text {
        let l = gtk::Label::new(Some(text));
        l.add_css_class("caption-heading");
        b.append(&l);
    }
    b.set_tooltip_text(Some(tooltip));
    b.upcast()
}

impl Cell_ {
    fn new(grid: bool) -> Rc<Cell_> {
        let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
        placeholder.set_pixel_size(if grid { 40 } else { 20 });
        placeholder.add_css_class("dim-label");
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .build();
        let frame = gtk::Overlay::builder()
            .child(&placeholder)
            .overflow(gtk::Overflow::Hidden)
            .build();
        frame.add_css_class("media-stage");
        frame.add_overlay(&picture);
        let badges = adw::WrapBox::builder()
            .child_spacing(4)
            .line_spacing(4)
            .build();
        badges.set_halign(gtk::Align::Start);
        badges.set_valign(gtk::Align::Start);
        badges.set_margin_start(8);
        badges.set_margin_end(8);
        badges.set_margin_top(8);
        let state_pill = gtk::Label::new(None);
        state_pill.add_css_class("osd");
        state_pill.add_css_class("caption");
        state_pill.add_css_class("media-pill");
        state_pill.set_halign(gtk::Align::End);
        state_pill.set_valign(gtk::Align::End);
        state_pill.set_margin_end(8);
        state_pill.set_margin_bottom(8);
        state_pill.set_visible(false);
        let cover = gtk::Button::with_label(&gettext("Choose Cover…"));
        cover.add_css_class("osd");
        cover.add_css_class("caption");
        cover.add_css_class("media-pill-btn");
        cover.set_halign(gtk::Align::Start);
        cover.set_valign(gtk::Align::End);
        cover.set_margin_start(8);
        cover.set_margin_bottom(8);
        cover.set_visible(false);
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .tooltip_text(gettext("Select this photo"))
            .build();
        let expand_btn = gtk::Button::from_icon_name("pan-end-symbolic");
        expand_btn.add_css_class("flat");
        expand_btn.set_valign(gtk::Align::Center);
        expand_btn.set_visible(false);
        let status_icon = gtk::Image::from_icon_name("view-reveal-symbolic");
        status_icon.set_visible(false);
        let name = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .xalign(0.0)
            .build();
        name.add_css_class("heading");
        let caption = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .lines(1)
            .build();
        caption.add_css_class("caption");
        caption.add_css_class("dim-label");
        let hdr_col = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .width_request(128)
            .visible(!grid)
            .build();
        hdr_col.add_css_class("caption");
        hdr_col.add_css_class("dim-label");
        let cover_col = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .width_request(104)
            .visible(!grid)
            .build();
        cover_col.add_css_class("caption");
        cover_col.add_css_class("dim-label");
        cover_col.add_css_class("numeric");

        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&name);
        text.append(&caption);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.append(&check);
        footer.append(&expand_btn);
        footer.append(&status_icon);
        footer.append(&text);
        let root = if grid {
            frame.set_height_request(132);
            frame.add_overlay(&badges);
            frame.add_overlay(&state_pill);
            frame.add_overlay(&cover);
            footer.add_css_class("photo-card-footer");
            footer.set_margin_start(10);
            footer.set_margin_end(10);
            footer.set_margin_top(8);
            footer.set_margin_bottom(8);
            let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
            card.set_width_request(188);
            card.add_css_class("photo-card");
            card.set_overflow(gtk::Overflow::Hidden);
            card.append(&frame);
            card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            card.append(&footer);
            card
        } else {
            frame.set_size_request(40, 40);
            frame.add_css_class("list-thumb");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.set_margin_start(8);
            row.set_margin_end(8);
            row.set_margin_top(4);
            row.set_margin_bottom(4);
            row.append(&check);
            row.append(&expand_btn);
            row.append(&frame);
            text.set_hexpand(true);
            row.append(&text);
            row.append(&hdr_col);
            row.append(&cover_col);
            row.append(&status_icon);
            row.append(&cover);
            row.append(&badges);
            cover.set_valign(gtk::Align::Center);
            cover.set_margin_start(0);
            cover.set_margin_bottom(0);
            badges.set_valign(gtk::Align::Center);
            badges.set_margin_start(0);
            badges.set_margin_end(0);
            badges.set_margin_top(0);
            row
        };
        Rc::new(Cell_ {
            root,
            frame,
            picture,
            check,
            expand_btn,
            badges,
            state_pill,
            cover,
            name,
            caption,
            hdr_col,
            cover_col,
            status_icon,
            entry: RefCell::new(None),
            path_sig: RefCell::default(),
            updating: Cell::new(false),
            grid,
            visual: RefCell::default(),
            listener: RefCell::default(),
        })
    }

    fn show_photo(&self, app: &Shared, index: usize, item: &PhotoItem, grid: bool) {
        self.show_thumbnail(app, item);
        self.frame.set_visible(true);
        self.expand_btn.set_visible(false);
        self.name.set_label(&item.name);
        self.root.set_tooltip_text(Some(&format!(
            "{}\n{}{}\n{}",
            item.relative,
            gettext("Cover: "),
            item.cover,
            item.detail
        )));
        while let Some(c) = self.badges.first_child() {
            self.badges.remove(&c);
        }
        if item.burst.is_some() {
            self.badges.append(&badge(
                Some(&gettext("Burst")),
                Some("view-paged-symbolic"),
                &gettext("Burst"),
            ));
        }
        if item.is_motion {
            self.badges.append(&badge(
                None,
                Some("camera-video-symbolic"),
                &gettext("Live Photo"),
            ));
        }
        if item.hdr_raw.to_lowercase().contains("hdr") || item.hdr.to_lowercase().contains("hdr") {
            let short = if item.hdr_kind.as_deref() == Some("honor_private")
                || item.hdr_raw.contains("私有")
            {
                gettext("Private HDR")
            } else {
                "HDR".into()
            };
            self.badges.append(&badge(Some(&short), None, &item.hdr));
        }
        if item.capture_time_missing == Some(true) {
            self.badges.append(&badge(
                Some(&gettext("Missing Date")),
                Some("alarm-symbolic"),
                &gettext("Missing Date"),
            ));
        }

        let step = app.flow.get().step();
        let reviews = matches!(step, Step::Preview | Step::Results);
        let checked = app.queue.borrow().is_checked(index);
        let focused = app.w.queue.focused_index.get() == Some(index);
        if grid {
            if checked && !reviews {
                self.root.add_css_class("photo-selected");
            } else {
                self.root.remove_css_class("photo-selected");
            }
            if focused {
                self.root.add_css_class("photo-focused");
            } else {
                self.root.remove_css_class("photo-focused");
            }
        }
        self.check.set_visible(!reviews);
        self.check.set_inconsistent(false);
        self.status_icon.set_visible(reviews);
        let (cat, disp) = app.with_plan(|p| (p.category(&item.id), p.display_state(&item.id)));

        if reviews {
            let (text, icon, error) = review_text(app, item);
            self.caption.set_label(&text);
            self.status_icon.set_icon_name(Some(icon));
            self.state_pill.set_visible(false);
            if error {
                self.caption.add_css_class("error");
            } else {
                self.caption.remove_css_class("error");
            }
        } else {
            self.caption.remove_css_class("error");
            self.caption.set_label(&if focused {
                gettext("Current preview")
            } else if item.manufacturer_raw.is_empty() || item.manufacturer_raw == "未知" {
                String::new()
            } else {
                item.manufacturer.clone()
            });
            if grid && cat != PhotoState::Ready {
                self.state_pill.set_label(&gettext(disp.title()));
                self.state_pill.set_visible(true);
            } else {
                self.state_pill.set_visible(false);
            }
            self.check.set_active(checked);
            self.check.set_sensitive(!app.busy());
        }

        if !grid {
            let mut hdr_txt = item.hdr.clone();
            if item.capture_time_missing == Some(true) {
                hdr_txt.push_str(" · ");
                hdr_txt.push_str(&gettext("Missing Date"));
            }
            self.hdr_col.set_label(&hdr_txt);
            self.cover_col.set_label(&item.cover);
        }

        request_cover_caps(app, item);
        let show_cover = !reviews
            && item.is_motion
            && app.settings.borrow().direction == crate::model::settings::Direction::ToApple
            && app.settings.borrow().export_mode != ExportMode::AuxiliaryOnly
            && (item.requires_manual_frame || app.has_cover_candidates_for(item));
        self.cover.set_visible(show_cover);
        self.cover
            .set_label(&gettext(if item.requires_manual_frame {
                "Choose Frame…"
            } else {
                "Choose Cover…"
            }));
        self.cover.set_sensitive(!app.busy());
    }

    fn show_burst_card(&self, app: &Shared, group_id: &str, members: &[usize], rep_index: usize) {
        let Some(rep) = app.queue.borrow().get(rep_index).cloned() else {
            return;
        };
        self.show_thumbnail(app, &rep);
        self.frame.set_visible(true);
        self.expand_btn.set_visible(false);
        self.cover.set_visible(false);
        self.state_pill.set_visible(false);
        while let Some(c) = self.badges.first_child() {
            self.badges.remove(&c);
        }
        self.badges.append(&badge(
            Some(&gettext("Burst")),
            Some("view-paged-symbolic"),
            &gettext("Burst"),
        ));
        self.name.set_label(&rep.name);
        let step = app.flow.get().step();
        let reviews = matches!(step, Step::Preview | Step::Results);
        let total = app
            .groups
            .borrow()
            .iter()
            .find(|g| g.id == group_id)
            .map_or(members.len(), |g| g.members.len());
        let selected = app
            .with_plan(|p| p.burst(group_id).map(|b| b.selected_count))
            .unwrap_or(0);
        self.check.set_visible(!reviews);
        self.check
            .set_inconsistent(selected > 0 && selected < total);
        self.check.set_active(selected == total && total > 0);
        self.check.set_sensitive(!app.busy());
        self.status_icon.set_visible(reviews);
        if reviews {
            self.caption.set_label(&group_review_text(app, members));
            self.status_icon.set_icon_name(Some("view-paged-symbolic"));
        } else {
            self.caption.set_label(&fill(
                &gettext("{count} photos · Preview for members"),
                &[("count", &total.to_string())],
            ));
        }
        if selected > 0 && !reviews {
            self.root.add_css_class("photo-selected");
        } else {
            self.root.remove_css_class("photo-selected");
        }
        self.root.remove_css_class("photo-focused");
    }

    fn show_burst_header(&self, app: &Shared, group_id: &str, members: &[usize]) {
        *self.path_sig.borrow_mut() = (PathBuf::new(), String::new());
        self.frame.set_visible(false);
        self.cover.set_visible(false);
        self.state_pill.set_visible(false);
        self.status_icon.set_visible(false);
        self.hdr_col.set_label("");
        self.cover_col.set_label("");
        while let Some(c) = self.badges.first_child() {
            self.badges.remove(&c);
        }
        let expanded = app.expanded_burst_groups.borrow().contains(group_id);
        self.expand_btn.set_visible(true);
        self.expand_btn.set_icon_name(if expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        let total = app
            .groups
            .borrow()
            .iter()
            .find(|g| g.id == group_id)
            .map_or(members.len(), |g| g.members.len());
        let selected = app
            .with_plan(|p| p.burst(group_id).map(|b| b.selected_count))
            .unwrap_or(0);
        let step = app.flow.get().step();
        let reviews = matches!(step, Step::Preview | Step::Results);
        self.check.set_visible(!reviews);
        self.check
            .set_inconsistent(selected > 0 && selected < total);
        self.check.set_active(selected == total && total > 0);
        self.check.set_sensitive(!app.busy());
        self.name.set_label(&fill(
            &gettext("Burst · {count} photos"),
            &[("count", &total.to_string())],
        ));
        self.caption.set_label(&if reviews {
            group_review_text(app, members)
        } else {
            fill(
                &gettext("{selected} selected"),
                &[("selected", &selected.to_string())],
            )
        });
    }

    fn show_thumbnail(&self, app: &Shared, item: &PhotoItem) {
        let key = (item.source.clone(), item.manual_signature());
        if *self.path_sig.borrow() == key && self.listener.borrow().is_some() {
            return;
        }
        self.picture.set_paintable(None::<&gdk::Paintable>);
        *self.path_sig.borrow_mut() = key.clone();
        let picture = self.picture.downgrade();
        let listener: Rc<ThumbCallback> = Rc::new(move |_, _, texture| {
            if let Some(picture) = picture.upgrade() {
                picture.set_paintable(Some(texture));
            }
        });
        *self.listener.borrow_mut() = Some(listener.clone());
        app.thumbs.watch(&key.0, &key.1, &listener);
    }

    fn visual(&self, app: &Shared, entry: DisplayEntry) -> CellVisual {
        let step = app.flow.get().step();
        let reviews = matches!(step, Step::Preview | Step::Results);
        let (index, group) = match &entry {
            DisplayEntry::Photo(i) => (Some(*i), None),
            DisplayEntry::BurstCard {
                rep_index,
                group_id,
                member_indices,
            } => (Some(*rep_index), Some((group_id, member_indices))),
            DisplayEntry::BurstHeader {
                group_id,
                member_indices,
            } => (None, Some((group_id, member_indices))),
            DisplayEntry::Section { .. } => (None, None),
        };
        let photo = index.and_then(|i| app.queue.borrow().get(i).cloned());
        let checked = index.is_some_and(|i| app.queue.borrow().is_checked(i));
        let focused = index.is_some() && index == app.w.queue.focused_index.get();
        let status = photo
            .as_ref()
            .filter(|_| reviews)
            .map(|item| review_text(app, item));
        let states = photo
            .as_ref()
            .map(|item| app.with_plan(|p| (p.category(&item.id), p.display_state(&item.id))));
        let cover_available = photo
            .as_ref()
            .is_some_and(|item| app.has_cover_candidates_for(item));
        let cover_route = app.settings.borrow().direction
            == crate::model::settings::Direction::ToApple
            && app.settings.borrow().export_mode != ExportMode::AuxiliaryOnly;
        let burst_selection = group.map(|(id, members)| {
            let count = app
                .groups
                .borrow()
                .iter()
                .find(|g| g.id == *id)
                .map_or(members.len(), |g| g.members.len());
            let selected = app.with_plan(|p| p.burst(id).map_or(0, |b| b.selected_count));
            (
                selected,
                count,
                app.expanded_burst_groups.borrow().contains(id),
            )
        });
        let group_review = group
            .filter(|_| reviews)
            .map(|(_, members)| group_review_text(app, members));
        CellVisual {
            entry,
            photo,
            step,
            busy: app.busy(),
            focused,
            checked,
            status,
            states,
            cover_available,
            cover_route,
            burst_selection,
            group_review,
        }
    }

    fn show(&self, app: &Shared, entry: Option<DisplayEntry>, grid: bool) {
        *self.entry.borrow_mut() = entry.clone();
        if entry.is_some() && !self.root.is_mapped() {
            return;
        }
        let visual = entry.clone().map(|entry| self.visual(app, entry));
        if visual.is_some() && *self.visual.borrow() == visual {
            return;
        }
        *self.visual.borrow_mut() = visual;
        self.updating.set(true);
        if !matches!(
            entry,
            Some(DisplayEntry::Photo(_) | DisplayEntry::BurstCard { .. })
        ) {
            self.listener.borrow_mut().take();
            self.picture.set_paintable(None::<&gdk::Paintable>);
        }
        match entry {
            Some(DisplayEntry::Photo(index)) => {
                if let Some(item) = app.queue.borrow().get(index).cloned() {
                    self.show_photo(app, index, &item, grid);
                }
            }
            Some(DisplayEntry::BurstCard {
                group_id,
                member_indices,
                rep_index,
            }) => {
                self.show_burst_card(app, &group_id, &member_indices, rep_index);
            }
            Some(DisplayEntry::BurstHeader {
                group_id,
                member_indices,
            }) => {
                self.show_burst_header(app, &group_id, &member_indices);
            }
            Some(DisplayEntry::Section {
                bucket,
                title,
                count,
            }) => {
                self.frame.set_visible(false);
                self.expand_btn.set_visible(false);
                self.cover.set_visible(false);
                self.check.set_visible(false);
                self.status_icon.set_visible(true);
                self.status_icon
                    .set_icon_name(Some(status_icon(None, Some(bucket))));
                self.root.remove_css_class("photo-selected");
                self.root.remove_css_class("photo-focused");
                self.name.set_label(&title);
                self.caption.set_label(&count.to_string());
                self.caption.remove_css_class("error");
            }
            None => {}
        }
        self.updating.set(false);
    }
}

fn item_factory(app: &Shared, grid: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let a = app.clone();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = Cell_::new(grid);
        list_item.set_child(Some(&cell.root));
        a.w.queue.cells.borrow_mut().push(Rc::downgrade(&cell));

        let app = a.clone();
        let c = Rc::downgrade(&cell);
        cell.check.connect_toggled(move |check| {
            let Some(cell) = c.upgrade() else { return };
            if cell.updating.get() || app.binding.get() || app.busy() {
                return;
            }
            let entry = cell.entry.borrow().clone();
            match entry {
                Some(DisplayEntry::Photo(index)) => {
                    app.queue.borrow_mut().set_checked(index, check.is_active());
                    super::sync(&app);
                }
                Some(DisplayEntry::BurstCard { group_id, .. })
                | Some(DisplayEntry::BurstHeader { group_id, .. }) => {
                    let group = app
                        .groups
                        .borrow()
                        .iter()
                        .find(|g| g.id == group_id)
                        .cloned();
                    if let Some(g) = group {
                        let scope_ids: Vec<String> = app.with_plan(|p| {
                            let q = app.queue.borrow();
                            p.scope_indices()
                                .iter()
                                .filter_map(|&i| q.get(i).map(|it| it.id.clone()))
                                .collect()
                        });
                        let sel = app
                            .with_plan(|p| p.burst(&group_id).map(|b| b.selected_count))
                            .unwrap_or(0);
                        let select_all = sel != g.members.len();
                        app.queue.borrow_mut().select_burst(
                            &scope_ids,
                            &g.member_ids(),
                            select_all,
                        );
                        super::sync(&app);
                    }
                }
                Some(DisplayEntry::Section { .. }) | None => {}
            }
        });

        let app = a.clone();
        let c = Rc::downgrade(&cell);
        cell.expand_btn.connect_clicked(move |_| {
            let Some(cell) = c.upgrade() else { return };
            let entry = cell.entry.borrow().clone();
            if let Some(DisplayEntry::BurstHeader { group_id, .. }) = entry {
                let mut set = app.expanded_burst_groups.borrow_mut();
                if !set.remove(&group_id) {
                    set.insert(group_id);
                }
                drop(set);
                super::sync(&app);
            }
        });

        // Ctrl-click toggles inclusion instead of inspecting (macOS ⌘-click).
        let gesture = gtk::GestureClick::new();
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let app = a.clone();
        let c = Rc::downgrade(&cell);
        gesture.connect_pressed(move |g, _, _, _| {
            let ctrl = g
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK);
            let step = app.flow.get().step();
            if !ctrl || matches!(step, Step::Preview | Step::Results) || app.busy() {
                return;
            }
            let Some(cell) = c.upgrade() else { return };
            let entry = cell.entry.borrow().clone();
            if let Some(DisplayEntry::Photo(index)) = entry {
                g.set_state(gtk::EventSequenceState::Claimed);
                app.queue.borrow_mut().toggle(index);
                super::sync(&app);
            }
        });
        cell.root.add_controller(gesture);

        // Right-click context menu.
        let rclick = gtk::GestureClick::builder().button(3).build();
        let app = a.clone();
        let c = Rc::downgrade(&cell);
        rclick.connect_pressed(move |_, _, x, y| {
            let Some(cell) = c.upgrade() else { return };
            let entry = cell.entry.borrow().clone();
            let index = match entry {
                Some(DisplayEntry::Photo(i)) => Some(i),
                Some(DisplayEntry::BurstCard { rep_index, .. }) => Some(rep_index),
                Some(DisplayEntry::BurstHeader { member_indices, .. }) => {
                    member_indices.first().copied()
                }
                Some(DisplayEntry::Section { .. }) | None => None,
            };
            if let Some(idx) = index {
                if let Some(it) = app.queue.borrow().get(idx).cloned() {
                    show_context_menu(&app, &it, idx, x, y, cell.root.upcast_ref());
                }
            }
        });
        cell.root.add_controller(rclick);

        let app = a.clone();
        let c = Rc::downgrade(&cell);
        cell.cover.connect_clicked(move |_| {
            let Some(cell) = c.upgrade() else { return };
            let entry = cell.entry.borrow().clone();
            if let Some(DisplayEntry::Photo(index)) = entry {
                super::cover::present(&app, index);
            }
        });

        let app = a.clone();
        let weak = Rc::downgrade(&cell);
        cell.root.connect_map(move |_| {
            if let Some(cell) = weak.upgrade() {
                let entry = cell.entry.borrow().clone();
                cell.show(&app, entry, grid);
            }
        });
        let weak = Rc::downgrade(&cell);
        cell.root.connect_unmap(move |_| {
            if let Some(cell) = weak.upgrade() {
                cell.listener.borrow_mut().take();
                cell.visual.borrow_mut().take();
            }
        });
        let app = a.clone();
        list_item.connect_item_notify(move |li| {
            let entry = li
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .map(|o| o.borrow::<DisplayEntry>().clone());
            let selectable = !matches!(entry, Some(DisplayEntry::Section { .. }));
            li.set_selectable(selectable);
            li.set_activatable(selectable);
            cell.show(&app, entry, grid);
        });
    });
    factory
}
