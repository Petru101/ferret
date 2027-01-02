//! Adobe AIR games: ActionScript 3 on Adobe's (now HARMAN's) virtual machine, avmplus, inside
//! the game's own copy of the runtime (`Adobe AIR.dll`, a Windows program run through Wine).
//! Read from outside by the layout of avmplus's C++ objects (Adobe published its source; AIR 23
//! keeps that layout). A value is named by a class's static field and the fields from there:
//! `air:com.wbwar.creeper.Creeper#instance.gameScreen.gameSpace.stash`, `[i]` for an Array's
//! element.
//!
//! An object starts {C++ vtable, reference count, VTable*, prototype}; its VTable points to its
//! class's Traits (name, package, base class, the pool of bytecode it comes from). A field's
//! place isn't kept anywhere the VM is sure to hold on to: its table of names and places
//! (TraitsBindings) is dropped by the collector and rebuilt when needed (most classes have none
//! at any moment). So the places are worked out the way the VM does, from the class's
//! declaration in the game's bytecode (ABC, kept in memory with its pool): ints, uints and
//! Booleans first, then references, then Numbers (8-aligned), each group in declaration order,
//! after the base class's fields. Where a table is alive it is compared (`agrees`); one that
//! disagrees refuses the whole game.
//!
//! Flash games in ActionScript 3 (Adobe's stand-alone player, Flashpoint's) run on the same VM
//! with a few places moved (`ENVS`). There a path may also start from the stage
//! (`air:@Preloader/Main#screens[0].player.gold`, `on_stage`): many games keep everything in
//! their main object and no class's static field leads to it.
//!
//! Where things start: a class's Traits points to itself among its supertypes (pass 1 finds
//! them by that, and the VM core and bytecode pools from them); an AbcEnv points to a pool and
//! to its DomainEnv (pass 2), whose map of scripts gives every initialised script's global
//! object; a global's fields are the script's classes (ClassClosure objects), whose fields are
//! the classes' statics. The collector doesn't move objects: a found place stays until its
//! object is collected, and limits walk the path again every 250 ms.

use crate::mono::player_like;
use crate::names::Heap;
use crate::ue::{Listed, ListedObject, MAX_LISTED};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use crate::mem::Mem;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Objects looked into for one list at most.
const MAX_VISITED: usize = 20000;
/// How deep the list goes from a static field.
const MAX_DEPTH: usize = 12;
/// Elements read from one Array at most.
const MAX_ELEMENTS: u32 = 256;
/// Bytes of one pool's bytecode read at most.
const MAX_ABC: usize = 64 << 20;
/// Packages that aren't the game's: Adobe's own (the player's API, the Flex framework compiled
/// into the game's SWF) and common libraries; their statics and objects aren't listed.
const LIBRARIES: &[&str] = &[
    "flash.", "mx.", "spark.", "air.", "adobe.", "com.adobe.", "fl.", "avmplus", "__AS3__", "com.amanitadesign.", "com.greensock.",
    "caurina.", "com.freeactionscript.", "org.osmf.", "com.demonsters.", "com.junkbyte.", "nape.", "Box2D.", "starling.", "feathers.",
    "box2D.", "openfl.", "lime.", "motion.", "com.newgrounds.",
];
/// Engines games are made with: they hold the game's objects, so they are looked into, but their
/// own numbers (cameras, listeners, collision boxes) are only under Show Everything.
const ENGINES: &[&str] = &["com.stencyl.", "haxe."];
/// Where an engine keeps the values the game's maker named (Stencyl's game attributes: a table
/// from name to value): a class and its fields from there. First in the list. (Stencyl's
/// `GameModel` has another such table: what a new game starts with.)
const GAME_TABLES: &[(&str, &[&str])] = &[("com.stencyl.Engine", &["engine", "gameAttributes"])];

// The 32-bit layout (avmplus's headers, MSVC, the shipped runtime's release build with its
// debugger support: AIR 23).
const W: u64 = 4;
/// ScriptObject: {C++ vtable, composite, VTable*, delegate}, then its fields.
const OBJ_VTABLE: u64 = 8;
/// VTable: {C++ vtable, toplevel, init (MethodEnv), base, ivtable, traits}.
const VT_INSTANCE: u64 = 16;
const VT_TRAITS: u64 = 20;
/// Traits.
const TR_CORE: u64 = 4;
const TR_BASE: u64 = 8;
const TR_PRIMARY: u64 = 24;
const TR_POOL: u64 = 60;
const TR_NS: u64 = 68;
const TR_NAME: u64 = 72;
const TR_POS: u64 = 88;
const TR_TBREF: u64 = 100;
const TR_OFFSETOF_SLOTS: u64 = 118;
const TR_HASHTABLE: u64 = 120;
const TR_TOTAL: u64 = 124;
const TR_POSTYPE: u64 = 129;
/// TraitsBindings: {.., owner +8, base +12, bindings +16, slot count +20, .., slots +36}.
const TB_BINDINGS: u64 = 16;
const TB_SLOTS: u64 = 20;
const TB_SLOT0: u64 = 36;
/// String: {.., buffer +8, extra (master) +12, length +16, flags +20}.
const STR_BUF: u64 = 8;
const STR_EXTRA: u64 = 12;
const STR_LEN: u64 = 16;
const STR_FLAGS: u64 = 20;
/// AbcEnv: {.., pool +4, DomainEnv +8, .., core (`Env`)}.
const AE_POOL: u64 = 4;
const AE_DOMAINENV: u64 = 8;
/// DomainEnv: {.., script map +4, .., base count (`Env`), bases after it (itself first)}.
const DE_MAP: u64 = 4;
/// What differs between the runtimes: where AbcEnv has its core, DomainEnv its base count, a
/// ScriptEnv its global object, and an Array its list of dense elements ({.., count +4, atoms
/// +8}), the first one's index and how many there are.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Env {
    core: u64,
    bases: u64,
    global: u64,
    list: u64,
    start: u64,
    used: u64,
    /// Flash Player's: a list's count is XORed with a number of the run's, the same for every
    /// list; and a Vector of objects has such a list too (+24, its length +28).
    flash: bool,
}
/// AIR 23, and Flash Player 32 (measured on Takeover).
const ENVS: [Env; 2] = [
    Env { core: 20, bases: 32, global: 20, list: 20, start: 28, used: 32, flash: false },
    Env { core: 16, bases: 36, global: 20, list: 16, start: 24, used: 28, flash: true },
];
/// Flash Player 32's display list: a display object's node, and in a node its parent, the next
/// one beside it, its first child and its object again.
const DISPLAY_NODE: u64 = 0x24;
const NODE_PARENT: u64 = 12;
const NODE_NEXT: u64 = 16;
const NODE_CHILD: u64 = 20;
const NODE_OBJECT: u64 = 0x9c;
/// How deep below the stage a path may start: the movie's own object, what its loader made.
const STAGE_DEPTH: usize = 3;
const VEC_LIST: u64 = 24;
const VEC_LEN: u64 = 28;
/// Traits position kinds (`TraitsPosType`).
const POS_SCRIPT: u8 = 2;
/// Atom tags.
const ATOM_OBJECT: u64 = 1;
const ATOM_STRING: u64 = 2;
const ATOM_BOOL: u64 = 5;
const ATOM_INT: u64 = 6;
const ATOM_DOUBLE: u64 = 7;
const FALSE: u32 = 5;
const TRUE: u32 = 13;
/// The whole numbers an atom holds itself: 29 bits.
const MOST: f64 = ((1 << 28) - 1) as f64;
const LEAST: f64 = -((1 << 28) as f64);

/// The number an atom holds: itself, or in the double it points to.
fn number(mem: &Mem, a: u64) -> Option<f64> {
    match a & 7 {
        ATOM_INT => Some(f64::from(a as u32 as i32 >> 3)),
        ATOM_DOUBLE if a > 7 => {
            let b = read(mem, a & !7, 8)?;
            Some(f64::from_le_bytes(b.try_into().ok()?)).filter(|d| d.is_finite())
        }
        _ => None,
    }
}

/// A whole number as an atom, when it fits.
fn whole(v: f64) -> Option<u32> {
    (v.fract() == 0.0 && (LEAST..=MOST).contains(&v)).then_some(((v as i32) << 3) as u32 | ATOM_INT as u32)
}

/// The number an untyped field, an Array's element or a table's entry holds now.
pub fn read_slot(mem: &Mem, slot: u64) -> Option<f64> {
    number(mem, u(mem, slot)?)
}

/// The true or false it holds now.
pub fn read_bool(mem: &Mem, slot: u64) -> Option<bool> {
    match u(mem, slot)? as u32 {
        FALSE => Some(false),
        TRUE => Some(true),
        _ => None,
    }
}

