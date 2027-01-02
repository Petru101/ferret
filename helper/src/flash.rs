//! Flash games in ActionScript 1 or 2, in Adobe's stand-alone player (Flashpoint's
//! `flashplayer_32_sa.exe`, or a game made with it as its program): their variables as the
//! player keeps them, read from outside. A value is named by its path from the main movie:
//! `as2:money`, `as2:hero.bag.gold`, `as2:list[3]`, through movie clips by their names
//! (`as2:game.player.hp`) and from the globals (`as2:_global.score`).
//!
//! What searches miss: a whole number is kept times 8 (the low 3 bits say what a value is), and
//! anything else in a place of its own that changes each time the game sets it.
//!
//! Layout (32-bit, measured on player 32.0.0.465; nothing is taken from addresses of one build:
//! the objects are told by how they point to each other):
//! - value: low 3 bits 0 = a whole number times 8, 1 = points to a double, 2 = true, false, null
//!   or undefined, 4 and 5 = a string, 6 = an object, 7 = a box {class, flags, its name, value}.
//! - string {class, UTF-16 text, .., length +24}.
//! - object {class, .., table +24, entries used +28, room +32, .., on-screen object}.
//! - table {class, room, 0, then {value, key}...}: a key is a string (its low bits are flags: 1 =
//!   hidden from loops, which the player's own things are) or an array's index times 8.
//! - on-screen object {.., place in the tree, .., its object}; place {.., parent +12, next +16,
//!   first child +20, name +24, .., on-screen object}. The places without a number differ
//!   between versions (an object's on-screen one is at +60 in 32, +56 in 14): measured on the
//!   main movie (`Links`); the place's row of four starts at +8 in 14.

