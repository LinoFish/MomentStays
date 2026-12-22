//! Step 1 canvas (macOS `directionCanvas` at `b0854d7`): notice banner,
//! "Common Directions" (Android → Apple, HONOR → Google), and a toggleable
//! "Show experimental directions" section for Apple → Android & Google → HONOR.

use super::Shared;
use crate::i18n::gettext;
use crate::model::flow::Step;
use crate::model::settings::{Preset, Vendor};
use adw::prelude::*;

pub struct DirectionCanvas {
    pub root: gtk::ScrolledWindow,
    experimental_toggle: gtk::CheckButton,
    experimental_hidden_note: gtk::Label,
    experimental_revealer: gtk::Revealer,
    cards: Vec<(Preset, gtk::Button, gtk::Image, gtk::Box)>,
}

pub fn direction_icon(p: Preset) -> &'static str {
    match p {
        Preset::Apple => "folder-pictures-symbolic",
        Preset::GoogleToHonor | Preset::HonorToGoogle => "object-flip-horizontal-symbolic",
        Preset::Android(_) => "phone-symbolic",
    }
}

pub fn card_title(p: Preset) -> String {
    match p {
        Preset::Apple => gettext("Android → Apple"),
        Preset::Android(Vendor::Google) => gettext("Google / General"),
        Preset::Android(v) => vendor_title(v),
        Preset::GoogleToHonor => gettext("Google → HONOR"),
        Preset::HonorToGoogle => gettext("HONOR → Google"),
    }
}

pub fn vendor_title(v: Vendor) -> String {
    match v {
        Vendor::Google => gettext("Google / General"),
        Vendor::Xiaomi => gettext("Xiaomi"),
        Vendor::Samsung => gettext("Samsung"),
        Vendor::Huawei => gettext("Huawei"),
        Vendor::Honor => gettext("HONOR (Fallback)"),
        Vendor::Oppo => "OPPO".into(),
        Vendor::Vivo => "vivo V2".into(),
    }
}

/// macOS `MigrationTargetPreset.title`.
pub fn preset_title(p: Preset) -> String {
    match p {
        Preset::Apple => gettext("Supported photos → Apple (Live / HDR / Burst)"),
        Preset::Android(v) => format!("{}{}", gettext("Apple Live Photos → "), vendor_title(v)),
        Preset::GoogleToHonor => gettext("Google → HONOR (JPEG)"),
        Preset::HonorToGoogle => gettext("HONOR → Google (JPEG)"),
    }
}

fn card_badges(p: Preset) -> Vec<(String, bool)> {
    match p {
        Preset::Apple => vec![
            (gettext("Live"), false),
            (gettext("Static HDR"), false),
            (gettext("Burst"), false),
            (gettext("Exp. EHDR"), true),
        ],
        Preset::HonorToGoogle => vec![
            (gettext("Live"), false),
            (gettext("Static HDR"), false),
            (gettext("JPEG Only"), false),
            (gettext("Exp. EHDR"), true),
        ],
        Preset::GoogleToHonor => vec![
            (gettext("Experimental"), true),
            (gettext("Live"), false),
            (gettext("JPEG Only"), false),
        ],
        Preset::Android(v) => vec![
            (gettext("Experimental"), true),
            (
                if v.supports_heic() {
                    "JPEG / HEIC".into()
                } else {
                    "JPEG".into()
                },
                false,
            ),
        ],
    }
}

fn card_note(p: Preset) -> String {
    match p {
        Preset::Apple => gettext("Android Motion Photos, static HDR, and HONOR/Huawei JPEG bursts"),
        Preset::HonorToGoogle | Preset::GoogleToHonor => {
            gettext("Local files only; HEIC and bursts are unsupported")
        }
        Preset::Android(_) => gettext("Apple Live Photos · Static HDR · Bursts unsupported"),
    }
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    for c in classes {
        l.add_css_class(c);
    }
    l
}

pub fn make_tag(text: &str, muted: bool) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class(if muted { "tag-muted" } else { "tag" });
    l.set_valign(gtk::Align::Center);
    l.set_single_line_mode(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l
}