/// Writes a number: a whole one as the atom itself, anything else into the double it points to.
/// The VM shares doubles (`b = a`, and the constants in the game's code: `score = 0.5` points to
/// the code's own 0.5), so that is refused where anything else points to the same one.
pub fn write_slot(mem: &Mem, slot: u64, v: f64) -> io::Result<()> {
    let refused = |why: &str| Err(io::Error::other(why.to_owned()));
    let Some(have) = u(mem, slot) else { return refused("unreadable") };
    if number(mem, have).is_none() {
        return refused("not a Flash number now");
    }
    if let Some(w) = whole(v) {
        return if u64::from(w) == have { Ok(()) } else { mem.write_all_at(&w.to_le_bytes(), slot) };
    }
    if have & 7 == ATOM_DOUBLE {
        if shared_double(mem, slot, have) {
            return refused("the game shares this number with another one: only whole numbers up to 268 million can be written");
        }
        return mem.write_all_at(&v.to_le_bytes(), have & !7);
    }
    // The game keeps it whole now, and there is no double to write to.
    let w = whole(v.round().clamp(LEAST, MOST)).unwrap_or(have as u32);
    mem.write_all_at(&w.to_le_bytes(), slot)
}

/// Whether anything else points to a double. One found alone isn't looked into again for a while:
/// a kept value is written many times a second, and this reads all of memory.
fn shared_double(mem: &Mem, slot: u64, a: u64) -> bool {
    const AGAIN: Duration = Duration::from_secs(10);
    static ALONE: Mutex<Vec<(u64, u64, Instant)>> = Mutex::new(Vec::new());
    let mut alone = ALONE.lock().unwrap();
    alone.retain(|(_, _, t)| t.elapsed() < AGAIN);
    if alone.iter().any(|(s, d, _)| (*s, *d) == (slot, a)) {
        return false;
    }
    let Some((pid, Some(_), _)) = FOUND.lock().unwrap().clone() else { return true };
    let Ok(heap) = Heap::new(pid, mem, W as usize) else { return true };
    // The code's constants are pointed to without the tag.
    if heap.referrers(&[a, a & !7]).into_iter().any(|r| r != slot) {
        return true;
    }
    alone.push((slot, a, Instant::now()));
    false
}

pub fn write_bool(mem: &Mem, slot: u64, on: bool) -> io::Result<()> {
    if read_bool(mem, slot).is_none() {
        return Err(io::Error::other("not a Flash true or false now"));
    }
    mem.write_all_at(&(if on { TRUE } else { FALSE }).to_le_bytes(), slot)
}

/// An InlineHashtable's pairs: {atoms, size:27 | log2 capacity + 1:5}, the atoms after one header
/// word: a key, where its value is, and the value.
fn table(mem: &Mem, at: u64) -> Option<Vec<(u64, u64, u64)>> {
    // (Flags in the pointer's low bits.)
    let (atoms, size) = (u(mem, at)? & !7, u(mem, at + 4)?);
    let log = size >> 27;
    if atoms == 0 || log == 0 || log > 20 {
        return None;
    }
    let b = read(mem, atoms + W, 4 << (log - 1))?;
    let word = |c: &[u8]| u64::from(u32::from_le_bytes(c.try_into().unwrap()));
    Some(b.chunks_exact(8).enumerate().map(|(i, p)| (word(&p[..4]), atoms + W + 8 * i as u64 + 4, word(&p[4..]))).filter(|e| e.0 != 0).collect())
}

/// What an atom at a place holds.
fn atom(mem: &Mem, at: u64, a: u64) -> Val {
    match a & 7 {
        ATOM_OBJECT if a > 7 => Val::Obj(a & !7),
        ATOM_BOOL => Val::Num(at, "as3bool"),
        _ if number(mem, a).is_some() => Val::Num(at, "as3"),
        _ => Val::Other,
    }
}

fn read(mem: &Mem, at: u64, n: usize) -> Option<Vec<u8>> {
    if !(0x10000..1 << 32).contains(&at) {
        return None;
    }
    let mut b = vec![0u8; n];
    (mem.read_at(&mut b, at).ok()? == n).then_some(b)
}

fn u(mem: &Mem, at: u64) -> Option<u64> {
    read(mem, at, 4).map(|b| u64::from(u32::from_le_bytes(b.try_into().unwrap())))
}

/// A pointer field: non-null, and 4-aligned.
fn ptr(mem: &Mem, at: u64) -> Option<u64> {
    u(mem, at).filter(|&p| p >= 0x10000 && p % 4 == 0)
}

fn u16_at(mem: &Mem, at: u64) -> Option<u64> {
    read(mem, at, 2).map(|b| u64::from(u16::from_le_bytes(b.try_into().unwrap())))
}

/// An avmplus String's text (8- or 16-bit, its own buffer or a part of another's).
fn string(mem: &Mem, s: u64) -> Option<String> {
    if s < 0x10000 || !s.is_multiple_of(4) {
        return None;
    }
    let len = u(mem, s + STR_LEN)? as usize;
    let flags = u(mem, s + STR_FLAGS)?;
    if len > 4096 {
        return None;
    }
    let mut buf = u(mem, s + STR_BUF)?;
    if (flags >> 1) & 3 == 2 {
        // Dependent: an offset into its master's buffer.
        buf += u(mem, u(mem, s + STR_EXTRA)? + STR_BUF)?;
    }
    let wide = flags & 1 == 1;
    let b = read(mem, buf, len * if wide { 2 } else { 1 })?;
    let t = match wide {
        true => String::from_utf16(&b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).ok()?,
        false => b.iter().map(|&c| char::from(c)).collect(),
    };
    t.chars().all(|c| !c.is_control()).then_some(t)
}

/// Whether the game runs on the AIR runtime: its `Adobe AIR.dll` mapped (a game's captive copy
/// or the shared runtime's).
pub fn runs_air(regions: &[crate::helper::Region]) -> bool {
    regions.iter().any(|r| r.path.rsplit(['/', '\\']).next().is_some_and(|n| n.eq_ignore_ascii_case("Adobe AIR.dll")))
}

/// A multiname of the bytecode: a qualified name's namespace (an index into the namespaces)
/// and name, or another kind's name only.
#[derive(Clone, Debug)]
enum Mn {
    Q(u32, u32),
    Name(u32),
    /// `Vector.<T>` and other parameterised types.
    Type,
    None,
}

/// A trait of a class, an instance or a script: a field (var 0, const 6) with its type, a
/// class (4), or a method, getter, setter or function (left out).
#[derive(Clone, Debug)]
struct Trait {
    kind: u8,
    name: u32,
    ty: u32,
}

/// One pool's bytecode (an ABC block), parsed as far as names and declarations go.
pub struct Abc {
    start: u64,
    strings: Vec<String>,
    /// Namespace: kind and name (a package's name, or a private namespace's).
    ns: Vec<(u8, u32)>,
    mn: Vec<Mn>,
    /// Instance, class and script declarations by where they start (Traits point there).
    by_pos: HashMap<u32, Vec<Trait>>,
    /// The instance declarations' names (multinames): package and class of each class.
    classes: Vec<u32>,
    /// Adobe's own pool (the player's API: it declares flash.* classes or `Object`).
    builtin: bool,
}

/// Reads a pool's bytecode from the game's memory as the parser needs it.
struct Cur<'a> {
    mem: &'a Mem,
    at: u64,
    buf: Vec<u8>,
    p: usize,
}

impl Cur<'_> {
    fn byte(&mut self) -> Option<u8> {
        if self.p >= self.buf.len() {
            if self.buf.len() >= MAX_ABC {
                return None;
            }
            let mut more = vec![0u8; 256 << 10];
            let n = self.mem.read_at(&mut more, self.at + self.buf.len() as u64).ok()?;
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&more[..n]);
        }
        self.p += 1;
        Some(self.buf[self.p - 1])
    }

    fn u30(&mut self) -> Option<u32> {
        let mut r: u32 = 0;
        for i in 0..5 {
            let b = self.byte()?;
            r |= u32::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                break;
            }
        }
        Some(r)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        for _ in 0..n {
            self.byte()?;
        }
        Some(())
    }

    fn u30s(&mut self, n: u32) -> Option<()> {
        for _ in 0..n {
            self.u30()?;
        }
        Some(())
    }
}

