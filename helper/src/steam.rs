// What Steam knows about a game (appcache/appinfo/*.vdf, before December 2026 the one file
// appcache/appinfo.vdf): its name, whether it uses Valve
// Anti-Cheat, whether it's played with other people (an MMO always is) and whether it has
// Steam's online leaderboards.

use std::collections::HashMap;
use std::fs::File;
use crate::mem::FileAt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Default)]
pub struct App {
    pub name: String,
    pub vac: bool,
    pub multiplayer: bool,
    pub single_player: bool,
    pub mmo: bool,
    pub leaderboards: bool,
}

impl App {
    /// Played only with other people: an MMO, or not listed as single-player.
    pub fn online_only(&self) -> bool {
        self.mmo || self.multiplayer && !self.single_player
    }
}

/// Store categories: 2 = Single-player, 8 = Valve Anti-Cheat enabled; 1 = Multi-player,
/// 20 = MMO, 36 = Online PvP, 38 = Online Co-op; 25 = Steam Leaderboards.
const SINGLE_PLAYER: &str = "category_2";
const VAC: &str = "category_8";
const LEADERBOARDS: &str = "category_25";
const MMO: &str = "category_20";
const MULTIPLAYER: &[&str] = &["category_1", "category_20", "category_36", "category_38"];

/// The games list asks every second: answers are kept until Steam's files change.
static CACHE: Mutex<Option<HashMap<(PathBuf, u32), (SystemTime, Option<App>)>>> = Mutex::new(None);

/// `steam` = the Steam folder the game was started from (STEAM_COMPAT_CLIENT_INSTALL_PATH),
/// else Steam's usual folders (`os::steam_roots`).
pub fn app(steam: Option<&str>, id: u32) -> Option<App> {
    let roots = steam.map(PathBuf::from).into_iter().chain(crate::os::steam_roots());
    for root in roots {
        let Some((path, files, mtime)) = files(&root.join("appcache")) else { continue };
        let mut cache = CACHE.lock().unwrap();
        let cache = cache.get_or_insert_with(HashMap::new);
        let key = (path, id);
        match cache.get(&key) {
            Some((t, app)) if *t == mtime => return app.clone(),
            _ => {}
        }
        let app = files.iter().find_map(|f| read(f, id));
        cache.insert(key, (mtime, app.clone()));
        return app;
    }
    None
}

/// Steam's files about its games and when the newest changed: the 256 files of
/// `appcache/appinfo` (which of them holds a game isn't known: all are looked through, a few
/// MB), else the older single file.
fn files(cache: &Path) -> Option<(PathBuf, Vec<PathBuf>, SystemTime)> {
    let dir = cache.join("appinfo");
    let mut split: Vec<(PathBuf, SystemTime)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "vdf"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    if let Some(newest) = split.iter().map(|(_, t)| *t).max() {
        split.sort();
        return Some((dir, split.into_iter().map(|(p, _)| p).collect(), newest));
    }
    let old = cache.join("appinfo.vdf");
    let mtime = old.metadata().and_then(|m| m.modified()).ok()?;
    Some((old.clone(), vec![old], mtime))
}

/// Entries are <app id> <size> <header> <binary key-values>, ending with app id 0. Version 29
/// keeps the key names in a string table at the end (its offset follows the magic). Version
/// 30 is one of the 256 files (`read_split`).
fn read(path: &Path, id: u32) -> Option<App> {
    let f = File::open(path).ok()?;
    let mut magic = [0; 4];
    f.read_exact_at(&mut magic, 0).ok()?;
    if u32::from_le_bytes(magic) == 0x0756_442A {
        return read_split(&std::fs::read(path).ok()?, id);
    }
    let bytes = |off: u64, n: usize| {
        let mut b = vec![0; n];
        f.read_exact_at(&mut b, off).ok().map(|_| b)
    };
    let u32_at = |off: u64| bytes(off, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (mut off, header, indexed) = match u32_at(0)? {
        0x0756_4427 => (8, 40, false),
        0x0756_4428 => (8, 60, false),
        0x0756_4429 => (16, 60, true),
        _ => return None,
    };
    loop {
        let (app, size) = (u32_at(off)?, u64::from(u32_at(off + 4)?));
        if app == 0 {
            return None;
        }
        if app == id {
            let data = bytes(off + 8 + header, size.checked_sub(header)? as usize)?;
            let table = if indexed { strings(&f)? } else { Vec::new() };
            return parse(&data, indexed.then_some(&table[..]));
        }
        off += 8 + size;
    }
}

/// One of version 30's files: eleven numbers (the format, the universe, which file of how
/// many, how many apps, the size of their list, how many key names, their size, the data's
/// size, two checksums), the list (per app its id, where its data starts and how long it is,
/// then bytes not needed here), the key names, and each app's data: a 20-byte hash and its
/// key-values.
fn read_split(d: &[u8], id: u32) -> Option<App> {
    const HEADER: usize = 11 * 4;
    let num = |at: usize| Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize);
    let (apps, list, names, names_size) = (num(16)?, num(20)?, num(24)?, num(28)?);
    let names_at = HEADER.checked_add(list)?;
    let data_at = names_at.checked_add(names_size)?;
    let each = list.checked_div(apps).filter(|e| *e >= 12)?;
    let entry = (0..apps).map(|n| HEADER + n * each).find(|at| num(*at) == Some(id as usize))?;
    let start = data_at.checked_add(num(entry + 4)?)?;
    let data = d.get(start..start.checked_add(num(entry + 8)?)?)?;
    let table: Vec<String> = d.get(names_at..data_at)?.split(|b| *b == 0).take(names).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    parse(data.get(20..)?, Some(&table))
}