use crate::mem::Mem;
use crate::mono::player_like;
use crate::names::Heap;
use crate::ue::{Listed, ListedObject, MAX_LISTED};
use std::collections::{HashSet, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INT: u32 = 0;
const DOUBLE: u32 = 1;
const OBJECT: u32 = 6;
const BOX: u32 = 7;
const FALSE: u32 = 0x12;
const TRUE: u32 = 0x32;
/// The whole numbers a value holds itself: 29 bits.
const MOST: f64 = ((1 << 28) - 1) as f64;
const LEAST: f64 = -((1 << 28) as f64);
/// Entries read from one table at most, objects looked into for one list, how deep it goes, and
/// numbers listed of one object (longer arrays are a level's tiles).
const MAX_ENTRIES: u32 = 1 << 14;
const MAX_VISITED: usize = 20000;
const MAX_DEPTH: usize = 8;
const MAX_PER_OBJECT: usize = 256;
/// Object and clip names shown in the main list besides the player-like ones.
const GAME_WORDS: &[&str] = &["game", "gamestate", "game_state", "stats", "inventory", "save", "savedata", "save_data", "progress", "data", "mydata"];

fn half(mem: &Mem, at: u64) -> Option<u32> {
    let mut b = [0u8; 4];
    mem.read_exact_at(&mut b, at).ok().map(|_| u32::from_le_bytes(b))
}

fn ptr(mem: &Mem, at: u64) -> Option<u64> {
    half(mem, at).map(|p| u64::from(p & !7)).filter(|&p| p > 0x10000)
}

/// Where the value of a table's entry is: the entry itself, or inside the box it points to (the
/// box is a new one every time the game sets the variable, so this is asked again each time).
fn place(mem: &Mem, slot: u64) -> Option<(u64, u32)> {
    let v = half(mem, slot)?;
    if v & 7 != BOX {
        return Some((slot, v));
    }
    let b = u64::from(v & !7);
    // (Its name is a string: 4 or 5.)
    (half(mem, b + 8)? & 6 == 4).then_some(())?;
    Some((b + 12, half(mem, b + 12)?))
}

fn number(mem: &Mem, v: u32) -> Option<f64> {
    match v & 7 {
        INT => Some(f64::from(v as i32 >> 3)),
        DOUBLE => {
            let mut b = [0u8; 8];
            mem.read_exact_at(&mut b, u64::from(v & !7)).ok()?;
            Some(f64::from_le_bytes(b)).filter(|d| !d.is_nan())
        }
        _ => None,
    }
}

/// A whole number as the value itself, when it fits.
fn whole(v: f64) -> Option<u32> {
    (v.fract() == 0.0 && (LEAST..=MOST).contains(&v)).then_some(((v as i32) << 3) as u32)
}

/// The number an entry holds now.
pub fn read_slot(mem: &Mem, slot: u64) -> Option<f64> {
    place(mem, slot).and_then(|(_, v)| number(mem, v))
}

/// The true or false an entry holds now.
pub fn read_bool(mem: &Mem, slot: u64) -> Option<bool> {
    match place(mem, slot)?.1 {
        FALSE => Some(false),
        TRUE => Some(true),
        _ => None,
    }
}

/// Writes a number to an entry: a whole one as the value itself, a fraction into the double it
/// points to. `b = a` makes two variables point to one double, so a fraction isn't written
/// where another entry points to the same one; whole numbers never touch it.
pub fn write_slot(mem: &Mem, slot: u64, v: f64) -> io::Result<()> {
    let refused = |why: &str| Err(io::Error::other(why.to_owned()));
    let Some((at, have)) = place(mem, slot) else { return refused("unreadable") };
    if number(mem, have).is_none() {
        return refused("not a Flash number now");
    }
    if let Some(w) = whole(v) {
        return if w == have { Ok(()) } else { mem.write_all_at(&w.to_le_bytes(), at) };
    }
    if have & 7 == DOUBLE {
        if shared_double(mem, slot, have) {
            return refused("the game shares this number with another one: only whole numbers can be written");
        }
        return mem.write_all_at(&v.to_le_bytes(), u64::from(have & !7));
    }
    // The game keeps it whole now, and there is no double to write to.
    let w = whole(v.round().clamp(LEAST, MOST)).unwrap_or(have);
    mem.write_all_at(&w.to_le_bytes(), at)
}

/// Whether another variable points to the same double. Two sharing one is the game's code
/// (`b = a`), so an entry found alone isn't looked into again for a while (a kept value is
/// written many times a second, and this reads all of memory).
fn shared_double(mem: &Mem, slot: u64, v: u32) -> bool {
    const AGAIN: Duration = Duration::from_secs(10);
    static ALONE: Mutex<Vec<(u64, Instant)>> = Mutex::new(Vec::new());
    let mut alone = ALONE.lock().unwrap();
    alone.retain(|(_, t)| t.elapsed() < AGAIN);
    if alone.iter().any(|(s, _)| *s == slot) {
        return false;
    }
    let Some((pid, Some(f), _)) = FOUND.lock().unwrap().clone() else { return true };
    let Ok(heap) = Heap::new(pid, mem, 4) else { return true };
    let named = |at: u64| half(mem, at).is_some_and(|k| f.text(mem, k).is_some());
    // Entries have their name after the value, boxes before it. Words left on stacks point to
    // it too, and old copies of tables that grew: only entries of an object's table count.
    let (mut entries, mut boxes) = (Vec::new(), Vec::new());
    for r in heap.referrers(&[u64::from(v)]) {
        if r >= 4 && named(r - 4) {
            boxes.push(r - 12 + u64::from(BOX));
        }
        entries.push(r);
    }
    entries.extend(heap.referrers(&boxes));
    entries.retain(|&e| e != slot);
    let tables: Vec<(u64, u64)> = entries.iter().filter_map(|&e| Some((e, f.start(mem, e)?))).collect();
    let owners = heap.referrers(&tables.iter().map(|t| t.1).collect::<Vec<_>>());
    let shared = owners.into_iter().filter_map(|r| r.checked_sub(24)).any(|o| {
        let (Some(n), Some(t)) = (f.fits(mem, o), ptr(mem, o + 24)) else { return false };
        tables.iter().any(|&(e, start)| start == t && e < t + 12 + 8 * u64::from(n))
    });
    if !shared {
        alone.push((slot, Instant::now()));
    }
    shared
}

pub fn write_bool(mem: &Mem, slot: u64, on: bool) -> io::Result<()> {
    if read_bool(mem, slot).is_none() {
        return Err(io::Error::other("not a Flash true or false now"));
    }
    let (at, _) = place(mem, slot).ok_or_else(|| io::Error::other("unreadable"))?;
    mem.write_all_at(&(if on { TRUE } else { FALSE }).to_le_bytes(), at)
}

/// A table's key.
#[derive(Clone, Debug, PartialEq)]
enum Key {
    Name(String),
    Index(i64),
}

struct Entry {
    key: Key,
    /// The player's own (`constructor`, `__proto__`, the built-in classes).
    hidden: bool,
    slot: u64,
}

/// A located game: what the player's strings and tables start with, its main movie's object
/// and the globals' (0 when not found).
pub struct Flash {
    string: u32,
    table: u32,
    links: Links,
    root: u64,
    global: u64,
}

/// Where a clip's object, its on-screen object and its place in the tree keep each other.
#[derive(Clone, Copy, Debug, Default)]
struct Links {
    screen: u64,
    place: u64,
    object: u64,
    back: u64,
}

impl Links {
    /// From the main movie's object: pointers that lead there and back.
    fn measure(mem: &Mem, root: u64) -> Option<Links> {
        let back = |from: u64, to: u64| (64..256).step_by(4).find(|&i| half(mem, from + i) == Some(to as u32));
        (48..=72).step_by(4).find_map(|screen| {
            let d = ptr(mem, root + screen)?;
            let object = back(d, root)?;
            (40..=80).step_by(4).find_map(|place| {
                let s = ptr(mem, d + place).filter(|&s| s != d && s != root)?;
                Some(Links { screen, place, object, back: back(s, d)? })
            })
        })
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

impl Flash {
    /// Finds the main movie by its first variable, `$version`, which the player sets before
    /// the game runs, and the globals by the built-in `ASSetPropFlags`: each name's texts, the
    /// strings of them, the table entries keyed by those, and the objects with those tables.
    fn locate(heap: &Heap) -> Option<Flash> {
        if heap.width() != 4 {
            return None;
        }
        let mem = heap.mem();
        let wanted = ["$version", "ASSetPropFlags"].map(utf16);
        let mut texts: Vec<u64> = Vec::new();
        heap.each_chunk(32, |addr, b, fresh| {
            for off in (0..fresh).step_by(4) {
                if wanted.iter().any(|w| b.get(off..off + w.len()) == Some(&w[..])) {
                    texts.push(addr + off as u64);
                }
            }
        });
        let strings: Vec<(u64, bool)> = heap
            .referrers(&texts)
            .into_iter()
            .filter_map(|r| r.checked_sub(4))
            .filter_map(|o| match half(mem, o + 24)? {
                8 => Some((o, true)),
                14 => Some((o, false)),
                _ => None,
            })
            .filter(|(o, _)| o % 8 == 0)
            .collect();
        // (A key's low bits are its flags.)
        let keys: Vec<u64> = strings.iter().flat_map(|(s, _)| (0..8).map(move |f| s + f)).collect();
        let entries = heap.referrers(&keys);
        let is_version = |r: u64| ptr(mem, r).is_some_and(|k| strings.contains(&(k, true)));
        let mut tables: Vec<u64> = Vec::new();
        for &r in entries.iter().filter(|&&r| is_version(r)) {
            let t = r.wrapping_sub(16);
            if half(mem, t + 8) == Some(0) && half(mem, t + 4).is_some_and(|n| (1..=MAX_ENTRIES).contains(&n)) {
                tables.push(t);
            }
        }
        let mut best: Option<(Flash, u32)> = None;
        for r in heap.referrers(&tables) {
            let o = r.wrapping_sub(24);
            let (Some(t), Some(n)) = (ptr(mem, o + 24), half(mem, o + 28)) else { continue };
            let Some(s) = ptr(mem, t + 16).and_then(|k| half(mem, k)) else { continue };
            let Some(table) = half(mem, t) else { continue };
            let mut f = Flash { string: s, table, links: Links::default(), root: o, global: 0 };
            if f.fits(mem, o).is_none() {
                continue;
            }
            let Some(links) = Links::measure(mem, o) else { continue };
            f.links = links;
            if !f.valid(mem) || best.as_ref().is_some_and(|(_, m)| *m >= n) {
                continue;
            }
            // The player has a movie of its own (its settings).
            let names = f.entries(mem, o);
            if ["GetSetting", "SetSetting"].iter().all(|n| names.iter().any(|e| e.key == Key::Name((*n).into()))) {
                continue;
            }
            best = Some((f, n));
        }
        let (mut f, _) = best?;
        // The globals' table starts some way before the entry found.
        let mut starts = Vec::new();
        starts.extend(entries.into_iter().filter(|&r| !is_version(r)).filter_map(|r| f.start(mem, r - 4)));
        f.global = heap.referrers(&starts).into_iter().map(|r| r.wrapping_sub(24)).filter(|&o| f.fits(mem, o).is_some_and(|n| n > 30)).max_by_key(|&o| f.fits(mem, o)).unwrap_or(0);
        Some(f)
    }

    /// The table an entry is in, from the entry's own address.
    fn start(&self, mem: &Mem, slot: u64) -> Option<u64> {
        let mut b = vec![0u8; 8 * MAX_ENTRIES as usize];
        // (Up to the start of what is readable: a table can be near it.)
        let (from, b) = loop {
            let from = slot.checked_sub(12 + b.len() as u64 - 8)?;
            if mem.read_exact_at(&mut b, from).is_ok() {
                break (from, b);
            }
            if b.len() <= 64 {
                return None;
            }
            b.truncate(b.len() / 2);
        };
        let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        (0..b.len()).step_by(8).rev().find(|&i| word(i) == self.table).map(|i| from + i as u64)
    }

    /// How many entries an object's table has in use, if it is an object with a table.
    fn fits(&self, mem: &Mem, o: u64) -> Option<u32> {
        let t = ptr(mem, o + 24)?;
        let n = half(mem, o + 28)?;
        (half(mem, t)? == self.table && n <= half(mem, t + 4)? && n <= MAX_ENTRIES).then_some(n)
    }

    /// Whether the main movie is still there: its first variable is `$version` and its
    /// on-screen object points back to it.
    fn valid(&self, mem: &Mem) -> bool {
        let first = || self.text(mem, half(mem, ptr(mem, self.root + 24)? + 16)?);
        self.fits(mem, self.root).is_some() && first().as_deref() == Some("$version") && self.tree(mem, self.root).is_some()
    }

    fn text(&self, mem: &Mem, v: u32) -> Option<String> {
        let o = u64::from(v & !7);
        if o < 0x10000 || half(mem, o)? != self.string {
            return None;
        }
        let n = half(mem, o + 24)?;
        if n > 256 {
            return None;
        }
        let mut b = vec![0u8; 2 * n as usize];
        mem.read_exact_at(&mut b, u64::from(half(mem, o + 4)?)).ok()?;
        Some(String::from_utf16_lossy(&b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
    }

    fn entries(&self, mem: &Mem, o: u64) -> Vec<Entry> {
        let (Some(n), Some(t)) = (self.fits(mem, o), ptr(mem, o + 24)) else { return Vec::new() };
        let mut b = vec![0u8; 8 * n as usize];
        if mem.read_exact_at(&mut b, t + 12).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, c) in b.chunks(8).enumerate() {
            let k = u32::from_le_bytes(c[4..8].try_into().unwrap());
            let slot = t + 12 + 8 * i as u64;
            if let Some(name) = self.text(mem, k) {
                // (An array's elements may be kept under their index as text.)
                let key = match name.parse::<i64>() {
                    Ok(i) if i.to_string() == name => Key::Index(i),
                    _ => Key::Name(name),
                };
                out.push(Entry { key, hidden: k & 1 != 0, slot });
            } else if k & 7 == 0 && k >> 3 < MAX_ENTRIES {
                out.push(Entry { key: Key::Index(i64::from(k >> 3)), hidden: false, slot });
            }
        }
        out
    }

    /// The object an entry holds.
    fn object(&self, mem: &Mem, slot: u64) -> Option<u64> {
        let (_, v) = place(mem, slot)?;
        (v & 7 == OBJECT).then_some(u64::from(v & !7)).filter(|&o| self.fits(mem, o).is_some())
    }

    /// Where a clip's object is in the tree of what's on screen.
    fn tree(&self, mem: &Mem, o: u64) -> Option<u64> {
        let l = self.links;
        let d = ptr(mem, o + l.screen)?;
        let s = ptr(mem, d + l.place)?;
        (ptr(mem, d + l.object)? == o && ptr(mem, s + l.back)? == d).then_some(s)
    }

    /// The clips placed in a clip, by name. Those the game never named ("instance12", numbered
    /// as they come) are left out: a number means another clip in the next run.
    fn children(&self, mem: &Mem, o: u64) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        let Some(s) = self.tree(mem, o) else { return out };
        // Parent, next, first child, name: in a row, one word earlier in older players. The
        // child that points back to this one tells where.
        let Some(at) = [12, 8, 16].into_iter().find(|&at| ptr(mem, s + at + 8).is_some_and(|c| ptr(mem, c + at) == Some(s))) else { return out };
        let mut next = ptr(mem, s + at + 8);
        let mut seen = HashSet::new();
        while let Some(c) = next {
            if !seen.insert(c) || seen.len() > MAX_ENTRIES as usize || ptr(mem, c + at) != Some(s) {
                break;
            }
            next = ptr(mem, c + at + 4);
            let Some(name) = half(mem, c + at + 12).and_then(|n| self.text(mem, n)).filter(|n| !numbered(n)) else { continue };
            let Some(o) = ptr(mem, c + self.links.back).and_then(|d| ptr(mem, d + self.links.object)) else { continue };
            if self.tree(mem, o) == Some(c) && self.fits(mem, o).is_some() {
                out.push((name, o));
            }
        }
        out
    }
}

fn numbered(name: &str) -> bool {
    name.is_empty() || name.strip_prefix("instance").is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()))
}

/// The game last looked at: its pid, what was found, and when.
static FOUND: Mutex<Option<(u32, Option<Arc<Flash>>, Instant)>> = Mutex::new(None);

/// The located movie of the game attached to, per pid; a failed search is tried again after
/// `RETRY`.
pub fn shared(heap: &Heap) -> Option<Arc<Flash>> {
    const RETRY: Duration = Duration::from_secs(5);
    let mut found = FOUND.lock().unwrap();
    if let Some((pid, f, at)) = found.as_ref() {
        let valid = f.as_ref().is_some_and(|f| f.valid(heap.mem()));
        if *pid == heap.pid && (valid || f.is_none() && at.elapsed() < RETRY) {
            return f.clone();
        }
    }
    let f = Flash::locate(heap).map(Arc::new);
    *found = Some((heap.pid, f.clone(), Instant::now()));
    f
}

/// Whether a program is Adobe's stand-alone player, with or without a game packed in: its
/// version information names it (the program itself may be called anything).
pub fn is_player(program: &std::path::Path) -> bool {
    use std::io::Read;
    const MOST_BYTES: u64 = 256 << 20;
    let Ok(mut f) = std::fs::File::open(program) else { return false };
    if f.metadata().map_or(true, |m| m.len() > MOST_BYTES) {
        return false;
    }
    let mut b = vec![0u8; 2];
    if f.read_exact(&mut b).is_err() || b != b"MZ" || f.take(MOST_BYTES).read_to_end(&mut b).is_err() {
        return false;
    }
    let product = utf16("ProductName");
    let flash = &utf16("Shockwave Flash");
    let flash = &flash[..flash.len() - 2];
    b.windows(product.len()).enumerate().filter(|(_, w)| *w == &product[..]).any(|(i, _)| {
        let value = &b[i + product.len()..(i + product.len() + 64).min(b.len())];
        value.windows(flash.len()).any(|w| w == flash)
    })
}

/// A saved path: from the main movie (or the globals), each step an entry, or a clip in the
/// clip before it.
#[derive(Clone, Debug, PartialEq)]
pub struct FlashPath {
    steps: Vec<Key>,
}

fn encode(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut it = text.bytes();
    while let Some(b) = it.next() {
        bytes.push(match b {
            b'%' => {
                let hex = [it.next()?, it.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
            }
            _ => b,
        });
    }
    String::from_utf8(bytes).ok()
}

impl FlashPath {
    /// "as2:" then a name, and ".name" or "[3]" from there.
    pub fn parse(text: &str) -> Option<FlashPath> {
        let mut rest = text.strip_prefix("as2:")?;
        let mut steps = Vec::new();
        while !rest.is_empty() {
            if let Some(body) = rest.strip_prefix('[') {
                let (n, after) = body.split_once(']')?;
                steps.push(Key::Index(n.parse().ok()?));
                rest = after;
                continue;
            }
            let body = match steps.is_empty() {
                true => rest,
                false => rest.strip_prefix('.')?,
            };
            let end = body.find(['.', '[']).unwrap_or(body.len());
            let name = decode(&body[..end]).filter(|n| !n.is_empty())?;
            steps.push(Key::Name(name));
            rest = &body[end..];
        }
        (!steps.is_empty()).then_some(FlashPath { steps })
    }

    fn join(&self, name: impl Fn(&str) -> String) -> String {
        let mut t = String::new();
        for s in &self.steps {
            match s {
                Key::Name(n) if t.is_empty() => t += &name(n),
                Key::Name(n) => t += &format!(".{}", name(n)),
                Key::Index(i) => t += &format!("[{i}]"),
            }
        }
        t
    }

    pub fn text(&self) -> String {
        format!("as2:{}", self.join(encode))
    }

    fn shown(&self) -> String {
        self.join(str::to_owned)
    }

    pub fn describe(&self) -> String {
        format!("{} in the game's Flash variables", self.shown())
    }

    fn then(&self, k: Key) -> FlashPath {
        let mut p = self.clone();
        p.steps.push(k);
        p
    }

    fn last_name(&self) -> Option<&str> {
        self.steps.iter().rev().find_map(|s| match s {
            Key::Name(n) => Some(n.as_str()),
            Key::Index(_) => None,
        })
    }
}

/// The main movie's object.
pub fn find_roots(heap: &Heap, _path: &FlashPath) -> Vec<u64> {
    shared(heap).map(|f| vec![f.root]).unwrap_or_default()
}

/// Where the path leads: the entry, while it holds a number or a true/false.
pub fn walk(heap: &Heap, roots: &[u64], path: &FlashPath) -> Vec<u64> {
    let Some(f) = shared(heap) else { return Vec::new() };
    roots.iter().filter(|&&r| r == f.root).filter_map(|_| follow(&f, heap.mem(), &path.steps)).collect()
}

fn follow(f: &Flash, mem: &Mem, steps: &[Key]) -> Option<u64> {
    let (mut o, steps) = match steps {
        [Key::Name(g), rest @ ..] if g == "_global" => (f.global, rest),
        _ => (f.root, steps),
    };
    let (last, way) = steps.split_last()?;
    let entry = |o: u64, k: &Key| f.entries(mem, o).into_iter().find(|e| !e.hidden && e.key == *k).map(|e| e.slot);
    for k in way {
        // A clip first, as in the list.
        let clip = match k {
            Key::Name(n) => f.children(mem, o).into_iter().find(|(c, _)| c == n).map(|(_, c)| c),
            Key::Index(_) => None,
        };
        o = clip.or_else(|| f.object(mem, entry(o, k)?))?;
    }
    entry(o, last).filter(|&s| kind_at(mem, s).is_some())
}

/// The value type of an entry holding a number or a true/false.
fn kind_at(mem: &Mem, slot: u64) -> Option<&'static str> {
    let (_, v) = place(mem, slot)?;
    match v {
        TRUE | FALSE => Some("as2bool"),
        _ => number(mem, v).map(|_| "as2"),
    }
}

/// An object or clip whose numbers are listed.
struct Group {
    path: FlashPath,
    clip: bool,
    numbers: Vec<(String, u64, FlashPath, &'static str)>,
}

/// Every number reachable from the main movie and the globals, by the object it is in, each
/// object named by its shortest path (clips in clips first, then objects in variables).
fn groups(heap: &Heap) -> Option<Vec<Group>> {
    let f = shared(heap)?;
    let mem = heap.mem();
    let root = FlashPath { steps: Vec::new() };
    let mut seen: HashSet<u64> = HashSet::from([f.root]);
    let mut queue = VecDeque::from([(f.root, root.clone(), 0)]);
    if f.global != 0 && seen.insert(f.global) {
        queue.push_back((f.global, root.then(Key::Name("_global".into())), 1));
    }
    let (mut out, mut visited, mut listed) = (Vec::new(), 0, 0);
    while let Some((o, path, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_VISITED || listed > MAX_LISTED {
            break;
        }
        let mut names = HashSet::new();
        if depth < MAX_DEPTH {
            for (name, c) in f.children(mem, o) {
                if names.insert(name.clone()) && seen.insert(c) {
                    queue.push_back((c, path.then(Key::Name(name)), depth + 1));
                }
            }
        }
        let mut g = Group { path: path.clone(), clip: f.tree(mem, o).is_some(), numbers: Vec::new() };
        for e in f.entries(mem, o) {
            // (`prototype`: what new objects of a class start from, not one of them.)
            let own = |n: &str| n.starts_with("__") || ["prototype", "constructor", "$version"].contains(&n);
            if e.hidden || matches!(&e.key, Key::Name(n) if own(n)) {
                continue;
            }
            if let Some(kind) = kind_at(mem, e.slot) {
                if g.numbers.len() < MAX_PER_OBJECT {
                    let label = match &e.key {
                        Key::Name(n) => n.clone(),
                        Key::Index(i) => format!("[{i}]"),
                    };
                    g.numbers.push((label, e.slot, path.then(e.key), kind));
                }
            } else if depth < MAX_DEPTH {
                // (Under a clip's name the path leads to the clip.)
                let taken = matches!(&e.key, Key::Name(n) if names.contains(n));
                if let Some(c) = f.object(mem, e.slot).filter(|_| !taken) {
                    if seen.insert(c) {
                        queue.push_back((c, path.then(e.key), depth + 1));
                    }
                }
            }
        }
        if !g.numbers.is_empty() {
            listed += g.numbers.len();
            out.push(g);
        }
    }
    Some(out)
}

/// The Browse tab's list: the main movie's variables ("Global variables") and the globals,
/// clips and objects named like the player's or the game's state, then (`more`) the rest.
pub fn player(heap: &Heap) -> Option<Vec<ListedObject>> {
    let mut out = Vec::new();
    for g in groups(heap)? {
        let name = g.path.last_name().unwrap_or_default();
        let top = g.path.steps.is_empty();
        let player = !top && player_like(name);
        let main = top || player || name == "_global" || GAME_WORDS.contains(&name.to_ascii_lowercase().as_str());
        out.push(ListedObject {
            name: if top { "@global".into() } else { g.path.shown() },
            class: if g.clip { "Flash movie clip" } else { "Flash object" }.into(),
            role: if player { "character" } else { "game" },
            owner: None,
            more: !main,
            fields: g.numbers.into_iter().map(|(label, addr, _, kind)| Listed { label, addr, kind }).collect(),
        });
    }
    // The main movie's own first: that is where these games keep money, lives and the score.
    out.sort_by_key(|o| (o.more, o.name != "@global", o.role != "character"));
    Some(out)
}

/// The path to a number the list has (or to the one whose double a search found), checked by
/// following it the way a restart does, with its value type.
pub fn discover(heap: &Heap, target: u64) -> Option<(FlashPath, Vec<u64>, &'static str)> {
    let mem = heap.mem();
    let mut hits = groups(heap)?.into_iter().flat_map(|g| g.numbers).filter(|(_, a, _, _)| {
        *a == target || place(mem, *a).is_some_and(|(at, v)| at == target || v & 7 == DOUBLE && u64::from(v & !7) == target)
    });
    let (_, _, path, kind) = hits.next()?;
    // Two variables of one double: the search can't say which is meant.
    if hits.next().is_some() {
        return None;
    }
    let leads = walk(heap, &find_roots(heap, &path), &path);
    (!leads.is_empty()).then_some((path, leads, kind))
}

/// flashdump [path]: what was found, and the entries and clips of the object at a path.
pub fn diagnose(heap: &Heap, at: &str) -> Vec<String> {
    let t = Instant::now();
    let Some(f) = shared(heap) else { return vec!["no ActionScript 1/2 movie found".into()] };
    let mem = heap.mem();
    let mut out = vec![format!("main movie {:#x}, globals {:#x}, {:?} ({} ms)", f.root, f.global, f.links, t.elapsed().as_millis())];
    let mut o = f.root;
    if !at.is_empty() {
        let Some(p) = FlashPath::parse(&format!("as2:{at}")) else { return vec!["bad path".into()] };
        for (i, k) in p.steps.iter().enumerate() {
            let clip = f.children(mem, o).into_iter().find(|(n, _)| *k == Key::Name(n.clone())).map(|(_, c)| c);
            let next = match k {
                Key::Name(g) if i == 0 && g == "_global" => Some(f.global),
                _ => clip.or_else(|| f.entries(mem, o).into_iter().find(|e| e.key == *k).and_then(|e| f.object(mem, e.slot))),
            };
            let Some(next) = next else { return vec![format!("{at}: not found")] };
            o = next;
        }
    }
    out.extend(f.children(mem, o).into_iter().map(|(n, c)| format!("clip {n} {c:#x}")));
    for e in f.entries(mem, o) {
        let Some((place, v)) = place(mem, e.slot) else { continue };
        let value = match v & 7 {
            _ if v == TRUE => "true".into(),
            _ if v == FALSE => "false".into(),
            INT | DOUBLE => number(mem, v).map_or("?".into(), |n| n.to_string()),
            4 | 5 => format!("{:?}", f.text(mem, v).unwrap_or_default()),
            OBJECT => format!("object {:#x}", v & !7),
            _ => format!("{v:#x}"),
        };
        let boxed = if place == e.slot { "" } else { " (boxed)" };
        out.push(format!("{:?}{} at {:#x} = {value}{boxed}", e.key, if e.hidden { " hidden" } else { "" }, e.slot));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_read_back() {
        for text in ["as2:money", "as2:hero.bag.gold", "as2:list[3].ammo", "as2:_global.score", "as2:my%20clip.hp", "as2:grid[1][2]"] {
            assert_eq!(FlashPath::parse(text).unwrap().text(), text, "{text}");
        }
        assert_eq!(FlashPath::parse("as2:my%20clip.hp").unwrap().shown(), "my clip.hp");
        for bad in ["as2:", "as2:a..b", "as2:a[x]", "as2:a[1]b", "lua:a"] {
            assert!(FlashPath::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn whole_numbers_as_values() {
        assert_eq!(whole(41.0), Some(0x148));
        assert_eq!(whole(-7.0), Some(0xffff_ffc8));
        assert_eq!(whole(268435455.0), Some(0x7fff_fff8));
        assert_eq!(whole(268435456.0), None);
        assert_eq!(whole(1.5), None);
        assert!(numbered("instance26075") && !numbered("instanceOf") && !numbered("hero"));
    }
}
