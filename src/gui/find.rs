// The Find tab: shows the captured game window with the numbers OCR found.
// Click one (or drag a box around a number), press Start, and play; Ferret
// narrows the scan down every time the number changes on screen. When it can't
// read the number, the player types it instead.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::guide::{self, Guide, Look};
use super::{Event, Worker};
use crate::bar::Kind as GaugeKind;
use crate::core::{self, AutoResult, Kind};
use crate::font::DigitShape;
use crate::i18n::{gettext, n_, ntr, tr};
use crate::ocr::{self, Rect, Shown, Word};

pub struct FindView {
    pub root: gtk::Stack,
    picture: gtk::Picture,
    /// Around the picture: scrolls it while zoomed in.
    scroll: gtk::ScrolledWindow,
    /// How much the picture is zoomed (pixels on screen per pixel of the frame); 0 = fitted to
    /// the window (never above actual size). Scroll to zoom: game numbers were too small to
    /// pick at the fitted size.
    zoom: Cell<f64>,
    /// Where the pointer is over `scroll`: zooming keeps that spot under it.
    pointer: Cell<(f64, f64)>,
    /// Right-dragging the picture: the scroll positions when the drag began.
    pan: Cell<Option<(f64, f64)>>,
    area: gtk::DrawingArea,
    texture: RefCell<Option<gdk::Texture>>,
    words: RefCell<Vec<Word>>,
    selection: RefCell<Option<Rect>>,
    /// Over the game picture while no number is picked (the user, typing numbers, forgot to
    /// pick the only number on screen and wondered why nothing read it).
    pick_hint: gtk::Label,
    /// The selection was made by Ferret (the only number found), not the player.
    /// What the last read of the box saw, drawn next to it (None inside: no number there).
    seen: RefCell<Option<Option<String>>>,
    /// A read the player hasn't confirmed yet (PaddleOCR's, not the learned digits'), and the
    /// dialog asking about it. Start waits for the answer.
    unconfirmed: RefCell<Option<Shown>>,
    question: RefCell<Option<adw::AlertDialog>>,
    /// Drag start and current point, in widget coordinates.
    drag: RefCell<Option<(f64, f64, f64, f64)>>,
    crop: gtk::Picture,
    /// Forgets the picked box (`unpick`).
    unpick: gtk::Button,
    start: gtk::Button,
    stop: gtk::Button,
    start_over: gtk::Button,
    undo: gtk::Button,
    redo: gtk::Button,
    /// The value types new searches look for (`TYPE_CHOICES`).
    types: gtk::DropDown,
    /// The instruction bar: what Ferret is doing and what the player should do now.
    guide: Rc<Guide>,
    log: gtk::TextView,
    /// The last log line and how many times in a row it came: repeats update that line.
    last_log: RefCell<(String, usize)>,
    /// The save row (name + Save), in the instruction bar once a value is found.
    result: gtk::Box,
    name: gtk::Entry,
    /// Under the save row: what's saved for this game already, so a name isn't reused by
    /// mistake (Prey: the shotgun's ammo was saved as "ammo", over the pistol's, and took its
    /// 15-15 limit with it).
    saved_box: gtk::Box,
    saved_grid: RefCell<gtk::Grid>,
    /// The saved values as listed (name, value, limit), to redraw only on a change.
    saved_rows: RefCell<Vec<(String, String, String)>>,
    /// Where the saved values are now (name, address): a search ending on one says so.
    saved_addrs: RefCell<Vec<(String, u64)>>,
    /// A search just ended on one place it isn't sure of: once the list says what it is, a
    /// saved value is named on the bar (`show_matches`).
    name_saved: Cell<bool>,
    replaces: gtk::Label,
    /// "Searches look first in places shaped like earlier finds" + Forget Them: a shape kept
    /// pointing Prey's shotgun searches at the pistol's kind of place.
    shapes_row: gtk::Box,
    shapes_label: gtk::Label,
    save: gtk::Button,
    /// The places still matching when Ferret couldn't tell which is the value: the player
    /// changes them and watches the game.
    matches: gtk::Box,
    matches_list: gtk::ListBox,
    /// The places listed there, in order (for the D-Bus debug actions).
    listed: RefCell<Vec<core::Loc>>,
    /// Their rows, updated in place while the same places are listed (a value being typed into
    /// one stays).
    match_rows: RefCell<Vec<adw::ActionRow>>,
    /// The places left as last listed (even while the list is hidden): trying them one at a
    /// time starts from these.
    last_list: RefCell<Vec<core::Match>>,
    /// Trying the places one at a time: the places (best guesses first) and which one now.
    one_by_one: RefCell<Option<(Vec<core::Match>, usize)>>,
    /// The number written to the place tried now.
    trying: RefCell<String>,
    /// The bar's buttons when Ferret can't tell which place it is: Try Them One by One, Keep
    /// Going, Show the List.
    call_box: gtk::Box,
    keep_going: gtk::Button,
    show_list: gtk::ToggleButton,
    /// Trying a place: the number to write, Try It, Skip, Stop Trying.
    try_box: gtk::Box,
    try_entry: gtk::Entry,
    /// After a try: Yes, That's It / No, Next Place.
    ask_box: gtk::Box,
    typed: gtk::Entry,
    typed_go: gtk::Button,
    /// The last number typed: Scan Again offers it when there's no box to read.
    last_typed: RefCell<String>,
    /// A search for a value the game shows no number for (No Number?): the player says
    /// whether it's moving or still with these buttons (or the hotkeys), `motion` tells the
    /// running readings (1 moving, 2 still); Try Them One by One once few are left.
    moving: Cell<bool>,
    /// Which way the player picked after the copy (`choose_kind`): 0 not yet, 1 it changes on
    /// its own (It's Moving / It's Still, readings every 2 s), 2 only when they use it (Went
    /// Down / Went Up / Same / Changed, nothing timed). Only that way's buttons show and only
    /// its hotkeys act: on one card the player's It's Still started readings between two
    /// Went Down answers, which dropped the value.
    kind: Cell<u8>,
    kind_row: gtk::Box,
    compare_row: gtk::Box,
    motion: Arc<AtomicU8>,
    motion_box: gtk::Box,
    motion_try: gtk::Button,
    /// It's Still and It's Moving: the one the player said last is lit while the readings run.
    motion_still: gtk::Button,
    motion_moving: gtk::Button,
    /// Which way to search the player picked on the tab's first page (`to_intro`): 0 not yet,
    /// 1 a number on screen (the picture), 2 a number they type, 3 something with no number
    /// that isn't a bar (a copy of memory, then `kind`). Each shows only its own tools
    /// (`apply_door`); everything at once, with nothing saying where to begin, was the old
    /// page (the user's call, with a mockup).
    door: Rc<Cell<u8>>,
    /// Still the Same could run (a search has places to check). Its button shows only in the
    /// picture door: the typing door has no box to read, the same number is typed again there.
    again_on: Cell<bool>,
    /// The picture was opened for a bar or icons: what the card asks for.
    want_bar: Cell<bool>,
    /// The no-number way picked on the question page, applied once the copy is made.
    pending_kind: Cell<u8>,
    /// Shown only with the picture / only when typing / only where Browse lists the game.
    picture_only: Vec<gtk::Widget>,
    typed_only: Vec<gtk::Widget>,
    browse_strip: gtk::Box,
    on_browse: RefCell<Option<Box<dyn Fn()>>>,
    /// One plain sentence on the last thing that happened; the log is behind Details.
    status: gtk::Label,
    status_set: Cell<bool>,
    /// The numbers typed so far with what each left (the typing door).
    so_far: gtk::Label,
    /// How many places matched after the last search, to show how far a search narrowed it.
    last_count: Cell<Option<usize>>,
    digits: gtk::Box,
    digits_hint: gtk::Label,
    worker: Worker,
    cancel: Arc<AtomicBool>,
    /// A capture waits for the game to be back on screen (its picture was black).
    hidden_wait: Cell<bool>,
    scan_now: Arc<AtomicBool>,
    /// `Core::drop_save`, and whether a save runs (`make_way`).
    drop_save: Arc<AtomicBool>,
    saving: Cell<bool>,
    /// The typing door's last number ended its search with a find: the next one starts a new
    /// search, and the list of steps says so.
    was_found: Cell<bool>,
    again: gtk::Button,
}

/// A number to try on a place: half what it holds (easy to spot, and under any cap the game
/// puts on it: a capped number set higher is put back at once, which rules the place out).
/// Half the number, whole (under any cap the game puts on it); 0 and 1 (no whole half) go up
/// by as little as shows: 1 and 2. `shown`: the number the player
/// last typed, what the place should hold; else the place's value. A float holding 3.87 got
/// "1.9", which the game shows as the 2 already on screen.
fn test_number(value: &str, shown: Option<f64>) -> String {
    let Some(v) = shown.or_else(|| value.trim().parse::<f64>().ok()) else { return String::new() };
    match v.abs() < 2.0 {
        true => format!("{}", (v.round() as i64 * 2).max(1)),
        false => format!("{}", (v / 2.0).floor() as i64),
    }
}

/// 5040383 -> "5,040,383".
pub(super) fn grouped(n: usize) -> String {
    // Translators: the sign between groups of three digits in big numbers ("5,040,383").
    let between = tr!(",");
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push_str(&between);
        }
        out.push(c);
    }
    out
}

/// Groups the digits of match counts in a log line ("5040383 -> 1200 matches (1200 i32, ...)"),
/// leaving addresses and game values alone.
fn group_counts(msg: &str) -> String {
    let words: Vec<&str> = msg.split(' ').collect();
    let is_count = |i: usize| {
        let next = words.get(i + 1).copied().unwrap_or("");
        next == "->"
            || next.starts_with("matches")
            || ["i32", "f32", "f64", "xor"].iter().any(|k| next.trim_end_matches([',', ')']) == *k)
            || (i > 0 && words[i - 1] == "->")
    };
    words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let (open, rest) = w.strip_prefix('(').map_or(("", *w), |r| ("(", r));
            match rest.parse::<usize>() {
                Ok(n) if is_count(i) => format!("{open}{}", grouped(n)),
                _ => w.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Draws a learned digit, one square per cell, in the text colour.
fn draw_shape(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32, s: &DigitShape) {
    let c = area.color();
    cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
    let cell = (w as f64 / s.w as f64).min(h as f64 / s.h as f64);
    let (ox, oy) = ((w as f64 - cell * s.w as f64) / 2.0, (h as f64 - cell * s.h as f64) / 2.0);
    for (i, _) in s.cells.iter().enumerate().filter(|(_, on)| **on) {
        let (x, y) = (i as u32 % s.w, i as u32 / s.w);
        cr.rectangle(ox + x as f64 * cell, oy + y as f64 * cell, cell, cell);
    }
    cr.fill().ok();
}

/// The value types a search can be narrowed to, as Cheat Engine offers them (none: all).
const TYPE_CHOICES: [(&str, &[Kind]); 6] = [
    // Translators: the value types a search looks for, named as in Cheat Engine.
    (n_!("All Types"), &[]),
    (n_!("2 Bytes"), &[Kind::U16]),
    (n_!("4 Bytes"), &[Kind::I32]),
    (n_!("Float"), &[Kind::F32]),
    (n_!("Double"), &[Kind::F64]),
    (n_!("Encoded 4 Bytes"), &[Kind::Xor]),
];

fn frame_box() -> gtk::Box {
    gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).build()
}

/// Forgets the shapes of earlier finds (the Forget Them button, and the D-Bus `forget-shapes`).
pub fn forget_shapes(worker: &Worker) {
    worker.run(|core| {
        let n = core.forget_shapes();
        Event::Done(n.map(|n| tr!("Forgot {places}: searches look everywhere", places = super::kinds_of_places(n))))
    });
    worker.run(|core| Event::Shapes(core.shape_count()));
}

/// Asks before ruling out one of the places still matching (only Start Over brings it back).
fn ask_drop(worker: &Worker, loc: core::Loc, value: &str, parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&tr!("Rule Out This Place?")),
        Some(&tr!(
            "{place} ({kind}, now {value}) is dropped from the matches. Undo brings it back.",
            place = format!("0x{:x}", loc.addr),
            kind = super::kind_text(loc.kind),
            value
        )),
    );
    dialog.add_responses(&[("cancel", &tr!("Cancel")), ("drop", &tr!("Rule Out"))]);
    dialog.set_response_appearance("drop", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let worker = worker.clone();
    dialog.connect_response(Some("drop"), move |_, _| worker.run(move |core| Event::Matches(core.drop_match(loc))));
    dialog.present(Some(parent));
}

