// The Values tab: every saved value with its live number, a field to change
// it, how it is kept (Off, Lock, Don't Drop, Custom), and a button to remove it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use super::{Event, Worker};
use crate::core::{self, ValueRow};
use crate::i18n::{gettext, n_, ntr, tr};

struct ValueWidgets {
    group: adw::PreferencesGroup,
    value: gtk::Label,
    /// Keep in Range (a flag's Keep It This Way), and what shows its state.
    limit: gtk::Widget,
    limit_subtitle: Box<dyn Fn(&str)>,
    /// "Does the game show 31?" on a value whose pointer paths a restart hasn't confirmed.
    confirm: adw::ActionRow,
    confirm_button: gtk::Button,
    /// The Set field and button (a flag's switch): off for values Ferret only shows.
    set: gtk::Widget,
    /// Turns Lock and Don't Drop on or off: they need the number now (none on a flag).
    can_keep: Option<Box<dyn Fn(bool)>>,
    /// A flag's switch, and whether the window is setting it (not the player).
    flag: Option<(gtk::Switch, Rc<Cell<bool>>)>,
    /// "More Like This": only for values found through the game's code.
    others: adw::ActionRow,
    /// The number now, as the game shows it.
    current: Rc<Cell<Option<f64>>>,
    /// Picks Off, Lock, Don't Drop or Custom ("off", "lock", "drop", "custom"), as a click does.
    set_mode: Rc<dyn Fn(&str)>,
    /// The range as last shown (at least, at most), and what makes the card show another one
    /// without applying it: Set moves a Lock or a Don't Drop to the new number in the core.
    shown_limit: Rc<Cell<(Option<f64>, Option<f64>)>>,
    fill_limit: Rc<dyn Fn(Option<f64>, Option<f64>)>,
}

fn confirm_paths() -> String {
    tr!("Then Ferret finds it this way from now on, and keeps it in range. If it shows another number, find it again instead.")
}

/// The helper's states of a limit (`cmd_limits`, `paused`), shown in the player's language.
const LIMIT_STATES: [&str; 12] = [
    n_!("turned off"),
    n_!("active"),
    n_!("waiting for the game to change it once before writing"),
    n_!("its pointer paths don't agree on where it is, not writing"),
    n_!("its pointer paths lead nowhere right now, waiting"),
    n_!("looking for it by name"),
    n_!("it isn't anywhere right now (none in the game?), waiting"),
    n_!("its name leads to places that aren't one value, not written"),
    n_!("the object holding it changed, finding it again"),
    n_!("unreadable, finding it again"),
    n_!("not found yet (the game hasn't run the code that uses it), waiting"),
    n_!("a tweak keeps this place while it's on, not written"),
];

/// Confirms a value's pointer paths: the player saw the game show the number Ferret reads.
pub fn confirm_value(worker: &Worker, name: &str) {
    let name = name.to_owned();
    worker.run(move |core| Event::Done(core.confirm_paths(&name)));
    worker.run(|core| Event::Values(core.values()));
}

pub struct ValuesView {
    pub root: gtk::Stack,
    list: gtk::Box,
    scroll: gtk::ScrolledWindow,
    rows: RefCell<HashMap<String, ValueWidgets>>,
    worker: Worker,
    /// The cards' order as last laid out (the profile's; drag and drop changes it).
    order: RefCell<Vec<String>>,
    /// A value just saved: its card is scrolled to once the list has it (new cards go at the
    /// end, out of sight below a few others: a save from Browse looked like it did nothing).
    show_next: RefCell<Option<String>>,
}

/// "fixed 1 times, restored 0 times, active" -> "fixed 1 time · active"
fn state_text(state: &str) -> String {
    let count = |p: &str, what: &str| p.strip_prefix(what)?.strip_suffix(" times")?.parse::<u64>().ok();
    let (counts, what) = match state.split_once(" times, restored ").and_then(|(_, r)| r.split_once(" times, ")) {
        Some((_, what)) => (&state[..state.len() - what.len() - 2], what),
        None => ("", state),
    };
    let mut parts: Vec<String> = Vec::new();
    for p in counts.split(", ") {
        if let Some(n) = count(p, "fixed ") {
            parts.push(ntr!("fixed {n} time", "fixed {n} times", n));
        } else if let Some(n) = count(p, "restored ").filter(|&n| n > 0) {
            parts.push(ntr!("restored {n} time", "restored {n} times", n));
        }
    }
    parts.push(LIMIT_STATES.iter().find(|s| **s == what).map_or(what.to_owned(), |s| gettext(s)));
    parts.join(" · ")
}

