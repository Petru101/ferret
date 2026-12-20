// Unity paths (Mono and IL2CPP): a field of the live objects of a class, found by the class's
// name. A Mono object starts with a pointer to its vtable, whose first word is its class; an
// IL2CPP object starts with its class. A class holds its name, namespace, parent and fields
// (name and offset, from the object's start).
// A checkpoint in ULTRAKILL makes a new player object (NewMovement) and leaves the old one
// readable: named and pointer paths kept leading to the old one. Unity objects carry
// m_CachedPtr (their native object), null once destroyed: those are skipped.
//
// Text: `mono:NewMovement.hp`, `mono:Some.Namespace::Class.field`, `il2cpp:CommandBase._ammo`.
// A class with many objects (Terraria keeps 256 Players, one per multiplayer slot) is reached
// through a static field instead (Mono only): `mono:Terraria::Main.player[0].statLife` = slot 0
// of the array in Main's static field `player`, its field `statLife`; `mono:Game.instance.gold`
// without a slot. Mono keeps a class's static fields in a block its vtable points to.

use crate::mem::Mem;
use std::sync::Mutex;

use crate::names::Heap;

/// How far before a value its object may start.
const MAX_OBJECT: u64 = 0x4000;
/// Fields a class may declare at most (beyond: not a class).
const MAX_FIELDS: u64 = 4096;
/// FIELD_ATTRIBUTE_STATIC and _LITERAL: kept elsewhere than in the object.
const NOT_IN_OBJECT: u16 = 0x10 | 0x40;
/// Live objects of a class a path may be found through: the player and its prefab (Unity's
/// template for the next one, as live as the player; ULTRAKILL has both). More: they're many
/// things, like enemies, and a write would reach them all.
const MAX_PLACES: usize = 2;
/// How far into a Unity native object its pointer back to the managed one is.
const NATIVE_BACK: u64 = 0x80;
/// How far into a vtable its pointer to the class's static data may be (after the method
/// slots; +0xe0 for Terraria's Main).
const MAX_VTABLE: u64 = 0x2000;
/// How big a class's static data may be (Terraria's Main: `player` at +0xf98).
const MAX_STATIC_DATA: u64 = 0x10000;
/// How far into an array a slot holding the object is looked for.
const MAX_SLOT: u64 = 4096;
/// Elements of an array looked through for the one a path picks by a field.
const MAX_ELEMENTS: u64 = 1 << 16;
/// Up to how many steps from a static field to the value's object (Terraria's wood:
/// `Main.player[0].inventory[type=9]`, two).
const MAX_STEPS: usize = 3;
/// Places followed up at each level of the search for a static path.
const MAX_NODES: usize = 64;
/// Whole-number fields that name what an array's element is, tried in turn to pick it.
const NAMING_FIELDS: [&str; 6] = ["type", "id", "Id", "ID", "itemId", "netID"];
/// MonoTypeEnum: a 4-byte int, a class, a single-dimension array.
const TYPE_I4: u8 = 0x08;
const TYPE_CLASS: u8 = 0x12;
const TYPE_VALUETYPE: u8 = 0x11;
const TYPE_I8: u8 = 0x0a;
const TYPE_U8: u8 = 0x0b;
/// A generic class with its type arguments (`Dictionary<K, V>`).
const TYPE_GENERICINST: u8 = 0x15;
/// The most entries of a Dictionary listed.
const MAX_DICT: u64 = 256;
const TYPE_SZARRAY: u8 = 0x1d;
const TYPE_STRING: u8 = 0x0e;
/// The longest text key of a Dictionary taken for a name (UTF-16 units).
const MAX_KEY: usize = 64;

/// How the game runs its C#: Mono's runtime, or IL2CPP's (compiled to native code in
/// GameAssembly; class names in the read-only global-metadata.dat).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Runtime {
    Mono,
    Il2cpp,
}

impl Runtime {
    fn prefix(self) -> &'static str {
        match self {
            Runtime::Mono => "mono:",
            Runtime::Il2cpp => "il2cpp:",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonoPath {
    pub runtime: Runtime,
    pub namespace: String,
    pub class: String,
    /// Steps from a static field of the class down to the object (Mono only; none: the
    /// class's own objects): `field` is then a field of that object.
    pub via: Vec<Step>,
    pub field: String,
}

/// One step down to the value's object: a field, and when it holds an array, which element:
/// the n-th, or the one whose whole-number field holds a number (an item by its type,
/// wherever the player moves it).
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub field: String,
    pub pick: Option<Pick>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    At(u64),
    Where(String, i64),
}

impl Step {
    fn parse(text: &str) -> Option<Self> {
        let (field, pick) = match text.strip_suffix(']').and_then(|t| t.split_once('[')) {
            Some((f, p)) => (
                f,
                Some(match p.split_once('=') {
                    Some((k, v)) if ident(k) => Pick::Where(k.into(), v.parse().ok()?),
                    Some(_) => return None,
                    None => Pick::At(p.parse().ok()?),
                }),
            ),
            None => (text, None),
        };
        ident(field).then(|| Step { field: field.into(), pick })
    }

    fn text(&self) -> String {
        match &self.pick {
            Some(Pick::At(n)) => format!("{}[{n}]", self.field),
            Some(Pick::Where(f, v)) => format!("{}[{f}={v}]", self.field),
            None => self.field.clone(),
        }
    }
}

/// A Dictionary's key: a whole number (an int or an enum), or text.
#[derive(Clone, Debug, PartialEq)]
enum Key {
    Int(i64),
    Text(String),
}

impl Key {
    /// As a path writes it: `3`, or `"Kills%20Total"` (the text as `python::encode` writes
    /// names: a path is split at its dots).
    fn text(&self) -> String {
        match self {
            Key::Int(n) => n.to_string(),
            Key::Text(t) => format!("\"{}\"", crate::python::encode(t)),
        }
    }

    /// As the list shows it.
    fn shown(&self) -> String {
        match self {
            Key::Int(n) => n.to_string(),
            Key::Text(t) => format!("\"{t}\""),
        }
    }

    fn parse(text: &str) -> Option<Key> {
        match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            Some(t) => crate::python::decode(t).map(Key::Text),
            None => text.parse().ok().map(Key::Int),
        }
    }
}

/// A path's last field, and the key when it names a Dictionary's value: "_amounts[3]",
/// "stats[\"gold\"]".
fn keyed(field: &str) -> (&str, Option<Key>) {
    match field.strip_suffix(']').and_then(|f| f.split_once('[')) {
        Some((f, k)) => match Key::parse(k) {
            Some(k) => (f, Some(k)),
            None => (field, None),
        },
        None => (field, None),
    }
}