impl Abc {
    /// The block starting at `start` (its version, 46.16).
    fn parse(mem: &Mem, start: u64) -> Option<Abc> {
        let mut c = Cur { mem, at: start, buf: Vec::new(), p: 4 };
        let n = c.u30()?;
        c.u30s(n.saturating_sub(1))?;
        let n = c.u30()?;
        c.u30s(n.saturating_sub(1))?;
        let n = c.u30()?;
        c.skip(8 * n.saturating_sub(1) as usize)?;
        let n = c.u30()?;
        let mut strings = vec![String::new()];
        for _ in 1..n {
            let len = c.u30()? as usize;
            let mut b = Vec::with_capacity(len);
            for _ in 0..len {
                b.push(c.byte()?);
            }
            strings.push(String::from_utf8_lossy(&b).into_owned());
        }
        let n = c.u30()?;
        let mut ns = vec![(0, 0)];
        for _ in 1..n {
            let k = c.byte()?;
            ns.push((k, c.u30()?));
        }
        let n = c.u30()?;
        for _ in 1..n {
            let k = c.u30()?;
            c.u30s(k)?;
        }
        let n = c.u30()?;
        let mut mn = vec![Mn::None];
        for _ in 1..n {
            let m = match c.byte()? {
                0x07 | 0x0d => Mn::Q(c.u30()?, c.u30()?),
                0x0f | 0x10 => Mn::Name(c.u30()?),
                0x11 | 0x12 => Mn::None,
                0x09 | 0x0e => {
                    let name = c.u30()?;
                    c.u30()?;
                    Mn::Name(name)
                }
                0x1b | 0x1c => {
                    c.u30()?;
                    Mn::None
                }
                0x1d => {
                    c.u30()?;
                    let k = c.u30()?;
                    c.u30s(k)?;
                    Mn::Type
                }
                _ => return None,
            };
            mn.push(m);
        }
        // Methods: their signatures only.
        let n = c.u30()?;
        for _ in 0..n {
            let params = c.u30()?;
            c.u30()?;
            c.u30s(params)?;
            c.u30()?;
            let flags = c.byte()?;
            if flags & 0x08 != 0 {
                for _ in 0..c.u30()? {
                    c.u30()?;
                    c.byte()?;
                }
            }
            if flags & 0x80 != 0 {
                c.u30s(params)?;
            }
        }
        // Metadata.
        let n = c.u30()?;
        for _ in 0..n {
            c.u30()?;
            let k = c.u30()?;
            c.u30s(2 * k)?;
        }
        let n = c.u30()?;
        let mut by_pos = HashMap::new();
        let mut classes = Vec::new();
        for _ in 0..n {
            let pos = c.p as u32;
            let name = c.u30()?;
            c.u30()?;
            if c.byte()? & 0x08 != 0 {
                c.u30()?;
            }
            let k = c.u30()?;
            c.u30s(k)?;
            c.u30()?;
            by_pos.insert(pos, traits(&mut c)?);
            classes.push(name);
        }
        for _ in 0..n {
            let pos = c.p as u32;
            c.u30()?;
            by_pos.insert(pos, traits(&mut c)?);
        }
        let n = c.u30()?;
        for _ in 0..n {
            let pos = c.p as u32;
            c.u30()?;
            by_pos.insert(pos, traits(&mut c)?);
        }
        let mut abc = Abc { start, strings, ns, mn, by_pos, classes, builtin: false };
        abc.builtin = abc.classes.iter().any(|&m| {
            let (pkg, name) = abc.qname(m);
            pkg.starts_with("flash.") || pkg.is_empty() && name == "Object"
        });
        Some(abc)
    }

    fn string(&self, i: u32) -> &str {
        self.strings.get(i as usize).map_or("", String::as_str)
    }

    /// A multiname's name.
    fn name(&self, m: u32) -> &str {
        match self.mn.get(m as usize) {
            Some(Mn::Q(_, n) | Mn::Name(n)) => self.string(*n),
            _ => "",
        }
    }

    /// A qualified name's package (its namespace's name) and name.
    fn qname(&self, m: u32) -> (&str, &str) {
        match self.mn.get(m as usize) {
            Some(Mn::Q(ns, n)) => (self.ns.get(*ns as usize).map_or("", |&(_, s)| self.string(s)), self.string(*n)),
            Some(Mn::Name(n)) => ("", self.string(*n)),
            _ => ("", ""),
        }
    }

    /// How a field of this declared type is stored.
    fn slot_type(&self, m: u32) -> Ty {
        // `Vector.<T>`: a class too (it has no plain name).
        if matches!(self.mn.get(m as usize), Some(Mn::Type)) {
            return Ty::Obj;
        }
        match self.qname(m) {
            ("", "Number") => Ty::F64,
            ("", "int") => Ty::I32,
            ("", "uint") => Ty::U32,
            ("", "Boolean") => Ty::Bool,
            ("", "String") => Ty::Str,
            ("", "Namespace") => Ty::Other,
            ("", "" | "*" | "Object") => Ty::Atom,
            _ if m == 0 => Ty::Atom,
            _ => Ty::Obj,
        }
    }
}

fn traits(c: &mut Cur) -> Option<Vec<Trait>> {
    let n = c.u30()?;
    let mut out = Vec::new();
    for _ in 0..n {
        let name = c.u30()?;
        let kb = c.byte()?;
        let kind = kb & 0x0f;
        match kind {
            0 | 6 => {
                c.u30()?;
                let ty = c.u30()?;
                if c.u30()? != 0 {
                    c.byte()?;
                }
                out.push(Trait { kind, name, ty });
            }
            1..=5 => {
                c.u30()?;
                let x = c.u30()?;
                out.push(Trait { kind, name, ty: x });
            }
            _ => return None,
        }
        if kb & 0x40 != 0 {
            let k = c.u30()?;
            c.u30s(k)?;
        }
    }
    Some(out)
}

/// How a field is stored.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    F64,
    I32,
    U32,
    Bool,
    Str,
    /// A reference to an object of a declared class.
    Obj,
    /// An untyped field (`*`, Object): an atom (a tagged value).
    Atom,
    Other,
}

impl Ty {
    fn bytes(self) -> u64 {
        match self {
            Ty::F64 => 8,
            _ => 4,
        }
    }

    /// The group the VM lays it out in: 32-bit numbers, references, Numbers.
    fn group(self) -> usize {
        match self {
            Ty::I32 | Ty::U32 | Ty::Bool => 0,
            Ty::F64 => 2,
            _ => 1,
        }
    }
}

/// A field of an object or a class, where it is and how it's stored.
#[derive(Clone, Debug)]
struct Slot {
    name: String,
    off: u64,
    ty: Ty,
    /// Declared by a library's class (a Sprite's own fields in a game's class).
    library: bool,
    /// A class (a script's field holding a ClassClosure).
    class: bool,
}

/// What a field or element holds, for listing and walking.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Val {
    /// A number: its address and the helper's value type.
    Num(u64, &'static str),
    Obj(u64),
    Other,
}

/// A class the game has initialised: the global object holding it and where.
#[derive(Clone, Debug)]
struct Class {
    global: u64,
    off: u64,
    library: bool,
}

/// The located VM: its core, the pools found, the domains, and the classes initialised so far.
pub struct Air {
    core: u64,
    env: Mutex<Env>,
    /// What the lists' counts are XORed with (`Env::flash`), from the first Array read.
    key: OnceLock<u64>,
    domains: Mutex<Vec<u64>>,
    pools: Mutex<HashMap<u64, Option<Arc<Abc>>>>,
    layouts: Mutex<HashMap<u64, Arc<Vec<Slot>>>>,
    classes: Mutex<(HashMap<String, Class>, Instant)>,
    /// Flash Player's stage, and when it was last looked for (`on_stage`).
    stage: Mutex<(Option<u64>, Option<Instant>)>,
    /// When the domains were last looked for (a SWF loaded later brings its own).
    domains_at: Mutex<Instant>,
}

fn is_library(name: &str) -> bool {
    LIBRARIES.iter().any(|p| name.starts_with(p))
}

impl Air {
    /// The VM's core and its bytecode pools.
    fn find_pools(heap: &Heap) -> Option<(u64, Vec<u64>)> {
        let mem = heap.mem();
        // Pass 1: Traits, by pointing to themselves among their primary supertypes (the slot
        // for their own depth, after their base's), with a core and a pool.
        let mut found: HashMap<u64, usize> = HashMap::new();
        let mut pools: HashMap<u64, u64> = HashMap::new();
        heap.each_chunk(64, |addr, b, fresh| {
            let word = |o: usize| u64::from(u32::from_le_bytes(b[o..o + 4].try_into().unwrap()));
            for off in (0..fresh.min(b.len().saturating_sub(64))).step_by(8) {
                let t = addr + off as u64;
                let base = word(off + TR_BASE as usize);
                let mut is = false;
                for k in 0..8 {
                    let at = off + (TR_PRIMARY + W * k) as usize;
                    if word(at) == t {
                        is = if k == 0 { base == 0 } else { word(at - 4) == base && base != 0 };
                        break;
                    }
                }
                if !is {
                    continue;
                }
                let core = word(off + TR_CORE as usize);
                let pool = word(off + TR_POOL as usize);
                if core < 0x10000 || core % 4 != 0 || pool < 0x10000 || pool % 4 != 0 {
                    continue;
                }
                *found.entry(core).or_default() += 1;
                pools.insert(pool, core);
            }
        });
        let core = found.into_iter().max_by_key(|&(_, n)| n).filter(|&(_, n)| n >= 50)?.0;
        let pools: Vec<u64> = pools.into_iter().filter(|&(p, c)| c == core && u(mem, p + 4) == Some(core)).map(|(p, _)| p).collect();
        Some((core, pools))
    }