/// A flag's Keep It This Way, like `limit_subtitle`.
fn flag_subtitle(v: &ValueRow) -> String {
    let on = v.min.is_some_and(|m| m != 0.0);
    match &v.limit_state {
        Some(state) if state.ends_with("turned off") => match on {
            true => tr!("Turned off with the hotkey · keeps it on when on"),
            false => tr!("Turned off with the hotkey · keeps it off when on"),
        },
        Some(state) => match on {
            true => tr!("Kept on · {state}", state = state_text(state)),
            false => tr!("Kept off · {state}", state = state_text(state)),
        },
        None => tr!("Off"),
    }
}

/// Which of the card's four choices a range is: equal numbers are a Lock, a minimum alone is
/// Don't Drop, anything else the player's own.
fn mode_of(min: Option<f64>, max: Option<f64>) -> &'static str {
    match (min, max) {
        (None, None) => "off",
        (Some(lo), Some(hi)) if lo == hi => "lock",
        (Some(_), None) => "drop",
        _ => "custom",
    }
}

fn limit_subtitle(v: &ValueRow) -> String {
    let n = v.min.map(|n| core::number_text(n, None)).unwrap_or_default();
    match &v.limit_state {
        Some(state) if state.ends_with("turned off") => {
            tr!("Turned off with the hotkey · keeps {range} when on", range = super::range_text(v.min, v.max))
        }
        Some(state) if mode_of(v.min, v.max) == "lock" => tr!("Held at {n} · {state}", n, state = state_text(state)),
        Some(state) if mode_of(v.min, v.max) == "drop" => tr!("Never below {n} · {state}", n, state = state_text(state)),
        Some(state) => tr!("Kept {range} · {state}", range = super::range_text(v.min, v.max), state = state_text(state)),
        None => match v.suggested {
            (None, None) => tr!("Off"),
            (min, max) => tr!("Off · the import suggests keeping it {range}", range = super::range_text(min, max)),
        },
    }
}

/// How long "More Like This" watches at most, when the player doesn't click Done.
const OTHERS_MOST: Duration = Duration::from_secs(600);

/// "More Like This": the player uses the others in the game until Done (`Core::find_others`).
pub fn find_others(worker: &Worker, name: &str) {
    let name = name.to_owned();
    worker.run(move |core| Event::Others(core.find_others(&name, OTHERS_MOST)));
}

/// Asks for a saved value's new name (More Like This names the others `jellify_2`...).
pub fn ask_rename(worker: &Worker, name: &str, parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::AlertDialog::new(Some(&tr!("Rename {name}", name)), None);
    // Empty, the name now as its placeholder: what the player types is the new name. With the
    // name in the field, typing went in front of it ("engulf_alljellify_3"): its selection was
    // lost while the dialog opened.
    let entry = gtk::Entry::builder().placeholder_text(name).activates_default(true).max_length(core::MAX_NAME as i32).build();
    dialog.set_extra_child(Some(&entry));
    dialog.add_responses(&[("cancel", &tr!("Cancel")), ("rename", &tr!("Rename"))]);
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("rename"));
    dialog.set_close_response("cancel");
    {
        let (worker, name, entry) = (worker.clone(), name.to_owned(), entry.clone());
        dialog.connect_response(Some("rename"), move |_, _| {
            let to = core::one_word(&entry.text());
            if !to.is_empty() && to != name {
                rename(&worker, &name, &entry.text());
            }
        });
    }
    // The Rename button had the focus: typing went nowhere.
    dialog.set_focus(Some(&entry));
    dialog.present(Some(parent));
}

/// Moves a saved value's card before or after another's (drag and drop, the D-Bus `move`
/// action).
pub fn move_value(worker: &Worker, name: &str, to: &str, after: bool) {
    let (name, to) = (name.to_owned(), to.to_owned());
    worker.run_now(move |core| match core.move_value(&name, &to, after) {
        Ok(()) => Event::Values(core.values()),
        Err(e) => Event::Done(Err(e)),
    });
}

/// Renames a saved value (the rename dialog, the D-Bus `rename` action).
pub fn rename(worker: &Worker, name: &str, to: &str) {
    let (name, to) = (name.to_owned(), to.to_owned());
    worker.run_now(move |core| Event::Done(core.rename(&name, &to).map(|to| tr!("Renamed {name} to {to}", name, to))));
    worker.run(|core| Event::Values(core.values()));
}

/// Asks before forgetting a saved value; `parent` is any widget in the window.
pub fn ask_remove(worker: &Worker, name: &str, parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&tr!("Remove {name}?", name)),
        Some(&tr!("Ferret stops finding it and keeping it in range. The number in the game stays as it is.")),
    );
    dialog.add_responses(&[("cancel", &tr!("Cancel")), ("remove", &tr!("Remove"))]);
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let (worker, name) = (worker.clone(), name.to_owned());
    dialog.connect_response(Some("remove"), move |_, _| {
        let name = name.clone();
        worker.run_now(move |core| Event::Done(core.remove(&name).map(|_| tr!("Removed {name}", name))));
        worker.run(|core| Event::Values(core.values()));
        // The shape learned from it went along.
        worker.run(|core| Event::Shapes(core.shape_count()));
    });
    dialog.present(Some(parent));
}