impl FindView {
    pub fn new(worker: Worker, cancel: Arc<AtomicBool>, scan_now: Arc<AtomicBool>, drop_save: Arc<AtomicBool>, guide: Rc<Guide>) -> Rc<Self> {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        let area = gtk::DrawingArea::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&picture));
        overlay.add_overlay(&area);
        let pick_hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(12)
            .margin_start(12)
            .margin_end(12)
            .can_target(false)
            .visible(false)
            .css_classes(["pick-hint"])
            .build();
        overlay.add_overlay(&pick_hint);
        let scroll = gtk::ScrolledWindow::builder().child(&overlay).vexpand(true).build();

        // The menu: the window picked by mistake (the choice is remembered across restarts).
        let window_menu = gio::Menu::new();
        // The app's actions all take a string (D-Bus test actions): without one the item is off.
        // Windows has no picker: Ferret goes on to the game's next window.
        let repick = match cfg!(windows) {
            true => gio::MenuItem::new(Some(&tr!("Watch the Game's Next Window")), None),
            false => gio::MenuItem::new(Some(&tr!("Pick Another Window…")), None),
        };
        repick.set_action_and_target_value(Some("app.repick"), Some(&"".to_variant()));
        window_menu.append_item(&repick);
        let capture = adw::SplitButton::builder()
            .icon_name("camera-photo-symbolic")
            .tooltip_text(tr!("Capture again"))
            .dropdown_tooltip(tr!("Watch another window"))
            .menu_model(&window_menu)
            .build();
        let zoom = gtk::Button::builder()
            .icon_name("zoom-fit-best-symbolic")
            .tooltip_text(tr!("Fit the picture in the window (scroll over it to zoom, drag with the right button to move it)"))
            .build();
        let crop = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .height_request(40)
            .width_request(120)
            .tooltip_text(tr!("What Ferret reads"))
            .build();
        // A picture asks for its image's size: without a cap, a tall box drawn around a number
        // made the whole top row that tall and squeezed the game picture.
        let crop_box = adw::Clamp::builder()
            .orientation(gtk::Orientation::Vertical)
            .maximum_size(40)
            .valign(gtk::Align::Center)
            .child(&adw::Clamp::builder().maximum_size(160).child(&crop).build())
            .build();
        let unpick = gtk::Button::builder()
            .icon_name("edit-clear-symbolic")
            .tooltip_text(tr!("Forget the picked box, to search for a number the game doesn't show by typing it"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        // Start and Stop sit in the instruction bar, next to what it says to do.
        let stop = gtk::Button::builder().label(tr!("Stop")).css_classes(["destructive-action", "guide-button"]).visible(false).build();
        let start = gtk::Button::builder().label(tr!("Start")).css_classes(["suggested-action", "guide-button"]).sensitive(false).build();
        let start_over = gtk::Button::builder()
            .label(tr!("Start Over"))
            .tooltip_text(tr!("Forget the matches so far and search from scratch"))
            .build();
        let again = gtk::Button::builder()
            .label(tr!("Still the Same"))
            .tooltip_text(tr!("Keep only the places that hold the number the game shows now, even if it didn't change"))
            .visible(false)
            .build();
        let undo = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(tr!("Undo the last step of the search: a number, a ruled-out place or Start Over"))
            .build();
        let redo = gtk::Button::builder()
            .icon_name("edit-redo-symbolic")
            .tooltip_text(tr!("Redo the last step Undo took back"))
            .build();
        let type_labels: Vec<String> = TYPE_CHOICES.iter().map(|(label, _)| gettext(label)).collect();
        let types = gtk::DropDown::builder()
            .model(&gtk::StringList::new(&type_labels.iter().map(String::as_str).collect::<Vec<_>>()))
            .tooltip_text(tr!("What new searches look for. Fewer types leave fewer places to narrow down."))
            .valign(gtk::Align::Center)
            .build();

        let log = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(6)
            .right_margin(6)
            .build();
        // Behind Details: what Ferret does in its own words (addresses, counts), for bug
        // reports. The card says what matters; next to the picture this read like a debug
        // panel (the user's words).
        let log_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).height_request(170).css_classes(["card"]).build();
        log_box.append(
            &gtk::Label::builder()
                .label(tr!("What Ferret is doing"))
                .xalign(0.0)
                .margin_start(10)
                .margin_top(6)
                .margin_bottom(6)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
        log_box.append(&gtk::ScrolledWindow::builder().child(&log).vexpand(true).build());

        let name = gtk::Entry::builder().placeholder_text(tr!("Name it, for example gems")).width_chars(24).max_length(core::MAX_NAME as i32).build();
        let save = gtk::Button::builder().label(tr!("Save")).css_classes(["suggested-action", "guide-button"]).build();
        let result = gtk::Box::builder().spacing(8).visible(false).build();
        result.append(&name);
        result.append(&save);
        guide.actions.append(&result);
        guide.actions.append(&stop);
        // Start shows only while it's the player's pick (a greyed Start sat next to every other
        // step); the slot hides it, so `start.is_visible()` still says whether it could run.
        let start_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        start_slot.append(&start);
        guide.actions.append(&start_slot);
        let door = Rc::new(Cell::new(0u8));
        {
            let door = door.clone();
            guide.on_show(move |look| start_slot.set_visible(look == Look::Pick && door.get() == 1));
        }

        let one_by_one = gtk::Button::builder().label(tr!("Try Them One by One")).css_classes(["suggested-action", "guide-button"]).build();
        let keep_going = gtk::Button::builder()
            .label(tr!("Keep Going"))
            .tooltip_text(tr!("Change the number in the game again: often the quicker way"))
            .css_classes(["guide-button"])
            .build();
        let show_list = gtk::ToggleButton::builder().label(tr!("Show the List")).css_classes(["flat"]).build();
        let call_box = gtk::Box::builder().spacing(8).visible(false).build();
        call_box.append(&show_list);
        call_box.append(&keep_going);
        call_box.append(&one_by_one);
        guide.actions.append(&call_box);

        let try_entry = gtk::Entry::builder()
            .input_purpose(gtk::InputPurpose::Number)
            .width_chars(8)
            .valign(gtk::Align::Center)
            .tooltip_text(tr!("The number to write there"))
            .build();
        let try_it = gtk::Button::builder().label(tr!("Try It")).css_classes(["suggested-action", "guide-button"]).build();
        let skip = gtk::Button::builder().label(tr!("Skip")).css_classes(["guide-button"]).build();
        let stop_trying = gtk::Button::builder().label(tr!("Stop Trying")).css_classes(["flat"]).build();
        let try_box = gtk::Box::builder().spacing(8).visible(false).build();
        try_box.append(&stop_trying);
        try_box.append(&skip);
        try_box.append(&try_entry);
        try_box.append(&try_it);
        guide.actions.append(&try_box);

        let no = gtk::Button::builder().label(tr!("No, Next Place")).css_classes(["guide-button"]).build();
        let yes = gtk::Button::builder().label(tr!("Yes, That's It")).css_classes(["suggested-action", "guide-button"]).build();
        let ask_box = gtk::Box::builder().spacing(8).visible(false).build();
        ask_box.append(&no);
        ask_box.append(&yes);
        guide.actions.append(&ask_box);

        // A value the game shows no number for (a ring, a bar Ferret can't follow, hunger): the
        // player says whether it's moving on its own or still.
        let still = gtk::Button::builder().label(tr!("It's Still")).css_classes(["guide-button"]).build();
        let moving = gtk::Button::builder().label(tr!("It's Moving")).css_classes(["guide-button"]).build();
        let motion_try = gtk::Button::builder().label(tr!("Try Them One by One")).css_classes(["suggested-action", "guide-button"]).build();
        // The other way, for a value that changes only when the player does something (a
        // nitrous tank): what it did since their last answer.
        let compare: Vec<(core::Compare, gtk::Button)> = [
            (core::Compare::Down, tr!("Went Down")),
            (core::Compare::Up, tr!("Went Up")),
            (core::Compare::Same, tr!("Same")),
            (core::Compare::Changed, tr!("Changed")),
        ]
        .into_iter()
        .map(|(how, label)| (how, gtk::Button::builder().label(label).css_classes(["guide-button"]).build()))
        .collect();
        let motion_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
        let motion_row = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        // Try first: coming and going as the count crosses 20, it doesn't move the other two
        // (the bar's buttons sit at its right end).
        for b in [&motion_try, &still, &moving] {
            motion_row.append(b);
        }
        let compare_row = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        for (_, b) in &compare {
            compare_row.append(b);
        }
        let own = gtk::Button::builder().label(tr!("It Changes on Its Own")).css_classes(["guide-button"]).build();
        let used = gtk::Button::builder().label(tr!("Only When I Use It")).css_classes(["guide-button"]).build();
        let kind_row = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        kind_row.append(&own);
        kind_row.append(&used);
        motion_box.append(&motion_row);
        motion_box.append(&compare_row);
        motion_box.append(&kind_row);
        guide.actions.append(&motion_box);

        let typed_label = gtk::Label::builder().label(tr!("Ferret can't read it?")).build();
        let type_it = gtk::Button::builder().label(tr!("Type It Instead")).valign(gtk::Align::Center).build();
        let typed = gtk::Entry::builder()
            .placeholder_text(tr!("Type the number"))
            .input_purpose(gtk::InputPurpose::Number)
            .hexpand(true)
            .css_classes(["big-entry"])
            .build();
        let typed_go = gtk::Button::builder().label(tr!("Search")).css_classes(["suggested-action", "guide-button"]).build();
        // The typing door's middle: the field, and what was typed so far.
        let typed_panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["card", "typed-panel"])
            .build();
        typed_panel.append(&gtk::Label::builder().label(tr!("The number now")).xalign(0.0).css_classes(["heading"]).build());
        let typed_row = gtk::Box::builder().spacing(10).build();
        typed_row.append(&typed);
        typed_row.append(&typed_go);
        typed_panel.append(&typed_row);
        typed_panel.append(
            &gtk::Label::builder()
                .label(tr!("Type it as the game shows it: 1,250 or 1.5 or 3:17 all work."))
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label"])
                .build(),
        );
        typed_panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        typed_panel.append(&gtk::Label::builder().label(tr!("So far")).xalign(0.0).css_classes(["caption-heading", "dim-label"]).build());
        let so_far = gtk::Label::builder().xalign(0.0).yalign(0.0).wrap(true).selectable(false).build();
        typed_panel.append(&so_far);
        let more_button = gtk::ToggleButton::builder()
            .label(tr!("Advanced"))
            .tooltip_text(tr!("Value types, the game's learned digits and the places of earlier finds"))
            .valign(gtk::Align::Center)
            .build();
        // Two groups that sit at the row's ends and go on two lines in a narrow window: in one
        // fixed row they made the window at least 1184 px wide, wider than its default size
        // and than a small screen (the window controls and the last buttons were cut off).
        let tools = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(8)
            .margin_start(12)
            .margin_end(12)
            .justify(adw::JustifyMode::Spread)
            .justify_last_line(false)
            .build();
        let (picture_tools, typed_tools) = (gtk::Box::builder().spacing(12).build(), gtk::Box::builder().spacing(12).build());
        for w in [capture.upcast_ref::<gtk::Widget>(), zoom.upcast_ref(), crop_box.upcast_ref(), unpick.upcast_ref(), undo.upcast_ref(), redo.upcast_ref(), again.upcast_ref(), start_over.upcast_ref()] {
            picture_tools.append(w);
        }
        for w in [typed_label.upcast_ref::<gtk::Widget>(), type_it.upcast_ref(), more_button.upcast_ref()] {
            typed_tools.append(w);
        }
        tools.append(&picture_tools);
        tools.append(&typed_tools);

        // What the player rarely needs (they never used them): behind More.
        let types_row = frame_box();
        types_row.append(&gtk::Label::builder().label(tr!("Value types new searches look for:")).xalign(0.0).hexpand(true).build());
        types_row.append(&types);

        let digits = gtk::Box::builder().spacing(2).build();
        let digits_hint = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).css_classes(["dim-label"]).build();
        let digits_row = frame_box();
        digits_row.append(&gtk::Label::new(Some(&tr!("Learned digits:"))));
        digits_row.append(&digits);
        digits_row.append(&digits_hint);

        let shapes_label = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).build();
        let forget_shapes = gtk::Button::builder()
            .label(tr!("Forget Them"))
            .tooltip_text(tr!("Search everywhere instead, until the next value found"))
            .valign(gtk::Align::Center)
            .build();
        let shapes_row = frame_box();
        shapes_row.set_visible(false);
        shapes_row.append(&shapes_label);
        shapes_row.append(&forget_shapes);

        let more = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        more.append(&types_row);
        more.append(&digits_row);
        more.append(&shapes_row);
        let more_reveal = gtk::Revealer::builder().child(&more).build();
        more_button.bind_property("active", &more_reveal, "reveal-child").sync_create().build();

        let middle = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).vexpand(true).build();
        middle.append(&scroll);
        middle.append(&typed_panel);
        let status = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let details = gtk::ToggleButton::builder()
            .label(tr!("Details"))
            .tooltip_text(tr!("Everything Ferret did, step by step, as a bug report sends it"))
            .css_classes(["flat"])
            .build();
        let status_row = gtk::Box::builder().spacing(10).margin_start(12).margin_end(12).css_classes(["card", "status-row"]).build();
        status_row.append(&gtk::Label::builder().label("\u{25cf}").css_classes(["success"]).build());
        status_row.append(&status);
        status_row.append(&details);
        // (Not expanding: the log's scrolled window would pass its own wish to grow up to it,
        // and the hidden log took a share of the page's free height.)
        let log_reveal = gtk::Revealer::builder().child(&log_box).margin_start(12).margin_end(12).vexpand(false).build();
        details.bind_property("active", &log_reveal, "reveal-child").sync_create().build();

        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(6).margin_bottom(12).build();
        let saved_grid = gtk::Grid::builder().column_spacing(24).row_spacing(4).build();
        let replaces = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["warning"]).visible(false).build();
        let saved_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        saved_box.append(&replaces);
        saved_box.append(&gtk::Label::builder().label(tr!("Already saved for this game:")).xalign(0.0).css_classes(["heading"]).build());
        saved_box.append(&saved_grid);
        page.append(&saved_box);

        // The first page: what to find, each answer a door to its own tools.
        let door_button = |icon: &str, title: String, text: String, foot: String, wide: bool| {
            let b = gtk::Box::builder()
                .orientation(if wide { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical })
                .spacing(if wide { 16 } else { 8 })
                .build();
            b.append(&gtk::Image::builder().icon_name(icon).pixel_size(32).halign(gtk::Align::Start).valign(gtk::Align::Center).css_classes(["accent"]).build());
            let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
            words.append(&gtk::Label::builder().label(title).xalign(0.0).wrap(true).css_classes(["title-4"]).build());
            words.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).build());
            b.append(&words);
            if !foot.is_empty() {
                b.append(&gtk::Label::builder().label(foot).xalign(0.0).valign(gtk::Align::End).vexpand(!wide).wrap(true).css_classes(["caption-heading", "dim-label"]).build());
            }
            gtk::Button::builder().child(&b).css_classes(["door"]).build()
        };
        let door_shown = door_button(
            "video-display-symbolic",
            tr!("A number on screen"),
            tr!("Gold, ammo, health as a number. You click it in a picture of the game and Ferret reads it for you."),
            tr!("Most games: start here"),
            false,
        );
        let door_typed = door_button(
            "input-keyboard-symbolic",
            tr!("A number I'll type"),
            tr!("You know the number but Ferret can't read it: a fancy font, a tiny counter, a number on another screen."),
            tr!("No picture needed"),
            false,
        );
        let door_none = door_button(
            "dialog-question-symbolic",
            tr!("Something with no number"),
            tr!("A health bar, a row of hearts, a nitrous tank, a timer behind a ring, hunger."),
            tr!("Takes a few more steps"),
            false,
        );
        let doors = gtk::Box::builder().spacing(12).homogeneous(true).valign(gtk::Align::Start).build();
        for b in [&door_shown, &door_typed, &door_none] {
            doors.append(b);
        }
        // Games whose numbers Browse lists by name: often faster than any search.
        let open_browse = gtk::Button::builder().label(tr!("Open Browse")).css_classes(["suggested-action"]).valign(gtk::Align::Center).build();
        let browse_strip = gtk::Box::builder().spacing(14).visible(false).css_classes(["browse-strip"]).build();
        browse_strip.append(&open_browse);
        browse_strip.append(
            &gtk::Label::builder()
                .label(tr!("This game lists its numbers by name. Look in Browse first: finding a name in a list is often faster than any search."))
                .xalign(0.0)
                .wrap(true)
                .hexpand(true)
                .build(),
        );
        let intro = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        intro.append(&browse_strip);
        intro.append(&doors);
        // The no-number door's one more question.
        let none_bar = door_button(
            "view-continuous-symbolic",
            tr!("A bar or a row of icons I can see"),
            tr!("Health bar, stamina, hearts, shields. You draw a box around it in a picture of the game, and Ferret watches how full it is."),
            String::new(),
            true,
        );
        let none_own = door_button(
            "preferences-system-time-symbolic",
            tr!("It changes on its own for a while"),
            tr!("A timer behind a ring, a power running out, hunger. You tell Ferret when it's moving and when it's still."),
            String::new(),
            true,
        );
        let none_use = door_button(
            "weather-storm-symbolic",
            tr!("It changes only when I use it"),
            tr!("Nitrous, a charge, something you spend. You use it, then say whether it went down, went up or stayed the same."),
            String::new(),
            true,
        );
        let none_back = gtk::Button::builder().label(tr!("Back")).halign(gtk::Align::Start).build();
        let none_page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        for b in [&none_bar, &none_own, &none_use] {
            none_page.append(b);
        }
        none_page.append(&none_back);
        let matches_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let matches = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        matches.append(
            &gtk::Label::builder()
                .label(tr!("Ferret can't tell which of these is the value. Type a new value into one and press Try, then look at the game: if it shows that value, press Use This One."))
                .wrap(true)
                .xalign(0.0)
                .build(),
        );
        matches.append(&gtk::ScrolledWindow::builder().child(&matches_list).max_content_height(220).propagate_natural_height(true).build());
        page.append(&matches);
        page.append(&middle);
        page.append(&status_row);
        page.append(&log_reveal);
        page.append(&tools);
        page.append(&more_reveal);
        let root = gtk::Stack::new();
        root.add_named(&intro, Some("intro"));
        root.add_named(&none_page, Some("nonumber"));
        root.add_named(&page, Some("pick"));
        let picture_only: Vec<gtk::Widget> =
            vec![scroll.clone().upcast(), capture.clone().upcast(), zoom.clone().upcast(), crop_box.clone().upcast(), typed_label.clone().upcast(), type_it.clone().upcast(), digits_row.clone().upcast()];
        let typed_only: Vec<gtk::Widget> = vec![typed_panel.clone().upcast()];

        let view = Rc::new(Self {
            root,
            picture,
            scroll: scroll.clone(),
            zoom: Cell::new(0.0),
            pointer: Cell::new((0.0, 0.0)),
            pan: Cell::new(None),
            area,
            texture: RefCell::default(),
            words: RefCell::default(),
            selection: RefCell::default(),
            pick_hint,
            seen: RefCell::default(),
            unconfirmed: RefCell::default(),
            question: RefCell::default(),
            drag: RefCell::default(),
            crop,
            unpick,
            start,
            stop,
            start_over,
            undo,
            redo,
            types: types.clone(),
            guide,
            log,
            last_log: RefCell::default(),
            result,
            name,
            saved_box,
            saved_grid: RefCell::new(saved_grid),
            saved_rows: RefCell::default(),
            saved_addrs: RefCell::default(),
            name_saved: Cell::new(false),
            replaces,
            shapes_row,
            shapes_label,
            save: save.clone(),
            matches,
            matches_list,
            listed: RefCell::default(),
            match_rows: RefCell::default(),
            last_list: RefCell::default(),
            one_by_one: RefCell::default(),
            trying: RefCell::default(),
            call_box,
            keep_going,
            show_list,
            try_box,
            try_entry,
            ask_box,
            typed,
            typed_go: typed_go.clone(),
            last_typed: RefCell::default(),
            moving: Cell::default(),
            kind: Cell::default(),
            kind_row: kind_row.clone(),
            compare_row: compare_row.clone(),
            motion: Arc::default(),
            motion_box,
            motion_try: motion_try.clone(),
            motion_still: still.clone(),
            motion_moving: moving.clone(),
            door,
            again_on: Cell::default(),
            want_bar: Cell::default(),
            pending_kind: Cell::default(),
            picture_only,
            typed_only,
            browse_strip,
            on_browse: RefCell::default(),
            status,
            status_set: Cell::default(),
            so_far,
            last_count: Cell::default(),
            digits,
            digits_hint,
            worker,
            cancel,
            hidden_wait: Cell::new(false),
            scan_now,
            drop_save,
            saving: Cell::new(false),
            was_found: Cell::new(false),
            again,
        });

        {
            let view_ = view.clone();
            door_shown.connect_clicked(move |_| view_.open_door("shown"));
            let view_ = view.clone();
            door_typed.connect_clicked(move |_| view_.open_door("typed"));
            let view_ = view.clone();
            door_none.connect_clicked(move |_| view_.open_door("none"));
            let view_ = view.clone();
            none_bar.connect_clicked(move |_| view_.open_door("bar"));
            let view_ = view.clone();
            none_own.connect_clicked(move |_| view_.open_door("own"));
            let view_ = view.clone();
            none_use.connect_clicked(move |_| view_.open_door("use"));
            let view_ = view.clone();
            none_back.connect_clicked(move |_| view_.to_intro());
            let view_ = view.clone();
            type_it.connect_clicked(move |_| view_.open_door("typed"));
            let view_ = view.clone();
            open_browse.connect_clicked(move |_| {
                if let Some(f) = view_.on_browse.borrow().as_ref() {
                    f();
                }
            });
        }
        {
            let view = view.clone();
            capture.connect_clicked(move |_| view.capture());
        }
        {
            let view_ = view.clone();
            typed_go.connect_clicked(move |_| view_.type_number(&view_.typed.text()));
            let view_ = view.clone();
            still.connect_clicked(move |_| view_.set_motion(core::Motion::Still));
            let view_ = view.clone();
            moving.connect_clicked(move |_| view_.set_motion(core::Motion::Moving));
            for (how, b) in compare {
                let view_ = view.clone();
                b.connect_clicked(move |_| view_.set_compare(how));
            }
            let view_ = view.clone();
            own.connect_clicked(move |_| view_.choose_kind(1));
            let view_ = view.clone();
            used.connect_clicked(move |_| view_.choose_kind(2));
            let view_ = view.clone();
            motion_try.connect_clicked(move |_| {
                // Trying writes to the game: the readings stop first.
                interrupt(&view_.cancel, &view_.stop);
                view_.try_one_by_one();
            });
            let view_ = view.clone();
            view.typed.connect_activate(move |e| view_.type_number(&e.text()));
        }
        {
            let view_ = view.clone();
            zoom.connect_clicked(move |_| view_.fit());
        }
        {
            // Scroll wheel: zoom around the pointer (instead of scrolling).
            let motion = gtk::EventControllerMotion::new();
            let view_ = view.clone();
            motion.connect_motion(move |_, x, y| view_.pointer.set((x, y)));
            scroll.add_controller(motion);
            let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
            wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
            let view_ = view.clone();
            wheel.connect_scroll(move |_, _, dy| {
                view_.zoom_by(1.25f64.powf(-dy));
                glib::Propagation::Stop
            });
            scroll.add_controller(wheel);
            // Right button: drag the picture around.
            let pan = gtk::GestureDrag::builder().button(gdk::BUTTON_SECONDARY).build();
            let view_ = view.clone();
            pan.connect_drag_begin(move |_, _, _| {
                view_.pan.set(Some((view_.scroll.hadjustment().value(), view_.scroll.vadjustment().value())));
                view_.scroll.set_cursor_from_name(Some("grabbing"));
            });
            let view_ = view.clone();
            pan.connect_drag_update(move |_, dx, dy| {
                if let Some((h, v)) = view_.pan.get() {
                    view_.scroll.hadjustment().set_value(h - dx);
                    view_.scroll.vadjustment().set_value(v - dy);
                }
            });
            let view_ = view.clone();
            pan.connect_drag_end(move |_, _, _| {
                view_.pan.set(None);
                view_.scroll.set_cursor_from_name(None);
            });
            scroll.add_controller(pan);
        }
        {
            let view_ = view.clone();
            view.start.connect_clicked(move |_| view_.start());
            let worker = view.worker.clone();
            types.connect_selected_notify(move |d| {
                let kinds = TYPE_CHOICES.get(d.selected() as usize).map_or(Vec::new(), |(_, k)| k.to_vec());
                worker.run(move |core| {
                    core.scan_kinds = kinds;
                    Event::Idle
                });
            });
        }
        {
            let view_ = view.clone();
            view.stop.connect_clicked(move |_| view_.stop());
            let view_ = view.clone();
            view.start_over.connect_clicked(move |_| view_.start_over());
            let view_ = view.clone();
            view.unpick.connect_clicked(move |_| view_.unpick());
            let view_ = view.clone();
            view.undo.connect_clicked(move |_| view_.undo());
            let view_ = view.clone();
            view.redo.connect_clicked(move |_| view_.redo());
            let view_ = view.clone();
            view.again.connect_clicked(move |_| view_.scan_again());
        }
        {
            let view_ = view.clone();
            save.connect_clicked(move |_| view_.save_as(&view_.name.text()));
            let view_ = view.clone();
            view.name.connect_activate(move |e| view_.save_as(&e.text()));
            let view_ = view.clone();
            view.name.connect_changed(move |_| view_.show_replaces());
            let view_ = view.clone();
            // Save takes Start's place in the bar while a find waits for its name.
            view.result.connect_visible_notify(move |r| {
                view_.show_saved_box();
                view_.start.set_visible(!r.is_visible() && !view_.stop.is_visible());
            });
            let view_ = view.clone();
            forget_shapes.connect_clicked(move |b| view_.ask_forget_shapes(b));
        }
        {
            let view_ = view.clone();
            one_by_one.connect_clicked(move |_| view_.try_one_by_one());
            let view_ = view.clone();
            view.keep_going.connect_clicked(move |_| view_.keep_going());
            let view_ = view.clone();
            view.show_list.connect_toggled(move |b| {
                view_.matches.set_visible(b.is_active() && !view_.last_list.borrow().is_empty());
                if b.is_active() {
                    view_.worker.run(|core| Event::Matches(Ok(core.matches())));
                }
            });
            let view_ = view.clone();
            try_it.connect_clicked(move |_| view_.try_place());
            let view_ = view.clone();
            view.try_entry.connect_activate(move |_| view_.try_place());
            let view_ = view.clone();
            skip.connect_clicked(move |_| view_.next_place(""));
            let view_ = view.clone();
            stop_trying.connect_clicked(move |_| view_.stop_trying());
            let view_ = view.clone();
            yes.connect_clicked(move |_| view_.its_this_one());
            let view_ = view.clone();
            no.connect_clicked(move |_| view_.not_this_one());
        }
        {
            let weak = Rc::downgrade(&view);
            view.area.set_draw_func(move |_, cr, _, _| {
                if let Some(view) = weak.upgrade() {
                    view.draw(cr);
                }
            });
        }
        let drag = gtk::GestureDrag::new();
        {
            let view_ = view.clone();
            drag.connect_drag_begin(move |_, x, y| *view_.drag.borrow_mut() = Some((x, y, x, y)));
            let view_ = view.clone();
            drag.connect_drag_update(move |_, dx, dy| {
                if let Some(d) = view_.drag.borrow_mut().as_mut() {
                    d.2 = d.0 + dx;
                    d.3 = d.1 + dy;
                }
                view_.area.queue_draw();
            });
            let view_ = view.clone();
            drag.connect_drag_end(move |_, _, _| view_.drag_end());
        }
        view.area.add_controller(drag);
        view
    }

    /// The tab's first page: what to find. Start Over and a new game come back here.
    pub fn to_intro(&self) {
        self.door.set(0);
        self.want_bar.set(false);
        self.pending_kind.set(0);
        self.so_far.set_label("");
        self.was_found.set(false);
        self.status.set_label(&tr!("Ready."));
        self.status.set_tooltip_text(None);
        self.status_set.set(false);
        self.root.set_visible_child_name("intro");
        self.guide.question(&tr!("What do you want to find?"), &tr!("Pick what fits the value in your game. Start Over brings you back here."));
    }

    /// A door of the first page or of the no-number question: "shown" (the picture), "typed",
    /// "none" (the question), "bar" (the picture, for a bar or icons), "own" / "use" (a copy
    /// of memory, then that way's buttons). Also the D-Bus `door` action.
    pub fn open_door(&self, which: &str) {
        if self.stop.is_visible() || !self.typed.is_editable() {
            return;
        }
        match which {
            "none" => {
                self.root.set_visible_child_name("nonumber");
                self.guide.question(&tr!("What is it like?"), &tr!("This is the last question. After it you only see the buttons for the way you picked."));
            }
            "shown" | "bar" => {
                self.want_bar.set(which == "bar");
                self.set_door(1);
                self.capture();
            }
            "typed" => {
                self.set_door(2);
                self.root.set_visible_child_name("pick");
                self.guide.pick(
                    &tr!("Type the number the game shows now"),
                    &tr!("Then change it in the game and type the new number. Two or three times is usually enough."),
                );
                self.typed.grab_focus();
            }
            "own" | "use" => {
                self.set_door(3);
                self.pending_kind.set(if which == "own" { 1 } else { 2 });
                self.copy_memory();
            }
            _ => self.to_intro(),
        }
    }

    /// Shows the tools of the way picked, and only those.
    fn set_door(&self, door: u8) {
        self.door.set(door);
        for w in &self.picture_only {
            w.set_visible(door == 1);
        }
        for w in &self.typed_only {
            w.set_visible(door == 2);
        }
        self.guide.steps_for(door == 2);
        self.start_over.set_label(&tr!("Back"));
        self.again.set_visible(self.again_on.get() && door != 2);
    }

    /// Whether a search has places Still the Same could check; the button only outside the
    /// typing door.
    fn show_again(&self, on: bool) {
        self.again_on.set(on);
        self.again.set_visible(on && self.door.get() != 2);
    }

    /// Whether Browse lists this game's numbers by name: the first page says so.
    pub fn set_browsable(&self, can: bool) {
        self.browse_strip.set_visible(can);
    }

    pub fn on_browse(&self, f: impl Fn() + 'static) {
        self.on_browse.replace(Some(Box::new(f)));
    }

    /// The status line under the picture: the last thing that happened, in a sentence.
    fn set_status(&self, text: &str) {
        self.status.set_label(text);
        self.status.set_tooltip_text(Some(text));
        self.status_set.set(true);
    }

    /// Scale and offset of the frame inside the picture widget.
    fn layout(&self) -> Option<(f64, f64, f64)> {
        let texture = self.texture.borrow();
        let t = texture.as_ref()?;
        let (iw, ih) = (t.width() as f64, t.height() as f64);
        let (w, h) = (self.picture.width() as f64, self.picture.height() as f64);
        let s = (w / iw).min(h / ih);
        // Fitted: never above actual size (the picture scales down only).
        let s = if self.zoom.get() > 0.0 { s } else { s.min(1.0) };
        Some((s, (w - iw * s) / 2.0, (h - ih * s) / 2.0))
    }

    /// Shows a new frame of the game; a zoomed picture stays zoomed as much.
    fn set_frame(&self, texture: gdk::Texture) {
        let z = self.zoom.get();
        if z > 0.0 {
            self.picture.set_size_request((texture.width() as f64 * z).round() as i32, (texture.height() as f64 * z).round() as i32);
        }
        self.picture.set_paintable(Some(&texture));
        *self.texture.borrow_mut() = Some(texture);
    }

    /// Debug actions: shows an image file as the game's frame (no capture), and zooms around
    /// the middle of the picture (`factor`; 0 = fit).
    pub fn debug_frame(&self, path: &str) {
        if let Ok(t) = gdk::Texture::from_filename(path) {
            self.set_door(1);
            self.root.set_visible_child_name("pick");
            self.guide.pick(
                &tr!("Click the number in the picture"),
                &tr!("No box around it? Drag a rectangle over it yourself. Ferret reads it, then asks you to change it in the game."),
            );
            self.set_frame(t);
            self.area.queue_draw();
        }
    }

    pub fn debug_zoom(&self, factor: f64) {
        if factor <= 0.0 {
            self.fit();
            return;
        }
        self.pointer.set((self.scroll.width() as f64 / 2.0, self.scroll.height() as f64 / 2.0));
        self.zoom_by(factor);
    }

    /// Back to the picture fitted in the window.
    fn fit(&self) {
        self.zoom.set(0.0);
        self.picture.set_size_request(-1, -1);
        self.picture.set_content_fit(gtk::ContentFit::ScaleDown);
        self.area.queue_draw();
    }

    /// Zooms by `factor`, keeping the spot under the pointer where it is.
    fn zoom_by(&self, factor: f64) {
        let Some((s, ox, oy)) = self.layout() else { return };
        let Some((iw, ih)) = self.texture.borrow().as_ref().map(|t| (t.width() as f64, t.height() as f64)) else { return };
        let (hadj, vadj) = (self.scroll.hadjustment(), self.scroll.vadjustment());
        let (vw, vh) = (self.scroll.width() as f64, self.scroll.height() as f64);
        let (px, py) = self.pointer.get();
        // The frame's pixel under the pointer.
        let (fx, fy) = ((px + hadj.value() - ox) / s, (py + vadj.value() - oy) / s);
        let fitted = (vw / iw).min(vh / ih).min(1.0);
        let z = (s * factor).min(8.0);
        if z <= fitted * 1.001 {
            self.fit();
            return;
        }
        self.zoom.set(z);
        let (w, h) = (iw * z, ih * z);
        self.picture.set_content_fit(gtk::ContentFit::Contain);
        self.picture.set_size_request(w.round() as i32, h.round() as i32);
        // The scroll range grows on the next layout; set it now so the new position isn't cut to
        // the old range.
        let (nox, noy) = (((vw - w) / 2.0).max(0.0), ((vh - h) / 2.0).max(0.0));
        hadj.set_upper(w.max(vw));
        vadj.set_upper(h.max(vh));
        hadj.set_value(fx * z + nox - px);
        vadj.set_value(fy * z + noy - py);
        self.area.queue_draw();
    }

    fn to_widget(&self, r: Rect) -> Option<(f64, f64, f64, f64)> {
        let (s, ox, oy) = self.layout()?;
        Some((ox + r.x as f64 * s, oy + r.y as f64 * s, r.w as f64 * s, r.h as f64 * s))
    }

    fn to_image(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (s, ox, oy) = self.layout()?;
        Some(((x - ox) / s, (y - oy) / s))
    }

    fn draw(&self, cr: &gtk::cairo::Context) {
        let rect = |r: (f64, f64, f64, f64)| cr.rectangle(r.0 - 2.0, r.1 - 2.0, r.2 + 4.0, r.3 + 4.0);
        // Bolder while nothing is picked: they're what to click.
        let none = self.selection.borrow().is_none();
        cr.set_line_width(if none { 3.0 } else { 1.5 });
        cr.set_source_rgba(0.21, 0.52, 0.89, if none { 1.0 } else { 0.8 });
        for w in self.words.borrow().iter() {
            if let Some(r) = self.to_widget(w.rect) {
                rect(r);
            }
        }
        cr.stroke().ok();
        cr.set_line_width(3.0);
        cr.set_source_rgba(0.9, 0.38, 0.0, 1.0);
        if let Some(r) = self.selection.borrow().and_then(|r| self.to_widget(r)) {
            rect(r);
            cr.stroke().ok();
            if let Some(seen) = self.seen.borrow().as_ref() {
                self.draw_seen(cr, r, seen.as_deref());
            }
        }
        if let Some((x0, y0, x1, y1)) = *self.drag.borrow() {
            cr.rectangle(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
            cr.stroke().ok();
        }
    }

    /// "reads 50" under the box (above it near the bottom), so a misread shows while it happens.
    fn draw_seen(&self, cr: &gtk::cairo::Context, r: (f64, f64, f64, f64), seen: Option<&str>) {
        let text = seen.map_or(tr!("no number"), |n| tr!("reads {n}", n));
        cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
        cr.set_font_size(15.0);
        let Ok(ext) = cr.text_extents(&text) else { return };
        let (pad, h) = (6.0, 15.0 + 10.0);
        let w = ext.width() + 2.0 * pad;
        let x = r.0.min(self.area.width() as f64 - w).max(0.0);
        let below = r.1 + r.3 + 6.0;
        let y = if below + h <= self.area.height() as f64 { below } else { (r.1 - 6.0 - h).max(0.0) };
        match seen {
            Some(_) => cr.set_source_rgba(0.9, 0.38, 0.0, 0.95),
            None => cr.set_source_rgba(0.3, 0.3, 0.3, 0.9),
        }
        cr.rectangle(x, y, w, h);
        cr.fill().ok();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.move_to(x + pad - ext.x_bearing(), y + h / 2.0 - ext.y_bearing() - ext.height() / 2.0);
        cr.show_text(&text).ok();
    }

    /// What the last read of the box saw.
    pub fn seen(&self, n: Option<String>) {
        self.seen.replace(Some(n));
        self.area.queue_draw();
    }

    /// Makes the button to press next pulse (none: nothing to press, or the entry has the focus).
    fn nudge(&self, next: Option<&gtk::Button>) {
        for b in [&self.start, &self.typed_go, &self.save] {
            b.remove_css_class("nudge");
        }
        if let Some(b) = next {
            b.add_css_class("nudge");
        }
    }

    fn drag_end(&self) {
        let Some((x0, y0, x1, y1)) = self.drag.borrow_mut().take() else { return };
        let (Some(a), Some(b)) = (self.to_image(x0.min(x1), y0.min(y1)), self.to_image(x0.max(x1), y0.max(y1))) else {
            return;
        };
        if (x1 - x0).abs() < 4.0 && (y1 - y0).abs() < 4.0 {
            // A click: pick the detected number under the pointer.
            let hit = self.words.borrow().iter().find(|w| {
                let r = w.rect;
                let pad = 4.0;
                a.0 >= r.x as f64 - pad && a.0 <= (r.x + r.w) as f64 + pad && a.1 >= r.y as f64 - pad && a.1 <= (r.y + r.h) as f64 + pad
            }).map(|w| ocr::watch_area(w.rect));
            match hit {
                Some(area) => self.select(area),
                None => self.area.queue_draw(),
            }
            return;
        }
        let area = Rect {
            x: a.0.max(0.0) as u32,
            y: a.1.max(0.0) as u32,
            w: (b.0 - a.0).max(1.0) as u32,
            h: (b.1 - a.1).max(1.0) as u32,
        };
        self.select(area);
    }

    /// A log line in bold green, for finds.
    fn log_found(&self, msg: &str) {
        self.last_log.take();
        let buffer = self.log.buffer();
        if buffer.tag_table().lookup("found").is_none() {
            buffer.tag_table().add(&gtk::TextTag::builder().name("found").foreground("#2ec27e").weight(700).build());
        }
        buffer.insert_with_tags_by_name(&mut buffer.end_iter(), &format!("{msg}\n"), &["found"]);
        let mark = buffer.create_mark(None, &buffer.end_iter(), false);
        self.log.scroll_mark_onscreen(&mark);
        buffer.delete_mark(&mark);
    }

    pub fn log(&self, msg: &str) {
        let buffer = self.log.buffer();
        let line = group_counts(msg);
        // The same line again (a search waiting on the same reading): count it on that line
        // instead of filling the log with it.
        let mut last = self.last_log.borrow_mut();
        if last.0 == line {
            last.1 += 1;
            let mut start = buffer.end_iter();
            start.backward_line();
            if !start.starts_line() {
                start.set_line_offset(0);
            }
            buffer.delete(&mut start, &mut buffer.end_iter());
            buffer.insert(&mut buffer.end_iter(), &format!("{line} (×{})\n", last.1));
        } else {
            *last = (line.clone(), 1);
            buffer.insert(&mut buffer.end_iter(), &format!("{line}\n"));
        }
        let mark = buffer.create_mark(None, &buffer.end_iter(), false);
        self.log.scroll_mark_onscreen(&mark);
        buffer.delete_mark(&mark);
    }

    /// "1,200 places match", or "1,200 -> 35 places match" when an earlier search had more.
    fn count_text(&self, n: usize) -> String {
        let text = self.count_text_only(n);
        self.set_status(&text);
        text
    }

    fn count_text_only(&self, n: usize) -> String {
        match self.last_count.replace(Some(n)) {
            Some(before) if before != n => ntr!(
                "{before} \u{2192} {n} place matches",
                "{before} \u{2192} {n} places match",
                n,
                before = grouped(before),
                n = grouped(n)
            ),
            Some(_) => ntr!("Still {n} place matches", "Still {n} places match", n, n = grouped(n)),
            None => ntr!("{n} place matches", "{n} places match", n, n = grouped(n)),
        }
    }

    /// The typed number stays readable while it's searched for, in the accent colour.
    fn typed_searching(&self, searching: bool) {
        self.typed.set_editable(!searching);
        self.typed_go.set_sensitive(!searching);
        if searching {
            self.typed.add_css_class("searching");
        } else {
            self.typed.remove_css_class("searching");
        }
    }

    pub fn capture(&self) {
        // (The D-Bus `capture` action doesn't go through a door.)
        if self.door.get() != 1 {
            self.set_door(1);
        }
        self.root.set_visible_child_name("pick");
        self.drop_running_save();
        // An earlier capture still waits for the game to be on screen: this one takes over.
        if self.hidden_wait.get() {
            interrupt(&self.cancel, &self.stop);
        }
        let note = match cfg!(windows) {
            true => String::new(),
            false => tr!("The first time, your desktop asks which window to share."),
        };
        self.guide.wait(guide::PICK, &tr!("Capturing the game window…"), &note);
        self.worker.run(|core| Event::Numbers(core.numbers()));
    }

    pub fn numbers(&self, r: Result<(PathBuf, Vec<Word>), String>) {
        // Shown while the capture waited for the game (`Phase::GameHidden`).
        self.hidden_wait.set(false);
        self.stop.set_visible(false);
        self.stop.set_label(&tr!("Stop"));
        match r.and_then(|(frame, words)| {
            gdk::Texture::from_filename(&frame).map(|t| (t, words)).map_err(|e| e.to_string())
        }) {
            Ok((texture, words)) => {
                self.set_frame(texture);
                self.log(&format!("{} numbers found on screen", words.len()));
                *self.words.borrow_mut() = words;
                // The box picked before was read again (`Core::reread`).
                if self.selection.borrow().is_some() {
                    self.show_crop();
                }
                self.root.set_visible_child_name("pick");
                // Nothing is picked for the player, even with one number on screen: they may want
                // a bar there, and a pick they didn't make read like Ferret doing things on its own.
                match self.want_bar.get() {
                    true => self.guide.pick(
                        &tr!("Drag a box around the bar or the icons"),
                        &tr!("In the picture of your game below. Ferret watches how full the bar is, or how many icons are full."),
                    ),
                    false => self.guide.pick(
                        &tr!("Click the number in the picture"),
                        &tr!("No box around it? Drag a rectangle over it yourself. Ferret reads it, then asks you to change it in the game."),
                    ),
                }
                self.area.queue_draw();
            }
            Err(e) => {
                self.guide.pick(&tr!("Could not capture the game window"), &e);
                self.log(&e);
            }
        }
    }

    /// The small picture of the box as last read.
    fn show_crop(&self) {
        if let Ok(t) = gdk::Texture::from_filename(core::cache_dir().join("area.png")) {
            self.crop.set_paintable(Some(&t));
        }
    }

    pub fn select(&self, area: Rect) {
        *self.selection.borrow_mut() = Some(area);
        self.unpick.set_visible(true);
        self.pick_hint.set_visible(false);
        self.seen.replace(None);
        self.nudge(None);
        self.area.queue_draw();
        self.guide.wait(guide::PICK, &tr!("Reading the number…"), "");
        self.guide.follows.set(None);
        self.worker.run(move |core| {
            let kept = core.set_area(area);
            let read = core.read_picked();
            // No number there: maybe a bar or icons.
            let bar = matches!(read, Ok(None)).then(|| core.pick_bar());
            Event::Read(read, core.watched(), kept, bar)
        });
    }

    pub fn read(self: &Rc<Self>, r: Result<Option<(Shown, bool)>, String>, area: Option<Rect>, kept: Option<usize>, bar: Option<Result<GaugeKind, String>>) {
        // Show where Ferret now watches: the box snaps to the number it found.
        if area.is_some() {
            *self.selection.borrow_mut() = area;
        }
        self.show_crop();
        // The read comes from a fresh frame: show that one, the game may have changed since the
        // capture (Forager's furnace used up ore while the player picked numbers).
        if let Ok(t) = gdk::Texture::from_filename(core::cache_dir().join("picked.png")) {
            self.set_frame(t);
            self.area.queue_draw();
        }
        self.unconfirmed.replace(None);
        let refused = match &bar {
            Some(Err(e)) if *e != crate::bar::not_bar_shaped() => Some(e.clone()),
            _ => None,
        };
        match r {
            Ok(Some((n, true))) => {
                self.ready_to_start(&n);
            }
            // PaddleOCR's read: ask, and learn the game's digits from the answer. Not on Start: a
            // player who wanted to start confirmed a misread (YAW's heart icon learned as a 0).
            Ok(Some((n, false))) => {
                self.guide.pick(&tr!("Reads {n}?", n), &tr!("Answer the question first."));
                self.start.set_sensitive(false);
                self.ask_read(n);
            }
            Ok(None) if matches!(bar, Some(Ok(_))) => {
                let kind = bar.and_then(Result::ok);
                self.guide.follows.set(kind);
                match kind {
                    Some(GaugeKind::Icons) => self.guide.pick(
                        &tr!("Those are icons: click Start when you're ready"),
                        &tr!("Ferret counts the full ones (halves too). Leave them alone until this turns green, then play until the count goes down or up a couple of times."),
                    ),
                    _ => self.guide.pick(
                        &tr!("That's a bar: click Start when you're ready"),
                        &tr!("Ferret goes by how full it is. Leave it alone until this turns green, then play until it goes down or up a couple of times."),
                    ),
                }
                self.start.set_sensitive(true);
                self.nudge(Some(&self.start));
            }
            // Long and thin like a bar, but Ferret can't measure it: say why.
            Ok(None) if refused.is_some() => {
                self.guide.pick(
                    &tr!("Can't read a number there"),
                    &tr!("Can't measure it as a bar either: {why}", why = refused.unwrap_or_default()),
                );
                self.start.set_sensitive(false);
            }
            Ok(None) => {
                self.guide.pick(
                    &tr!("Can't read a number there"),
                    &tr!("Type the number the game shows below; Ferret learns the game's digits from it. Or try a tighter box."),
                );
                self.start.set_sensitive(false);
                self.typed.grab_focus();
            }
            Err(e) => self.guide.pick(&tr!("Can't read it"), &e),
        }
        if let Some(n) = kept {
            self.ask_keep(n);
        }
    }

    /// A number is read and confirmed: Start can go.
    fn ready_to_start(&self, n: &Shown) {
        self.guide.pick(
            &tr!("Reads {n}: click Start when you're ready", n),
            &tr!("Leave the number alone until this turns green. Then play until it changes a couple of times."),
        );
        self.start.set_sensitive(true);
        self.nudge(Some(&self.start));
    }

    /// Shows the box next to the number read from it and asks whether they're the same.
    fn ask_read(self: &Rc<Self>, n: Shown) {
        let dialog = adw::AlertDialog::new(
            Some(&tr!("Is This the Number?")),
            Some(&tr!("Compare the picture of your box with what Ferret read. Ferret learns how the game draws its digits from your answer.")),
        );
        let crop = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .height_request(96)
            .width_request(240)
            .build();
        if let Ok(t) = gdk::Texture::from_filename(core::cache_dir().join("area.png")) {
            crop.set_paintable(Some(&t));
        }
        let read = gtk::Label::builder().label(n.to_string()).css_classes(["read-number"]).build();
        let side = |title: &str, w: &gtk::Widget| {
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).build();
            b.append(&gtk::Label::builder().label(title).css_classes(["caption-heading", "dim-label"]).build());
            b.append(w);
            b
        };
        let both = gtk::Box::builder().spacing(18).build();
        both.append(&side(&tr!("Your box in the game"), crop.upcast_ref()));
        both.append(&side(&tr!("Ferret reads"), read.upcast_ref()));
        dialog.set_extra_child(Some(&both));
        dialog.add_responses(&[("no", &tr!("No, I'll Type It")), ("yes", &tr!("Yes, It Shows {n}", n))]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        // No default: Enter mustn't answer for the player.
        dialog.set_close_response("no");
        self.unconfirmed.replace(Some(n));
        let view = self.clone();
        dialog.connect_response(None, move |_, r| {
            view.question.replace(None);
            view.answer_read(r == "yes");
        });
        self.question.replace(Some(dialog.clone()));
        dialog.present(Some(&self.root));
    }

    /// The player's answer to `ask_read` (also the D-Bus `confirm yes|no` action).
    pub fn answer_read(&self, yes: bool) {
        // Taken first: closing the dialog answers it with its close response ("no").
        let n = self.unconfirmed.take();
        if let Some(q) = self.question.take() {
            q.force_close();
        }
        let Some(n) = n else { return };
        if yes {
            self.ready_to_start(&n);
            self.worker.run(move |core| {
                core.confirm(&n);
                Event::Digits(core.digits())
            });
        } else {
            self.guide.pick(
                &tr!("Type the number the game shows"),
                &tr!("Below the picture; Ferret learns the game's digits from it. Or try a tighter box."),
            );
            self.typed.grab_focus();
        }
    }

    /// A different number was picked during a search: it may show the same value (a total and
    /// a stack) or another one, which only the player knows.
    fn ask_keep(self: &Rc<Self>, n: usize) {
        let dialog = adw::AlertDialog::new(
            Some(&tr!("Keep the Matches?")),
            Some(&ntr!(
                "You picked a different number while {n} place still matches the last one. Keep it if this \
                 number shows the same value (a total and a stack of it, say); start over if it's another value.",
                "You picked a different number while {n} places still match the last one. Keep them if this \
                 number shows the same value (a total and a stack of it, say); start over if it's another value.",
                n,
                n = grouped(n)
            )),
        );
        dialog.add_responses(&[("start-over", &tr!("Start Over")), ("keep", &ntr!("Keep the Match", "Keep the Matches", n))]);
        dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        let view = self.clone();
        dialog.connect_response(Some("start-over"), move |_, _| view.start_over());
        dialog.present(Some(&self.root));
    }

    /// Something the player has to do now (the search waits for it).
    pub fn ask(&self, msg: &str) {
        self.guide.note(msg);
        self.set_status(msg);
        // The search waits for the player (the probe): it can be given up, typed or not.
        if !self.typed.is_editable() || self.stop.is_visible() {
            self.stop.set_visible(true);
        }
    }

    /// The places listed stay while a typed number is searched for (it updates them), but can't
    /// be tried then. While Start runs they can: trying one stops it first.
    fn searching(&self, searching: bool) {
        self.matches_list.set_sensitive(!searching);
        if searching {
            self.start_over.set_label(&tr!("Start Over"));
        }
    }

    pub fn start(&self) {
        // The D-Bus `find` action doesn't go through the button.
        if self.unconfirmed.borrow().is_some() {
            return;
        }
        self.drop_running_save();
        self.one_by_one.replace(None);
        self.moving.set(false);
        // Start follows the screen: an older typed number isn't what it shows now.
        self.last_typed.replace(String::new());
        self.result.set_visible(false);
        self.nudge(None);
        self.start.set_visible(false);
        self.start_over.set_visible(false);
        self.undo.set_visible(false);
        self.redo.set_visible(false);
        self.stop.set_label(&tr!("Stop"));
        self.stop.set_visible(true);
        self.show_again(true);
        // Hands off at once: the core takes a moment to read the screen and start scanning, and
        // the player changed the number meanwhile when nothing said to wait yet.
        self.guide.wait(
            guide::HANDS_OFF,
            &tr!("Reading the number on screen…"),
            &tr!("Don't change the number in the game yet. This turns green when it's your turn."),
        );
        self.worker.run(move |core| Event::Auto(core.auto(Duration::from_secs(600))));
    }

    pub fn auto_done(&self, r: Result<AutoResult, String>) {
        self.stop.set_visible(false);
        self.start.set_visible(true);
        self.start_over.set_visible(true);
        self.undo.set_visible(true);
        self.redo.set_visible(true);
        // A typed number stopped it: its search runs next and tells how it went.
        if !self.typed.is_editable() {
            return;
        }
        self.stop.set_label(&tr!("Stop"));
        self.again.set_sensitive(true);
        self.searching(false);
        match r {
            Ok(AutoResult::Found(loc)) => self.found(loc),
            Ok(AutoResult::Unsure(why)) => self.unsure(&why),
            Ok(AutoResult::PutBack(n)) => self.all_put_back(n),
            // (Check and StartedOver: typed numbers' only.)
            Ok(AutoResult::Several(n) | AutoResult::Check(n) | AutoResult::StartedOver(_, n, _)) => {
                let text = self.count_text(n);
                match n <= 20 {
                    true => {
                        self.guide.ended(
                            Look::Call,
                            guide::CHECK,
                            &tr!("{count}: Ferret can't tell which one it is", count = text),
                            &tr!("Try them one by one, or Keep Going: let the number change in the game again."),
                            &tr!("Switch to Ferret to try them, or press Start there and let the number change again."),
                        );
                        self.offer_places(true);
                    }
                    false => self.guide.ended(
                        Look::Pick,
                        guide::CHANGE,
                        &text,
                        &tr!("Click Start to go on, and let the number change a few more times."),
                        &tr!("Press Start in Ferret to go on, and let the number change a few more times."),
                    ),
                }
                self.list_matches(n);
                self.nudge(Some(&self.start));
            }
            Err(e) => self.stopped(&e),
        }
    }

    /// One place left that Ferret doubts (`why`): listed with Try and Use This One, since the
    /// player may know it's the value (the screen showed it another way).
    fn unsure(&self, why: &str) {
        self.last_count.set(Some(1));
        self.name_saved.set(true);
        self.guide.ended(
            Look::Call,
            guide::CHECK,
            &tr!("One place left, but Ferret isn't sure"),
            &tr!("{why} Try it: Ferret writes a number there and asks whether the game shows it.", why),
            &tr!("{why} Switch to Ferret to try it.", why),
        );
        self.offer_places(true);
        self.list_matches(1);
    }

    /// The saved values at `addr`, by name.
    fn saved_name(&self, addr: u64) -> Option<String> {
        let names: Vec<String> = self.saved_addrs.borrow().iter().filter(|(_, a)| *a == addr).map(|(n, _)| n.clone()).collect();
        (!names.is_empty()).then(|| names.join(", "))
    }

    /// A search ended on a value saved already: said on the bar (the list under it said "Ferret
    /// can't tell which of these is the value").
    fn already_saved(&self, name: &str) {
        self.show_list.set_active(false);
        self.guide.ended(
            Look::Found,
            guide::SAVE,
            &tr!("It's {name}, saved already", name),
            &tr!(
                "The place Ferret found is the value you saved as {name}: set it or keep it in range in the Values tab. Save it again only if Ferret lost it after a restart.",
                name
            ),
            &tr!("It's {name}, which you saved already.", name),
        );
    }

    /// Several places follow the number and the game put every test value back at once: most
    /// likely a number it works out from others (Creeper World 3's energy per second), where a
    /// change never lasts. Said plainly: a line in the log went unseen and the player saved
    /// the rate. The places stay to try (a value at its cap also puts higher numbers back).
    fn all_put_back(&self, n: usize) {
        self.last_count.set(Some(n));
        let hint = tr!(
            "Ferret changed every place that follows it, and the game changed each one back at once. \
             It probably works this number out from other things (like a rate per second), so changing it won't last. \
             Pick a number the game keeps instead, like a stored amount. If this number is at its highest, \
             use some up and try these places."
        );
        self.guide.ended(
            Look::Call,
            guide::CHECK,
            &tr!("The game puts this number back"),
            &hint,
            &tr!("Changing this number probably won't last. Switch to Ferret to see why."),
        );
        self.offer_places(true);
        self.list_matches(n);
        self.nudge(Some(&self.start));
    }

    /// A search that ended without an answer: why, in the status line and on the card.
    fn stopped(&self, why: &str) {
        let mut why = why.to_owned();
        if let Some(c) = why.get(..1) {
            why.replace_range(..1, &c.to_uppercase());
        }
        self.guide.ended(Look::Pick, guide::PICK, &tr!("The search stopped"), &why, &why);
        self.refresh_matches();
    }

    /// What a search is doing, from the core. Ready and Watching only while Start runs: a typed
    /// number's search says how it went when it ends.
    pub fn phase(&self, p: core::Phase) {
        let start_runs = self.typed.is_editable() && self.stop.is_visible() && !self.cancel.load(Ordering::Relaxed);
        match p {
            // A dropped save's last words, sent before it knew: the card is the new step's now.
            core::Phase::SaveTurn | core::Phase::SaveSeen(_) if self.saving.get() && self.drop_save.load(Ordering::SeqCst) => {}
            core::Phase::Scanning(n, done) => self.guide.scanning(&n, done),
            core::Phase::Ready(n) if start_runs => {
                self.last_count.set(Some(n));
                self.guide.ready(n);
            }
            core::Phase::Watching(n) if start_runs => {
                self.last_count.set(Some(n));
                self.guide.watching(n);
            }
            core::Phase::ScannedAgain(before, after) if start_runs => {
                self.last_count.set(Some(after));
                self.guide.scanned_again(before, after);
            }
            core::Phase::Ready(_) | core::Phase::Watching(_) | core::Phase::ScannedAgain(..) => {}
            core::Phase::Checking(n, done) => self.guide.checking(n, done),
            core::Phase::YourTurn(n, secs) => {
                // Stop gives up waiting (and lists the places to try instead).
                self.stop.set_label(&tr!("Stop Waiting"));
                self.guide.your_turn(n, secs);
            }
            core::Phase::SaveTurn => self.guide.save_turn(),
            core::Phase::SaveSeen(done) => self.guide.save_seen(done),
            core::Phase::Others(name, found) => self.guide.others(&name, found),
            core::Phase::Restoring(..) => {}
            core::Phase::Copying(done) => self.guide.copying(done),
            // As the player last said: a reading taken just before a press says the old one.
            core::Phase::Following(n) if self.stop.is_visible() => self.following(n, self.motion.load(Ordering::Relaxed) == 1),
            core::Phase::Following(..) => {}
            core::Phase::BarReady if start_runs => self.guide.bar_ready(),
            core::Phase::BarReady => {}
            core::Phase::GameHidden => {
                self.hidden_wait.set(true);
                self.stop.set_label(&tr!("Stop Waiting"));
                self.stop.set_visible(true);
                self.guide.game_hidden();
            }
            core::Phase::PictureTaken => self.guide.picture_taken(),
            core::Phase::BoxChanging => self.guide.ended(
                Look::Pick,
                guide::PICK,
                &tr!("The box keeps changing"),
                &tr!("It may take in something that moves or blinks. Pick the number again with a box around its digits only."),
                &tr!("It may take in something that moves or blinks. Pick the number again with a box around its digits only."),
            ),
        }
    }

    /// A job panicked: whatever was running ends, so the page doesn't wait for it forever.
    pub fn bug(&self, msg: &str) {
        self.saving.set(false);
        self.typed_searching(false);
        self.auto_done(Err(msg.to_owned()));
        // Not "The search stopped": it may not have been a search (a pick crashed once, and the
        // player thought Ferret had started one on its own).
        self.guide.ended(Look::Pick, guide::PICK, &tr!("Ferret hit a bug"), msg, msg);
    }

    fn found(&self, loc: core::Loc) {
        self.set_status(&tr!("Found it!"));
        self.matches.set_visible(false);
        self.show_again(false);
        let at = format!("0x{:x} ({})", loc.addr, super::kind_text(loc.kind));
        self.last_count.set(None);
        match self.saved_name(loc.addr) {
            // The player searched again for a value they have: nothing told them (From Dust:
            // No Number? found the saved Jellify timer, and Try showed nothing while the power
            // was idle).
            Some(name) => {
                self.already_saved(&name);
                self.name.set_text(&name);
            }
            None => {
                // A name typed for an earlier find that was never saved isn't this one's.
                self.name.set_text("");
                self.found_guide(&at);
            }
        }
        self.log_found(&format!("Found it: {at}"));
        self.result.set_visible(true);
        self.name.grab_focus();
        self.nudge(Some(&self.save));
    }

    fn found_guide(&self, at: &str) {
        self.guide.ended(
                Look::Found,
                guide::SAVE,
                &tr!("Found it!"),
                &tr!("It's at {place}. Give it a name and save it, so Ferret finds it again next time.", place = at),
                &tr!("Switch to Ferret to give it a name and keep it."),
        );
    }

    pub fn type_number(&self, text: &str) {
        if !self.typed.is_editable() {
            return;
        }
        // The D-Bus `type` action doesn't go through the entry.
        if self.typed.text() != text {
            self.typed.set_text(text);
        }
        let Some(n) = Shown::parse(text) else {
            self.guide.pick(&tr!("Type the number as the game shows it"), &tr!("For example 1250, 1.5 or 3:17."));
            return;
        };
        interrupt(&self.cancel, &self.stop);
        self.drop_running_save();
        self.one_by_one.replace(None);
        self.moving.set(false);
        // (The D-Bus `type` action doesn't go through a door.)
        if self.door.get() == 0 {
            self.set_door(2);
        }
        self.root.set_visible_child_name("pick");
        self.last_typed.replace(text.trim().to_owned());
        self.nudge(None);
        self.result.set_visible(false);
        self.typed_searching(true);
        self.searching(true);
        // A first number scans all of the game's memory: half a minute in a big game.
        self.stop.set_label(&tr!("Stop"));
        self.stop.set_visible(true);
        self.unconfirmed.replace(None);
        self.guide.wait(
            guide::HANDS_OFF,
            &tr!("Looking for {n}…", n),
            &tr!("Don't change the number in the game yet. This turns green when it's your turn."),
        );
        self.worker.run(move |core| Event::Typed(core.typed(n)));
    }

    pub fn typed_done(&self, r: Result<AutoResult, String>) {
        // What each typed number left, for the typing door.
        let left = match &r {
            Ok(AutoResult::Found(_)) => tr!("found it"),
            Ok(AutoResult::Several(n)) if self.was_found.get() => tr!("new search: {count}", count = places_match(*n)),
            Ok(AutoResult::Several(n)) | Ok(AutoResult::PutBack(n)) | Ok(AutoResult::Check(n)) => places_match(*n),
            Ok(AutoResult::StartedOver(_, n, _)) => tr!("nothing found, new search: {count}", count = places_match(*n)),
            Ok(AutoResult::Unsure(_)) => ntr!("{n} place matches", "{n} places match", 1, n = grouped(1)),
            Err(_) => String::new(),
        };
        self.was_found.set(matches!(r, Ok(AutoResult::Found(_))));
        if !left.is_empty() {
            let typed = self.last_typed.borrow().clone();
            let before = self.so_far.label();
            self.so_far.set_label(&format!("{before}{}{typed}  \u{2192}  {left}", if before.is_empty() { "" } else { "\n" }));
        }
        self.typed.set_text("");
        self.narrowed(r, &tr!("Change the number in the game, then type the new one."), true);
        self.typed.grab_focus();
    }

    /// Keeps only the places holding the number on screen now: at once while Start runs (it
    /// goes on), else with one read of the box.
    pub fn scan_again(&self) {
        if !self.again_on.get() || !self.again.is_sensitive() {
            return;
        }
        if self.stop.is_visible() {
            self.scan_now.store(true, Ordering::Relaxed);
            self.guide.note(&tr!("Scanning again with the number on screen…"));
            return;
        }
        // Nothing to read: the number stayed the same, so search the last one typed again.
        if self.selection.borrow().is_none() {
            let last = self.last_typed.borrow().clone();
            if last.is_empty() {
                self.typed.grab_focus();
                self.nudge(Some(&self.typed_go));
                self.guide.pick(&tr!("Type the number the game shows"), &tr!("No number is picked in the picture, so Ferret can't read it."));
            } else {
                self.type_number(&last);
            }
            return;
        }
        self.drop_running_save();
        self.result.set_visible(false);
        self.again.set_sensitive(false);
        self.typed_searching(true);
        self.searching(true);
        self.stop.set_label(&tr!("Stop"));
        self.stop.set_visible(true);
        self.guide.wait(
            guide::HANDS_OFF,
            &tr!("Scanning again…"),
            &tr!("Ferret keeps the places that hold the number on screen now. Don't change it in the game yet."),
        );
        let typed = Shown::parse(&self.last_typed.borrow());
        self.worker.run(move |core| Event::ScannedAgain(core.scan_again(typed)));
    }

    pub fn scanned_again(&self, r: Result<AutoResult, String>) {
        self.narrowed(r, &tr!("Press Scan Again whenever the number stays the same, or Start to follow its changes."), false);
    }

    /// The end of a step taken with a number (typed, or read by Scan Again).
    /// `change`: the next step is changing the number in the game (typed numbers): the card
    /// blinks and says so.
    fn narrowed(&self, r: Result<AutoResult, String>, next: &str, change: bool) {
        self.stop.set_visible(false);
        self.stop.set_label(&tr!("Stop"));
        self.typed_searching(false);
        self.searching(false);
        self.again.set_sensitive(true);
        match r {
            Ok(AutoResult::Found(loc)) => self.found(loc),
            Ok(AutoResult::Unsure(why)) => {
                self.unsure(&why);
                self.show_again(true);
            }
            Ok(AutoResult::PutBack(n)) => {
                self.all_put_back(n);
                self.show_again(true);
            }
            Ok(AutoResult::Check(n)) => {
                self.count_text(n);
                self.guide.check_now();
                self.list_matches(n);
                self.show_again(true);
            }
            Ok(AutoResult::StartedOver(why, n, times)) => {
                // (Not "3 -> 16,101 places match": a new search's places.)
                self.last_count.set(None);
                let text = self.count_text(n);
                self.guide.started_over(&why, &text, times > 1);
                self.set_status(&why);
                self.list_matches(n);
                self.show_again(true);
            }
            Ok(AutoResult::Several(n)) => {
                let text = self.count_text(n);
                if change {
                    self.guide.change_now(&text);
                } else {
                    self.guide.ended(Look::Pick, guide::CHANGE, &text, next, next);
                }
                // Few enough to try one by one; changing the number again stays the main way.
                if n <= 20 {
                    self.offer_places(!change);
                }
                self.list_matches(n);
                self.show_again(true);
            }
            Err(e) => self.stopped(&e),
        }
    }

    /// No Number? (next to the typed number): a copy of the game's memory, then the player says
    /// which way the value went (`moved`), for one the game shows no number for (From Dust's
    /// powers charge up behind a ring).
    pub fn copy_memory(&self) {
        if self.stop.is_visible() || !self.typed.is_editable() {
            return;
        }
        self.drop_running_save();
        // (The D-Bus `copy` action doesn't go through a door.)
        if self.door.get() != 3 {
            self.set_door(3);
            self.pending_kind.set(0);
        }
        self.one_by_one.replace(None);
        self.moving.set(false);
        self.kind.set(0);
        self.last_typed.replace(String::new());
        self.last_count.set(None);
        self.show_again(false);
        self.matches.set_visible(false);
        self.result.set_visible(false);
        self.nudge(None);
        self.root.set_visible_child_name("pick");
        self.typed_searching(true);
        self.searching(true);
        // With a bar from the start: `Phase::Copying` only moves it on.
        self.guide.show(Look::Wait, guide::HANDS_OFF, &tr!("Copying the game's memory"), &tr!("A few seconds."), Some(0.0));
        self.worker.run(|core| Event::Copied(core.copy_memory()));
    }

    pub fn copied(&self, r: Result<(), String>) {
        self.mark_motion(None);
        self.typed_searching(false);
        self.searching(false);
        match r {
            Ok(()) if self.pending_kind.get() != 0 => {
                self.moving.set(true);
                self.set_status(&tr!("Ferret has a copy of the game's memory to compare with."));
                self.choose_kind(self.pending_kind.replace(0));
            }
            Ok(()) => {
                self.moving.set(true);
                self.ask_motion(
                    &tr!("How does it change?"),
                    &tr!(
                        "On its own for a while, like a ring counting or a bar filling? Or only when you use it, like nitrous or a charge? Ferret looks for it differently."
                    ),
                    0,
                );
            }
            Err(e) => self.stopped(&e),
        }
    }

    /// The card for No Number? between readings: It's Still, It's Moving, and with 1-20 places
    /// left Try Them One by One.
    fn ask_motion(&self, title: &str, hint: &str, left: usize) {
        self.guide.ended(Look::Go, guide::CHANGE, title, hint, hint);
        self.offer_motion(left);
    }

    fn offer_motion(&self, left: usize) {
        self.motion_try.set_visible((1..=20).contains(&left));
        let kind = self.kind.get();
        self.kind_row.set_visible(kind == 0);
        self.motion_still.set_visible(kind == 1);
        self.motion_moving.set_visible(kind == 1);
        self.compare_row.set_visible(kind == 2);
        self.guide.offer(&self.motion_box);
    }

    /// It's Moving or It's Still (buttons, hotkeys): starts the readings, or tells the running
    /// ones what the value does now.
    pub fn set_motion(&self, m: core::Motion) {
        if !self.moving.get() || self.kind.get() == 2 {
            return;
        }
        self.kind.set(1);
        self.motion.store(if m == core::Motion::Moving { 1 } else { 2 }, Ordering::Relaxed);
        if self.stop.is_visible() {
            self.following(self.last_count.get().unwrap_or(0), m == core::Motion::Moving);
            return;
        }
        if !self.typed.is_editable() {
            return;
        }
        self.one_by_one.replace(None);
        self.result.set_visible(false);
        self.typed_searching(true);
        self.searching(true);
        self.stop.set_label(&tr!("Stop"));
        self.stop.set_visible(true);
        self.following(self.last_count.get().unwrap_or(0), m == core::Motion::Moving);
        let motion = self.motion.clone();
        self.worker.run(move |core| Event::Followed(core.follow_motion(&motion)));
    }

    /// The first question after the copy: which way to look (`kind`). The card then shows
    /// that way's buttons only.
    pub fn choose_kind(&self, kind: u8) {
        if !self.moving.get() || self.kind.get() != 0 || !self.typed.is_editable() {
            return;
        }
        self.kind.set(kind);
        match kind {
            1 => self.ask_motion(
                &tr!("Is it moving now?"),
                &tr!(
                    "Press It's Moving while it changes on its own (a ring counting, a bar filling or draining), and It's Still while it doesn't. \
                     Ferret reads the game every 2 seconds. The hotkeys work from inside the game (the keyboard button at the top lists them)."
                ),
                0,
            ),
            _ => self.ask_motion(
                &tr!("Use it, then say what it did"),
                &tr!(
                    "Use it in the game, then press Went Down or Went Up. Press Same while it hasn't changed: that rules out more too. \
                     The hotkeys work from inside the game (the keyboard button at the top lists them)."
                ),
                0,
            ),
        }
    }

    /// Went Down, Went Up, Same or Changed (buttons, hotkeys): what the value did since the
    /// player's last answer.
    pub fn set_compare(&self, how: core::Compare) {
        if !self.moving.get() || self.kind.get() == 1 || !self.typed.is_editable() {
            return;
        }
        self.kind.set(2);
        self.one_by_one.replace(None);
        self.result.set_visible(false);
        self.typed_searching(true);
        self.searching(true);
        let title = match how {
            core::Compare::Down => tr!("Looking for what went down"),
            core::Compare::Up => tr!("Looking for what went up"),
            core::Compare::Same => tr!("Looking for what stayed the same"),
            core::Compare::Changed => tr!("Looking for what changed"),
        };
        self.guide.show(Look::Wait, guide::HANDS_OFF, &title, &tr!("A moment."), None);
        self.worker.run(move |core| Event::Compared(core.compare_step(how)));
    }

    /// An answer was compared: the places left (0: still the copy, nothing ruled out).
    pub fn compared(&self, r: Result<usize, String>) {
        self.mark_motion(None);
        self.stop.set_visible(false);
        self.typed_searching(false);
        self.searching(false);
        let n = match r {
            Ok(n) => n,
            Err(e) => {
                self.moving.set(false);
                return self.stopped(&e);
            }
        };
        self.moving.set(true);
        if n == 0 {
            return self.ask_motion(
                &tr!("Nothing to rule out yet"),
                &tr!("Use it in the game first, then press Went Down or Went Up."),
                0,
            );
        }
        let text = self.count_text(n);
        if n <= 20 {
            self.show_list.set_active(true);
        }
        self.name_saved.set(n == 1);
        let hint = match n {
            1 => tr!("Try it: Ferret writes a number there, and you see whether the game changes. Or go on: change it in the game and say what it did."),
            2..=20 => tr!("Try them one by one, or go on: change it in the game and say what it did."),
            _ => tr!("Go on: change it in the game, then press Went Down or Went Up. Press Same while it hasn't changed: that rules out more too."),
        };
        self.ask_motion(&text, &hint, n);
        self.list_matches(n);
    }

    /// The compare hotkeys; why not.
    pub fn hotkey_compare(&self, how: core::Compare) -> Option<String> {
        if !self.moving.get() {
            return Some(tr!("Choose Something with no number in Ferret's Find Value tab first."));
        }
        if self.kind.get() == 1 {
            return Some(tr!("This search goes by It's Moving and It's Still. Start Over in Ferret to search the other way."));
        }
        if !self.typed.is_editable() {
            return Some(tr!("Ferret is still busy with the last one. Try again in a moment."));
        }
        self.set_compare(how);
        None
    }

    /// Lights It's Moving or It's Still (None: neither, nothing is being read).
    fn mark_motion(&self, moving: Option<bool>) {
        for (b, m) in [(&self.motion_moving, true), (&self.motion_still, false)] {
            if moving == Some(m) {
                b.add_css_class("chosen");
            } else {
                b.remove_css_class("chosen");
            }
        }
    }

    /// The readings go on: `n` places follow it so far (0: nothing compared yet).
    fn following(&self, n: usize, moving: bool) {
        if n > 0 {
            self.last_count.set(Some(n));
        }
        self.mark_motion(Some(moving));
        self.guide.following(n, moving);
        self.offer_motion(n);
    }

    /// The readings ended (Stop, or a few places followed it through a whole phase).
    pub fn followed(&self, r: Result<AutoResult, String>) {
        self.mark_motion(None);
        self.stop.set_visible(false);
        self.typed_searching(false);
        self.searching(false);
        let n = match r {
            Ok(AutoResult::Several(n) | AutoResult::Check(n) | AutoResult::StartedOver(_, n, _)) => n,
            Ok(AutoResult::Unsure(_)) => 1,
            Ok(_) => return,
            Err(e) => {
                self.moving.set(false);
                return self.stopped(&e);
            }
        };
        let text = self.count_text(n);
        if n <= 20 {
            self.show_list.set_active(true);
        }
        self.name_saved.set(n == 1);
        let hint = match n {
            1 => tr!("Try it: Ferret writes a number there, and you see whether the game changes. Or go on with It's Moving and It's Still."),
            2..=20 => tr!("Try them one by one, or go on with It's Moving and It's Still."),
            _ => tr!("Go on with It's Moving and It's Still: every time it starts or stops rules out more."),
        };
        self.ask_motion(&text, &hint, n);
        self.list_matches(n);
    }

    /// The moving and still hotkeys; why not.
    pub fn hotkey_motion(&self, m: core::Motion) -> Option<String> {
        if !self.moving.get() {
            return Some(tr!("Choose Something with no number in Ferret's Find Value tab first."));
        }
        if self.kind.get() == 2 {
            return Some(tr!("This search goes by Went Down, Went Up and Same. Start Over in Ferret to search the other way."));
        }
        if !self.stop.is_visible() && !self.typed.is_editable() {
            return Some(tr!("Ferret is still busy with the last one. Try again in a moment."));
        }
        self.set_motion(m);
        None
    }

    /// Shows the attached game's learned digits (index = digit); click one to forget it.
    pub fn show_digits(&self, shapes: Vec<Vec<DigitShape>>) {
        while let Some(c) = self.digits.first_child() {
            self.digits.remove(&c);
        }
        let missing: Vec<String> = (0..shapes.len()).filter(|&d| shapes[d].is_empty()).map(|d| d.to_string()).collect();
        for (d, shapes) in shapes.into_iter().enumerate() {
            let Some(first) = shapes.first().cloned() else {
                let unknown = gtk::Label::builder()
                    .label("?")
                    .width_chars(2)
                    .css_classes(["dim-label"])
                    .tooltip_text(tr!("{d} isn't learned yet", d))
                    .build();
                self.digits.append(&unknown);
                continue;
            };
            let area = gtk::DrawingArea::builder().content_width(14).content_height(20).build();
            area.set_draw_func(move |a, cr, w, h| draw_shape(a, cr, w, h, &first));
            let n = shapes.len();
            let what = ntr!("{n} learned shape of {d}", "{n} learned shapes of {d}", n, d);
            let forget = gtk::Button::builder().label(tr!("Forget {d}", d)).css_classes(["destructive-action"]).build();
            let content = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .margin_top(6)
                .margin_bottom(6)
                .margin_start(6)
                .margin_end(6)
                .build();
            content.append(&gtk::Label::new(Some(&ntr!(
                "{n} learned shape of {d}.\nForget it if it reads numbers wrong,\nthen type a number with a {d} to learn it again.",
                "{n} learned shapes of {d}.\nForget them if they read numbers wrong,\nthen type a number with a {d} to learn it again.",
                n,
                d
            ))));
            content.append(&forget);
            let popover = gtk::Popover::builder().child(&content).build();
            let button = gtk::MenuButton::builder().child(&area).popover(&popover).css_classes(["flat"]).tooltip_text(&what).build();
            let worker = self.worker.clone();
            forget.connect_clicked(move |_| {
                popover.popdown();
                worker.run(move |core| {
                    core.forget_digit(d as u8).ok();
                    Event::Digits(core.digits())
                });
            });
            self.digits.append(&button);
        }
        self.digits_hint.set_label(&match missing.len() {
            10 => tr!("None yet: the general reader reads the numbers. Confirming or typing the number the game shows teaches Ferret its digits."),
            0 => tr!("All ten: Ferret reads the game's numbers with these first."),
            n => ntr!(
                "Missing {digits}: the general reader fills in. Type a number that has it once.",
                "Missing {digits}: the general reader fills in. Type a number that has them once.",
                n,
                digits = missing.join(", ")
            ),
        });
    }

    /// Stops a running Start (the matches so far are kept).
    pub fn stop(&self) {
        if self.stop.is_visible() && !self.cancel.load(Ordering::Relaxed) {
            // Waiting for a picture has written nothing.
            let hint = if self.hidden_wait.get() { String::new() } else { tr!("Ferret puts back any test values it wrote first.") };
            self.guide.wait(guide::PICK, &tr!("Stopping…"), &hint);
        }
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// The search hotkey: Stop while a search runs (Stop Waiting too), else Start, as the
    /// buttons would; why not when neither can.
    pub fn hotkey_search(&self) -> Option<String> {
        if self.stop.is_visible() {
            self.stop();
        } else if self.start.is_visible() && self.start.is_sensitive() && self.typed.is_editable() {
            self.start();
        } else {
            return Some(tr!("Pick the number in Ferret's Find Value tab first."));
        }
        None
    }

    /// The Scan Again hotkey; why not when the button isn't there.
    pub fn hotkey_again(&self) -> Option<String> {
        if !self.again_on.get() || !self.again.is_sensitive() || (self.selection.borrow().is_none() && self.last_typed.borrow().is_empty()) {
            return Some(tr!("Scan Again works once a search has places to check and a number is picked or typed."));
        }
        self.scan_again();
        None
    }

    /// Forgets the matches so far; the picked number and the captured frame stay.
    /// Says what to do after Start Over; again once it's done, over what a search it stopped
    /// said.
    pub fn started_over(&self) {
        self.name.set_text("");
        self.to_intro();
    }

    pub fn start_over(&self) {
        // A typed number's scan still running stops first (the worker does one thing at a
        // time: Start Over used to wait behind it).
        interrupt(&self.cancel, &self.stop);
        self.drop_running_save();
        self.one_by_one.replace(None);
        self.moving.set(false);
        self.last_count.set(None);
        self.last_typed.replace(String::new());
        self.show_again(false);
        self.matches.set_visible(false);
        self.result.set_visible(false);
        self.typed.set_text("");
        self.started_over();
        self.worker.run(|core| {
            core.reset();
            Event::Reset
        });
    }

    /// Takes back the last step of the search (not while Start runs: the button is hidden).
    pub fn undo(&self) {
        if self.stop.is_visible() {
            return;
        }
        self.drop_running_save();
        self.worker.run(|core| Event::Undone(core.undo(), false));
    }

    /// Takes the last step Undo took back again (not while Start runs either).
    pub fn redo(&self) {
        if self.stop.is_visible() {
            return;
        }
        self.drop_running_save();
        self.worker.run(|core| Event::Undone(core.redo(), true));
    }

    /// After Undo or Redo.
    pub fn undone(&self, r: Result<(usize, String), String>, redo: bool) {
        match r {
            Ok((n, what)) => {
                self.result.set_visible(false);
                self.last_count.set((n > 0).then_some(n));
                self.show_again(n > 0);
                let left = match n {
                    0 => tr!("No matches yet. Click Start, or type the number the game shows."),
                    n => ntr!(
                        "{n} place matches. Click Start, or type the number the game shows.",
                        "{n} places match. Click Start, or type the number the game shows.",
                        n,
                        n = grouped(n)
                    ),
                };
                let done = match redo {
                    true => tr!("Redid {step}", step = what),
                    false => tr!("Undid {step}", step = what),
                };
                if self.moving.get() && n > 0 {
                    self.ask_motion(&done, &self.count_text(n), n);
                } else {
                    self.guide.pick(&done, &left);
                }
                self.list_matches(n);
            }
            Err(e) => {
                let mut c = e.chars();
                self.guide.pick(&c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect()), "");
            }
        }
    }

    /// Attached to another game: nothing picked or found in the last one applies.
    /// Forgets the window Ferret watches and asks the desktop again (the wrong one was picked).
    pub fn repick(&self) {
        if self.stop.is_visible() {
            self.stop();
        }
        *self.selection.borrow_mut() = None;
        self.unpick.set_visible(false);
        self.crop.set_paintable(None::<&gdk::Paintable>);
        self.start.set_sensitive(false);
        self.nudge(None);
        self.root.set_visible_child_name("pick");
        let text = match cfg!(windows) {
            true => tr!("Capturing the game's next window…"),
            false => tr!("Pick the game window in your desktop's window picker…"),
        };
        self.guide.wait(guide::PICK, &text, "");
        self.worker.run(|core| Event::Numbers(core.change_window()));
    }

    /// Forgets the picked box; the matches stay. Typed numbers go on without screen reads.
    pub fn unpick(&self) {
        if self.stop.is_visible() {
            self.stop();
        }
        *self.selection.borrow_mut() = None;
        self.unpick.set_visible(false);
        self.crop.set_paintable(None::<&gdk::Paintable>);
        self.start.set_sensitive(false);
        self.nudge(None);
        self.area.queue_draw();
        self.guide.pick(&tr!("No box picked"), &tr!("Type the number the game holds below, or click one in the picture."));
        self.worker.run(|core| {
            core.clear_area();
            Event::Idle
        });
    }

    pub fn new_game(&self) {
        self.one_by_one.replace(None);
        self.moving.set(false);
        self.last_count.set(None);
        self.show_again(false);
        self.matches.set_visible(false);
        self.fit();
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.crop.set_paintable(None::<&gdk::Paintable>);
        *self.texture.borrow_mut() = None;
        self.words.borrow_mut().clear();
        *self.selection.borrow_mut() = None;
        self.unpick.set_visible(false);
        self.pick_hint.set_visible(false);
        self.seen.replace(None);
        self.nudge(None);
        self.unconfirmed.replace(None);
        self.result.set_visible(false);
        self.typed.set_text("");
        self.start.set_sensitive(false);
        self.to_intro();
    }

    /// Lists the places still matching, each with Try (write a value) and Use This One.
    /// Whether the places still matching are listed (their values are refreshed every second).
    pub fn matches_shown(&self) -> bool {
        self.matches.is_visible()
    }

    pub fn show_matches(&self, list: Vec<core::Match>) {
        self.last_list.replace(list.clone());
        if let ([m], true) = (&list[..], self.name_saved.take()) {
            if let Some(name) = self.saved_name(m.loc.addr) {
                self.already_saved(&name);
            }
        }
        // Found: a late list (the probe re-sends it while it waits) mustn't bring it back.
        if self.result.is_visible() {
            return;
        }
        // What a place is, when Ferret can tell: an inventory stack stands out from a statistic.
        let subtitle = |m: &core::Match| {
            let at = format!("0x{:x}, {}", m.loc.addr, super::kind_text(m.loc.kind));
            m.about.as_ref().map_or(at.clone(), |about| format!("{about} · {at}"))
        };
        let locs: Vec<core::Loc> = list.iter().map(|m| m.loc).collect();
        if !list.is_empty() && *self.listed.borrow() == locs {
            for (row, m) in self.match_rows.borrow().iter().zip(&list) {
                row.set_title(&m.value);
                row.set_subtitle(&subtitle(m));
            }
            return;
        }
        while let Some(row) = self.matches_list.first_child() {
            self.matches_list.remove(&row);
        }
        self.match_rows.borrow_mut().clear();
        self.matches.set_visible(!list.is_empty() && self.show_list.is_active());
        *self.listed.borrow_mut() = locs;
        for m in list {
            let loc = m.loc;
            // One line: a huge value cut short instead of stretching the window.
            let row = adw::ActionRow::builder().title(&m.value).title_lines(1).subtitle(subtitle(&m)).build();
            self.match_rows.borrow_mut().push(row.clone());
            let entry = gtk::Entry::builder().placeholder_text(tr!("New value")).width_chars(8).valign(gtk::Align::Center).build();
            let try_it = gtk::Button::builder().label(tr!("Try")).valign(gtk::Align::Center).build();
            let pick = gtk::Button::builder().label(tr!("Use This One")).valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
            row.add_suffix(&entry);
            row.add_suffix(&try_it);
            row.add_suffix(&pick);
            let apply = {
                let (worker, entry, cancel, stop) = (self.worker.clone(), entry.clone(), self.cancel.clone(), self.stop.clone());
                move || {
                    let v = entry.text().to_string();
                    if !v.trim().is_empty() {
                        interrupt(&cancel, &stop);
                        worker.run(move |core| Event::Tried(core.try_match(loc, &v)));
                    }
                }
            };
            {
                let apply = apply.clone();
                try_it.connect_clicked(move |_| apply());
            }
            entry.connect_activate(move |_| apply());
            let drop = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(tr!("Not this one"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            row.add_suffix(&drop);
            let (worker, cancel, stop) = (self.worker.clone(), self.cancel.clone(), self.stop.clone());
            pick.connect_clicked(move |_| {
                interrupt(&cancel, &stop);
                worker.run(move |core| Event::Chosen(core.choose(loc)));
            });
            let (worker, root, shown, cancel, stop) =
                (self.worker.clone(), self.root.clone(), row.clone(), self.cancel.clone(), self.stop.clone());
            drop.connect_clicked(move |_| {
                interrupt(&cancel, &stop);
                ask_drop(&worker, loc, &shown.title(), &root);
            });
            self.matches_list.append(&row);
        }
    }

    /// With few places left, lists them: the player can try them out when Ferret can't tell.
    fn list_matches(&self, n: usize) {
        if n <= 20 {
            self.worker.run(|core| Event::Matches(Ok(core.matches())));
        } else {
            self.last_list.borrow_mut().clear();
            self.matches.set_visible(false);
        }
    }

    /// Try ended: the places left (one the game put back is ruled out) and what happened.
    pub fn tried(&self, list: Vec<core::Match>, msg: &str) {
        let now = self.one_by_one.borrow().as_ref().and_then(|(places, i)| places.get(*i).map(|m| m.loc));
        let kept = now.is_some_and(|loc| list.iter().any(|m| m.loc == loc));
        self.show_matches(list);
        match now {
            // The game kept the number: only the player can see whether it shows it.
            Some(_) if kept => {
                let v = self.trying.borrow().clone();
                self.guide.show(
                    Look::Call,
                    guide::CHECK,
                    &tr!("Does the game show {v} now?", v),
                    &tr!(
                        "Look at it in the game. Some games only redraw a number when they change it themselves: \
                         if it still shows the old number, change it in the game once and look again."
                    ),
                    None,
                );
                self.guide.offer(&self.ask_box);
            }
            // Ruled out by Ferret: the game put its own number back at once.
            Some(_) => self.next_place(&format!("{msg} ")),
            None => self.guide.note(msg),
        }
    }

    /// Ferret can't tell which of the places left is the value: the player tries them one at a
    /// time (or goes on searching).
    fn offer_places(&self, keep_going: bool) {
        self.keep_going.set_visible(keep_going);
        self.guide.offer(&self.call_box);
    }

    fn try_one_by_one(&self) {
        let mut places = self.last_list.borrow().clone();
        if places.is_empty() {
            return;
        }
        core::Core::try_order(&mut places);
        self.one_by_one.replace(Some((places, 0)));
        self.show_place("");
    }

    /// The place to try now; `before` = how the last one went.
    fn show_place(&self, before: &str) {
        let place = self.one_by_one.borrow().as_ref().map(|(places, i)| (places.get(*i).cloned(), *i, places.len()));
        let Some((place, i, n)) = place else { return };
        let Some(m) = place else {
            self.one_by_one.replace(None);
            self.guide.show(
                Look::Call,
                guide::CHECK,
                &ntr!("The place didn't show it", "None of the {n} places showed it", n),
                &format!(
                    "{before}{}",
                    ntr!(
                        "{n} place still matches. Some games only redraw a number when they change it themselves: \
                         try it again, or Keep Going and let the number change in the game again.",
                        "{n} places still match. Some games only redraw a number when they change it themselves: \
                         try them again, or Keep Going and let the number change in the game again.",
                        self.last_list.borrow().len()
                    )
                ),
                None,
            );
            self.offer_places(true);
            return;
        };
        let what = m.about.clone().unwrap_or_else(|| format!("0x{:x}, {}", m.loc.addr, super::kind_text(m.loc.kind)));
        self.guide.show(
            Look::Call,
            guide::CHECK,
            &tr!("Place {i} of {n}: try a number there", i = i + 1, n),
            &format!(
                "{before}{}",
                tr!(
                    "It holds {value} now ({what}). Ferret writes the number you try there and asks whether the game shows it.",
                    value = m.value,
                    what
                )
            ),
            None,
        );
        let shown = Shown::parse(&self.last_typed.borrow()).map(|s| s.value());
        self.try_entry.set_text(&test_number(&m.value, shown));
        self.guide.offer(&self.try_box);
    }

    fn next_place(&self, before: &str) {
        if let Some((_, i)) = self.one_by_one.borrow_mut().as_mut() {
            *i += 1;
        }
        self.show_place(before);
    }

    fn try_place(&self) {
        let now = self.one_by_one.borrow().as_ref().and_then(|(places, i)| places.get(*i).map(|m| (m.loc, *i)));
        let Some((loc, i)) = now else { return };
        let v = self.try_entry.text().trim().to_owned();
        if Shown::parse(&v).is_none() {
            self.guide.note(&tr!("Type the number to write there, for example 500."));
            return;
        }
        self.trying.replace(v.clone());
        self.guide.wait(
            guide::CHECK,
            &tr!("Trying {v} at place {i}", v, i = i + 1),
            &tr!("Ferret checks that the game keeps it. If the game puts its own number back at once, that place isn't it."),
        );
        interrupt(&self.cancel, &self.stop);
        self.worker.run(move |core| Event::Tried(core.try_match(loc, &v)));
    }

    /// A Try that failed (the toast says why): the same place again.
    pub fn try_failed(&self) {
        self.show_place("");
    }

    fn its_this_one(&self) {
        let now = self.one_by_one.take().and_then(|(places, i)| places.get(i).map(|m| m.loc));
        let Some(loc) = now else { return };
        self.guide.wait(guide::SAVE, &tr!("Taking it…"), "");
        self.worker.run(move |core| Event::Chosen(core.choose(loc)));
    }

    fn not_this_one(&self) {
        self.guide.wait(guide::CHECK, &tr!("Putting its old number back…"), "");
        self.worker.run(|core| Event::PutBack(core.put_back_try()));
    }

    /// After "No, Next Place": the old number is back; on to the next place.
    pub fn put_back(&self, list: Vec<core::Match>) {
        self.show_matches(list);
        self.next_place("");
    }

    fn stop_trying(&self) {
        let n = self.one_by_one.take().map_or(0, |(places, _)| places.len());
        self.guide.show(
            Look::Call,
            guide::CHECK,
            &ntr!("{n} place left: Ferret can't tell which one it is", "{n} places left: Ferret can't tell which one it is", n, n = grouped(n)),
            &tr!("Try them one by one, or Keep Going: let the number change in the game again."),
            None,
        );
        self.offer_places(true);
    }

    /// Debug action: a step of trying the places one at a time, as its button would.
    pub fn place_step(&self, step: &str) {
        match step {
            "start" => self.try_one_by_one(),
            "try" => self.try_place(),
            "yes" => self.its_this_one(),
            "no" => self.not_this_one(),
            "skip" => self.next_place(""),
            "keep" => self.keep_going(),
            _ => self.stop_trying(),
        }
    }

    /// Changing the number in the game again instead of trying the places.
    fn keep_going(&self) {
        self.one_by_one.replace(None);
        if self.selection.borrow().is_some() && self.start.is_sensitive() {
            self.start();
        } else {
            self.guide.show(Look::Go, guide::CHANGE, &tr!("Now change the number in the game"), &tr!("Then type the new number below."), None);
            self.typed.grab_focus();
        }
    }

    /// After a search that failed: the places listed may be gone (it started over) or not.
    fn refresh_matches(&self) {
        if self.matches.is_visible() {
            self.worker.run(|core| Event::Matches(Ok(core.matches())));
        }
    }

    /// Debug actions: Try / Use This One on the listed place at `i`.
    pub fn try_listed(&self, i: usize, value: String) {
        if let Some(&loc) = self.listed.borrow().get(i) {
            self.worker.run(move |core| Event::Tried(core.try_match(loc, &value)));
        }
    }

    pub fn drop_listed(&self, i: usize) {
        if let Some(&loc) = self.listed.borrow().get(i) {
            self.worker.run(move |core| Event::Matches(core.drop_match(loc)));
        }
    }

    /// Debug action: picks `TYPE_CHOICES[i]`.
    pub fn pick_types(&self, i: u32) {
        self.types.set_selected(i);
    }

    pub fn use_listed(&self, i: usize) {
        if let Some(&loc) = self.listed.borrow().get(i) {
            self.worker.run(move |core| Event::Chosen(core.choose(loc)));
        }
    }

    /// The player picked the value among the matches.
    pub fn chosen(&self, loc: core::Loc) {
        self.matches.set_visible(false);
        self.found(loc);
    }

    /// The game as the search last saw it, with the watched box where it is now.
    pub fn show_frame(&self, texture: gdk::Texture, area: Option<Rect>) {
        self.set_frame(texture);
        if area.is_some() {
            *self.selection.borrow_mut() = area;
        }
        self.area.queue_draw();
    }

    pub fn save_as(&self, name: &str) {
        let name = crate::core::one_word(name);
        // One save at a time: a second Enter or click while it runs would save it all over again.
        if name.is_empty() || !self.result.is_sensitive() {
            return;
        }
        self.result.set_sensitive(false);
        self.saving.set(true);
        self.drop_save.store(false, Ordering::SeqCst);
        let hint = tr!("Ferret is working out how the game gets to it (about 10 seconds). Don't change it in the game yet.");
        self.guide.wait(guide::SAVE, &tr!("Saving {name}", name), &hint);
        // The line at the bottom too: it still showed the step before ("change it once").
        self.set_status(&hint);
        self.worker.run(move |core| {
            let saved = core.save(&name);
            let dropped = core.drop_save.swap(false, Ordering::SeqCst);
            let saved = saved.map(|confirmed| {
                let msg = if core.java() && !core.java_writable(&name) {
                    tr!("Saved {name} for this run. Java game: Ferret only shows it, and can't find it again after a restart yet.", name)
                } else if confirmed {
                    tr!("Saved {name}. Ferret finds it again every time you attach.", name)
                } else {
                    tr!("Saved {name}. If it's wrong after restarting the game, find it again and save it as {name}.", name)
                };
                (name.clone(), msg)
            });
            match dropped {
                true => Event::SaveDropped(name, saved.ok().map(|(_, msg)| msg)),
                false => Event::Saved(saved),
            }
        });
    }

    /// Ends a save that still runs, so that what the player asked for runs next: it may wait for
    /// the game without a time limit, and the new search waited behind it forever, its card
    /// saying "don't change the number" while the save waited for just that.
    fn drop_running_save(&self) {
        if self.saving.get() {
            self.drop_save.store(true, Ordering::SeqCst);
            self.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// The save dropped is over (the bar shows what the player went on to).
    pub fn save_dropped(&self) {
        self.saving.set(false);
        self.result.set_sensitive(true);
    }

    pub fn saved(&self, name: &str) {
        self.saving.set(false);
        self.result.set_sensitive(true);
        self.result.set_visible(false);
        self.name.set_text("");
        self.nudge(None);
        self.set_status(&tr!("Saved {name}", name));
        // Back to picking: the next step (and the bar leaves the Values tab, where the value is).
        self.guide.pick(
            &tr!("Saved {name}", name),
            &tr!("It's in the Values tab: set it or keep it in a range there. Click another number here to find more."),
        );
    }

    pub fn show_shapes(&self, n: usize) {
        self.shapes_row.set_visible(n > 0);
        self.shapes_label.set_label(&tr!(
            "New searches look first in places shaped like earlier finds ({places}). If they keep landing on the wrong kind of place, forget them.",
            places = super::kinds_of_places(n)
        ));
    }

    fn ask_forget_shapes(&self, parent: &impl IsA<gtk::Widget>) {
        let dialog = adw::AlertDialog::new(
            Some(&tr!("Forget Where Earlier Finds Were?")),
            Some(&tr!("New searches then look everywhere. Ferret learns again from the next values it finds. Saved values aren't affected.")),
        );
        dialog.add_responses(&[("cancel", &tr!("Cancel")), ("forget", &tr!("Forget"))]);
        dialog.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let worker = self.worker.clone();
        dialog.connect_response(Some("forget"), move |_, _| forget_shapes(&worker));
        dialog.present(Some(parent));
    }

    /// Types into the save row's name field (the D-Bus `name` action, for tests).
    pub fn type_name(&self, name: &str) {
        self.name.set_text(name);
    }

    /// The values saved for this game (from the 1 s refresh), listed under the save row.
    pub fn saved_values(&self, values: &[core::ValueRow]) {
        // Until something else happens: what was found again when the game was opened.
        if !self.status_set.get() && !values.is_empty() {
            let names: Vec<&str> = values.iter().map(|v| v.name.as_str()).collect();
            self.status.set_label(&tr!("Your saved values are found again: {names}", names = names.join(", ")));
        }
        let rows: Vec<(String, String, String)> = values
            .iter()
            .map(|v| {
                let text = |n: f64| super::value_text(v.kind, n, v.decimals);
                let value = v.value.map_or(tr!("not found now"), text);
                let limit = match (v.min, v.max) {
                    (Some(a), Some(b)) if a == b && v.kind.flag() => if a != 0.0 { tr!("kept on") } else { tr!("kept off") },
                    (Some(a), Some(b)) if a == b => tr!("kept at {n}", n = text(a)),
                    (Some(a), Some(b)) => tr!("kept between {min} and {max}", min = text(a), max = text(b)),
                    (Some(a), None) => tr!("kept at least {n}", n = text(a)),
                    (None, Some(b)) => tr!("kept at most {n}", n = text(b)),
                    (None, None) => String::new(),
                };
                (v.name.clone(), value, limit)
            })
            .collect();
        self.saved_addrs.replace(values.iter().filter(|v| v.addr != 0).map(|v| (v.name.clone(), v.addr)).collect());
        if *self.saved_rows.borrow() == rows {
            return;
        }
        let grid = gtk::Grid::builder().column_spacing(24).row_spacing(4).build();
        for (i, (name, value, limit)) in rows.iter().enumerate() {
            for (col, text) in [name, value, limit].into_iter().enumerate() {
                let label = gtk::Label::builder()
                    .label(text.as_str())
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .max_width_chars(24)
                    .tooltip_text(text.as_str())
                    .build();
                if col == 0 {
                    label.add_css_class("heading");
                } else {
                    label.add_css_class("dim-label");
                }
                grid.attach(&label, col as i32, i as i32, 1, 1);
            }
        }
        let old = self.saved_grid.replace(grid.clone());
        self.saved_box.remove(&old);
        self.saved_box.append(&grid);
        self.saved_rows.replace(rows);
        self.show_saved_box();
        self.show_replaces();
    }

    fn show_saved_box(&self) {
        self.saved_box.set_visible(self.result.is_visible() && !self.saved_rows.borrow().is_empty());
    }

    /// Says so when the name typed is already saved: saving replaces it and keeps its limit.
    fn show_replaces(&self) {
        let name = crate::core::one_word(&self.name.text());
        let rows = self.saved_rows.borrow();
        let Some((_, value, limit)) = rows.iter().find(|(n, ..)| *n == name) else {
            self.replaces.set_visible(false);
            return;
        };
        self.replaces.set_label(&match limit.is_empty() {
            true => tr!("“{name}” is already saved (now {value}): saving replaces it.", name, value),
            false => tr!(
                "“{name}” is already saved (now {value}): saving replaces it. Its limit stays and applies to this one ({limit}).",
                name,
                value,
                limit
            ),
        });
        self.replaces.set_visible(true);
    }

    pub fn save_failed(&self, e: &str) {
        self.saving.set(false);
        self.result.set_sensitive(true);
        self.guide.show(Look::Found, guide::SAVE, &tr!("Not saved"), e, None);
        // Picked from several places: the others come back to try (the player's ask, From
        // Dust: the one they picked had no way back to it, and they had to find Undo).
        if self.last_list.borrow().len() > 1 {
            let why = e.to_owned();
            self.worker.run(move |core| Event::Unpicked(why, core.unpick()));
        }
    }

    /// A failed save took back the pick: the places it was picked from, listed again.
    pub fn unpicked(&self, why: &str, n: Option<usize>) {
        let Some(n) = n else { return };
        self.result.set_visible(false);
        self.nudge(None);
        self.last_count.set(Some(n));
        let mut why = why.to_owned();
        if let Some(c) = why.get(..1) {
            why.replace_range(..1, &c.to_uppercase());
        }
        let hint = tr!("{why} The places it was picked from are listed again: try another one.", why);
        if self.moving.get() {
            self.ask_motion(&tr!("Not saved"), &hint, n);
        } else {
            self.guide.ended(Look::Call, guide::CHECK, &tr!("Not saved"), &hint, &hint);
            self.offer_places(true);
            self.show_again(true);
        }
        self.show_list.set_active(true);
        self.list_matches(n);
    }
}

fn places_match(n: usize) -> String {
    ntr!("{n} place matches", "{n} places match", n, n = grouped(n))
}

/// Stops a running Start so that what the player asked for runs next (the worker does one
/// thing at a time).
fn interrupt(cancel: &AtomicBool, stop: &gtk::Button) {
    if stop.is_visible() {
        cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_numbers_to_try() {
        assert_eq!(test_number("1000", None), "500");
        assert_eq!(test_number("7", None), "3");
        assert_eq!(test_number("1", None), "2");
        assert_eq!(test_number("0", None), "1");
        assert_eq!(test_number("12.5", None), "6");
        assert_eq!(test_number("3.869", None), "1");
        assert_eq!(test_number("3.869", Some(2.0)), "1");
        assert_eq!(test_number("4.2", Some(2.0)), "1");
        assert_eq!(test_number("40", Some(37.0)), "18");
        assert_eq!(test_number("x", None), "");
    }

    #[test]
    fn groups_match_counts_only() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(5040383), "5,040,383");
        assert_eq!(
            group_counts("screen shows 1250: 5040383 -> 12000 matches (12000 i32, 0 f32, 1500 f64, 0 xor)"),
            "screen shows 1250: 5,040,383 -> 12,000 matches (12,000 i32, 0 f32, 1,500 f64, 0 xor)"
        );
        assert_eq!(
            group_counts("typed 1037: 1234567 matches (1234567 i32, 0 f32, 0 f64, 0 xor) in 1200 MiB (0 MiB unreadable) in 1500 ms"),
            "typed 1037: 1,234,567 matches (1,234,567 i32, 0 f32, 0 f64, 0 xor) in 1200 MiB (0 MiB unreadable) in 1500 ms"
        );
        assert_eq!(group_counts("wrote 20000, reads back 0x00000e4ff978:f64 = 20000"), "wrote 20000, reads back 0x00000e4ff978:f64 = 20000");
    }
}