    fn locate(heap: &Heap) -> Option<Air> {
        if heap.width() != 4 {
            return None;
        }
        let mem = heap.mem();
        let (core, pools) = Air::find_pools(heap)?;
        let air = Air {
            core,
            env: Mutex::new(ENVS[0]),
            key: OnceLock::new(),
            stage: Mutex::new((None, None)),
            domains: Mutex::new(Vec::new()),
            pools: Mutex::new(HashMap::new()),
            layouts: Mutex::new(HashMap::new()),
            classes: Mutex::new((HashMap::new(), Instant::now() - Duration::from_secs(60))),
            domains_at: Mutex::new(Instant::now()),
        };
        air.find_domains(heap, &pools);
        if air.domains.lock().unwrap().is_empty() {
            return None;
        }
        air.index(mem);
        // The places worked out must agree with every table the VM has now.
        let classes: Vec<Class> = air.classes.lock().unwrap().0.values().cloned().collect();
        let mut checked = HashSet::new();
        for c in classes {
            for o in [Some(c.global), ptr(mem, c.global + c.off)].into_iter().flatten() {
                let Some(tr) = air.traits_of(mem, o) else { continue };
                if checked.insert(tr) && air.agrees(mem, tr) == Some(false) {
                    return None;
                }
            }
        }
        Some(air)
    }

    /// Pass 2: AbcEnvs (a pool of ours, our core, and a DomainEnv listing itself first among
    /// its bases).
    fn find_domains(&self, heap: &Heap, pools: &[u64]) {
        let mem = heap.mem();
        let at = heap.referrers(pools);
        for env in ENVS {
            let mut out = Vec::new();
            for e in at.iter().map(|at| at - AE_POOL) {
                if u(mem, e + env.core) != Some(self.core) {
                    continue;
                }
                let Some(de) = ptr(mem, e + AE_DOMAINENV) else { continue };
                let n = u(mem, de + env.bases).unwrap_or(0);
                if (1..=64).contains(&n) && u(mem, de + env.bases + W) == Some(de) && !out.contains(&de) {
                    out.push(de);
                }
            }
            if !out.is_empty() {
                *self.env.lock().unwrap() = env;
                *self.domains.lock().unwrap() = out;
                break;
            }
        }
        *self.domains_at.lock().unwrap() = Instant::now();
    }

    /// The pool's bytecode (parsed once).
    fn abc(&self, mem: &Mem, pool: u64) -> Option<Arc<Abc>> {
        if let Some(a) = self.pools.lock().unwrap().get(&pool) {
            return a.clone();
        }
        // The pool points to its block just past the version (46.16, or 47.16).
        let abc = (0..0x100).step_by(4).find_map(|k| {
            let p = u(mem, pool + k)?;
            let v = read(mem, p.checked_sub(4)?, 4)?;
            (v[..] == [16, 0, 46, 0] || v[..] == [16, 0, 47, 0]).then(|| p - 4)
        });
        let abc = abc.and_then(|a| Abc::parse(mem, a)).map(Arc::new);
        self.pools.lock().unwrap().insert(pool, abc.clone());
        abc
    }

    /// An object's Traits, checked: its VTable's Traits belongs to our core, from a pool of it.
    fn traits_of(&self, mem: &Mem, o: u64) -> Option<u64> {
        if !o.is_multiple_of(8) {
            return None;
        }
        let tr = ptr(mem, ptr(mem, o + OBJ_VTABLE)? + VT_TRAITS)?;
        self.is_traits(mem, tr).then_some(tr)
    }

    fn is_traits(&self, mem: &Mem, tr: u64) -> bool {
        u(mem, tr + TR_CORE) == Some(self.core) && ptr(mem, tr + TR_POOL).is_some_and(|p| u(mem, p + 4) == Some(self.core))
    }

    /// A class's name as its Traits has it (`GameSpace`, `Creeper$` for the class itself).
    fn class_name(&self, mem: &Mem, tr: u64) -> Option<String> {
        string(mem, ptr(mem, tr + TR_NAME)?)
    }

    /// The Traits's declaration in its pool's bytecode.
    fn declaration(&self, mem: &Mem, tr: u64) -> Option<(Arc<Abc>, u32)> {
        let abc = self.abc(mem, ptr(mem, tr + TR_POOL)?)?;
        let pos = u(mem, tr + TR_POS)?.checked_sub(abc.start)? as u32;
        abc.by_pos.contains_key(&pos).then_some((abc, pos))
    }

    /// The fields one class declares, where the VM puts them (see the module's notes).
    fn own_slots(&self, mem: &Mem, tr: u64) -> Option<Vec<Slot>> {
        let (abc, pos) = self.declaration(mem, tr)?;
        let decl = &abc.by_pos[&pos];
        let base = ptr(mem, tr + TR_BASE);
        let mut start = u16_at(mem, tr + TR_OFFSETOF_SLOTS)?;
        if start == 0 {
            if let Some(b) = base {
                start = u(mem, b + TR_HASHTABLE).filter(|&h| h != 0).or_else(|| u(mem, b + TR_TOTAL))?;
            }
        }
        let fields: Vec<(&Trait, Ty)> = decl
            .iter()
            .filter_map(|t| match t.kind {
                0 | 6 => Some((t, abc.slot_type(t.ty))),
                4 => Some((t, Ty::Obj)),
                _ => None,
            })
            .collect();
        let count = |g| fields.iter().filter(|(_, ty)| ty.group() == g).count() as u64;
        let mut next = [start, start + 4 * count(0), 0];
        next[2] = next[1] + 4 * count(1);
        if count(2) > 0 {
            next[2] = (next[2] + 7) & !7;
        }
        let library = self.library_class(mem, tr);
        let mut out = Vec::new();
        for (t, ty) in fields {
            let g = ty.group();
            out.push(Slot { name: abc.name(t.name).to_owned(), off: next[g], ty, library, class: t.kind == 4 });
            next[g] += ty.bytes();
        }
        Some(out)
    }

    /// Every field of an object of this class, the most derived class's first (a private field
    /// may share a name with one of a base class: the class's own is the one a path means).
    fn slots(&self, mem: &Mem, tr: u64) -> Option<Arc<Vec<Slot>>> {
        if let Some(s) = self.layouts.lock().unwrap().get(&tr) {
            return Some(s.clone());
        }
        let mut out = Vec::new();
        let mut t = Some(tr);
        let mut depth = 0;
        while let Some(x) = t {
            depth += 1;
            if depth > 64 || !self.is_traits(mem, x) {
                return None;
            }
            out.extend(self.own_slots(mem, x)?);
            t = ptr(mem, x + TR_BASE);
        }
        let out = Arc::new(out);
        self.layouts.lock().unwrap().insert(tr, out.clone());
        Some(out)
    }

    /// A class of Adobe's or a library's (not the game's own).
    fn library_class(&self, mem: &Mem, tr: u64) -> bool {
        self.declaration(mem, tr).is_none_or(|(a, _)| a.builtin) || is_library(&self.package_of(mem, tr).unwrap_or_default())
    }

    /// The package a class is in: its namespace's name.
    fn package_of(&self, mem: &Mem, tr: u64) -> Option<String> {
        // Namespace: {C++ vtable, prefix, uri and type (a String, 3 tag bits)}; Flash Player's has
        // a word more before the uri.
        let uri = if self.env.lock().unwrap().flash { 12 } else { 8 };
        string(mem, u(mem, ptr(mem, tr + TR_NS)? + uri)? & !7)
    }

    /// Whether the VM's own table of this class's field places, where it has one now, says
    /// what `own_slots` works out: Some(false) when a name sits elsewhere.
    fn agrees(&self, mem: &Mem, tr: u64) -> Option<bool> {
        let tb = ptr(mem, ptr(mem, tr + TR_TBREF)?)?;
        let mine = self.own_slots(mem, tr)?;
        // Bindings: {.., quads +4, .., capacity +12}; quads {.., entries +8}: {name, ns, binding,
        // api}, binding = slot << 3 | 2 (var) or 3 (const).
        let ht = ptr(mem, tb + TB_BINDINGS)?;
        let quads = ptr(mem, ht + 4)?;
        let n = u(mem, ht + 12)?.min(1 << 16);
        let slots = u(mem, tb + TB_SLOTS)?.min(1 << 16);
        let mut theirs: HashMap<String, Vec<u64>> = HashMap::new();
        for i in 0..n {
            let q = read(mem, quads + 8 + 16 * i, 16)?;
            let w = |k: usize| u64::from(u32::from_le_bytes(q[k..k + 4].try_into().unwrap()));
            let (name, b) = (w(0), w(8));
            if name == 0 || !(2..=3).contains(&(b & 7)) || b >> 3 >= slots {
                continue;
            }
            let at = u(mem, tb + TB_SLOT0 + 8 * (b >> 3) + 4)? >> 4 << 2;
            theirs.entry(string(mem, name)?).or_default().push(at);
        }
        // The table holds the base classes' names too (a private one may be declared again).
        Some(mine.iter().all(|s| theirs.get(&s.name).is_none_or(|at| at.contains(&s.off))))
    }