fn ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_<>`$".contains(c))
}

impl MonoPath {
    pub fn parse(text: &str) -> Option<Self> {
        let runtime = [Runtime::Mono, Runtime::Il2cpp].into_iter().find(|r| text.starts_with(r.prefix()))?;
        let rest = &text[runtime.prefix().len()..];
        let (namespace, rest) = rest.rsplit_once("::").unwrap_or(("", rest));
        let parts: Vec<&str> = rest.split('.').collect();
        let (&class, rest) = parts.split_first()?;
        let (&field, steps) = rest.split_last()?;
        let via = steps.iter().map(|s| Step::parse(s)).collect::<Option<Vec<_>>>()?;
        let ns_ok = namespace.is_empty() || namespace.split('.').all(ident);
        let runtime_ok = via.is_empty() || runtime == Runtime::Mono;
        (ns_ok && runtime_ok && ident(class) && field.split('/').all(|f| ident(keyed(f).0))).then(|| MonoPath { runtime, namespace: namespace.into(), class: class.into(), via, field: field.into() })
    }

    /// The class and the steps after it: "Main.player[0].inventory[type=9]".
    fn from(&self) -> String {
        std::iter::once(self.class.clone()).chain(self.via.iter().map(Step::text)).collect::<Vec<_>>().join(".")
    }

    pub fn text(&self) -> String {
        let pre = self.runtime.prefix();
        match self.namespace.as_str() {
            "" => format!("{pre}{}.{}", self.from(), self.field),
            ns => format!("{pre}{ns}::{}.{}", self.from(), self.field),
        }
    }

    pub fn describe(&self) -> String {
        format!("{} of {}", self.field, self.from())
    }

    /// Whether a step picks an element of a List<T> (its `_items` array) by its slot: the slot
    /// moves when the game removes an earlier element (Valheim: a stack used up), unlike a
    /// fixed array's (Terraria's `player[0]`).
    pub fn picks_list_slot(&self) -> bool {
        self.via.iter().any(|s| s.field == "_items" && matches!(s.pick, Some(Pick::At(_))))
    }
}

/// Where a class keeps its name (namespace right after), parent, fields and a pointer to
/// itself, and how a field is laid out, found on the game.
#[derive(Clone, Copy)]
struct Layout {
    runtime: Runtime,
    w: u64,
    name: u64,
    parent: Option<u64>,
    fields: u64,
    /// Mono: 0 (element_class); IL2CPP: `klass` (+0x78 on Creeper World 4).
    this: u64,
    /// In a field: its name and its type (the offset is at 3 words in both).
    field_name: u64,
    field_type: u64,
    field_size: u64,
}

static LAYOUT: Mutex<Option<(u32, Layout)>> = Mutex::new(None);
/// The vtables of classes searched for this run: (pid, namespace::class, the classes (Mono's;
/// `vtable_referrers`), vtables).
#[allow(clippy::type_complexity)]
static VTABLES: Mutex<Vec<(u32, String, Vec<u64>, Vec<u64>)>> = Mutex::new(Vec::new());
/// Classes whose static data was found this run: (pid, class, its static data).
static STATICS: Mutex<Vec<(u32, u64, u64)>> = Mutex::new(Vec::new());
/// Static paths found this run (field left empty): the next value of the same object (mana
/// after life) is tried there first, in a moment instead of three passes over memory.
static FOUND: Mutex<Vec<(u32, u64, u64, MonoPath)>> = Mutex::new(Vec::new());
/// Live objects found for a class lately: (pid, namespace::class, objects, when). Saving a
/// value finds its class's objects, and following the new path a moment later (the Values tab
/// right after a save) found them again: another pass over memory, 20 s on Particle Fleet's
/// 1.6 GB under Windows, while the new value stayed off the list. Reused while young and live.
static RECENT: Mutex<Vec<(u32, String, Vec<u64>, std::time::Instant)>> = Mutex::new(Vec::new());
const RECENT_FOR: std::time::Duration = std::time::Duration::from_secs(15);
/// How long no objects at all counts: shorter than `NAMED_REFIND`, or the objects of a level
/// that just started would wait for a later search.
const NONE_FOR: std::time::Duration = std::time::Duration::from_secs(3);
/// Held while searching. Particle Fleet's gems and omni, two fields of one class, each searched
/// from the limiter's threads and from the Values tab: up to four passes over memory every
/// 10 s in a menu, where the class has no objects, two or more at once. The ones waiting here
/// find the first one's result in `RECENT`.
static SEARCHING: Mutex<()> = Mutex::new(());

/// Fields looked up this run (a walk runs 4 times a second for a limit; Terraria's Main
/// declares 1178 fields): (pid, class, name, static) -> offset and type.
#[allow(clippy::type_complexity)]
static FIELDS: Mutex<Vec<((u32, u64, String, bool), Option<(u64, u64)>)>> = Mutex::new(Vec::new());

/// Whether the game runs Mono (Unity's, or another's) or IL2CPP. Mono can be linked into the
/// game's program (mkbundle: native Linux Terraria) with no library of its own: it still maps
/// the assemblies (mscorlib.dll) and its shared counters file. Microsoft's .NET Framework
/// under Wine maps an mscorlib.dll too, from its own folder.
fn runtime(pid: u32) -> Option<Runtime> {
    let maps = crate::helper::maps(pid).ok()?;
    let paths: Vec<String> = maps.iter().map(|r| r.path.to_lowercase()).collect();
    let library = |p: &String| p.contains("libmono") || p.contains("mono-2.0") || p.ends_with("/mono.dll");
    let built_in = |p: &String| p.starts_with("/dev/shm/mono.") || p.ends_with("/mscorlib.dll") && !p.contains("microsoft.net");
    if paths.iter().any(|p| library(p) || built_in(p)) {
        return Some(Runtime::Mono);
    }
    paths.iter().any(|p| p.ends_with("/gameassembly.dll") || p.ends_with("/gameassembly.so")).then_some(Runtime::Il2cpp)
}

fn word(mem: &Mem, at: u64, w: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    mem.read_exact_at(&mut b[..w as usize], at).ok()?;
    Some(u64::from_le_bytes(b))
}

/// A C string of printable ASCII (empty is fine: the global namespace).
fn cstr(mem: &Mem, at: u64) -> Option<String> {
    if at < 0x10000 {
        return None;
    }
    let mut b = [0u8; 128];
    let n = mem.read_at(&mut b, at).ok()?;
    let end = b[..n].iter().position(|&c| c == 0)?;
    let s = std::str::from_utf8(&b[..end]).ok()?;
    s.chars().all(|c| c.is_ascii_graphic()).then(|| s.to_owned())
}

/// A class points to itself (Mono: first, element_class, other for arrays only).
fn is_class(mem: &Mem, k: u64, this: u64, w: u64) -> bool {
    k >= 0x10000 && word(mem, k + this, w) == Some(k)
}

/// The class of the object at `obj`: Mono: its vtable's first word (a class itself fits that
/// shape, pointing to itself, and isn't an object); IL2CPP: its first word.
fn class_of(mem: &Mem, obj: u64, lay: &Layout) -> Option<u64> {
    let w = lay.w;
    match lay.runtime {
        Runtime::Mono => {
            let vt = word(mem, obj, w).filter(|&v| v >= 0x10000 && !is_class(mem, v, 0, w))?;
            word(mem, vt, w).filter(|&k| is_class(mem, k, 0, w))
        }
        Runtime::Il2cpp => word(mem, obj, w).filter(|&k| is_class(mem, k, lay.this, w)),
    }
}

/// The layout, from what may be an object at `obj` (before it's known).
fn detect_at(mem: &Mem, obj: u64, runtime: Runtime, w: u64) -> Option<Layout> {
    let first = word(mem, obj, w).filter(|&v| v >= 0x10000)?;
    match runtime {
        Runtime::Mono => {
            let k = word(mem, first, w).filter(|&k| !is_class(mem, first, 0, w) && is_class(mem, k, 0, w))?;
            detect(mem, k, w)
        }
        Runtime::Il2cpp => detect_il2cpp(mem, first, w),
    }
}

/// Finds where the Mono class `k` keeps its name, parent and fields.
fn detect(mem: &Mem, k: u64, w: u64) -> Option<Layout> {
    let name = (4 * w..=0x80).step_by(w as usize).find(|&off| {
        word(mem, k + off, w).and_then(|p| cstr(mem, p)).is_some_and(|s| ident(&s))
            && word(mem, k + off + w, w).and_then(|p| cstr(mem, p)).is_some()
    })?;
    let fields = (name + 2 * w..name + 0x100).step_by(w as usize).find(|&off| {
        word(mem, k + off, w).is_some_and(|p| {
            p >= 0x10000 && word(mem, p + 2 * w, w) == Some(k) && word(mem, p + w, w).and_then(|n| cstr(mem, n)).is_some_and(|s| ident(&s))
        })
    })?;
    let parent = (2 * w..name).step_by(w as usize).find(|&off| {
        word(mem, k + off, w).is_some_and(|p| {
            p != k && is_class(mem, p, 0, w) && word(mem, p + name, w).and_then(|n| cstr(mem, n)).is_some_and(|s| ident(&s))
        })
    });
    Some(Layout { runtime: Runtime::Mono, w, name, parent, fields, this: 0, field_name: w, field_type: 0, field_size: 4 * w })
}

/// Finds where the IL2CPP class `k` keeps its fields, parent and pointer to itself (Creeper
/// World 4, 64-bit: name +0x10, namespace +0x18, parent +0x58, itself +0x78, fields +0x80;
/// field = {name, type, parent class, i32 offset, token}). Its name comes after two words
/// (image, gc_desc) in every IL2CPP version.
fn detect_il2cpp(mem: &Mem, k: u64, w: u64) -> Option<Layout> {
    let name = 2 * w;
    let named = word(mem, k + name, w).and_then(|p| cstr(mem, p)).is_some_and(|s| ident(&s)) && word(mem, k + name + w, w).and_then(|p| cstr(mem, p)).is_some();
    if !named {
        return None;
    }
    let fields = (name + 2 * w..0x100).step_by(w as usize).find(|&off| {
        word(mem, k + off, w).is_some_and(|p| p >= 0x10000 && word(mem, p + 2 * w, w) == Some(k) && word(mem, p, w).and_then(|n| cstr(mem, n)).is_some_and(|s| ident(&s)))
    })?;
    // element_class and castClass point to it too, earlier (other classes for arrays).
    let this = (name + 2 * w..fields).step_by(w as usize).filter(|&off| word(mem, k + off, w) == Some(k)).last()?;
    // The declaring type (nested classes) sits next to the parent: the parent's chain ends at
    // System.Object.
    let parent = (name + 2 * w..this).step_by(w as usize).find(|&off| {
        let mut c = k;
        for _ in 0..32 {
            match word(mem, c + off, w).filter(|&p| p != c && is_class(mem, p, this, w)) {
                Some(p) => c = p,
                None => return false,
            }
            let full = (word(mem, c + name + w, w).and_then(|p| cstr(mem, p)), word(mem, c + name, w).and_then(|p| cstr(mem, p)));
            if full == (Some("System".into()), Some("Object".into())) {
                return true;
            }
        }
        false
    });
    Some(Layout { runtime: Runtime::Il2cpp, w, name, parent, fields, this, field_name: 0, field_type: w, field_size: 3 * w + 8 })
}

/// The layout for this run: known, or found from the nearest object before `target`.
fn layout_near(heap: &Heap, target: u64) -> Option<Layout> {
    let runtime = runtime(heap.pid)?;
    let mut known = LAYOUT.lock().unwrap();
    if let Some((p, lay)) = *known {
        if p == heap.pid {
            return Some(lay);
        }
    }
    let (mem, w) = (heap.mem(), heap.width() as u64);
    let start = target - target % w;
    let lay = (0..MAX_OBJECT).step_by(w as usize).find_map(|back| detect_at(mem, start.checked_sub(back)?, runtime, w))?;
    *known = Some((heap.pid, lay));
    Some(lay)
}

/// Remembers the layout found on a class (a new run's first search by name).
fn keep_layout(pid: u32, lay: Layout) {
    *LAYOUT.lock().unwrap() = Some((pid, lay));
}

fn known_layout(pid: u32) -> Option<Layout> {
    LAYOUT.lock().unwrap().filter(|(p, _)| *p == pid).map(|(_, l)| l)
}

struct Mono<'a> {
    mem: &'a Mem,
    lay: Layout,
    heap: &'a Heap<'a>,
}

impl<'a> Mono<'a> {
    fn new(heap: &'a Heap<'a>, lay: Layout) -> Self {
        Mono { mem: heap.mem(), lay, heap }
    }

    fn word(&self, at: u64) -> Option<u64> {
        word(self.mem, at, self.lay.w)
    }

    /// Namespace and name.
    fn name(&self, k: u64) -> Option<(String, String)> {
        let name = cstr(self.mem, self.word(k + self.lay.name)?)?;
        let ns = cstr(self.mem, self.word(k + self.lay.name + self.lay.w)?)?;
        Some((ns, name))
    }

    fn is_class(&self, k: u64) -> bool {
        is_class(self.mem, k, self.lay.this, self.lay.w)
    }

    fn class_of(&self, obj: u64) -> Option<u64> {
        class_of(self.mem, obj, &self.lay)
    }

    fn parent(&self, k: u64) -> Option<u64> {
        self.word(k + self.lay.parent?).filter(|&p| self.is_class(p))
    }

    /// The class and its parents.
    fn chain(&self, k: u64) -> Vec<u64> {
        let mut chain = vec![k];
        while let Some(p) = self.parent(*chain.last().unwrap()).filter(|p| chain.len() < 32 && !chain.contains(p)) {
            chain.push(p);
        }
        chain
    }

    /// The fields this class itself declares: name, offset, attributes and type (a MonoType:
    /// data, then attrs u16 and the type's kind u8; data is the class for objects and the
    /// element class for arrays).
    fn declared(&self, k: u64) -> Vec<(String, u64, u16, u64)> {
        let lay = self.lay;
        let w = lay.w;
        let Some(p) = self.word(k + lay.fields).filter(|&p| p >= 0x10000) else { return Vec::new() };
        let mut fields = Vec::new();
        for i in 0..MAX_FIELDS {
            let f = p + i * lay.field_size;
            if self.word(f + 2 * w) != Some(k) {
                break;
            }
            let mut off = [0u8; 4];
            let (Some(name), Ok(())) = (self.word(f + lay.field_name).and_then(|n| cstr(self.mem, n)), self.mem.read_exact_at(&mut off, f + 3 * w)) else { break };
            let off = u32::from_le_bytes(off) as u64;
            let mut attrs = [0u8; 2];
            let Some(t) = self.word(f + lay.field_type).filter(|&t| self.mem.read_exact_at(&mut attrs, t + w).is_ok()) else { continue };
            fields.push((name, off, u16::from_le_bytes(attrs), t));
        }
        fields
    }

    /// The fields this class itself declares that objects hold: name and offset.
    fn own_fields(&self, k: u64) -> Vec<(String, u64)> {
        self.declared(k).into_iter().filter(|f| f.2 & NOT_IN_OBJECT == 0).map(|f| (f.0, f.1)).collect()
    }

    /// The static fields this class itself declares (not constants): name, offset in its
    /// static data, type.
    fn static_fields(&self, k: u64) -> Vec<(String, u64, u64)> {
        self.declared(k).into_iter().filter(|f| f.2 & NOT_IN_OBJECT == 0x10).map(|f| (f.0, f.1, f.3)).collect()
    }

    /// A field's offset and type, remembered for the run: an object's field (declared by the
    /// class or a parent) or a static field of the class.
    fn field(&self, pid: u32, k: u64, name: &str, statics: bool) -> Option<(u64, u64)> {
        let key = (pid, k, name.to_owned(), statics);
        if let Some((_, found)) = FIELDS.lock().unwrap().iter().find(|(k, _)| *k == key) {
            return *found;
        }
        let found = match statics {
            true => self.static_fields(k).into_iter().find(|f| f.0 == name).map(|f| (f.1, f.2)),
            false => self.chain(k).into_iter().find_map(|c| self.declared(c).into_iter().find(|f| f.2 & NOT_IN_OBJECT == 0 && f.0 == name).map(|f| (f.1, f.3))),
        };
        let mut cache = FIELDS.lock().unwrap();
        cache.retain(|(k, _)| k.0 == pid);
        cache.push((key, found));
        found
    }

    /// The kind of a MonoType (MonoTypeEnum).
    fn kind(&self, t: u64) -> Option<u8> {
        let mut b = [0u8; 1];
        self.mem.read_exact_at(&mut b, t + self.lay.w + 2).ok().map(|_| b[0])
    }

    /// A Mono array: its element class and length. An array is {vtable, sync, bounds, length,
    /// elements}; its class's first word is the element class (not itself).
    fn array(&self, a: u64) -> Option<(u64, u64)> {
        let first = self.word(a).filter(|&v| v >= 0x10000)?;
        // IL2CPP: the array's first word is its class, whose element class sits three words
        // before its parent (element_class, castClass, declaringType, parent).
        let (ak, elem_at) = match self.lay.runtime {
            Runtime::Mono => (self.word(first).filter(|&k| k >= 0x10000)?, 0),
            Runtime::Il2cpp => (first, self.lay.parent?.checked_sub(3 * self.lay.w)?),
        };
        let elem = self.word(ak + elem_at).filter(|&e| e != ak && self.is_class(e))?;
        let len = self.word(a + 3 * self.lay.w).filter(|&n| n < 1 << 24)?;
        Some((elem, len))
    }

    /// The object a field holding `v` leads to, by the field's type `t`: `v` itself, or the
    /// picked element of the array.
    fn follow(&self, pid: u32, v: u64, t: u64, pick: Option<&Pick>) -> Option<u64> {
        let w = self.lay.w;
        if v < 0x10000 {
            return None;
        }
        let Some(pick) = pick else {
            let k = self.class_of(v)?;
            return match self.kind(t) {
                Some(TYPE_CLASS) => self.chain(k).contains(&self.word(t)?).then_some(v),
                _ => Some(v),
            };
        };
        if self.kind(t) != Some(TYPE_SZARRAY) {
            return None;
        }
        let (elem, len) = self.array(v).filter(|&(e, _)| Some(e) == self.word(t))?;
        let at = |i: u64| self.word(v + 4 * w + i * w).filter(|&o| o >= 0x10000);
        let obj = match pick {
            Pick::At(i) => at(*i).filter(|_| *i < len)?,
            Pick::Where(f, n) => (0..len.min(MAX_ELEMENTS)).filter_map(at).find(|&o| self.int_field(pid, o, f) == Some(*n))?,
        };
        self.class_of(obj).filter(|&c| self.chain(c).contains(&elem)).map(|_| obj)
    }

    /// An object's whole-number (4-byte) field.
    fn int_field(&self, pid: u32, obj: u64, f: &str) -> Option<i64> {
        let (off, t) = self.field(pid, self.class_of(obj)?, f, false)?;
        if self.kind(t) != Some(TYPE_I4) {
            return None;
        }
        let mut b = [0u8; 4];
        self.mem.read_exact_at(&mut b, obj + off).ok()?;
        Some(i32::from_le_bytes(b) as i64)
    }

    /// The object a static path leads to (before its last field), from the static data `data`
    /// of the class `k`.
    fn static_object(&self, pid: u32, k: u64, data: u64, path: &MonoPath) -> Option<u64> {
        let (first, rest) = path.via.split_first()?;
        let (off, t) = self.field(pid, k, &first.field, true)?;
        let mut obj = self.follow(pid, self.word(data + off)?, t, first.pick.as_ref())?;
        for s in rest {
            let (off, t) = self.field(pid, self.class_of(obj)?, &s.field, false)?;
            obj = self.follow(pid, self.word(obj + off)?, t, s.pick.as_ref())?;
        }
        Some(obj)
    }

    /// The object the path's static field leads to (its first step): enough to tell the
    /// class's static data, while the rest may not be there yet (no wood in the inventory
    /// at the main menu).
    fn static_start(&self, pid: u32, k: u64, data: u64, path: &MonoPath) -> Option<u64> {
        let first = path.via.first()?;
        let (off, t) = self.field(pid, k, &first.field, true)?;
        self.follow(pid, self.word(data + off)?, t, first.pick.as_ref())
    }

    /// Where the value a static path leads to is.
    fn static_walk(&self, pid: u32, k: u64, data: u64, path: &MonoPath) -> Option<u64> {
        let obj = self.static_object(pid, k, data, path)?;
        let (field, key) = keyed(&path.field);
        self.keyed_at(pid, obj + self.field(pid, self.class_of(obj)?, field, false)?.0, key)
    }

    /// Where a field's value is: the field itself, or with a key the value the Dictionary
    /// it points to keeps under it.
    fn keyed_at(&self, pid: u32, at: u64, key: Option<Key>) -> Option<u64> {
        let Some(key) = key else { return Some(at) };
        let held = self.word(at)?;
        self.dict_numbers(pid, held).into_iter().find(|e| e.0 == key).map(|e| e.1).or_else(|| match key {
            Key::Int(i) => self.number_at(held, u64::try_from(i).ok()?),
            Key::Text(_) => None,
        })
    }

    /// Where a path's last part leads from the object it starts at: its field, or through
    /// objects it holds (`locallyControlledPlayer/resources[1]`: each part but the last a
    /// field holding an object).
    fn own_walk(&self, pid: u32, obj: u64, field: &str) -> Option<u64> {
        let mut parts: Vec<&str> = field.split('/').collect();
        let last = parts.pop()?;
        let mut obj = obj;
        for part in parts {
            obj = self.word(obj + self.offset(self.class_of(obj)?, part)?).filter(|&o| o >= 0x10000)?;
        }
        let (field, key) = keyed(last);
        self.keyed_at(pid, obj + self.offset(self.class_of(obj)?, field)?, key)
    }

    /// How many bytes an array's element takes when its class is a plain number's.
    fn number_size(&self, elem: u64) -> Option<u64> {
        let (ns, name) = self.name(elem)?;
        match (ns.as_str(), name.as_str()) {
            ("System", "Int32" | "UInt32" | "Single") => Some(4),
            ("System", "Double" | "Int64" | "UInt64") => Some(8),
            ("System", "Int16" | "UInt16") => Some(2),
            _ => None,
        }
    }

    /// Where the `i`-th number of an array of plain numbers is (`int[] resources`).
    fn number_at(&self, array: u64, i: u64) -> Option<u64> {
        let array = self.list_items(array).unwrap_or(array);
        let (elem, len) = self.array(array)?;
        let size = self.number_size(elem)?;
        (i < len).then_some(array + 4 * self.lay.w + i * size)
    }

    /// The array a `List<T>` keeps its items in.
    fn list_items(&self, list: u64) -> Option<u64> {
        let k = self.class_of(list).filter(|&k| self.name(k).is_some_and(|n| n.1 == "List`1"))?;
        self.word(list + self.offset(k, "_items")?)
    }

    /// The array of plain numbers `target` is an element of, and which one. Circle Empires
    /// keeps wood, food and gold as an `int[]` of the player's object: no field of any
    /// object is at their place, so no class named them.
    fn number_slot(&self, target: u64) -> Option<(u64, u64)> {
        let w = self.lay.w;
        let start = target - target % w;
        let array = (0..MAX_OBJECT).step_by(w as usize).find_map(|back| start.checked_sub(back).filter(|&o| self.class_of(o).is_some() || self.array(o).is_some()))?;
        let (elem, len) = self.array(array)?;
        let size = self.number_size(elem)?;
        let off = target.checked_sub(array + 4 * w)?;
        (off % size == 0 && off / size < len).then_some((array, off / size))
    }

    /// The object whose field holds the array of numbers `target` is in, its class, and the
    /// value as a path writes it: `resources[1]`. A live object over a leftover.
    fn array_holder(&self, target: u64) -> Option<(u64, u64, String)> {
        let (array, i) = self.number_slot(target)?;
        // A `List<int>`'s own array: the field holding the list.
        let held = |a: u64| -> Vec<(u64, u64, String)> { self.heap.referrers(&[a]).into_iter().filter_map(|x| self.holder(x)).collect() };
        let mut owners: Vec<(u64, u64, String)> = held(array).into_iter().flat_map(|(o, k, f)| match self.list_items(o) == Some(array) {
            true => held(o),
            false => vec![(o, k, f)],
        }).collect();
        owners.sort_by_key(|&(o, k, _)| !self.live(o, k));
        owners.into_iter().next().map(|(o, k, f)| (o, k, format!("{f}[{i}]")))
    }

    /// The numbers a `Dictionary<K, V>` keeps under whole-number keys (an enum's too) or
    /// text keys (a string: the entry holds a pointer to it): (key, the value's address,
    /// helper type). A Dictionary keeps an array of entries {int
    /// hashCode, int next, K key, V value} (hashCode -1: a freed one) and their count; the
    /// entry's layout comes from the array's element class (a struct's field offsets count
    /// the object header it doesn't have in an array). Find the Clover keeps its currencies
    /// so (`InventoryManager`: a Dictionary of an enum to a long).
    fn dict_numbers(&self, pid: u32, dict: u64) -> Vec<(Key, u64, &'static str)> {
        let w = self.lay.w;
        let found = || -> Option<Vec<(Key, u64, &'static str)>> {
            let k = self.class_of(dict)?;
            if self.name(k)?.1 != "Dictionary`2" {
                return None;
            }
            let field = |names: [&str; 2]| names.into_iter().find_map(|n| self.field(pid, k, n, false));
            let entries = self.word(dict + field(["_entries", "entries"])?.0).filter(|&e| e >= 0x10000)?;
            let mut n = [0u8; 4];
            self.mem.read_exact_at(&mut n, dict + field(["_count", "count"])?.0).ok()?;
            let (elem, len) = self.array(entries)?;
            let count = (u32::from_le_bytes(n) as u64).min(len).min(MAX_DICT);
            let fields = self.declared(elem);
            let at = |name: &str| fields.iter().find(|f| f.0 == name).map(|f| (f.1, self.kind(f.3)));
            let (base, _) = at("hashCode")?;
            let (key, key_kind) = at("key")?;
            let (value, value_kind) = at("value")?;
            // A whole-number key: an int, or an enum (a value type) of an int's size. A text
            // key: a pointer to the string.
            let text = key_kind == Some(TYPE_STRING);
            // An enum is as wide as an int: the value comes right after it, or after 4 bytes
            // of padding when it is 8 wide. A struct key isn't a number (Moonlighter's
            // `Dictionary<Achievement, uint>`, a 40-byte struct: the low half of its first
            // pointer was listed as the key).
            let enum_sized = |size: u64| value == key + 4 || size == 8 && value == key + 8;
            let key_ok = text || matches!(key_kind, Some(TYPE_I4 | TYPE_U4)) || key_kind == Some(TYPE_VALUETYPE) && enum_sized(match value_kind {
                Some(TYPE_R8 | TYPE_I8 | TYPE_U8) => 8,
                _ => 4,
            });
            if !key_ok || base != 2 * w || key != base + 8 || value < key + if text { w } else { 4 } {
                return None;
            }
            let (kind, size) = match value_kind? {
                TYPE_I4 | TYPE_U4 => ("i32", 4),
                TYPE_R4 => ("f32", 4),
                TYPE_R8 => ("f64", 8),
                TYPE_I8 | TYPE_U8 => ("i64", 8),
                _ => return None,
            };
            let stride = (value - base + size).next_multiple_of(if size == 8 || value - key >= 8 { 8 } else { 4 });
            let mut b = vec![0u8; (count * stride) as usize];
            self.mem.read_exact_at(&mut b, entries + 4 * w).ok()?;
            let int = |o: u64| i32::from_le_bytes(b[o as usize..o as usize + 4].try_into().unwrap());
            let ptr = |o: u64| match w {
                8 => u64::from_le_bytes(b[o as usize..o as usize + 8].try_into().unwrap()),
                _ => int(o) as u32 as u64,
            };
            let key_of = |i: u64| match text {
                true => self.string(ptr(i * stride + key - base)).map(Key::Text),
                false => Some(Key::Int(int(i * stride + key - base) as i64)),
            };
            Some((0..count).filter(|i| int(i * stride) >= 0).filter_map(|i| Some((key_of(i)?, entries + 4 * w + i * stride + value - base, kind))).collect())
        };
        found().unwrap_or_default()
    }

    /// A C# string's text ({class or vtable, sync, int length, UTF-16}); None for an empty
    /// one, one too long to be a key, or anything that isn't text.
    fn string(&self, s: u64) -> Option<String> {
        if s < 0x10000 {
            return None;
        }
        let mut n = [0u8; 4];
        self.mem.read_exact_at(&mut n, s + 2 * self.lay.w).ok()?;
        let len = u32::from_le_bytes(n) as usize;
        if len == 0 || len > MAX_KEY {
            return None;
        }
        let mut b = vec![0u8; 2 * len];
        self.mem.read_exact_at(&mut b, s + 2 * self.lay.w + 4).ok()?;
        let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16(&units).ok().filter(|t| !t.chars().any(char::is_control))
    }

    /// How to pick the element at slot `i` of the array `a` again: by a whole-number field
    /// naming what it is (its type or id) when no other element has that number, else by
    /// the slot.
    fn pick_for(&self, pid: u32, a: u64, i: u64) -> Pick {
        let w = self.lay.w;
        let Some((_, len)) = self.array(a) else { return Pick::At(i) };
        let Some(obj) = self.word(a + 4 * w + i * w) else { return Pick::At(i) };
        let elems: Vec<u64> = (0..len.min(MAX_ELEMENTS)).filter_map(|j| self.word(a + 4 * w + j * w).filter(|&o| o >= 0x10000)).collect();
        for f in NAMING_FIELDS {
            let Some(n) = self.int_field(pid, obj, f).filter(|&n| n != 0) else { continue };
            if elems.iter().filter(|&&o| self.int_field(pid, o, f) == Some(n)).count() == 1 {
                return Pick::Where(f.into(), n);
            }
        }
        Pick::At(i)
    }

    /// The array slot holding the object at `x`, when it's in an array of `k`'s objects:
    /// the array and the slot.
    fn array_slot(&self, x: u64, k: u64) -> Option<(u64, u64)> {
        let w = self.lay.w;
        (0..MAX_SLOT).find_map(|i| {
            let a = x.checked_sub(4 * w + i * w)?;
            let (elem, len) = self.array(a)?;
            (i < len && self.chain(k).contains(&elem)).then_some((a, i))
        })
    }

    /// The field's offset, declared by the class or one of its parents.
    fn offset(&self, k: u64, field: &str) -> Option<u64> {
        self.chain(k).into_iter().find_map(|c| self.own_fields(c).into_iter().find(|(n, _)| n == field).map(|(_, o)| o))
    }

    /// The native object of a Unity object (UnityEngine.Object.m_CachedPtr; Some(0): destroyed),
    /// None for other classes.
    fn native(&self, obj: u64, k: u64) -> Option<u64> {
        let unity = self.chain(k).into_iter().find(|&c| self.name(c).is_some_and(|(ns, n)| ns == "UnityEngine" && n == "Object"))?;
        Some(self.word(obj + self.cached_ptr(unity)?).unwrap_or(0))
    }

    /// Where a UnityEngine.Object keeps the pointer to its native object: `m_CachedPtr`; in
    /// Unity 4 inside a struct, `m_UnityRuntimeReferenceData` {int instanceID; IntPtr
    /// cachedPtr} (7dFPS Vacuum, 4.6: without it nothing could be told from the many things
    /// that only look like objects, and every class seemed to have dozens).
    fn cached_ptr(&self, unity: u64) -> Option<u64> {
        self.offset(unity, "m_CachedPtr").or_else(|| Some(self.offset(unity, "m_UnityRuntimeReferenceData")? + self.lay.w))
    }

    /// Whether the object is one, and not a destroyed Unity object. A live Unity object's
    /// native object starts with its C++ vtable (in the game's code image: read-only, or the
    /// program file's own data in older non-PIE builds like ULTRAKILL Prelude's) and points
    /// back to it (places in Mono's own tables that point to the class's vtable don't: 175 of
    /// them for ULTRAKILL's player). Both: with Particle Fleet modded (BepInEx), a run of
    /// pointers to their neighbours started with a pointer to a GameSpace "vtable" (one of the
    /// 2434 things pointing to the class) and so "pointed back" too; its two pointers were shown
    /// as gems and omni, and a write there would have broken the game.
    fn live(&self, obj: u64, k: u64) -> bool {
        match self.native(obj, k) {
            Some(0) => false,
            Some(n) => self.live_native(obj, n),
            None => true,
        }
    }

    /// Whether `n` is the live native object of the Unity object `obj`.
    fn live_native(&self, obj: u64, n: u64) -> bool {
        {
            {
                // Newer Unity (seen on 6000.3, IL2CPP) keeps a GC handle there instead: a
                // pointer to a slot holding the managed object (its low bits may be flags).
                self.word(n).is_some_and(|v| self.heap.read_only(v))
                    && (0..NATIVE_BACK).step_by(self.lay.w as usize).any(|o| {
                        self.word(n + o).is_some_and(|p| p == obj || p >= 0x10000 && self.heap.is_pointer(p) && self.word(p & !7) == Some(obj))
                    })
            }
        }
    }

    /// How recent a Unity object is, by its instance ID (right after the native object's
    /// vtable): loaded objects count up, instantiated ones down; instantiated ones are newer
    /// (Creeper World 4's prefab, loaded with the level, has 78990, the player's -7838).
    fn age(&self, obj: u64, k: u64) -> (bool, u32) {
        let mut b = [0u8; 4];
        match self.native(obj, k) {
            Some(n) if n != 0 && self.mem.read_exact_at(&mut b, n + self.lay.w).is_ok() => {
                let id = i32::from_le_bytes(b);
                (id < 0, id.unsigned_abs())
            }
            _ => (false, 0),
        }
    }

    fn is(&self, k: u64, path: &MonoPath) -> bool {
        self.name(k).is_some_and(|(ns, n)| ns == path.namespace && n == path.class)
    }

    /// The object holding `target` (the nearest object header before it) and the field it is.
    fn holder(&self, target: u64) -> Option<(u64, u64, String)> {
        let w = self.lay.w;
        let start = target - target % w;
        (0..MAX_OBJECT).step_by(w as usize).find_map(|back| {
            let obj = start.checked_sub(back)?;
            let k = self.class_of(obj)?;
            Some((obj, k))
        }).and_then(|(obj, k)| {
            let field = self.chain(k).into_iter().find_map(|c| self.own_fields(c).into_iter().find(|(_, o)| obj + o == target))?;
            Some((obj, k, field.0))
        })
    }
}

