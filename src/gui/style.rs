// Follow the system's light or dark style, or always light, or always dark: three round
// buttons at the top of both main menus (as in GNOME's apps; the user's ask, after High
// Tide's). The choice is the settings file's `style light` / `style dark` line (none = follow
// the system) and goes to libadwaita's style manager, so it works the same on Windows.

use adw::prelude::*;
use gtk::gio;

use super::tips::{add_setting, has_setting, remove_setting};
use crate::i18n::tr;

const CHOICES: [(&str, adw::ColorScheme); 3] =
    [("system", adw::ColorScheme::Default), ("light", adw::ColorScheme::ForceLight), ("dark", adw::ColorScheme::ForceDark)];

/// The saved choice, put to use (once, when the window is built).
pub fn apply_saved() {
    let saved = CHOICES.iter().find(|(name, _)| has_setting(&format!("style {name}"))).map_or(adw::ColorScheme::Default, |c| c.1);
    adw::StyleManager::default().set_color_scheme(saved);
}

/// Switches to "system", "light" or "dark" and keeps it. False for another word.
pub fn choose(name: &str) -> bool {
    let Some((name, scheme)) = CHOICES.iter().find(|c| c.0 == name) else { return false };
    for (other, _) in CHOICES {
        if let Err(e) = remove_setting(&format!("style {other}")) {
            eprintln!("settings: {e}");
        }
    }
    if *name != "system" {
        if let Err(e) = add_setting(&format!("style {name}")) {
            eprintln!("settings: {e}");
        }
    }
    adw::StyleManager::default().set_color_scheme(*scheme);
    true
}

/// Ferret's magnifying glass on a light or a dark ground; for "system" the two split corner
/// to corner.
fn picture(cr: &gtk::cairo::Context, size: f64, which: usize) {
    cr.scale(size / 40.0, size / 40.0);
    cr.arc(20.0, 20.0, 20.0, 0.0, std::f64::consts::TAU);
    cr.clip();
    let side = |dark: bool| {
        let ground = gtk::cairo::LinearGradient::new(0.0, 0.0, 0.0, 40.0);
        let (top, bottom, glass) = if dark { ((0.19, 0.16, 0.29), (0.11, 0.09, 0.19), (1.0, 1.0, 1.0)) } else { ((1.0, 1.0, 1.0), (0.91, 0.88, 0.98), (0.49, 0.36, 0.84)) };
        ground.add_color_stop_rgb(0.0, top.0, top.1, top.2);
        ground.add_color_stop_rgb(1.0, bottom.0, bottom.1, bottom.2);
        let _ = cr.set_source(&ground);
        let _ = cr.paint();
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_source_rgb(1.0, 0.70, 0.28);
        cr.set_line_width(4.6);
        cr.move_to(24.0, 24.0);
        cr.line_to(29.5, 29.5);
        let _ = cr.stroke();
        cr.arc(17.5, 17.5, 8.0, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(glass.0, glass.1, glass.2, 0.18);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(glass.0, glass.1, glass.2);
        cr.set_line_width(3.2);
        let _ = cr.stroke();
    };
    match which {
        0 => {
            side(false);
            cr.move_to(40.0, 0.0);
            cr.line_to(40.0, 40.0);
            cr.line_to(0.0, 40.0);
            cr.close_path();
            cr.clip();
            side(true);
        }
        1 => side(false),
        _ => side(true),
    }
}

/// Puts the three buttons at the top of a main menu.
pub fn add_to(button: &gtk::MenuButton, menu: &gio::Menu) {
    let item = gio::MenuItem::new(None, None);
    item.set_attribute_value("custom", Some(&"style".to_variant()));
    let section = gio::Menu::new();
    section.append_item(&item);
    menu.prepend_section(None, &section);
    let Some(popover) = button.popover().and_downcast::<gtk::PopoverMenu>() else { return };

    let row = gtk::Box::builder().halign(gtk::Align::Center).spacing(14).margin_top(6).margin_bottom(6).build();
    let texts = [tr!("Follow System Style"), tr!("Light Style"), tr!("Dark Style")];
    let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
    for (i, text) in texts.into_iter().enumerate() {
        let drawing = gtk::DrawingArea::builder().content_width(40).content_height(40).build();
        drawing.set_draw_func(move |_, cr, w, h| picture(cr, w.min(h) as f64, i));
        let choice = gtk::ToggleButton::builder().child(&drawing).tooltip_text(&text).css_classes(["style-choice"]).build();
        choice.update_property(&[gtk::accessible::Property::Label(&text)]);
        if let Some(first) = buttons.first() {
            choice.set_group(Some(first));
        }
        choice.connect_toggled(move |b| {
            if b.is_active() && adw::StyleManager::default().color_scheme() != CHOICES[i].1 {
                choose(CHOICES[i].0);
            }
        });
        row.append(&choice);
        buttons.push(choice);
    }
    let show = move || {
        let now = adw::StyleManager::default().color_scheme();
        let at = CHOICES.iter().position(|c| c.1 == now).unwrap_or(0);
        buttons[at].set_active(true);
    };
    show();
    adw::StyleManager::default().connect_color_scheme_notify(move |_| show());
    popover.add_child(&row, "style");
}