    /// The script globals of every domain, and the classes they hold, by qualified name.
    fn index(&self, mem: &Mem) {
        let mut classes = HashMap::new();
        for de in self.domains.lock().unwrap().clone() {
            for g in self.globals(mem, de) {
                let Some(tr) = self.traits_of(mem, g) else { continue };
                if read(mem, tr + TR_POSTYPE, 1).map(|b| b[0]) != Some(POS_SCRIPT) {
                    continue;
                }
                let Some((abc, pos)) = self.declaration(mem, tr) else { continue };
                let Some(slots) = self.own_slots(mem, tr) else { continue };
                let decl = &abc.by_pos[&pos];
                for (t, s) in decl.iter().filter(|t| matches!(t.kind, 0 | 4 | 6)).zip(slots.iter()) {
                    if !s.class {
                        continue;
                    }
                    let (pkg, name) = abc.qname(t.name);
                    let full = if pkg.is_empty() { name.to_owned() } else { format!("{pkg}.{name}") };
                    let library = abc.builtin || is_library(&full);
                    classes.insert(full, Class { global: g, off: s.off, library });
                }
            }
        }
        *self.classes.lock().unwrap() = (classes, Instant::now());
    }

    /// A domain's script globals: its map from script to ScriptEnv (an InlineHashtable of
    /// atom pairs, after one header word), each ScriptEnv's global (null until the script runs).
    fn globals(&self, mem: &Mem, de: u64) -> Vec<u64> {
        let global = self.env.lock().unwrap().global;
        let Some(map) = ptr(mem, de + DE_MAP) else { return Vec::new() };
        let mut out = Vec::new();
        for (key, _, v) in table(mem, map + 4).unwrap_or_default() {
            if key > 7 && v > 7 {
                if let Some(g) = ptr(mem, (v & !7) + global) {
                    out.push(g);
                }
            }
        }
        out
    }

    /// The object holding a class's statics (its ClassClosure), looking again at most every
    /// 2 s when it isn't known (classes are made as their scripts first run), and for new
    /// domains at most every 10 s.
    fn class(&self, heap: &Heap, name: &str) -> Option<u64> {
        let mem = heap.mem();
        let known = |air: &Air| {
            let c = air.classes.lock().unwrap().0.get(name).cloned()?;
            let o = ptr(mem, c.global + c.off)?;
            let tr = air.traits_of(mem, o)?;
            let short = name.rsplit('.').next().unwrap_or(name);
            (air.class_name(mem, tr)? == format!("{short}$")).then_some(o)
        };
        if let Some(o) = known(self) {
            return Some(o);
        }
        if self.classes.lock().unwrap().1.elapsed() < Duration::from_secs(2) {
            return None;
        }
        if self.domains_at.lock().unwrap().elapsed() > Duration::from_secs(10) {
            let pools: Vec<u64> = self.pools.lock().unwrap().keys().copied().collect();
            if !pools.is_empty() {
                self.find_domains(heap, &pools);
            }
        }
        self.index(mem);
        known(self)
    }

    /// A display object's node in the display list, checked: the node has the object too.
    fn node(&self, mem: &Mem, o: u64) -> Option<u64> {
        ptr(mem, o + DISPLAY_NODE).filter(|&n| u(mem, n + NODE_OBJECT) == Some(o))
    }

    /// Flash Player's stage (one per run), looked for again at most every 10 s.
    fn stage(&self, heap: &Heap) -> Option<u64> {
        let mem = heap.mem();
        if !self.env.lock().unwrap().flash {
            return None;
        }
        let mut kept = self.stage.lock().unwrap();
        if let Some(o) = kept.0.filter(|&o| self.node(mem, o).is_some()) {
            return Some(o);
        }
        if kept.1.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return None;
        }
        // From the game's own display objects (by their classes' VTables) up to the top.
        let classes: Vec<Class> = self.classes.lock().unwrap().0.values().filter(|c| !c.library).cloned().collect();
        let vtables: Vec<u64> = classes
            .iter()
            .filter_map(|c| ptr(mem, ptr(mem, ptr(mem, c.global + c.off)? + OBJ_VTABLE)? + VT_INSTANCE))
            .filter(|&vt| ptr(mem, vt + VT_TRAITS).is_some_and(|tr| self.is_display(mem, tr)))
            .collect();
        let mut found: HashSet<u64> = HashSet::new();
        let mut climbed = HashSet::new();
        for o in heap.referrers(&vtables).into_iter().map(|at| at - OBJ_VTABLE) {
            let Some(mut n) = self.node(mem, o) else { continue };
            while climbed.insert(n) {
                match ptr(mem, n + NODE_PARENT) {
                    Some(up) => n = up,
                    None => found.extend(ptr(mem, n + NODE_OBJECT).filter(|&o| self.node(mem, o) == Some(n))),
                }
            }
        }
        found.retain(|&o| self.traits_of(mem, o).and_then(|tr| self.class_name(mem, tr)).as_deref() == Some("Stage"));
        // (Two would leave it open which one the game is on.)
        let stage = found.iter().next().copied().filter(|_| found.len() == 1);
        *kept = (stage, Some(Instant::now()));
        stage
    }

    /// Whether objects of a class can be on the stage.
    fn is_display(&self, mem: &Mem, tr: u64) -> bool {
        let mut t = Some(tr);
        for _ in 0..32 {
            match t {
                Some(x) if self.class_name(mem, x).as_deref() == Some("DisplayObject") => return true,
                Some(x) => t = ptr(mem, x + TR_BASE),
                None => return false,
            }
        }
        false
    }

    /// The game's own display objects near the top of the stage, by their classes from there
    /// (`@Preloader/Main`): a game often keeps everything in its main object and points to it
    /// from nowhere else. One whose class isn't the only one of its kind beside it is left out.
    fn on_stage(&self, heap: &Heap) -> Vec<(String, u64)> {
        let mem = heap.mem();
        let Some(top) = self.stage(heap).and_then(|o| self.node(mem, o)) else { return Vec::new() };
        let mut out = Vec::new();
        let mut level = vec![("@".to_owned(), top)];
        for _ in 0..STAGE_DEPTH {
            let mut below = Vec::new();
            for (path, node) in level {
                let mut beside: Vec<(String, u64, u64, bool)> = Vec::new();
                let mut next = ptr(mem, node + NODE_CHILD);
                let mut seen = HashSet::new();
                while let Some(c) = next.filter(|&c| u(mem, c + NODE_PARENT) == Some(node) && seen.len() < 1000 && seen.insert(c)) {
                    next = ptr(mem, c + NODE_NEXT);
                    let Some(o) = ptr(mem, c + NODE_OBJECT).filter(|&o| self.node(mem, o) == Some(c)) else { continue };
                    let Some(tr) = self.traits_of(mem, o) else { continue };
                    let Some(name) = self.class_name(mem, tr) else { continue };
                    beside.push((name, o, c, self.library_class(mem, tr)));
                }
                for (name, o, c, library) in &beside {
                    if beside.iter().filter(|b| b.0 == *name).count() > 1 {
                        continue;
                    }
                    let p = format!("{path}{}{name}", if path == "@" { "" } else { "/" });
                    if !library {
                        out.push((p.clone(), *o));
                    }
                    below.push((p, *c));
                }
            }
            level = below;
        }
        out
    }

    /// What a field of an object holds.
    fn val(&self, mem: &Mem, o: u64, s: &Slot) -> Val {
        let at = o + s.off;
        match s.ty {
            Ty::F64 => Val::Num(at, "f64"),
            Ty::I32 | Ty::U32 => Val::Num(at, "i32"),
            // A Boolean slot: 4 bytes holding 0 or 1 (an on/off flag).
            Ty::Bool => Val::Num(at, "bit0"),
            Ty::Obj => ptr(mem, at).map_or(Val::Other, Val::Obj),
            Ty::Atom => u(mem, at).map_or(Val::Other, |a| atom(mem, at, a)),
            _ => Val::Other,
        }
    }

    /// The names an object got while running (`{gold: 5}`, `obj[name] = 5`) and what they hold, by
    /// name: a table of {name, value} atoms after its declared fields, where its class allows it.
    fn dynamic(&self, mem: &Mem, o: u64, tr: u64) -> Vec<(String, Val)> {
        let Some(off) = u16_at(mem, tr + TR_HASHTABLE).filter(|&x| x != 0) else { return Vec::new() };
        let mut out: Vec<(String, Val)> = table(mem, o + off)
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _, _)| k & 7 == ATOM_STRING)
            .filter_map(|(k, at, v)| Some((string(mem, k & !7)?, atom(mem, at, v))))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// What one step leads to: a declared field, a name it got while running, or an element.
    fn step(&self, mem: &Mem, o: u64, s: &Step) -> Option<Val> {
        let tr = self.traits_of(mem, o)?;
        match s {
            Step::Field(name) => match field(&self.slots(mem, tr)?, name) {
                Some(f) => Some(self.val(mem, o, f)),
                None => self.dynamic(mem, o, tr).into_iter().find(|(n, _)| n == name).map(|e| e.1),
            },
            Step::Index(i) if self.is_array(mem, tr) => self.elements(mem, o).into_iter().find(|(x, _)| x == i).map(|e| e.1),
            Step::Index(_) => None,
        }
    }

    /// A plain `Object`: nothing but the names it got.
    fn is_plain(&self, mem: &Mem, tr: u64) -> bool {
        self.class_name(mem, tr).as_deref() == Some("Object") && self.declaration(mem, tr).is_some_and(|(a, _)| a.builtin)
    }

    /// Whether the object is of an engine's class, which its game's objects are kept in.
    fn is_engine(&self, mem: &Mem, tr: u64) -> bool {
        self.package_of(mem, tr).is_some_and(|p| ENGINES.iter().any(|e| format!("{p}.").starts_with(e)))
    }

    /// An Array's or a Vector's elements (up to `MAX_ELEMENTS`), by index.
    fn elements(&self, mem: &Mem, a: u64) -> Vec<(u32, Val)> {
        let env = *self.env.lock().unwrap();
        let vector = env.flash && self.traits_of(mem, a).is_some_and(|tr| self.is_vector(mem, tr));
        let (at, len) = if vector { (VEC_LIST, VEC_LEN) } else { (env.list, env.used) };
        let (Some(list), Some(used)) = (ptr(mem, a + at), u(mem, a + len)) else { return Vec::new() };
        if !vector && u(mem, a + env.start) != Some(0) {
            return Vec::new();
        }
        let Some(count) = u(mem, list + 4) else { return Vec::new() };
        let key = if env.flash { *self.key.get_or_init(|| count ^ used) } else { 0 };
        if count ^ key != used {
            return Vec::new();
        }
        let n = used.min(u64::from(MAX_ELEMENTS)) as u32;
        let Some(b) = read(mem, list + 8, 4 * n as usize) else { return Vec::new() };
        b.chunks(4)
            .enumerate()
            .map(|(i, c)| (i as u32, atom(mem, list + 8 + 4 * i as u64, u64::from(u32::from_le_bytes(c.try_into().unwrap())))))
            .filter(|(_, v)| *v != Val::Other)
            .collect()
    }

    /// Whether the object is an Array (Adobe's own `Array`), or a Vector of objects where those
    /// are read.
    fn is_array(&self, mem: &Mem, tr: u64) -> bool {
        self.class_name(mem, tr).as_deref() == Some("Array") && self.declaration(mem, tr).is_some_and(|(a, _)| a.builtin)
            || self.env.lock().unwrap().flash && self.is_vector(mem, tr)
    }

    /// A Vector of objects (`Vector.<battle::Unit>`): the ones of numbers keep them raw.
    fn is_vector(&self, mem: &Mem, tr: u64) -> bool {
        let name = self.class_name(mem, tr).unwrap_or_default();
        name.starts_with("Vector.<") && name.ends_with('>') && !["Vector.<int>", "Vector.<uint>", "Vector.<Number>"].contains(&name.as_str())
    }
}