fn make_card(preset: Preset) -> (gtk::Button, gtk::Image, gtk::Box) {
    let icon = gtk::Image::from_icon_name(direction_icon(preset));
    icon.set_pixel_size(16);
    icon.set_hexpand(true);
    let icon_badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_badge.set_valign(gtk::Align::Start);
    // The image fills the badge, while the text column takes the spare width.
    icon_badge.set_hexpand(false);
    icon_badge.add_css_class("direction-icon-badge");
    icon_badge.append(&icon);

    let title_text = card_title(preset);
    let full_title = preset_title(preset);
    let note_text = card_note(preset);
    let badges = card_badges(preset);
    let title = gtk::Label::builder()
        .label(&title_text)
        .xalign(0.0)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    title.add_css_class("heading");
    title.add_css_class("direction-card-title");

    let badge_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    badge_row.add_css_class("direction-card-tags");
    for (text, muted) in &badges {
        badge_row.append(&make_tag(text, *muted));
    }

    let note = label(&note_text, &["caption", "dim-label", "direction-card-note"]);
    note.set_yalign(0.0);
    note.set_lines(2);
    note.set_ellipsize(gtk::pango::EllipsizeMode::End);

    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.set_hexpand(true);
    text.append(&title);
    text.append(&badge_row);
    text.append(&note);

    let mark = gtk::Image::from_icon_name("go-next-symbolic");
    mark.set_pixel_size(16);
    mark.set_valign(gtk::Align::Start);
    mark.add_css_class("direction-card-mark");
    mark.add_css_class("dim-label");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    row.append(&icon_badge);
    row.append(&text);
    row.append(&mark);

    let tags = badges
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let description = format!("{tags}\n{note_text}");
    let button = gtk::Button::builder()
        .child(&row)
        .tooltip_text(format!("{full_title}\n{description}"))
        .build();
    button.add_css_class("direction-card");
    button.set_widget_name(&format!("direction-card-{}", preset.key()));
    button.update_property(&[
        gtk::accessible::Property::Label(&full_title),
        gtk::accessible::Property::Description(&description),
    ]);
    (button, mark, icon_badge)
}

fn make_cards(
    presets: &[Preset],
    cards: &mut Vec<(Preset, gtk::Button, gtk::Image, gtk::Box)>,
) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for &preset in presets {
        let (button, mark, badge) = make_card(preset);
        list.append(&button);
        cards.push((preset, button, mark, badge));
    }
    list
}

fn section_header(title: &str, experimental: bool, subtitle: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let heading = gtk::Label::new(Some(title));
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    heading.set_tooltip_text(Some(title));
    heading.add_css_class("heading");
    row.append(&heading);
    if experimental {
        row.append(&make_tag(&gettext("Experimental"), true));
    }
    let sub = gtk::Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .hexpand(true)
        .build();
    sub.set_tooltip_text(Some(subtitle));
    sub.add_css_class("caption");
    sub.add_css_class("dim-label");
    row.append(&sub);
    row
}