/// The class of the object holding `target`, and the field: the path, and the live objects it
/// leads to (only one: a class with many live objects is many things).
/// IL2CPP: other things point to a class too (its fields, its methods, other classes); only
/// Unity objects can be told from those (their native object points back), so a field of a
/// plain C# class gets no path there (it would lead to many places).
pub fn discover(heap: &Heap, target: u64) -> Option<(MonoPath, Vec<u64>)> {
    // A Dictionary's value the list showed: by the path it was listed with, if that leads there.
    let listed = LISTED.lock().unwrap().iter().find(|l| l.0 == heap.pid && l.1 == target).map(|l| l.2.clone());
    if let Some(path) = listed {
        let leads = walk(heap, &find_roots(heap, &path), &path);
        if leads.len() <= MAX_PLACES && leads.contains(&target) {
            return Some((path, leads));
        }
    }
    let lay = layout_near(heap, target)?;
    let m = Mono::new(heap, lay);
    let (obj, k, field) = m.holder(target).or_else(|| m.array_holder(target))?;
    let (namespace, class) = m.name(k)?;
    if !m.live(obj, k) {
        return None;
    }
    let pid = heap.pid;
    let found: Vec<(u64, u64, MonoPath)> = FOUND.lock().unwrap().iter().filter(|f| f.0 == pid).map(|f| (f.1, f.2, f.3.clone())).collect();
    for (k2, data, via) in found {
        let path = MonoPath { field: field.clone(), ..via };
        if m.static_object(pid, k2, data, &path) == Some(obj) && m.static_walk(pid, k2, data, &path) == Some(target) {
            return Some((path, vec![target]));
        }
    }
    let by_class = || {
        let path = MonoPath { runtime: lay.runtime, namespace: namespace.clone(), class: class.clone(), via: Vec::new(), field: field.clone() };
        let leads = walk(heap, &find_roots(heap, &path), &path);
        (leads.len() <= MAX_PLACES && leads.contains(&target)).then_some((path, leads))
    };
    // A Unity object can be told live from a leftover, so its class's objects are few: by the
    // class first. Other C# keeps many alike (Terraria: 256 Players, every item): by a static
    // field first.
    // A plain C# object a Unity object holds in a field (Circle Empires: `Player`, six of
    // them, the human's in `General.locallyControlledPlayer`): by that Unity object's class,
    // the one with the fewest live objects, then the oldest (a manager over a button made for
    // this screen). Before the statics: that search took 87 s there and found nothing.
    let by_owner = || {
        let mut found: Vec<((usize, (bool, u32)), MonoPath, Vec<u64>)> = heap
            .referrers(&[obj])
            .into_iter()
            .filter_map(|x| {
                let (o, k2, f) = m.holder(x)?;
                m.native(o, k2).filter(|_| m.live(o, k2))?;
                let (namespace, class) = m.name(k2)?;
                let path = MonoPath { runtime: lay.runtime, namespace, class, via: Vec::new(), field: format!("{f}/{field}") };
                let roots = find_roots(heap, &path);
                let leads = walk(heap, &roots, &path);
                (leads.len() <= MAX_PLACES && leads.contains(&target)).then(|| ((roots.len(), m.age(o, k2)), path, leads))
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found.into_iter().next().map(|(_, path, leads)| (path, leads))
    };
    match (lay.runtime, m.native(obj, k).is_some()) {
        (Runtime::Il2cpp, _) => by_class(),
        (Runtime::Mono, true) => by_class().or_else(|| static_discover(heap, &m, obj, &field, target)),
        (Runtime::Mono, false) => by_owner().or_else(|| static_discover(heap, &m, obj, &field, target)).or_else(by_class),
    }
}

/// Whether the end of a Unity-style path reads fields of the objects themselves, not of objects
/// allocated right after them: the value at `value` into its object, and the `chain` naming
/// that object (from it). Valheim's ItemData objects sit 0xe0 apart, and `f0.10="$item_wood"`
/// read the next stack's m_shared (it led to the 2 wood stacks whose neighbour was wood too).
/// None when the memory isn't Mono's.
pub fn own_fields_along(heap: &Heap, target: u64, value: u64, chain: &[u64]) -> Option<bool> {
    let lay = layout_near(heap, target)?;
    let m = Mono::new(heap, lay);
    let own = |obj: u64, off: u64| m.holder(obj + off).is_some_and(|(o, _, _)| o == obj);
    let mut obj = target.checked_sub(value)?;
    if !own(obj, value) {
        return Some(false);
    }
    for &off in chain {
        let Some(next) = m.word(obj + off).filter(|_| own(obj, off)) else { return Some(false) };
        obj = next;
    }
    Some(true)
}

/// Every vtable (sorted), from the domain each one points to (their third word): one pass.
fn all_vtables(heap: &Heap, m: &Mono, obj: u64) -> Vec<(u64, u64)> {
    let w = m.lay.w;
    let Some(domain) = m.word(obj).and_then(|vt| m.word(vt + 2 * w)).filter(|&d| d >= 0x10000) else { return Vec::new() };
    let mut vts: Vec<(u64, u64)> = heap
        .referrers(&[domain])
        .into_iter()
        .filter_map(|q| {
            let vt = q.checked_sub(2 * w)?;
            m.word(vt).filter(|&k| k != vt && m.is_class(k)).map(|k| (vt, k))
        })
        .collect();
    vts.sort_unstable();
    vts
}

/// Where classes' static data may start: every word of every vtable pointing into writable
/// memory (one of them, after the methods, points to its class's static data), sorted, with
/// the class.
fn static_starts(heap: &Heap, m: &Mono, vts: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let w = m.lay.w as usize;
    let mut starts = Vec::new();
    let mut b = vec![0u8; MAX_VTABLE as usize];
    for (i, &(vt, k)) in vts.iter().enumerate() {
        let end = vts.get(i + 1).map_or(vt + MAX_VTABLE, |n| n.0.min(vt + MAX_VTABLE));
        let n = heap.mem().read_at(&mut b[..(end - vt) as usize], vt).unwrap_or(0);
        for at in (3 * w..n - n % w).step_by(w) {
            let mut x = [0u8; 8];
            x[..w].copy_from_slice(&b[at..at + w]);
            let v = u64::from_le_bytes(x);
            if heap.is_pointer(v) {
                starts.push((v, k));
            }
        }
    }
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// A place the search for a static path reached: an object, or an array (`pick`: its element
/// leading on), and the steps from it down to the value's object.
struct Node {
    addr: u64,
    pick: Option<Pick>,
    steps: Vec<Step>,
}

/// The static field the object is reached from, through other objects and arrays, for a class
/// with too many objects to tell by its name (Terraria: `Main.player[0]` of 256 Players, the
/// wood at `Main.player[0].inventory[type=9]`). Level by level up from the object, one pass
/// over memory each (what points to the places reached so far); a place in a class's static
/// data ends it (every vtable listed first: one pass, and their static data pointers).
fn static_discover(heap: &Heap, m: &Mono, obj: u64, field: &str, target: u64) -> Option<(MonoPath, Vec<u64>)> {
    let pid = heap.pid;
    let vts = all_vtables(heap, m, obj);
    if vts.is_empty() {
        return None;
    }
    let starts = static_starts(heap, m, &vts);
    let mut statics: Vec<(u64, Vec<(String, u64, u64)>)> = Vec::new();
    let mut nodes = vec![Node { addr: obj, pick: None, steps: Vec::new() }];
    let mut seen = vec![obj];
    // An array takes a level of its own.
    for _ in 0..=2 * MAX_STEPS {
        let mut next: Vec<Node> = Vec::new();
        let mut paths: Vec<(MonoPath, u64, u64)> = Vec::new();
        for x in heap.referrers(&nodes.iter().map(|n| n.addr).collect::<Vec<_>>()) {
            let Some(held) = m.word(x) else { continue };
            for node in nodes.iter().filter(|n| n.addr == held) {
                // In a class's static data: the static data starting at most MAX_STATIC_DATA before.
                let from = starts.partition_point(|s| s.0 + MAX_STATIC_DATA <= x);
                for &(data, k) in starts[from..].iter().take_while(|s| s.0 <= x) {
                    if !statics.iter().any(|s| s.0 == k) {
                        statics.push((k, m.static_fields(k)));
                    }
                    let fields = &statics.iter().find(|s| s.0 == k).unwrap().1;
                    let Some(f) = fields.iter().find(|f| f.1 == x - data) else { continue };
                    let Some((namespace, class)) = m.name(k) else { continue };
                    let via = [vec![Step { field: f.0.clone(), pick: node.pick.clone() }], node.steps.clone()].concat();
                    let path = MonoPath { runtime: Runtime::Mono, namespace, class, via, field: field.to_owned() };
                    if m.static_walk(pid, k, data, &path) == Some(target) {
                        paths.push((path, k, data));
                    }
                }
                if node.steps.len() >= MAX_STEPS {
                    continue;
                }
                // A slot of an array of its class.
                if node.pick.is_none() {
                    if let Some((a, i)) = m.class_of(node.addr).and_then(|k| m.array_slot(x, k)) {
                        next.push(Node { addr: a, pick: Some(m.pick_for(pid, a, i)), steps: node.steps.clone() });
                        continue;
                    }
                }
                // A field of another object.
                if let Some((o, _, f)) = m.holder(x) {
                    let steps = [vec![Step { field: f, pick: node.pick.clone() }], node.steps.clone()].concat();
                    next.push(Node { addr: o, pick: None, steps });
                }
            }
        }
        // The game's own fields over private ones ("_player" of the keyboard lighting's
        // ChromaPainter, next to Main.player[0] in Terraria): fewer `_` names, then fewer steps.
        let private = |p: &MonoPath| p.via.iter().filter(|s| s.field.starts_with(['_', '<'])).count();
        if let Some((path, k, data)) = paths.into_iter().min_by_key(|(p, _, _)| (private(p), p.via.len())) {
            keep_static(pid, k, data);
            let mut found = FOUND.lock().unwrap();
            found.retain(|f| f.0 == pid);
            found.push((pid, k, data, MonoPath { field: String::new(), ..path.clone() }));
            return Some((path, vec![target]));
        }
        next.retain(|n| !seen.contains(&n.addr));
        next.sort_by_key(|n| n.addr);
        next.dedup_by_key(|n| n.addr);
        next.truncate(MAX_NODES);
        if next.is_empty() {
            return None;
        }
        seen.extend(next.iter().map(|n| n.addr));
        nodes = next;
    }
    None
}

fn keep_static(pid: u32, k: u64, data: u64) {
    let mut cache = STATICS.lock().unwrap();
    cache.retain(|s| s.0 == pid && s.1 != k);
    cache.push((pid, k, data));
}

/// The class and its static data a static path starts from: known this run, or found from
/// the class's vtables (a slot after the methods points to it).
fn find_static(heap: &Heap, path: &MonoPath) -> Option<(u64, u64)> {
    let pid = heap.pid;
    if let Some(lay) = known_layout(pid) {
        let m = Mono::new(heap, lay);
        let known = STATICS.lock().unwrap().iter().filter(|s| s.0 == pid).map(|s| (s.1, s.2)).collect::<Vec<_>>();
        if let Some(found) = known.into_iter().find(|&(k, d)| m.is(k, path) && m.static_start(pid, k, d, path).is_some()) {
            return Some(found);
        }
    }
    let vts = vtables(heap, path);
    let m = Mono::new(heap, known_layout(pid)?);
    let w = m.lay.w;
    let mut b = vec![0u8; MAX_VTABLE as usize];
    for &vt in &vts {
        let Some(k) = m.word(vt).filter(|&k| k != vt && m.is_class(k) && m.is(k, path)) else { continue };
        let n = heap.mem().read_at(&mut b, vt).unwrap_or(0);
        for at in (w as usize..n - n % w as usize).step_by(w as usize) {
            let mut x = [0u8; 8];
            x[..w as usize].copy_from_slice(&b[at..at + w as usize]);
            let data = u64::from_le_bytes(x);
            if data >= 0x10000 && m.static_start(pid, k, data, path).is_some() {
                keep_static(pid, k, data);
                return Some((k, data));
            }
        }
    }
    None
}

/// What `addr` is, when it's a field of a Mono object: "hp of NewMovement" (for the matches
/// list; a destroyed Unity object says so).
pub fn about(heap: &Heap, addr: u64) -> Option<String> {
    let m = Mono::new(heap, layout_near(heap, addr)?);
    let (obj, k, field) = m.holder(addr)?;
    let (_, class) = m.name(k)?;
    Some(match m.live(obj, k) {
        true => format!("{field} of {class}"),
        false => format!("{field} of a destroyed {class} (gone from the game)"),
    })
}

/// Every place these bytes are in a chunk (at any alignment).
fn find_in(found: &mut Vec<u64>, bytes: &[u8], addr: u64, b: &[u8], fresh: usize) {
    let mut i = 0;
    while i < fresh {
        match b[i..fresh].iter().position(|&c| c == bytes[0]) {
            Some(p) => i += p,
            None => break,
        }
        if b[i..].starts_with(bytes) {
            found.push(addr + i as u64);
        }
        i += 1;
    }
}

/// Every place these bytes are where the runtime keeps class names: Mono in writable memory
/// (Unity's reads its assemblies in) or in assemblies mapped read-only next to mscorlib.dll
/// (native Linux Terraria's; not every DLL: under Proton those are many), IL2CPP in
/// global-metadata.dat (mapped read-only).
fn find_name(heap: &Heap, runtime: Runtime, bytes: &[u8]) -> Vec<u64> {
    let mut found = Vec::new();
    let maps = crate::helper::maps(heap.pid).unwrap_or_default();
    let read_only = maps.iter().filter(|r| !r.perms.starts_with("rw"));
    let files: Vec<_> = match runtime {
        Runtime::Mono => {
            heap.each_chunk(bytes.len(), |addr, b, fresh| find_in(&mut found, bytes, addr, b, fresh));
            let corlib = maps.iter().find_map(|r| r.path.strip_suffix("/mscorlib.dll"));
            read_only
                .filter(|r| corlib.is_some_and(|dir| r.path.strip_prefix(dir).is_some_and(|f| !f[1..].contains('/'))))
                .filter(|r| [".dll", ".exe"].iter().any(|e| r.path.to_lowercase().ends_with(e)))
                .collect()
        }
        Runtime::Il2cpp => read_only.filter(|r| r.path.to_lowercase().ends_with("global-metadata.dat")).collect(),
    };
    for r in files {
        let mut b = vec![0u8; (r.end - r.start) as usize];
        let n = heap.mem().read_at(&mut b, r.start).unwrap_or(0);
        find_in(&mut found, bytes, r.start, &b[..n], n);
    }
    found
}

/// What the class's objects point to first: Mono: its vtables (its name, the classes pointing
/// to it, the vtables pointing to those: three passes over memory); IL2CPP: the class (its
/// name in the metadata, one pass). Kept for the run.
fn vtables(heap: &Heap, path: &MonoPath) -> Vec<u64> {
    let key = format!("{}::{}", path.namespace, path.class);
    if let Some((_, _, _, v)) = VTABLES.lock().unwrap().iter().find(|(p, t, _, _)| *p == heap.pid && *t == key) {
        return v.clone();
    }
    let classes = classes_named(heap, path);
    if classes.is_empty() {
        return Vec::new();
    }
    let (made, vts) = match path.runtime {
        Runtime::Mono => {
            let vts = heap.referrers(&classes);
            (classes, vts)
        }
        Runtime::Il2cpp => (Vec::new(), classes),
    };
    if !vts.is_empty() {
        let mut cache = VTABLES.lock().unwrap();
        cache.retain(|(p, _, _, _)| *p == heap.pid);
        cache.push((heap.pid, key, made, vts.clone()));
    }
    vts
}

/// What points to these vtables, among it the class's objects: one pass over memory, which also
/// brings the list of vtables up to date. Mono makes a class's vtable when it's first used, so
/// the list from a menu may not hold the real one yet (FinalShot's PlayerShooter: 48 things
/// pointed to the class in the menu, none its vtable, and a limit set there was never found in
/// the level). Only a vtable new to the list takes another pass, for its objects.
fn vtable_referrers(heap: &Heap, key: &str, vts: &[u64]) -> Vec<u64> {
    let classes = VTABLES.lock().unwrap().iter().find(|(p, t, _, _)| *p == heap.pid && t == key).map(|c| c.2.clone()).unwrap_or_default();
    let mut found = heap.referrers(&[vts, &classes[..]].concat());
    if classes.is_empty() {
        return found;
    }
    let w = heap.width() as u64;
    let now: Vec<u64> = found.iter().copied().filter(|&at| word(heap.mem(), at, w).is_some_and(|v| classes.binary_search(&v).is_ok())).collect();
    let new: Vec<u64> = now.iter().copied().filter(|v| !vts.contains(v)).collect();
    if let Some(cached) = VTABLES.lock().unwrap().iter_mut().find(|(p, t, _, _)| *p == heap.pid && t == key).filter(|_| !now.is_empty()) {
        cached.3 = now;
    }
    if !new.is_empty() {
        found.extend(heap.referrers(&new));
    }
    found
}

/// The classes named like the path's (sorted), found by their name (a pass over memory, two on
/// a new run, which also finds the layout).
fn classes_named(heap: &Heap, path: &MonoPath) -> Vec<u64> {
    let (mem, w) = (heap.mem(), heap.width() as u64);
    // An assembly's names share endings: Terraria.exe keeps "Player" only as the end of
    // "DeadPlayer" and others, where Mono points. The classes found are checked by name.
    let (pattern, skip): (Vec<u8>, u64) = match path.runtime {
        Runtime::Mono => ([path.class.as_bytes(), &[0]].concat(), 0),
        Runtime::Il2cpp => ([&[0u8][..], path.class.as_bytes(), &[0]].concat(), 1),
    };
    let names: Vec<u64> = find_name(heap, path.runtime, &pattern).into_iter().map(|a| a + skip).collect();
    if names.is_empty() {
        return Vec::new();
    }
    let refs = heap.referrers(&names);
    let classes: Vec<(u64, Layout)> = match known_layout(heap.pid) {
        Some(lay) => refs.iter().filter_map(|&at| at.checked_sub(lay.name)).filter(|&k| is_class(mem, k, lay.this, w)).map(|k| (k, lay)).collect(),
        // A new run: the name's offset from the classes that fit.
        None => refs
            .iter()
            .flat_map(|&at| (2 * w..=0x80).step_by(w as usize).filter_map(move |off| at.checked_sub(off)))
            .filter_map(|k| match path.runtime {
                Runtime::Mono => is_class(mem, k, 0, w).then(|| detect(mem, k, w)).flatten().map(|l| (k, l)),
                Runtime::Il2cpp => detect_il2cpp(mem, k, w).map(|l| (k, l)),
            })
            .filter(|(k, l)| word(mem, k + l.name, w).is_some_and(|p| names.contains(&p)))
            .collect(),
    };
    let Some(&(_, lay)) = classes.first() else { return Vec::new() };
    keep_layout(heap.pid, lay);
    let m = Mono::new(heap, lay);
    let mut classes: Vec<u64> = classes.into_iter().map(|(k, _)| k).filter(|&k| m.is_class(k) && m.is(k, path)).collect();
    classes.sort_unstable();
    classes.dedup();
    classes
}

/// The live objects of the path's class (a pass over memory, three on a new run).
pub fn find_roots(heap: &Heap, path: &MonoPath) -> Vec<u64> {
    let _one_at_a_time = SEARCHING.lock().unwrap_or_else(|e| e.into_inner());
    if !path.via.is_empty() {
        return find_static(heap, path).map(|(_, data)| vec![data]).unwrap_or_default();
    }
    let key = format!("{}::{}", path.namespace, path.class);
    let live_of = |m: &Mono, obj: u64| m.class_of(obj).is_some_and(|k| m.is(k, path) && m.live(obj, k));
    let recent = RECENT.lock().unwrap().iter().find(|r| r.0 == heap.pid && r.1 == key && r.3.elapsed() < RECENT_FOR).map(|r| (r.2.clone(), r.3.elapsed()));
    if recent.as_ref().is_some_and(|(objs, age)| objs.is_empty() && *age < NONE_FOR) {
        return Vec::new();
    }
    if let Some(lay) = known_layout(heap.pid) {
        let m = Mono::new(heap, lay);
        if let Some((objs, _)) = recent.filter(|(o, _)| !o.is_empty() && o.iter().all(|&obj| live_of(&m, obj))) {
            return objs;
        }
    }
    let vts = vtables(heap, path);
    let objs: Vec<u64> = match (known_layout(heap.pid), vts.is_empty()) {
        (Some(lay), false) => {
            let m = Mono::new(heap, lay);
            vtable_referrers(heap, &key, &vts).into_iter().filter(|&obj| live_of(&m, obj)).collect()
        }
        _ => Vec::new(),
    };
    let mut recent = RECENT.lock().unwrap();
    recent.retain(|r| r.0 == heap.pid && r.1 != key && r.3.elapsed() < RECENT_FOR);
    recent.push((heap.pid, key, objs.clone(), std::time::Instant::now()));
    objs
}

/// Where the path leads from the objects found before (no search), the newest first (the one
/// shown; a prefab, loaded with the game, comes last). Nothing once one of them is gone: the
/// game replaced it (a checkpoint's new player), and the prefab alone would keep the search
/// from looking again.
pub fn walk(heap: &Heap, roots: &[u64], path: &MonoPath) -> Vec<u64> {
    let Some(lay) = known_layout(heap.pid) else { return Vec::new() };
    let m = Mono::new(heap, lay);
    // A static path: its root is the class's static data.
    if !path.via.is_empty() {
        let pid = heap.pid;
        let class = roots.first().and_then(|&d| STATICS.lock().unwrap().iter().find(|s| s.0 == pid && s.2 == d).map(|s| (s.1, d)));
        return class.and_then(|(k, d)| m.static_walk(pid, k, d, path)).into_iter().collect();
    }
    let leads: Option<Vec<((bool, u32), u64)>> = roots
        .iter()
        .map(|&obj| {
            let k = m.class_of(obj).filter(|&k| m.is(k, path) && m.live(obj, k))?;
            Some((m.age(obj, k), m.own_walk(heap.pid, obj, &path.field)?))
        })
        .collect();
    let Some(mut leads) = leads else { return Vec::new() };
    leads.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    leads.dedup_by_key(|l| l.1);
    leads.into_iter().map(|(_, a)| a).collect()
}

// --- The player's numbers by name (the Browse tab), Unity's way. Unity has nothing like
// Unreal's engine-wide local player, so every live object of the game's own MonoBehaviour
// classes is listed by class; the ones on a GameObject named like the player's, or of a class
// named so (player, health, inventory, gold...), come first, with the other components of
// that GameObject. Classes with more than `MAX_PLACES` live objects are left out: they're many
// things (enemies), and a saved path couldn't tell them apart.

/// Words in a class's or a GameObject's name that mark the player's things (not "resource":
/// Godot calls every asset a Resource, and its loaders matched).
const PLAYER_WORDS: &[&str] = &[
    "player", "hero", "character", "health", "stats", "inventory", "wallet", "money", "gold", "coin", "ammo", "weapon", "gun", "mana",
    "stamina", "energy", "currency", "score", "lives",
];
/// Namespaces of the engine's and common packages' classes: not the game's.
const ENGINE_NAMESPACES: &[&str] = &[
    "UnityEngine", "Unity", "TMPro", "System", "Cinemachine", "Rewired", "DG", "Steamworks", "FMOD", "FMODUnity", "AK", "Photon", "Mirror",
    "Sirenix", "I2", "Doozy", "UnityStandardAssets", "Febucci", "Kino", "Obi", "Pathfinding", "Rewired_", "MoreMountains",
];
/// Numbers of one array or list shown in the list.
const MAX_LIST_NUMBERS: u64 = 16;
/// Levels of subclasses below MonoBehaviour looked for.
const MAX_DEPTH: usize = 10;
/// MonoTypeEnum (IL2CPP's is the same): a bool (one byte, 0 or 1), 2-byte, 4-byte ints,
/// floats, doubles.
const TYPE_BOOLEAN: u8 = 0x02;
const TYPE_I2: u8 = 0x06;
const TYPE_U2: u8 = 0x07;
const TYPE_U4: u8 = 0x09;
const TYPE_R4: u8 = 0x0c;
const TYPE_R8: u8 = 0x0d;
/// Where a native Component keeps its GameObject, and a native GameObject its name (found on
/// the game, `game_object_layout`).
/// The Dictionary values the last list showed, with their paths (`discover` can't name them
/// from the address: an entry isn't a field of an object).
static LISTED: Mutex<Vec<(u32, u64, MonoPath)>> = Mutex::new(Vec::new());
static GAME_OBJECT: Mutex<Option<(u32, Option<(u64, u64)>)>> = Mutex::new(None);

/// Whether the game is a Unity game running C# (Mono with Unity's player or its
/// `<Game>_Data/Managed` assemblies, or IL2CPP): its MonoBehaviours can be listed. Not Mono
/// alone (Terraria's has no MonoBehaviour).
pub fn runs_csharp(pid: u32) -> bool {
    let unity = crate::helper::maps(pid).unwrap_or_default().iter().any(|r| {
        let p = r.path.to_lowercase();
        p.contains("unityplayer") || p.contains("_data/managed/") || p.ends_with("/gameassembly.dll") || p.ends_with("/gameassembly.so")
    });
    unity && runtime(pid).is_some()
}

fn engine_namespace(ns: &str) -> bool {
    ENGINE_NAMESPACES.iter().any(|e| ns == *e || ns.strip_prefix(e).is_some_and(|r| r.starts_with('.')))
}

/// Whether a name has one of `PLAYER_WORDS` as a word, or at a word's end ("Nailgun"), in
/// CamelCase, snake_case or spaced names: not inside another ("mana" in "BloodsplatterManager").
pub fn player_like(name: &str) -> bool {
    let mut words: Vec<String> = Vec::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphabetic() {
            prev_lower = false;
            words.push(String::new());
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower || words.is_empty() {
            words.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase();
        words.last_mut().unwrap().push(c.to_ascii_lowercase());
    }
    words.iter().any(|w| {
        let w = w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w);
        PLAYER_WORDS.iter().any(|p| w == *p || w.ends_with(p) && w.len() > p.len() + 3)
    })
}

/// A GameObject's name: printable text, spaces and brackets too ("Player(Clone)").
fn object_name(mem: &Mem, at: u64) -> Option<String> {
    if at < 0x10000 {
        return None;
    }
    let mut b = [0u8; 64];
    let n = mem.read_at(&mut b, at).ok()?;
    let end = b[..n].iter().position(|&c| c == 0).filter(|&e| e > 0)?;
    let s = std::str::from_utf8(&b[..end]).ok()?;
    (s.chars().all(|c| c == ' ' || c.is_ascii_graphic()) && s.chars().any(|c| c.is_ascii_alphabetic())).then(|| s.to_owned())
}

impl Mono<'_> {
    /// A field's name as shown: a property's backing field by the property's
    /// ("<Gold>k__BackingField" -> "Gold").
    fn shown_name(field: &str) -> String {
        field.strip_prefix('<').and_then(|f| f.split_once(">k__BackingField")).map_or(field.to_owned(), |(n, _)| n.to_owned())
    }

    /// The numbers and flags (bools) an object of class `k` holds in fields of the game's own
    /// classes (not MonoBehaviour's and the engine's): label, offset, helper type.
    fn numbers(&self, k: u64, stop: &[u64]) -> Vec<(String, u64, &'static str)> {
        let mut chain: Vec<u64> = self.chain(k).into_iter().take_while(|c| !stop.contains(c)).collect();
        chain.retain(|&c| self.name(c).is_some_and(|(ns, _)| !engine_namespace(&ns)));
        chain.reverse();
        let mut out = Vec::new();
        for c in chain {
            for (name, off, attrs, t) in self.declared(c) {
                if attrs & NOT_IN_OBJECT != 0 {
                    continue;
                }
                let kind = match self.kind(t) {
                    Some(TYPE_I4 | TYPE_U4) => "i32",
                    Some(TYPE_R4) => "f32",
                    Some(TYPE_R8) => "f64",
                    Some(TYPE_I2 | TYPE_U2) => "u16",
                    Some(TYPE_BOOLEAN) => "bit0",
                    _ => continue,
                };
                out.push((Self::shown_name(&name), off, kind));
            }
        }
        out
    }

    /// The fields of an object of class `k` (the game's own classes') that may hold a
    /// Dictionary: name and offset.
    fn dict_fields(&self, k: u64, stop: &[u64]) -> Vec<(String, u64)> {
        let mut chain: Vec<u64> = self.chain(k).into_iter().take_while(|c| !stop.contains(c)).collect();
        chain.retain(|&c| self.name(c).is_some_and(|(ns, _)| !engine_namespace(&ns)));
        chain.into_iter().flat_map(|c| self.declared(c)).filter(|f| f.2 & NOT_IN_OBJECT == 0 && self.kind(f.3) == Some(TYPE_GENERICINST)).map(|f| (f.0, f.1)).collect()
    }

    /// The fields of an object of class `k` (the game's own classes') that hold another
    /// object, an array or a list: name and offset.
    fn ref_fields(&self, k: u64, stop: &[u64]) -> Vec<(String, u64)> {
        let mut chain: Vec<u64> = self.chain(k).into_iter().take_while(|c| !stop.contains(c)).collect();
        chain.retain(|&c| self.name(c).is_some_and(|(ns, _)| !engine_namespace(&ns)));
        chain.reverse();
        let refs = [TYPE_CLASS, TYPE_GENERICINST, TYPE_SZARRAY];
        chain.into_iter().flat_map(|c| self.declared(c)).filter(|f| f.2 & NOT_IN_OBJECT == 0 && self.kind(f.3).is_some_and(|t| refs.contains(&t))).map(|f| (f.0, f.1)).collect()
    }

    /// The numbers an array or `List<T>` of plain numbers keeps (`int[] resources`): index,
    /// address, helper type; the first `MAX_LIST_NUMBERS` (a list of a thousand is data, not
    /// the player's numbers).
    fn list_numbers(&self, held: u64) -> Vec<(u64, u64, &'static str)> {
        let found = || -> Option<Vec<(u64, u64, &'static str)>> {
            let list = self.list_items(held);
            let array = list.unwrap_or(held);
            let (elem, len) = self.array(array)?;
            let (ns, name) = self.name(elem)?;
            let kind = match (ns.as_str(), name.as_str()) {
                ("System", "Int32" | "UInt32") => "i32",
                ("System", "Single") => "f32",
                ("System", "Double") => "f64",
                ("System", "Int16" | "UInt16") => "u16",
                _ => return None,
            };
            let size = self.number_size(elem)?;
            // A List's array is longer than what it holds: its `_size` says how many.
            let count = match list {
                Some(_) => {
                    let mut n = [0u8; 4];
                    self.mem.read_exact_at(&mut n, held + self.offset(self.class_of(held)?, "_size")?).ok()?;
                    (u32::from_le_bytes(n) as u64).min(len)
                }
                None => len,
            };
            Some((0..count.min(MAX_LIST_NUMBERS)).map(|i| (i, array + 4 * self.lay.w + i * size, kind)).collect())
        };
        found().unwrap_or_default()
    }

    /// The native GameObject of a live Unity component and its name.
    fn game_object(&self, pid: u32, obj: u64, k: u64) -> Option<(u64, String)> {
        let n = self.native(obj, k).filter(|&n| n != 0)?;
        let (go, name) = game_object_layout(pid, self, &[n])?;
        let g = self.word(n + go).filter(|&g| g >= 0x10000)?;
        Some((g, object_name(self.mem, self.word(g + name)?)?))
    }
}

/// Where native Components keep their GameObject and GameObjects their name: the offsets that
/// fit most of these components (a GameObject's component list holds the component, and its
/// name is text). Found once per game.
fn game_object_layout(pid: u32, m: &Mono, natives: &[u64]) -> Option<(u64, u64)> {
    let mut known = GAME_OBJECT.lock().unwrap();
    if let Some((p, found)) = *known {
        if p == pid && (found.is_some() || natives.len() == 1) {
            return found;
        }
    }
    let w = m.lay.w;
    let mut votes: Vec<((u64, u64), usize)> = Vec::new();
    for &n in natives.iter().take(16) {
        for go in (w..0x80).step_by(w as usize) {
            let Some(g) = m.word(n + go).filter(|&g| g >= 0x10000 && g != n) else { continue };
            // Its component list: an array of {type, component} or of components.
            let lists = (w..0x100).step_by(w as usize).any(|off| {
                m.word(g + off).filter(|&a| a >= 0x10000).is_some_and(|a| (0..64).any(|i| m.word(a + i * w) == Some(n)))
            });
            if !lists {
                continue;
            }
            for name in (w..0x100).step_by(w as usize) {
                if m.word(g + name).and_then(|p| object_name(m.mem, p)).is_some_and(|n| n.len() >= 2) {
                    match votes.iter_mut().find(|v| v.0 == (go, name)) {
                        Some(v) => v.1 += 1,
                        None => votes.push(((go, name), 1)),
                    }
                }
            }
        }
    }
    // The most votes; of those, the earliest name (ULTRAKILL Prelude: GameObject at +0x30 of
    // the component, its name at +0x60; later words point to other objects' names).
    votes.sort_by_key(|v| (std::cmp::Reverse(v.1), v.0 .1, v.0 .0));
    let found = votes.first().filter(|v| natives.len() < 3 || v.1 * 2 >= natives.len().min(16)).map(|v| v.0);
    *known = Some((pid, found));
    found
}

/// The player's numbers, by object (see above); None when the game doesn't run Unity's C#.
pub fn player(heap: &Heap) -> Option<Vec<crate::ue::ListedObject>> {
    let runtime = runtime(heap.pid)?;
    let pid = heap.pid;
    let started = std::time::Instant::now();
    let lap = |what: &str| {
        if std::env::var_os("FERRET_DEBUG").is_some() {
            eprintln!("unity list: {what} at {} ms", started.elapsed().as_millis());
        }
    };
    LISTED.lock().unwrap().clear();
    let unity = |class: &str| MonoPath { runtime, namespace: "UnityEngine".into(), class: class.into(), via: Vec::new(), field: String::new() };
    // The class layout is learned from a class's fields: MonoBehaviour declares none,
    // UnityEngine.Object has m_CachedPtr.
    if known_layout(pid).is_none() {
        classes_named(heap, &unity("Object"));
    }
    lap("layout");
    let lay = known_layout(pid)?;
    let m = Mono::new(heap, lay);
    let parent = lay.parent?;
    // The classes below MonoBehaviour. Every class points to itself (at `this`): one pass
    // finds them all, then each one's parents are read (a pass per level took a minute on
    // Low-Budget Repairs' 4.3 GB).
    let w = lay.w as usize;
    let mut classes: Vec<u64> = Vec::new();
    heap.each_chunk(0, |addr, b, fresh| {
        for o in (0..fresh.min(b.len() - b.len() % w)).step_by(w) {
            let v = if w == 8 { u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) } else { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64 };
            if v >= 0x10000 && v + lay.this == addr + o as u64 {
                classes.push(v);
            }
        }
    });
    classes.sort_unstable();
    classes.dedup();
    // MonoBehaviour and UnityEngine.Object by their names, among them (no passes).
    let named = |class: &str| -> Vec<u64> { classes.iter().copied().filter(|&k| m.name(k).is_some_and(|(ns, n)| ns == "UnityEngine" && n == class)).collect() };
    let base = named("MonoBehaviour");
    let cached_ptr = named("Object").into_iter().find_map(|k| m.cached_ptr(k));
    let _ = &unity;
    let below = |k: u64| {
        let mut c = k;
        for _ in 0..MAX_DEPTH {
            match m.parent(c) {
                Some(p) if base.contains(&p) => return true,
                Some(p) if p != c => c = p,
                _ => return false,
            }
        }
        false
    };
    lap("all classes");
    let mut all: Vec<u64> = classes.into_iter().filter(|&k| !base.contains(&k) && below(k)).collect();
    all.sort_unstable();
    all.dedup();
    let _ = parent;
    let debug = std::env::var_os("FERRET_DEBUG").is_some();
    if debug {
        eprintln!("unity list: {:?}, {} MonoBehaviour classes, {} classes below them", runtime, base.len(), all.len());
    }
    let mut games: Vec<u64> = all.into_iter().filter(|&k| m.name(k).is_some_and(|(ns, _)| !engine_namespace(&ns))).collect();
    games.sort_unstable();
    // Their objects: Mono's point to a vtable, whose first word is the class; IL2CPP's to the class.
    let firsts: Vec<u64> = match runtime {
        Runtime::Mono => heap.referrers(&games).into_iter().filter(|&vt| m.word(vt).is_some_and(|k| games.binary_search(&k).is_ok()) && !m.is_class(vt)).collect(),
        Runtime::Il2cpp => games.clone(),
    };
    lap("vtables");
    // (Every one of these classes is a UnityEngine.Object: its native pointer is read
    // straight from the field, not looked up by name for each object; that took 25 s on
    // Low-Budget Repairs.)
    let live = |obj: u64, k: u64| match cached_ptr {
        Some(off) => m.word(obj + off).is_some_and(|n| n != 0 && m.live_native(obj, n)),
        None => m.live(obj, k),
    };
    let mut found: std::collections::HashMap<u64, Vec<u64>> = Default::default();
    let mut order: Vec<u64> = Vec::new();
    let refs = heap.referrers(&firsts);
    lap("pointers to them");
    for obj in refs {
        let Some(k) = m.class_of(obj).filter(|k| games.binary_search(k).is_ok() && live(obj, *k)) else { continue };
        found.entry(k).or_insert_with(|| { order.push(k); Vec::new() }).push(obj);
    }
    let mut by_class: Vec<(u64, Vec<u64>)> = order.into_iter().map(|k| (k, found.remove(&k).unwrap_or_default())).collect();
    if debug {
        let names: Vec<String> = games.iter().take(12).filter_map(|&k| m.name(k)).map(|(ns, n)| format!("{ns}.{n}")).collect();
        eprintln!("unity list: {} game classes ({}), {} vtables or classes pointed to, {} classes with live objects", games.len(), names.join(" "), firsts.len(), by_class.len());
    }
    if debug {
        for (k, objs) in &by_class {
            let mut o = objs.clone();
            o.sort_unstable();
            o.dedup();
            eprintln!("unity list: {:?}: {} live objects ({} found) {:x?}", m.name(*k).map(|n| n.1), o.len(), objs.len(), &o[..o.len().min(6)]);
        }
    }
    by_class.retain(|(_, objs)| {
        let mut o = objs.clone();
        o.sort_unstable();
        o.dedup();
        o.len() <= MAX_PLACES
    });
    // The newest object of each class (a prefab, loaded with the level, comes last).
    let shown: Vec<(u64, u64)> = by_class
        .into_iter()
        .map(|(k, mut objs)| {
            objs.sort_by_key(|&o| std::cmp::Reverse(m.age(o, k)));
            (k, objs[0])
        })
        .collect();
    lap("objects");
    let all_natives: Vec<u64> = shown.iter().filter_map(|&(k, o)| m.native(o, k).filter(|&n| n != 0)).collect();
    game_object_layout(pid, &m, &all_natives);
    // (class, object, GameObject, its name)
    let mut items: Vec<(u64, u64, Option<(u64, String)>)> = shown.iter().map(|&(k, o)| (k, o, m.game_object(pid, o, k))).collect();
    // On a GameObject named like the player's ("Player 1": ULTRAKILL's NewMovement), or of a
    // class named so (its GameObject's other components aren't: StatsManager's are options).
    let main = |k: u64, g: &Option<(u64, String)>| g.as_ref().is_some_and(|(_, n)| player_like(n)) || m.name(k).is_some_and(|(_, n)| player_like(&n));
    // The player's GameObject first, then the rest of theirs, then the game's.
    items.sort_by_key(|(k, _, g)| {
        let (_, class) = m.name(*k).unwrap_or_default();
        let player = g.as_ref().is_some_and(|(_, n)| player_like(n));
        (!main(*k, g), !player, g.as_ref().map(|(_, n)| n.clone()).unwrap_or_default(), class)
    });
    lap("game objects");
    // At most `ue::MAX_LISTED` numbers (Creeper World 4 has ~8000 in a mission): the game's
    // are cut, never the player's (they come first).
    let mut total = 0;
    // (object, class, the field holding it, its holder's age, its holder's class)
    let mut held: Vec<(u64, u64, String, (bool, u32), String)> = Vec::new();
    let mut list: Vec<crate::ue::ListedObject> = items
        .into_iter()
        .filter_map(|(k, obj, g)| {
            let (ns, class) = m.name(k)?;
            let mut fields: Vec<crate::ue::Listed> =
                m.numbers(k, &base).into_iter().map(|(label, off, kind)| crate::ue::Listed { label, addr: obj + off, kind }).collect();
            // The numbers its Dictionaries keep under whole-number keys: "_amounts[3]".
            for (field, off) in m.dict_fields(k, &base) {
                let Some(dict) = m.word(obj + off).filter(|&d| d >= 0x10000) else { continue };
                if std::env::var_os("FERRET_DEBUG").is_some() {
                    eprintln!("unity: {class}.{field} holds a {:?}, {} numbers by key", m.class_of(dict).and_then(|k| m.name(k)), m.dict_numbers(pid, dict).len());
                }
                for (key, addr, kind) in m.dict_numbers(pid, dict) {
                    let label = format!("{}[{}]", Mono::shown_name(&field), key.shown());
                    let path = MonoPath { runtime, namespace: ns.clone(), class: class.clone(), via: Vec::new(), field: format!("{field}[{}]", key.text()) };
                    LISTED.lock().unwrap().push((pid, addr, path));
                    fields.push(crate::ue::Listed { label, addr, kind });
                }
            }
            // The numbers its arrays and lists keep ("resources[1]"), and the plain objects
            // it holds, listed after it (Circle Empires: `General.locallyControlledPlayer`,
            // a `Player` with the wood, food and gold in a `List<int>`).
            for (field, off) in m.ref_fields(k, &base) {
                let Some(v) = m.word(obj + off).filter(|&v| v >= 0x10000) else { continue };
                for (i, addr, kind) in m.list_numbers(v) {
                    fields.push(crate::ue::Listed { label: format!("{}[{i}]", Mono::shown_name(&field)), addr, kind });
                }
                if let Some(k2) = m.class_of(v).filter(|&k2| m.native(v, k2).is_none() && m.name(k2).is_some_and(|(ns, _)| !engine_namespace(&ns))) {
                    held.push((v, k2, field, m.age(obj, k), class.clone()));
                }
            }
            let more = !main(k, &g);
            if fields.is_empty() || more && total + fields.len() > crate::ue::MAX_LISTED {
                return None;
            }
            total += fields.len();
            Some(crate::ue::ListedObject {
                more,
                role: if g.is_some() { "part" } else { "game" },
                owner: g.map(|(_, n)| n),
                class: if ns.is_empty() { class.clone() } else { format!("{ns}.{class}") },
                name: class,
                fields,
            })
        })
        .collect();
    // Each held object once, by its oldest holder (a manager over a button made for this
    // screen), the player's first.
    held.sort_by(|a, b| a.0.cmp(&b.0).then(a.3.cmp(&b.3)));
    held.dedup_by_key(|h| h.0);
    let mut own = Vec::new();
    for (v, k2, field, _, holder) in held {
        let Some((ns, class)) = m.name(k2) else { continue };
        let mut fields: Vec<crate::ue::Listed> = m.numbers(k2, &[]).into_iter().map(|(label, off, kind)| crate::ue::Listed { label, addr: v + off, kind }).collect();
        for (f, off) in m.ref_fields(k2, &[]) {
            let Some(inner) = m.word(v + off).filter(|&x| x >= 0x10000) else { continue };
            for (i, addr, kind) in m.list_numbers(inner) {
                fields.push(crate::ue::Listed { label: format!("{}[{i}]", Mono::shown_name(&f)), addr, kind });
            }
        }
        let more = !player_like(&field) && !player_like(&class);
        if fields.is_empty() || more && total + fields.len() > crate::ue::MAX_LISTED {
            continue;
        }
        total += fields.len();
        let object = crate::ue::ListedObject {
            more,
            role: "linked",
            owner: Some(holder),
            class: if ns.is_empty() { class } else { format!("{ns}.{class}") },
            name: Mono::shown_name(&field),
            fields,
        };
        match more {
            true => list.push(object),
            false => own.push(object),
        }
    }
    own.append(&mut list);
    Some(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_names() {
        for yes in ["PlayerPosInfo", "Player 1", "GunControl", "Nailgun", "player_health", "WeaponCharges", "CoinPurse", "HeroStats"] {
            assert!(player_like(yes), "{yes}");
        }
        for no in ["BloodsplatterManager", "MusicManager", "Envirokills", "Canvas", "Shogun", "StylePlayerless"] {
            assert!(!player_like(no), "{no}");
        }
    }

    #[test]
    fn text_round_trip() {
        let p = MonoPath::parse("mono:NewMovement.hp").unwrap();
        assert_eq!((p.namespace.as_str(), p.class.as_str(), p.field.as_str()), ("", "NewMovement", "hp"));
        assert_eq!(p.text(), "mono:NewMovement.hp");
        assert_eq!(p.describe(), "hp of NewMovement");
        let t = "mono:Game.Player::Stats`1.<Gold>k__BackingField";
        assert_eq!(MonoPath::parse(t).unwrap().text(), t);
        assert!(MonoPath::parse("mono:NewMovement").is_none());
        assert!(MonoPath::parse("mono:New Movement.hp").is_none());
        assert!(MonoPath::parse("gd:a.gd.x").is_none());
        let t = "mono:InventoryManager.Inventory[3]";
        let p = MonoPath::parse(t).unwrap();
        assert_eq!((keyed(&p.field), p.text()), (("Inventory", Some(Key::Int(3))), t.to_owned()));
        let t = "mono:NumenManager.techLevels[\"Energy%20Eff%2E\"]";
        let p = MonoPath::parse(t).unwrap();
        assert_eq!((keyed(&p.field), p.text()), (("techLevels", Some(Key::Text("Energy Eff.".into()))), t.to_owned()));
        assert_eq!(Key::Text("Energy Eff.".into()).text(), "\"Energy%20Eff%2E\"");
        assert_eq!(keyed("hp"), ("hp", None));
        let t = "mono:General.locallyControlledPlayer/resources[1]";
        let p = MonoPath::parse(t).unwrap();
        assert_eq!((p.class.as_str(), p.via.len(), p.field.as_str(), p.text()), ("General", 0, "locallyControlledPlayer/resources[1]", t.to_owned()));
        let t = "mono:Terraria::Main.player[0].statLife";
        let p = MonoPath::parse(t).unwrap();
        assert_eq!((p.class.as_str(), p.via.clone(), p.field.as_str()), ("Main", vec![Step { field: "player".into(), pick: Some(Pick::At(0)) }], "statLife"));
        assert_eq!((p.text(), p.describe()), (t.to_owned(), "statLife of Main.player[0]".to_owned()));
        let t = "mono:Terraria::Main.player[0].inventory[type=9].stack";
        let p = MonoPath::parse(t).unwrap();
        assert_eq!(p.via[1], Step { field: "inventory".into(), pick: Some(Pick::Where("type".into(), 9)) });
        assert_eq!(p.text(), t);
        assert_eq!(MonoPath::parse("mono:Game.instance.gold").unwrap().text(), "mono:Game.instance.gold");
        assert_eq!(MonoPath::parse("mono:A.b[id=-3].c").unwrap().text(), "mono:A.b[id=-3].c");
        assert!(MonoPath::parse("mono:Main.player[x].statLife").is_none());
        assert!(MonoPath::parse("il2cpp:Main.player[0].statLife").is_none());
        let p = MonoPath::parse("il2cpp:CommandBase._ammo").unwrap();
        assert_eq!((p.runtime, p.describe()), (Runtime::Il2cpp, "_ammo of CommandBase".to_owned()));
        assert_eq!(p.text(), "il2cpp:CommandBase._ammo");
    }
}