static FOUND: Mutex<Option<(u32, Option<Arc<Air>>, Instant)>> = Mutex::new(None);

/// The located VM of the game attached to, per pid; a failed search is tried again after
/// `RETRY`.
pub fn shared(heap: &Heap) -> Option<Arc<Air>> {
    const RETRY: Duration = Duration::from_secs(10);
    let mut found = FOUND.lock().unwrap();
    if let Some((p, air, at)) = found.as_ref() {
        if *p == heap.pid && (air.is_some() || at.elapsed() < RETRY) {
            return air.clone();
        }
    }
    let air = Air::locate(heap).map(Arc::new);
    *found = Some((heap.pid, air.clone(), Instant::now()));
    air
}

/// The last part of a class name: `com.wbwar.creeper.GameSpace` -> `GameSpace`, and of a place
/// on the stage: `@Preloader/Main` -> `Main`.
fn short_name(class: &str) -> &str {
    match class.strip_prefix('@') {
        Some(stage) => stage.rsplit('/').next().unwrap_or(stage),
        None => class.rsplit('.').next().unwrap_or(class),
    }
}

/// A name with what a path's text can't hold as `%20` (a maker may name a value "Coins Won").
fn encode(name: &str) -> String {
    let mut t = String::new();
    for c in name.chars() {
        match c {
            '.' | '[' | ']' | '%' | '#' => t += &format!("%{:02X}", c as u32),
            _ if c.is_whitespace() || c.is_control() => c.to_string().bytes().for_each(|b| t += &format!("%{b:02X}")),
            _ => t.push(c),
        }
    }
    t
}

fn decode(text: &str) -> String {
    let (b, mut out, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// One step of a path: a field by name, or an Array's element.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Field(String),
    Index(u32),
}

/// A saved path from a class's static field to a number.
#[derive(Clone, Debug, PartialEq)]
pub struct AirPath {
    /// The class, with its package (`com.wbwar.creeper.Creeper`), or an object on the stage
    /// (`@Preloader/Main`, `Air::on_stage`).
    class: String,
    steps: Vec<Step>,
}

impl AirPath {
    /// "air:<package.Class>#<static>[.<field>|[i]]...", or from the stage
    /// "air:@<Class>[/<Class>]...#<field>...".
    pub fn parse(text: &str) -> Option<AirPath> {
        let (class, rest) = text.strip_prefix("air:")?.split_once('#')?;
        if class.is_empty() || class.contains([' ', '[', ']']) {
            return None;
        }
        let mut steps = Vec::new();
        for part in rest.split('.') {
            let (name, idx) = part.split_once('[').map_or((part, None), |(n, i)| (n, Some(i)));
            if name.is_empty() {
                return None;
            }
            steps.push(Step::Field(decode(name)));
            if let Some(idx) = idx {
                for i in idx.split('[') {
                    steps.push(Step::Index(i.strip_suffix(']')?.parse().ok()?));
                }
            }
        }
        Some(AirPath { class: class.to_owned(), steps })
    }

    pub fn text(&self) -> String {
        format!("air:{}#{}", self.class, self.fields_text())
    }

    fn fields_text(&self) -> String {
        self.join(encode)
    }

    fn join(&self, name: impl Fn(&str) -> String) -> String {
        let mut t = String::new();
        for s in &self.steps {
            match s {
                Step::Field(n) if t.is_empty() => t += &name(n),
                Step::Field(n) => t += &format!(".{}", name(n)),
                Step::Index(i) => t += &format!("[{i}]"),
            }
        }
        t
    }

    /// As the list shows it: the class's short name and the fields (`Creeper.instance.gameScreen`).
    fn shown(&self) -> String {
        match self.steps.is_empty() {
            true => short_name(&self.class).to_owned(),
            false => format!("{}.{}", short_name(&self.class), self.join(str::to_owned)),
        }
    }

    pub fn describe(&self) -> String {
        format!("{} in the game's ActionScript objects", self.shown())
    }

    fn then(&self, s: Step) -> AirPath {
        let mut p = self.clone();
        p.steps.push(s);
        p
    }

    /// The path up to its first player-like field, if it goes through one.
    fn player_part(&self) -> Option<AirPath> {
        let i = self.steps.iter().position(|s| matches!(s, Step::Field(n) if the_player(n)))?;
        Some(AirPath { class: self.class.clone(), steps: self.steps[..=i].to_vec() })
    }

    /// Whether the path goes through how something looks or sounds, or the game's menus and
    /// panels (`controlPanel.stashViewer.bar`): listed, not among the player's own numbers.
    fn presentation(&self) -> bool {
        self.steps.iter().any(|s| matches!(s, Step::Field(n) if presentation(n)))
    }

    /// Whether the path goes through a table of the game's own named values (`GAME_TABLES`).
    fn game_table(&self) -> bool {
        GAME_TABLES.iter().any(|(class, fields)| {
            self.class == *class && self.steps.len() >= fields.len() && fields.iter().zip(&self.steps).all(|(f, s)| matches!(s, Step::Field(n) if n == f))
        })
    }

    fn last_field(&self) -> Option<&str> {
        self.steps.iter().rev().find_map(|s| match s {
            Step::Field(n) => Some(n.as_str()),
            _ => None,
        })
    }
}

/// A name's words, lowercase (`stashViewer` -> stash, viewer; `HEALTH_BAR` -> health, bar).
fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            prev_lower = false;
            out.push(String::new());
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower || out.is_empty() {
            out.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase();
        out.last_mut().unwrap().push(c.to_ascii_lowercase());
    }
    out.retain(|w| !w.is_empty());
    out
}