impl DirectionCanvas {
    pub fn new() -> DirectionCanvas {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
        content.set_margin_start(20);
        content.set_margin_end(20);
        content.set_margin_top(18);
        content.set_margin_bottom(18);

        // Top compact notice banner (macOS `directionNoticeBanner`).
        let banner_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
        banner_icon.add_css_class("accent");
        banner_icon.set_valign(gtk::Align::Start);
        banner_icon.set_margin_top(1);
        let banner_text = label(
            &gettext("Originals stay read-only; keep backups. Only the verified routes below are supported. Actual scope depends on inspection preview, and experimental HDR is off by default."),
            &["caption", "dim-label"],
        );
        banner_text.set_hexpand(true);
        let banner_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        banner_row.set_margin_start(14);
        banner_row.set_margin_end(14);
        banner_row.set_margin_top(10);
        banner_row.set_margin_bottom(10);
        banner_row.append(&banner_icon);
        banner_row.append(&banner_text);
        let banner_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        banner_card.add_css_class("banner-card");
        banner_card.append(&banner_row);
        content.append(&banner_card);

        let mut cards = Vec::new();

        // Common Directions (Android → Apple, HONOR → Google).
        let common_group = gtk::Box::new(gtk::Orientation::Vertical, 10);
        common_group.append(&section_header(
            &gettext("Common Directions"),
            false,
            &gettext("Verified primary migration routes"),
        ));
        common_group.append(&make_cards(&Preset::COMMON, &mut cards));
        content.append(&common_group);

        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        // Experimental directions toggle + collapsible groups.
        let exp_group = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let toggle_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let toggle_title = gettext("Show experimental directions");
        let experimental_toggle = gtk::CheckButton::builder()
            .child(&label(&toggle_title, &[]))
            .build();
        experimental_toggle.update_property(&[gtk::accessible::Property::Label(&toggle_title)]);
        let toggle_description = gettext("Includes Apple to Android and Google → HONOR");
        let toggle_note = gtk::Label::builder()
            .label(&toggle_description)
            .tooltip_text(&toggle_description)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .hexpand(true)
            .build();
        toggle_note.add_css_class("caption");
        toggle_note.add_css_class("dim-label");
        toggle_row.append(&experimental_toggle);
        toggle_row.append(&toggle_note);
        exp_group.append(&toggle_row);

        let experimental_hidden_note = label(
            &gettext("An experimental direction is currently selected. Continue on the right, or click a card above to switch."),
            &["caption", "dim-label"],
        );
        experimental_hidden_note.set_visible(false);
        exp_group.append(&experimental_hidden_note);

        let exp_body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let apple_to_android = gtk::Box::new(gtk::Orientation::Vertical, 10);
        apple_to_android.append(&section_header(
            &gettext("Apple to Android"),
            true,
            &gettext("Apple Live Photos · Static HDR · Bursts unsupported"),
        ));
        apple_to_android.append(&make_cards(&Preset::APPLE_TO_ANDROID, &mut cards));
        exp_body.append(&apple_to_android);

        let android_to_android = gtk::Box::new(gtk::Orientation::Vertical, 10);
        android_to_android.append(&section_header(
            &gettext("Android to Android"),
            true,
            &gettext("Targeted JPEG route only"),
        ));
        android_to_android.append(&make_cards(&[Preset::GoogleToHonor], &mut cards));
        exp_body.append(&android_to_android);

        let experimental_revealer = gtk::Revealer::builder()
            .child(&exp_body)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        exp_group.append(&experimental_revealer);
        content.append(&exp_group);

        let clamp = adw::Clamp::builder()
            .maximum_size(940)
            .tightening_threshold(620)
            .child(&content)
            .build();
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        root.add_css_class("view");
        DirectionCanvas {
            root,
            experimental_toggle,
            experimental_hidden_note,
            experimental_revealer,
            cards,
        }
    }
}

pub fn connect(app: &Shared) {
    let a = app.clone();
    app.w
        .direction
        .experimental_toggle
        .connect_toggled(move |c| {
            if a.binding.get() {
                return;
            }
            a.show_experimental.set(c.is_active());
            sync(&a);
        });
    for (preset, button, _, _) in &app.w.direction.cards {
        let a = app.clone();
        let preset = *preset;
        button.connect_clicked(move |_| select(&a, preset));
    }
}

/// macOS `selectMigrationTarget` + `workspaceStep = .importPhotos`.
fn select(app: &Shared, preset: Preset) {
    if app.busy() {
        return;
    }
    let before = app.settings.borrow().direction;
    let was_confirmed = app.target_confirmed.get();
    app.target_confirmed.set(true);
    if preset.is_experimental() {
        app.show_experimental.set(true);
    }
    app.update_settings(|s| s.apply_preset(preset));
    let direction = app.settings.borrow().direction;
    if direction != before || !was_confirmed {
        let f = app.facts();
        app.update_flow(|flow| flow.direction_changed(&f));
    }
    app.update_flow(|flow| flow.set_step(Step::Import));
    if direction != before {
        super::queue::scan(app, false);
    } else {
        super::sync(app);
    }
}

pub fn sync(app: &Shared) {
    let current = app.settings.borrow().preset();
    let confirmed = app.target_confirmed.get();
    let show_exp = app.show_experimental.get();
    let d = &app.w.direction;
    app.binding.set(true);
    if d.experimental_toggle.is_active() != show_exp {
        d.experimental_toggle.set_active(show_exp);
    }
    app.binding.set(false);
    d.experimental_revealer.set_reveal_child(show_exp);
    d.experimental_hidden_note
        .set_visible(!show_exp && confirmed && current.is_experimental());

    for (preset, button, mark, badge) in &d.cards {
        let selected = confirmed && *preset == current;
        if selected {
            button.add_css_class("selected-card");
            badge.add_css_class("selected");
            mark.set_icon_name(Some("object-select-symbolic"));
            mark.add_css_class("accent");
            mark.remove_css_class("dim-label");
        } else {
            button.remove_css_class("selected-card");
            badge.remove_css_class("selected");
            mark.set_icon_name(Some("go-next-symbolic"));
            mark.remove_css_class("accent");
            mark.add_css_class("dim-label");
        }
        button.set_sensitive(!app.busy());
        button.update_state(&[gtk::accessible::State::Checked(if selected {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        })]);
    }
}