fn strings(f: &File) -> Option<Vec<String>> {
    let mut b = [0; 8];
    f.read_exact_at(&mut b, 8).ok()?;
    let start = u64::from_le_bytes(b);
    let len = f.metadata().ok()?.len().checked_sub(start)?;
    let mut data = vec![0; len as usize];
    f.read_exact_at(&mut data, start).ok()?;
    let count = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    Some(data[4..].split(|b| *b == 0).take(count).map(|s| String::from_utf8_lossy(s).into_owned()).collect())
}

/// Walks the key-values: type byte, key (table index or C string), value; 0 opens a
/// section and 8 closes one.
fn parse(d: &[u8], table: Option<&[String]>) -> Option<App> {
    let mut p = 0;
    let cstr = |p: &mut usize| {
        let end = *p + d.get(*p..)?.iter().position(|b| *b == 0)?;
        let s = String::from_utf8_lossy(&d[*p..end]).into_owned();
        *p = end + 1;
        Some(s)
    };
    let mut path: Vec<String> = Vec::new();
    let mut app = App::default();
    loop {
        let t = *d.get(p)?;
        p += 1;
        if t == 8 {
            if path.pop().is_none() {
                return Some(app);
            }
            continue;
        }
        let key = match table {
            Some(table) => {
                let i = u32::from_le_bytes(d.get(p..p + 4)?.try_into().ok()?) as usize;
                p += 4;
                table.get(i)?.clone()
            }
            None => cstr(&mut p)?,
        };
        let at = |want: &[&str]| path.iter().map(String::as_str).eq(want.iter().copied());
        if at(&["appinfo", "common", "category"]) {
            app.vac |= key == VAC;
            app.single_player |= key == SINGLE_PLAYER;
            app.mmo |= key == MMO;
            app.leaderboards |= key == LEADERBOARDS;
            app.multiplayer |= MULTIPLAYER.contains(&key.as_str());
        }
        match t {
            0 => path.push(key),
            1 => {
                let s = cstr(&mut p)?;
                if at(&["appinfo", "common"]) && key == "name" {
                    app.name = s;
                }
            }
            2 | 3 | 4 | 6 => p += 4,
            7 | 10 => p += 8,
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One of version 30's files holding one app, Valve Anti-Cheat and single-player.
    #[test]
    fn reads_a_split_file() {
        let keys = ["appinfo", "common", "name", "category", "category_8", "category_2"];
        let key = |kind: u8, i: u32| [vec![kind], i.to_le_bytes().to_vec()].concat();
        let one = 1u32.to_le_bytes().to_vec();
        let data = [vec![0u8; 20], key(0, 0), key(0, 1), key(1, 2), b"A Game\0".to_vec(), key(0, 3), key(2, 4), one.clone(), key(2, 5), one, vec![8, 8, 8, 8]].concat();
        let names: Vec<u8> = keys.iter().flat_map(|k| [k.as_bytes(), &[0]].concat()).collect();
        let head = [0x0756_442A, 1, 0, 256, 1, 80, keys.len() as u32, names.len() as u32, data.len() as u32, 0, 0, 570, 0, data.len() as u32];
        let mut file: Vec<u8> = head.iter().flat_map(|n| n.to_le_bytes()).collect();
        file.extend([vec![0u8; 68], names, data].concat());
        let app = read_split(&file, 570).unwrap();
        assert_eq!(app.name, "A Game");
        assert!(app.vac && app.single_player && !app.mmo && !app.online_only());
        assert!(read_split(&file, 571).is_none());
        // A file cut off anywhere says nothing and doesn't crash.
        for cut in 0..file.len() {
            assert!(read_split(&file[..cut], 570).is_none());
        }
    }
}