impl ValuesView {
    pub fn new(worker: Worker, on_find: impl Fn() + 'static) -> Rc<Self> {
        let find = gtk::Button::builder()
            .label(tr!("Find a Value"))
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        find.connect_clicked(move |_| on_find());
        let empty = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .title(tr!("No Saved Values Yet"))
            .description(tr!("Find a value in the game and save it. Saved values are found again automatically every time you attach."))
            .child(&find)
            .build();
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&adw::Clamp::builder().maximum_size(640).child(&list).build())
            .build();
        let root = gtk::Stack::new();
        root.add_named(&empty, Some("empty"));
        root.add_named(&scroll, Some("list"));
        Rc::new(Self { root, list, scroll, rows: RefCell::default(), worker, order: RefCell::default(), show_next: RefCell::default() })
    }

    /// Scrolls to this value's card when the list next has it.
    pub fn show_when_listed(&self, name: &str) {
        *self.show_next.borrow_mut() = Some(name.to_owned());
    }

    /// Picks how a value is kept, by name, as a click on its card does (the D-Bus `keep`
    /// action: "off", "lock", "drop", "custom").
    pub fn keep(&self, name: &str, mode: &str) {
        let set_mode = self.rows.borrow().get(name).map(|w| w.set_mode.clone());
        if let Some(set_mode) = set_mode {
            set_mode(mode);
        }
    }

    pub fn update(&self, values: Vec<ValueRow>) {
        self.root.set_visible_child_name(if values.is_empty() { "empty" } else { "list" });
        self.scroll_to_saved(&values);
        let mut rows = self.rows.borrow_mut();
        rows.retain(|name, w| {
            let keep = values.iter().any(|v| v.name == *name);
            if !keep {
                self.list.remove(&w.group);
            }
            keep
        });
        for v in &values {
            if !rows.contains_key(&v.name) {
                let w = self.create(v);
                self.list.append(&w.group);
                rows.insert(v.name.clone(), w);
            }
        }
        // The cards in the list's order (a card dragged elsewhere, a value saved again).
        let order: Vec<String> = values.iter().map(|v| v.name.clone()).collect();
        if *self.order.borrow() != order {
            let mut last: Option<adw::PreferencesGroup> = None;
            for name in &order {
                let group = &rows[name].group;
                self.list.reorder_child_after(group, last.as_ref());
                last = Some(group.clone());
            }
            self.order.replace(order);
        }
        for v in &values {
            let w = &rows[&v.name];
            // One sentence each, in this order.
            let kind = super::kind_text(v.kind);
            let mut about = vec![match v.places {
                0 if v.read_only => tr!("Saved in an earlier run, {kind}. Find it again and save it with the same name to see it.", kind),
                0 => tr!("Not in the game right now (none of it, or no save loaded), {kind}.", kind),
                _ => match v.decimals {
                    Some(d) if d > 0 => ntr!(
                        "At {place}, {kind}, shown with {n} decimal.",
                        "At {place}, {kind}, shown with {n} decimals.",
                        d,
                        place = format!("0x{:x}", v.addr),
                        kind
                    ),
                    _ => tr!("At {place}, {kind}.", place = format!("0x{:x}", v.addr), kind),
                },
            }];
            if v.places > 1 && v.stacks {
                about.push(ntr!(
                    "Kept in {n} place (every stack): setting it sets each.",
                    "Kept in {n} places (every stack): setting it sets each.",
                    v.places
                ));
            } else if v.places > 1 {
                about.push(ntr!("Kept in {n} place: setting it sets each.", "Kept in {n} places: setting it sets each.", v.places));
            }
            if v.imported {
                about.push(tr!("Imported, not checked yet: if the game shows this number, say so below. Ferret won't change it until then."));
            } else if v.confirmable {
                about.push(tr!("Not confirmed yet: if the game shows this number, say so below."));
            } else if v.unconfirmed {
                about.push(tr!("Not confirmed yet: restart the game, then check the number here."));
            }
            if let (Some(d), false) = (&v.doubtful, v.imported) {
                about.push(tr!("Not written right now: {why}.", why = d));
            }
            if v.read_only {
                about.push(tr!("Java game: only shown. Java moves its objects, so a write could land in another one and crash the game."));
            }
            let about = about.join(" ");
            w.set.set_sensitive(!v.read_only && (w.flag.is_none() || v.value.is_some()));
            w.limit.set_sensitive(!v.read_only);
            w.current.set(v.value);
            if w.shown_limit.replace((v.min, v.max)) != (v.min, v.max) {
                (w.fill_limit)(v.min, v.max);
            }
            if let Some(can_keep) = &w.can_keep {
                can_keep(v.value.is_some());
            }
            if let (Some((switch, setting)), Some(n)) = (&w.flag, v.value) {
                setting.set(true);
                switch.set_active(n != 0.0);
                setting.set(false);
            }
            w.others.set_visible(v.by_code);
            w.group.set_description(Some(&about));
            let shown = v.value.map_or("?".into(), |n| super::value_text(v.kind, n, v.decimals));
            w.value.set_tooltip_text(Some(&shown));
            w.value.set_label(&shown);
            (w.limit_subtitle)(&if w.flag.is_some() { flag_subtitle(v) } else { limit_subtitle(v) });
            w.confirm.set_visible(v.confirmable);
            if let (true, Some(n)) = (v.confirmable, v.value) {
                let n = core::number_text(n, v.decimals);
                w.confirm.set_title(&tr!("Does the game show {n}?", n));
                w.confirm_button.set_label(&tr!("Yes, It Shows {n}", n));
                w.confirm.set_subtitle(&match v.imported {
                    true => tr!("Then Ferret can change it and keep it in range. If it shows another number, remove it and find it yourself."),
                    false => confirm_paths(),
                });
            }
        }
    }

    /// After `update` has made the card (an idle callback): scrolls to the value just saved.
    fn scroll_to_saved(&self, values: &[ValueRow]) {
        let Some(name) = self.show_next.borrow().clone().filter(|n| values.iter().any(|v| v.name == *n)) else { return };
        self.show_next.take();
        let (scroll, list) = (self.scroll.clone(), self.list.clone());
        let group = move || list.observe_children().into_iter().filter_map(|c| c.ok()?.downcast::<adw::PreferencesGroup>().ok()).find(|g| g.title() == name);
        glib::idle_add_local_once(move || {
            if let (Some(viewport), Some(group)) = (scroll.child().and_downcast::<gtk::Viewport>(), group()) {
                viewport.scroll_to(&group, None);
            }
        });
    }

    /// A value's card with its rename and remove buttons.
    fn card(&self, v: &ValueRow) -> adw::PreferencesGroup {
        let name = v.name.clone();
        let group = adw::PreferencesGroup::builder().title(&v.name).build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(tr!("Remove"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        {
            let (worker, name) = (self.worker.clone(), name.clone());
            remove.connect_clicked(move |button| ask_remove(&worker, &name, button));
        }
        let rename = gtk::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(tr!("Rename"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        {
            let (worker, name) = (self.worker.clone(), name.clone());
            rename.connect_clicked(move |button| ask_rename(&worker, &name, button));
        }
        // Dragged by its name (anywhere on the card outside its rows and buttons) onto another
        // card: dropped on its upper half it goes before it, on its lower half after it. The
        // handle only shows that it can be dragged (the user's ask: "a simple drag and drop
        // from their name").
        // Six dots drawn here: the usual grip icon (list-drag-handle-symbolic) isn't in every
        // icon theme (the user's showed the missing-icon sign).
        let dots = gtk::DrawingArea::builder().content_width(12).content_height(18).build();
        dots.set_draw_func(|area, cr, w, h| {
            let c = area.color();
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.45);
            for col in 0..2 {
                for row in 0..3 {
                    cr.arc(w as f64 / 2.0 - 3.0 + col as f64 * 6.0, h as f64 / 2.0 - 6.0 + row as f64 * 6.0, 1.6, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            }
        });
        // A button like the two next to it, so it lights up and names itself as fast as they
        // do (a bare drawing took the full tooltip wait every time); it only starts the drag.
        let handle = gtk::Button::builder()
            .child(&dots)
            .tooltip_text(tr!("Drag to change the order"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        // The card's name travels as a type only these cards take: as plain text it could be
        // dropped into a Set field, where it became the "new value" (the user did).
        let carried = {
            let name = name.clone();
            move || gtk::gdk::ContentProvider::for_value(&glib::BoxedAnyObject::new(name.clone()).to_value())
        };
        let grip = gtk::DragSource::builder().actions(gtk::gdk::DragAction::MOVE).propagation_phase(gtk::PropagationPhase::Capture).build();
        {
            let (group, carried) = (group.clone(), carried.clone());
            grip.connect_prepare(move |drag, _, _| {
                drag.set_icon(Some(&gtk::WidgetPaintable::new(Some(&group))), 0, 0);
                Some(carried())
            });
        }
        handle.add_controller(grip);
        let drag = gtk::DragSource::builder().actions(gtk::gdk::DragAction::MOVE).build();
        {
            let (group, carried) = (group.clone(), carried.clone());
            drag.connect_prepare(move |drag, x, y| {
                let mut under = group.pick(x, y, gtk::PickFlags::DEFAULT);
                while let Some(w) = under {
                    if w.is::<gtk::ListBox>() || w.is::<gtk::Button>() {
                        return None;
                    }
                    under = w.parent().filter(|_| w != *group.upcast_ref::<gtk::Widget>());
                }
                drag.set_icon(Some(&gtk::WidgetPaintable::new(Some(&group))), x as i32, y as i32);
                Some(carried())
            });
        }
        group.add_controller(drag);
        let drop = gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gtk::gdk::DragAction::MOVE);
        {
            let (worker, group, name) = (self.worker.clone(), group.clone(), name.clone());
            drop.connect_drop(move |_, value, _, y| {
                let Ok(dragged) = value.get::<glib::BoxedAnyObject>() else { return false };
                let Ok(dragged) = dragged.try_borrow::<String>().map(|n| n.clone()) else { return false };
                if dragged != name {
                    move_value(&worker, &dragged, &name, y > group.height() as f64 / 2.0);
                }
                true
            });
        }
        group.add_controller(drop);
        let header = gtk::Box::builder().spacing(4).build();
        header.append(&handle);
        header.append(&rename);
        header.append(&remove);
        group.set_header_suffix(Some(&header));
        group
    }

    /// A flag's card (`Kind::flag`): a switch that turns it on or off in the game, and Keep It
    /// This Way, which keeps it as it is now.
    fn create_flag(&self, v: &ValueRow) -> ValueWidgets {
        let name = v.name.clone();
        let group = self.card(v);
        let value = gtk::Label::builder().css_classes(["title-3"]).build();
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).active(v.value.is_some_and(|n| n != 0.0)).build();
        let row = adw::ActionRow::builder().title(tr!("Value")).activatable_widget(&switch).build();
        row.add_suffix(&value);
        row.add_suffix(&switch);
        group.add(&row);
        let setting = Rc::new(Cell::new(false));
        let (confirm, confirm_button) = (adw::ActionRow::builder().visible(false).build(), gtk::Button::new());
        let keep = adw::SwitchRow::builder().title(tr!("Keep It This Way")).subtitle_lines(2).active(v.min.is_some()).build();
        group.add(&keep);
        {
            let (worker, name, setting, keep) = (self.worker.clone(), name.clone(), setting.clone(), keep.clone());
            switch.connect_active_notify(move |s| {
                if setting.get() {
                    return;
                }
                let (name, on, kept) = (name.clone(), s.is_active(), keep.is_active());
                let n = if on { 1.0 } else { 0.0 };
                worker.run_now(move |core| {
                    // A kept flag is kept the new way from now on.
                    let kept = if kept { core.limit(&name, Some(n), Some(n)) } else { Ok(()) };
                    Event::Done(kept.and_then(|_| core.set(&name, n)).map(|_| match on {
                        true => tr!("{name} turned on", name),
                        false => tr!("{name} turned off", name),
                    }))
                });
            });
        }
        let current: Rc<Cell<Option<f64>>> = Rc::new(Cell::new(v.value));
        let filling = Rc::new(Cell::new(false));
        {
            let (worker, name, current, filling) = (self.worker.clone(), name.clone(), current.clone(), filling.clone());
            keep.connect_active_notify(move |k| {
                if filling.get() {
                    return;
                }
                let name = name.clone();
                let state = match (k.is_active(), current.get()) {
                    (false, _) => None,
                    (true, Some(n)) => Some(if n != 0.0 { 1.0 } else { 0.0 }),
                    // Not found now: nothing to keep it as.
                    (true, None) => {
                        filling.set(true);
                        k.set_active(false);
                        filling.set(false);
                        return;
                    }
                };
                worker.run_now(move |core| {
                    Event::Done(core.limit(&name, state, state).map(|_| match state {
                        None => tr!("{name} is no longer kept", name),
                        Some(n) if n != 0.0 => tr!("{name} is kept on", name),
                        Some(_) => tr!("{name} is kept off", name),
                    }))
                });
            });
        }
        let set_mode: Rc<dyn Fn(&str)> = {
            let keep = keep.clone();
            Rc::new(move |mode| keep.set_active(mode != "off"))
        };
        let fill_limit: Rc<dyn Fn(Option<f64>, Option<f64>)> = {
            let (keep, filling) = (keep.clone(), filling.clone());
            Rc::new(move |lo, _| {
                filling.set(true);
                keep.set_active(lo.is_some());
                filling.set(false);
            })
        };
        let others = adw::ActionRow::builder().visible(false).build();
        let limit_subtitle: Box<dyn Fn(&str)> = {
            let keep = keep.clone();
            Box::new(move |s| keep.set_subtitle(s))
        };
        ValueWidgets {
            group,
            value,
            limit: keep.upcast(),
            limit_subtitle,
            confirm,
            confirm_button,
            set: switch.clone().upcast(),
            can_keep: None,
            flag: Some((switch, setting)),
            others,
            current,
            set_mode,
            shown_limit: Rc::new(Cell::new((v.min, v.max))),
            fill_limit,
        }
    }

    fn create(&self, v: &ValueRow) -> ValueWidgets {
        if v.kind.flag() {
            return self.create_flag(v);
        }
        let name = v.name.clone();
        let group = self.card(v);

        // A huge number (Age of War's coins at 5555554545654 and up) cut short, whole in the
        // tooltip: it stretched the window before.
        let value = gtk::Label::builder()
            .css_classes(["title-3", "numeric"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(16)
            .build();
        let entry = gtk::Entry::builder()
            .placeholder_text(tr!("New value"))
            .width_chars(10)
            .input_purpose(if v.decimals == Some(0) { gtk::InputPurpose::Digits } else { gtk::InputPurpose::Number })
            .valign(gtk::Align::Center)
            .build();
        let set = gtk::Button::builder().label(tr!("Set")).valign(gtk::Align::Center).build();
        let row = adw::ActionRow::builder().title(tr!("Value")).build();
        row.add_suffix(&value);
        let set_box = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
        set_box.append(&entry);
        set_box.append(&set);
        row.add_suffix(&set_box);
        group.add(&row);
        let apply_set = {
            let (worker, entry, name) = (self.worker.clone(), entry.clone(), name.clone());
            move || {
                let Some(n) = core::parse_number(&entry.text()) else { return };
                entry.set_text("");
                let name = name.clone();
                worker.run_now(move |core| Event::Done(core.set(&name, n).map(|_| tr!("{name} set to {n}", name, n))));
            }
        };
        {
            let apply_set = apply_set.clone();
            set.connect_clicked(move |_| apply_set());
        }
        entry.connect_activate(move |_| apply_set());

        let confirm_button = gtk::Button::builder().valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
        let confirm = adw::ActionRow::builder()
            .title_lines(1)
            .subtitle(confirm_paths())
            .visible(false)
            .build();
        confirm.add_suffix(&confirm_button);
        group.add(&confirm);
        {
            let (worker, name) = (self.worker.clone(), name.clone());
            confirm_button.connect_clicked(move |_| confirm_value(&worker, &name));
        }

        // One choice of four (the user's design): Off, Lock (held at the number it is now),
        // Don't Drop (never below it, the game can raise it) or Custom (the player's own least
        // and most, which start at the number now). Before, a Keep It button and a switch both
        // turned keeping on, from different numbers: the switch took whatever the fields
        // held, so nitrous at 16000 went to 0.
        // The choice made is lavender (`.keep-modes`): in the theme's white on grey it was hard
        // to see which one was on (the user).
        let modes = adw::ToggleGroup::builder().valign(gtk::Align::Center).css_classes(["keep-modes"]).build();
        let mut toggles = Vec::new();
        for (id, label, tip) in [
            ("off", tr!("Off"), tr!("Ferret leaves it alone")),
            ("lock", tr!("Lock"), tr!("Holds it at the number it is now")),
            ("drop", tr!("Don't Drop"), tr!("Never lets it drop below the number it is now; the game can still raise it")),
            ("custom", tr!("Custom"), tr!("Your own least and most")),
        ] {
            let toggle = adw::Toggle::builder().name(id).label(label).tooltip(tip).build();
            modes.add(toggle.clone());
            toggles.push(toggle);
        }
        modes.set_active_name(Some(mode_of(v.min, v.max)));
        let limit = adw::ActionRow::builder().title(tr!("Keep It")).subtitle_lines(2).build();
        limit.add_suffix(&modes);
        // Floats get 2 decimals; whole numbers shown with decimals step by their last digit.
        let digits = v.decimals.unwrap_or(2);
        // The fields start at the saved range, else at the one an import suggested (off).
        let (lo, hi) = if v.min.is_some() || v.max.is_some() { (v.min, v.max) } else { v.suggested };
        let suggested = v.suggested;
        let step = v.decimals.map_or(1.0, |d| 10f64.powi(-(d as i32)));
        let top = i32::MAX as f64 * step;
        let max = adw::SpinRow::with_range(0.0, top, step);
        max.set_digits(digits);
        max.set_title(&tr!("At Most"));
        max.set_value(hi.or(v.value).unwrap_or(0.0));
        // Only a minimum: the game can raise it as far as it likes.
        let endless = gtk::ToggleButton::builder()
            .label("\u{221e}")
            .tooltip_text(tr!("No maximum: only At Least is kept"))
            .valign(gtk::Align::Center)
            .active(lo.is_some() && hi.is_none())
            .build();
        max.add_suffix(&endless);
        if endless.is_active() {
            max.set_subtitle(&tr!("No maximum"));
        }
        let min = adw::SpinRow::with_range(0.0, top, step);
        min.set_digits(digits);
        min.set_title(&tr!("At Least"));
        min.set_subtitle(&tr!("0 means no minimum"));
        min.set_value(lo.unwrap_or(0.0));
        group.add(&limit);
        group.add(&min);
        group.add(&max);
        let custom = mode_of(v.min, v.max) == "custom";
        min.set_visible(custom);
        max.set_visible(custom);
        // The window is changing the choice or the fields, not the player.
        let filling = Rc::new(Cell::new(false));
        let current: Rc<Cell<Option<f64>>> = Rc::new(Cell::new(v.value));
        let shown_limit = Rc::new(Cell::new((v.min, v.max)));

        // Writes only when the game goes past the range, see Core::limit.
        let send: Rc<dyn Fn(Option<f64>, Option<f64>)> = {
            let (worker, name, shown_limit) = (self.worker.clone(), name, shown_limit.clone());
            Rc::new(move |min_v, max_v| {
                shown_limit.set((min_v, max_v));
                let name = name.clone();
                worker.run_now(move |core| {
                    Event::Done(core.limit(&name, min_v, max_v).map(|_| match (mode_of(min_v, max_v), min_v) {
                        ("off", _) => tr!("{name} is no longer limited", name),
                        ("lock", Some(n)) => tr!("{name} is locked at {n}", name, n = core::number_text(n, None)),
                        ("drop", Some(n)) => tr!("{name} won't drop below {n}", name, n = core::number_text(n, None)),
                        _ => tr!("{name} is kept {range}", name, range = super::range_text(min_v, max_v)),
                    }))
                });
            })
        };
        // Custom's fields, applied.
        let apply_limit = {
            let (send, max, min, endless) = (send.clone(), max.clone(), min.clone(), endless.clone());
            move || {
                // What the field shows, without float noise past its digits.
                let shown = |s: &adw::SpinRow| {
                    let f = 10f64.powi(s.digits() as i32);
                    (s.value() * f).round() / f
                };
                let m = shown(&min);
                let (min_v, max_v) = ((m > 0.0).then_some(m), (!endless.is_active()).then(|| shown(&max)));
                // The saved range stays until the two numbers make sense again.
                let backwards = matches!((min_v, max_v), (Some(lo), Some(hi)) if hi < lo);
                max.set_subtitle(&match () {
                    _ if backwards => tr!("Lower than At Least: the range isn't changed"),
                    _ if endless.is_active() => tr!("No maximum"),
                    _ => String::new(),
                });
                if backwards {
                    max.add_css_class("error");
                    return;
                }
                max.remove_css_class("error");
                send(min_v, max_v);
            }
        };
        // Puts a range in Custom's fields (the caller holds `filling`).
        let fill_fields: Rc<dyn Fn(Option<f64>, Option<f64>)> = {
            let (min, max, endless) = (min.clone(), max.clone(), endless.clone());
            Rc::new(move |lo, hi| {
                endless.set_active(lo.is_some() && hi.is_none());
                match (lo, hi) {
                    (_, Some(hi)) => max.set_value(hi),
                    // No maximum: the unused field isn't left below the minimum.
                    (Some(lo), None) if max.value() < lo => max.set_value(lo),
                    _ => {}
                }
                max.set_subtitle(&if endless.is_active() { tr!("No maximum") } else { String::new() });
                max.remove_css_class("error");
                min.set_value(lo.unwrap_or(0.0));
            })
        };
        {
            let (apply_limit, send, fill_fields) = (apply_limit.clone(), send.clone(), fill_fields.clone());
            let (current, shown_limit, filling, min, max) = (current.clone(), shown_limit.clone(), filling.clone(), min.clone(), max.clone());
            modes.connect_active_name_notify(move |modes| {
                if filling.get() {
                    return;
                }
                let mode = modes.active_name().unwrap_or_default();
                let f = 10f64.powi(min.digits() as i32);
                // Lock and Don't Drop go by the number now: not found, there is none.
                if matches!(mode.as_str(), "lock" | "drop") && current.get().is_none() {
                    filling.set(true);
                    let (lo, hi) = shown_limit.get();
                    modes.set_active_name(Some(if min.is_visible() && (lo, hi) != (None, None) { "custom" } else { mode_of(lo, hi) }));
                    filling.set(false);
                    return;
                }
                min.set_visible(mode == "custom");
                max.set_visible(mode == "custom");
                match (mode.as_str(), current.get()) {
                    ("lock", Some(n)) => send(Some(n), Some(n)),
                    // Rounded down to the field's digits: never above what the game has now.
                    ("drop", Some(n)) => send(Some((n * f).floor() / f), None),
                    ("custom", now) => {
                        // What is kept now stays; from Off the fields start at the import's
                        // range, else at the number now, so choosing Custom changes nothing in
                        // the game until a field is edited.
                        let start = match (shown_limit.get(), suggested, now) {
                            ((None, None), (None, None), Some(n)) if n >= 0.0 => Some((Some((n * f).floor() / f), Some((n * f).ceil() / f))),
                            ((None, None), (None, None), _) => None,
                            ((None, None), range, _) => Some(range),
                            (range, ..) => Some(range),
                        };
                        if let Some((lo, hi)) = start {
                            filling.set(true);
                            fill_fields(lo, hi);
                            filling.set(false);
                            if shown_limit.get() == (None, None) {
                                apply_limit();
                            }
                        }
                    }
                    _ => send(None, None),
                }
            });
        }
        {
            let (apply_limit, modes, filling) = (apply_limit.clone(), modes.clone(), filling.clone());
            endless.connect_toggled(move |_| {
                if modes.active_name().as_deref() == Some("custom") && !filling.get() {
                    apply_limit();
                }
            });
        }
        // Changing a number re-applies the limit once typing has settled.
        let pending: Rc<Cell<Option<glib::SourceId>>> = Rc::default();
        for spin in [&max, &min] {
            let (apply_limit, pending, modes, filling) = (apply_limit.clone(), pending.clone(), modes.clone(), filling.clone());
            spin.connect_value_notify(move |_| {
                if modes.active_name().as_deref() != Some("custom") || filling.get() {
                    return;
                }
                if let Some(id) = pending.take() {
                    id.remove();
                }
                let (apply_limit, pending_done) = (apply_limit.clone(), pending.clone());
                pending.set(Some(glib::timeout_add_local_once(Duration::from_millis(700), move || {
                    pending_done.take();
                    apply_limit();
                })));
            });
        }
        let set_mode: Rc<dyn Fn(&str)> = {
            let modes = modes.clone();
            Rc::new(move |mode| modes.set_active_name(Some(mode)))
        };
        // A range changed elsewhere (Set moves a Lock or a Don't Drop to the new number): the
        // choice and the fields follow, without applying. Custom stays Custom while it keeps
        // anything (its two numbers may be equal, which would read as Lock).
        let fill_limit: Rc<dyn Fn(Option<f64>, Option<f64>)> = {
            let (modes, min, max, filling, fill_fields) = (modes.clone(), min.clone(), max.clone(), filling.clone(), fill_fields.clone());
            Rc::new(move |lo, hi| {
                filling.set(true);
                fill_fields(lo, hi);
                let custom = modes.active_name().as_deref() == Some("custom") && (lo, hi) != (None, None);
                let mode = if custom { "custom" } else { mode_of(lo, hi) };
                modes.set_active_name(Some(mode));
                min.set_visible(mode == "custom");
                max.set_visible(mode == "custom");
                filling.set(false);
            })
        };
        // Lock and Don't Drop need the number now.
        let can_keep: Box<dyn Fn(bool)> = Box::new(move |known| {
            for t in toggles.iter().filter(|t| matches!(t.name().as_str(), "lock" | "drop")) {
                t.set_enabled(known);
            }
        });
        let find_them = gtk::Button::builder().label(tr!("Find Them")).valign(gtk::Align::Center).build();
        let others = adw::ActionRow::builder()
            .title(tr!("More Like This"))
            .subtitle(tr!("The game's other values of this kind, like your other powers or other units: Ferret finds them through the code that changes this one while you use them."))
            .subtitle_lines(3)
            .visible(v.by_code)
            .build();
        others.add_suffix(&find_them);
        group.add(&others);
        {
            let (worker, name) = (self.worker.clone(), v.name.clone());
            find_them.connect_clicked(move |_| find_others(&worker, &name));
        }
        let limit_subtitle: Box<dyn Fn(&str)> = {
            let limit = limit.clone();
            Box::new(move |s| limit.set_subtitle(s))
        };
        ValueWidgets {
            group,
            value,
            limit: limit.upcast(),
            limit_subtitle,
            confirm,
            confirm_button,
            set: set_box.upcast(),
            can_keep: Some(can_keep),
            flag: None,
            others,
            current,
            set_mode,
            shown_limit,
            fill_limit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_limit_states() {
        assert_eq!(state_text("fixed 1 times, restored 0 times, active"), "fixed 1 time · active");
        assert_eq!(
            state_text("fixed 0 times, restored 3 times, its pointer paths lead nowhere right now, waiting"),
            "fixed 0 times · restored 3 times · its pointer paths lead nowhere right now, waiting"
        );
        assert_eq!(state_text("something new"), "something new");
    }
}