fn presentation(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "sprite", "bitmap", "image", "img", "shape", "graphics", "sound", "channel", "music", "texture", "matrix", "filter", "font", "text", "label",
        "button", "btn", "dialog", "panel", "menu", "tooltip", "viewer", "legend", "indicator", "bar", "icon", "cursor", "tween", "layer", "camera",
        "particle", "anim", "animation", "frame", "transform", "rect", "point", "display", "hud", "mc", "clip", "skin", "style", "parent", "stage",
    ];
    words(name).iter().any(|w| {
        let w = w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w);
        WORDS.contains(&w)
    })
}

/// Whether a field or class is the player itself: its whole name is one (`player`, `hero`).
fn the_player(name: &str) -> bool {
    let n: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    ["player", "hero", "localplayer", "theplayer", "mainplayer", "playerchar", "playercharacter", "character", "maincharacter", "avatar", "protagonist", "ship", "playership"]
        .contains(&n.as_str())
}

/// Constants by convention (`BASE_COST`, `WIDTH`): not the player's numbers.
fn constant(name: &str) -> bool {
    name.len() > 1 && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') && name.chars().any(|c| c.is_ascii_uppercase())
}

/// The class the path starts from (its ClassClosure), or the object on the stage.
pub fn find_roots(heap: &Heap, path: &AirPath) -> Vec<u64> {
    let Some(air) = shared(heap) else { return Vec::new() };
    if path.class.starts_with('@') {
        return air.on_stage(heap).into_iter().filter(|(p, _)| *p == path.class).map(|(_, o)| o).collect();
    }
    air.class(heap, &path.class).into_iter().collect()
}

/// Where the path leads from its class now: the number's address, every object along it
/// checked.
pub fn walk(heap: &Heap, roots: &[u64], path: &AirPath) -> Vec<u64> {
    let Some(air) = shared(heap) else { return Vec::new() };
    roots.iter().filter_map(|&c| follow(&air, heap.mem(), c, path)).collect()
}

/// The first field by that name (the most derived class's).
fn field<'a>(slots: &'a [Slot], name: &str) -> Option<&'a Slot> {
    slots.iter().find(|s| s.name == name)
}

fn follow(air: &Air, mem: &Mem, closure: u64, path: &AirPath) -> Option<u64> {
    let tr = air.traits_of(mem, closure)?;
    let (short, name) = (short_name(&path.class), air.class_name(mem, tr)?);
    let right = match path.class.starts_with('@') {
        true => name == short && air.node(mem, closure).is_some_and(|n| ptr(mem, n + NODE_PARENT).is_some()),
        false => name.strip_suffix('$') == Some(short),
    };
    if !right {
        return None;
    }
    let mut cur = Val::Obj(closure);
    for s in &path.steps {
        let Val::Obj(o) = cur else { return None };
        cur = air.step(mem, o, s)?;
    }
    match cur {
        Val::Num(at, _) => Some(at),
        _ => None,
    }
}

/// A class's statics or an object whose numbers are listed.
struct Group {
    path: AirPath,
    class: String,
    statics: bool,
    /// An engine's own object (`ENGINES`).
    engine: bool,
    numbers: Vec<(String, u64, &'static str, AirPath)>,
}

/// Every number reachable from the game's classes' static fields (libraries' classes left out;
/// Arrays looked through), breadth first, paths through a player-like field first, so each
/// object is named by its shortest path.
fn groups(heap: &Heap) -> Option<Vec<Group>> {
    let air = shared(heap)?;
    let mem = heap.mem();
    air.index(mem);
    let mut classes: Vec<(String, Class)> = air.classes.lock().unwrap().0.iter().filter(|(_, c)| !c.library).map(|(n, c)| (n.clone(), c.clone())).collect();
    classes.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    let mut queues: [VecDeque<(u64, AirPath, usize, bool)>; 2] = [VecDeque::new(), VecDeque::new()];
    let queue_of = |p: &AirPath| usize::from(p.player_part().is_none() && !p.game_table());
    let mut seen: HashSet<u64> = HashSet::new();
    for (name, c) in classes {
        let Some(closure) = ptr(mem, c.global + c.off) else { continue };
        let Some(tr) = air.traits_of(mem, closure) else { continue };
        let Some(slots) = air.slots(mem, tr) else { continue };
        let root = AirPath { class: name.clone(), steps: Vec::new() };
        let engine = ENGINES.iter().any(|e| name.starts_with(e));
        let mut g = Group { path: root.clone(), class: name.clone(), statics: true, engine, numbers: Vec::new() };
        for s in slots.iter().filter(|s| !s.library) {
            let p = root.then(Step::Field(s.name.clone()));
            match air.val(mem, closure, s) {
                Val::Num(at, kind) => g.numbers.push((s.name.clone(), at, kind, p)),
                Val::Obj(o) => queues[queue_of(&p)].push_back((o, p, 1, engine)),
                Val::Other => {}
            }
        }
        if !g.numbers.is_empty() {
            out.push(g);
        }
    }
    for (name, o) in air.on_stage(heap) {
        let p = AirPath { class: name, steps: Vec::new() };
        queues[queue_of(&p)].push_back((o, p, 1, false));
    }
    let mut visited = 0;
    let mut listed = 0;
    // Numbers in Arrays, and in plain objects.
    let mut apart = [0usize; 2];
    while let Some((o, path, depth, held)) = queues[0].pop_front().or_else(|| queues[1].pop_front()) {
        if !seen.insert(o) {
            continue;
        }
        visited += 1;
        if visited > MAX_VISITED || listed > MAX_LISTED {
            break;
        }
        let Some(tr) = air.traits_of(mem, o) else { continue };
        let Some(class) = air.class_name(mem, tr) else { continue };
        // A list or a table belongs to what holds it.
        let array = air.is_array(mem, tr);
        let plain = !array && air.is_plain(mem, tr);
        let engine = if array || plain { held } else { air.is_engine(mem, tr) };
        let mut g = Group { path: path.clone(), class: class.clone(), statics: false, engine, numbers: Vec::new() };
        let mut refs: Vec<(Step, u64)> = Vec::new();
        let mut found: Vec<(String, Step, Val)> = Vec::new();
        if array {
            found.extend(air.elements(mem, o).into_iter().map(|(i, v)| (format!("[{i}]"), Step::Index(i), v)));
        } else if let Some(slots) = air.slots(mem, tr) {
            // A library's object (a Sprite, a Timer): neither listed nor looked into.
            if air.library_class(mem, tr) && !plain {
                continue;
            }
            found.extend(slots.iter().filter(|s| !s.library).map(|s| (s.name.clone(), Step::Field(s.name.clone()), air.val(mem, o, s))));
            found.extend(air.dynamic(mem, o, tr).into_iter().map(|(n, v)| (n.clone(), Step::Field(n), v)));
        }
        for (label, s, v) in found {
            match v {
                Val::Num(at, kind) => g.numbers.push((label, at, kind, path.then(s))),
                Val::Obj(x) => refs.push((s, x)),
                Val::Other => {}
            }
        }
        // Lists and tables of plain numbers (a level's tiles, language codes) have room of their
        // own: they don't push out the fields of the game's objects.
        let aside = (array || plain) && !path.game_table();
        if aside {
            let used = &mut apart[usize::from(plain)];
            if *used + g.numbers.len() > MAX_LISTED / 4 {
                g.numbers.clear();
            }
            *used += g.numbers.len();
        }
        if depth < MAX_DEPTH {
            for (s, x) in refs {
                if !seen.contains(&x) {
                    let p = path.then(s);
                    queues[queue_of(&p)].push_back((x, p, depth + 1, engine));
                }
            }
        }
        if !g.numbers.is_empty() {
            listed += if aside { 0 } else { g.numbers.len() };
            out.push(g);
        }
    }
    Some(out)
}

/// The Browse tab's list for an AIR game: the game's classes' statics and the objects they lead
/// to; the player's object (a player-like field or class) first, then the game's objects with
/// player-like numbers (`gameSpace.energyConsumed`: strategy games have no player object), the
/// rest under Show Everything.
pub fn player(heap: &Heap) -> Option<Vec<ListedObject>> {
    let groups = groups(heap)?;
    let named = |n: &str| player_like(n) && !constant(n);
    let mut out: Vec<((bool, bool, usize), ListedObject)> = groups
        .into_iter()
        .map(|g| {
            let hits = g.numbers.iter().filter(|n| named(&n.0)).count();
            let near = g.path.steps.len() <= 2;
            let shown = short_name(&g.class).to_owned();
            let player = (g.path.last_field().is_some_and(the_player) || !g.statics && the_player(&shown)) && !g.path.presentation();
            let owner = g.path.player_part().filter(|p| !player && *p != g.path && !g.path.presentation()).map(|p| p.shown());
            // The table itself, before the lists in it.
            let table = g.path.game_table();
            let main = table || !g.engine && (player || owner.is_some() || !g.path.presentation() && hits > 0);
            let o = ListedObject {
                name: g.path.shown(),
                class: shown,
                role: if player { "character" } else if owner.is_some() { "part" } else { "game" },
                owner,
                more: !main,
                fields: g.numbers.into_iter().map(|(label, addr, kind, _)| Listed { label, addr, kind }).collect(),
            };
            ((table, near, hits), o)
        })
        .collect();
    // The game's objects near a static (two steps at most) first, the most player-like numbers
    // first among them: CW1's `GameSpace.instance` (six energy numbers) before the path
    // finder's `Graph.tentative_g_score` and the units further down.
    out.sort_by_key(|((table, near, hits), o)| (o.more, !table, o.role != "character", o.role == "game", !near, std::cmp::Reverse(*hits)));
    Some(out.into_iter().map(|(_, o)| o).collect())
}

/// Whether the VM runs a game's own classes: Flash's player has one in any case, for its
/// own, also when the movie is ActionScript 1 or 2.
pub fn has_game(heap: &Heap) -> bool {
    let Some(air) = shared(heap) else { return false };
    air.index(heap.mem());
    let found = air.classes.lock().unwrap().0.values().any(|c| !c.library);
    found
}

/// The path to a number the list has, checked by following it the way a restart does.
pub fn discover(heap: &Heap, target: u64) -> Option<(AirPath, Vec<u64>)> {
    let path = groups(heap)?.into_iter().flat_map(|g| g.numbers).find(|n| n.1 == target)?.3;
    // A scrambled name may hold anything: it has to read back from a saved line as it was.
    if path.text().contains(char::is_whitespace) || AirPath::parse(&path.text()).as_ref() != Some(&path) {
        return None;
    }
    let leads = walk(heap, &find_roots(heap, &path), &path);
    leads.contains(&target).then_some((path, leads))
}

/// airdump [class[#path]]: what was found (the core, domains, pools, classes), or a class's
/// statics, or the object at a path, field by field.
pub fn diagnose(heap: &Heap, at: &str) -> Vec<String> {
    let t = Instant::now();
    let mem = heap.mem();
    let Some(air) = shared(heap) else { return vec!["no ActionScript 3 VM found (read: 32-bit AIR runtimes, and Flash in Adobe's player 32)".into()] };
    air.index(mem);
    let n = air.classes.lock().unwrap().0.len();
    let pools = air.pools.lock().unwrap().values().filter(|a| a.is_some()).count();
    let mut out = vec![format!("core {:#x}, {} domains, {pools} pools read, {n} classes ({} ms)", air.core, air.domains.lock().unwrap().len(), t.elapsed().as_millis())];
    if at.is_empty() {
        let mut names: Vec<String> = air.classes.lock().unwrap().0.iter().filter(|(_, c)| !c.library).map(|(n, _)| n.clone()).collect();
        names.sort();
        out.extend(names.into_iter().map(|n| format!("class {n}")));
        out.extend(air.stage(heap).map(|o| format!("stage {o:#x}")));
        out.extend(air.on_stage(heap).into_iter().map(|(p, o)| format!("on stage {p} {o:#x}")));
        return out;
    }
    let (class, rest) = at.split_once('#').unwrap_or((at, ""));
    let Some(mut o) = find_roots(heap, &AirPath { class: class.to_owned(), steps: Vec::new() }).first().copied() else { return vec![format!("{class}: not initialised")] };
    if !rest.is_empty() {
        let Some(p) = AirPath::parse(&format!("air:{class}#{rest}")) else { return vec![format!("{at}: not a path")] };
        for s in &p.steps {
            let Some(Val::Obj(x)) = air.step(mem, o, s) else { return vec![format!("{at}: no object there")] };
            o = x;
        }
    }
    let Some(tr) = air.traits_of(mem, o) else { return vec![format!("{o:#x}: not an object")] };
    out.push(format!("package {:?}, an engine's: {}", air.package_of(mem, tr), air.is_engine(mem, tr)));
    out.push(format!("{o:#x} {} (agrees with the VM's table: {:?})", air.class_name(mem, tr).unwrap_or_default(), air.agrees(mem, tr)));
    let shown = |v: Val| match v {
        Val::Num(a, "f64") => read(mem, a, 8).map(|b| f64::from_le_bytes(b.try_into().unwrap()).to_string()).unwrap_or_default(),
        Val::Num(a, "as3") => read_slot(mem, a).map(|v| v.to_string()).unwrap_or_default(),
        Val::Num(a, "as3bool") => read_bool(mem, a).map(|v| v.to_string()).unwrap_or_default(),
        Val::Num(a, _) => u(mem, a).map(|v| (v as u32 as i32).to_string()).unwrap_or_default(),
        Val::Obj(x) => format!("{x:#x} {}", air.traits_of(mem, x).and_then(|t| air.class_name(mem, t)).unwrap_or_default()),
        Val::Other => String::new(),
    };
    for s in air.slots(mem, tr).map(|s| s.to_vec()).unwrap_or_default() {
        out.push(format!("{}{} {:?} +{:#x} {}", if s.library { "(library) " } else { "" }, s.name, s.ty, s.off, shown(air.val(mem, o, &s))));
    }
    out.extend(air.dynamic(mem, o, tr).into_iter().map(|(n, v)| format!("{n:?} {}", shown(v))));
    if air.is_array(mem, tr) {
        out.extend(air.elements(mem, o).into_iter().map(|(i, v)| format!("[{i}] {}", shown(v))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_read_back() {
        for text in ["air:com.wbwar.creeper.Creeper#instance.gameScreen.gameSpace.stash", "air:Main#game.units[3].hp", "air:G#grid[1][2]", "air:@Preloader/Main#_-5f._-Ld[0].player._-Fe", "air:com.stencyl.Engine#engine.gameAttributes.h.Coins%20Won%2E[2]"] {
            assert_eq!(AirPath::parse(text).unwrap().text(), text, "{text}");
        }
        let p = AirPath::parse("air:a.b.Game#hero.items[3].hp").unwrap();
        assert_eq!(p.class, "a.b.Game");
        assert_eq!(p.steps, vec![Step::Field("hero".into()), Step::Field("items".into()), Step::Index(3), Step::Field("hp".into())]);
        assert_eq!(p.shown(), "Game.hero.items[3].hp");
        assert_eq!(p.player_part().unwrap().shown(), "Game.hero");
        let p = AirPath::parse("air:@Preloader/Main#screens[0].player.gold").unwrap();
        assert_eq!(p.class, "@Preloader/Main");
        assert_eq!(p.shown(), "Main.screens[0].player.gold");
        let p = AirPath::parse("air:com.stencyl.Engine#engine.gameAttributes.h.Coins%20Won").unwrap();
        assert_eq!(p.shown(), "Engine.engine.gameAttributes.h.Coins Won");
        assert!(p.game_table());
        assert_eq!(decode("50%_off"), "50%_off");
        assert!(AirPath::parse("air:Game").is_none());
        assert!(AirPath::parse("air:#x").is_none());
        assert!(AirPath::parse("air:G#a..b").is_none());
        assert!(AirPath::parse("air:G#a[x]").is_none());
    }

    #[test]
    fn whole_numbers_as_atoms() {
        assert_eq!(whole(15.0), Some(126));
        assert_eq!(whole(-1.0), Some(0xffff_fffe));
        assert_eq!(whole(0.5), None);
        assert_eq!(whole(MOST), Some(0x7fff_fffe));
        assert_eq!(whole(MOST + 1.0), None);
    }

    #[test]
    fn presentation_words() {
        assert!(presentation("stashViewer"));
        assert!(presentation("controlPanel"));
        assert!(presentation("healthBar"));
        assert!(!presentation("barrel"));
        assert!(!presentation("direction"));
        assert!(!presentation("gameSpace"));
        assert!(!presentation("gameScreen"));
    }

    #[test]
    fn bytecode_names_and_types() {
        // A tiny pool: strings "", "Number", "hp", "com.x"; namespaces: package "" and "com.x";
        // multinames: Number, hp, com.x::Thing.
        let mut abc = Abc {
            start: 0,
            strings: vec!["".into(), "Number".into(), "hp".into(), "com.x".into(), "Thing".into(), "int".into()],
            ns: vec![(0, 0), (0x16, 0), (0x16, 3)],
            mn: vec![Mn::None, Mn::Q(1, 1), Mn::Q(1, 2), Mn::Q(2, 4), Mn::Q(1, 5)],
            by_pos: HashMap::new(),
            classes: vec![3],
            builtin: false,
        };
        assert_eq!(abc.slot_type(1), Ty::F64);
        assert_eq!(abc.slot_type(4), Ty::I32);
        assert_eq!(abc.slot_type(3), Ty::Obj);
        assert_eq!(abc.slot_type(0), Ty::Atom);
        assert_eq!(abc.qname(3), ("com.x", "Thing"));
        abc.builtin = true;
        assert_eq!(abc.name(2), "hp");
    }
}
