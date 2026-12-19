// What the launcher that started a game knows about it: Steam's app info, Heroic's copy of
// GOG's game database (game modes of Epic, GOG and Amazon games) and Lutris's game name; plus
// the anti-cheat AreWeAntiCheatYet lists for it (bundled, and Heroic's newer copy if there is one).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::sync::{Mutex, OnceLock};

use crate::json::{self, Value};
use crate::steam;

#[derive(Clone, Default)]
pub struct About {
    pub name: Option<String>,
    /// The anti-cheat AreWeAntiCheatYet lists for it: only a warning, it may never run.
    pub listed: Option<String>,
    /// Steam lists Valve Anti-Cheat: it can't be seen running, so the game is refused.
    pub vac: bool,
    pub multiplayer: bool,
    pub online_only: bool,
    /// Its characters are flagged online after edits made offline (`FLAGS_EDITS`).
    pub flags_edits: bool,
    /// Its publisher marks accounts whose saves were edited (`MARKS_ACCOUNTS`): only a warning.
    pub marks_accounts: bool,
    /// Steam lists online leaderboards for it: scores made with edited values show there.
    pub leaderboards: bool,
}

/// GOG's game modes that mean playing with other people, and the ones that are never played alone.
const SHARED_MODES: &[&str] = &["multiplayer", "co-operative", "massively-multiplayer", "battle-royale"];
const ONLINE_MODES: &[&str] = &["massively-multiplayer", "battle-royale"];

/// AreWeAntiCheatYet's games.json (MIT), trimmed by data/areweanticheatyet/update.sh.
const BUNDLED: &str = include_str!("../../data/areweanticheatyet/games.json");

/// AreWeAntiCheatYet entries that are wrong (name, Steam app ID), skipped in its list and
/// Heroic's copy: Prey (2017, Steam 480490) is listed with PunkBuster, which only Prey (2006)
/// had, for its multiplayer.
const WRONG: &[(&str, &str)] = &[("Prey", "480490")];

/// Games whose characters made offline go online later and get flagged there for edited stats
/// or items (FromSoftware's, by Steam app ID): refused even when played offline.
const FLAGS_EDITS: &[(&str, u32)] = &[
    ("Dark Souls: Prepare to Die Edition", 211420),
    ("Dark Souls Remastered", 570940),
    ("Dark Souls II", 236430),
    ("Dark Souls II: Scholar of the First Sin", 335300),
    ("Dark Souls III", 374320),
    ("Elden Ring", 1245620),
    ("Elden Ring Nightreign", 2622380),
    ("Armored Core VI", 1888160),
];

/// Single-player games whose publisher marks accounts with edited saves (kept off leaderboards,
/// co-op or events), by Steam app ID and Epic namespace: a warning, not a refusal (the user's
/// call: the risk is to the player's own account, and many won't mind). Each entry says where
/// that is documented.
/// Bloons TD 6: flagged accounts are kept out of competitive events and matched with other
/// flagged players, and Ninja Kiwi no longer unflags accounts for modding (bloons.fandom.com
/// "Hacking", Steam discussions of app 960090; Ninja Kiwi's support site refused the fetch).
const MARKS_ACCOUNTS: &[(&str, u32, &str)] = &[("Bloons TD 6", 960090, "6a8dfa6e441e4f2f9048a98776c6077d")];

/// The games list asks every second; a game's launcher info doesn't change while it runs.
static CACHE: Mutex<Option<HashMap<String, About>>> = Mutex::new(None);

/// `steam_id` = the Steam app ID the game was started with.
pub fn about(env: &HashMap<String, String>, steam_id: Option<u32>) -> About {
    let heroic = (env.get("HEROIC_APP_RUNNER"), env.get("HEROIC_APP_NAME"));
    let key = match (steam_id, heroic, env.get("GAME_NAME")) {
        (Some(id), ..) => format!("steam {id}"),
        (None, (Some(runner), Some(app)), _) => format!("heroic {runner} {app}"),
        (None, _, Some(name)) => format!("lutris {name}"),
        _ => return About::default(),
    };
    if let Some(a) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return a.clone();
    }
    let a = look_up(env, steam_id);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, a.clone());
    a
}

fn look_up(env: &HashMap<String, String>, steam_id: Option<u32>) -> About {
    let heroic = heroic_dirs(env);
    let mut a = About::default();
    let mut ids = Ids { steam: steam_id, namespace: None };
    if let Some(id) = steam_id {
        if let Some(app) = steam::app(env.get("STEAM_COMPAT_CLIENT_INSTALL_PATH").map(String::as_str), id) {
            a.name = Some(app.name.clone()).filter(|n| !n.is_empty());
            a.multiplayer = app.multiplayer;
            a.online_only = app.online_only();
            a.vac = app.vac;
            a.leaderboards = app.leaderboards;
        }
    } else if let (Some(runner), Some(app)) = (env.get("HEROIC_APP_RUNNER"), env.get("HEROIC_APP_NAME")) {
        heroic_game(&heroic, runner, app, &mut a, &mut ids);
        // The same game's Steam entry, when Steam has seen it (GOG's database gives its ID).
        a.leaderboards = ids.steam.and_then(|id| steam::app(None, id)).is_some_and(|app| app.leaderboards);
    } else if let Some(name) = env.get("GAME_NAME") {
        a.name = Some(name.clone());
    }
    a.flags_edits = ids.steam.is_some_and(|id| FLAGS_EDITS.iter().any(|&(_, f)| f == id));
    a.marks_accounts = MARKS_ACCOUNTS
        .iter()
        .any(|&(_, steam, epic)| ids.steam == Some(steam) || ids.namespace.as_deref() == Some(epic));
    a.listed = listed_anti_cheat(&heroic, &ids, a.name.as_deref());
    // VAC games Steam hasn't shown yet (not in its files about games): AreWeAntiCheatYet's word for it.
    a.vac |= a.listed.as_deref().is_some_and(|l| l.split(" / ").any(|ac| ac == "VAC" || ac == "Valve Anti-Cheat"));
    a
}

struct Ids {
    steam: Option<u32>,
    /// Epic's namespace for the game.
    namespace: Option<String>,
}

/// Heroic's folder from the game's environment (the flatpak's XDG_CONFIG_HOME), then the
/// flatpak's and the native one.
fn heroic_dirs(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let from_env = env.get("XDG_CONFIG_HOME").map(|d| PathBuf::from(d).join("heroic"));
    let usual = [".var/app/com.heroicgameslauncher.hgl/config/heroic", ".config/heroic"].map(|d| home.join(d));
    from_env.into_iter().chain(usual).filter(|d| d.is_dir()).collect()
}

fn load(path: PathBuf) -> Option<Value> {
    json::parse(&fs::read_to_string(path).ok()?)
}

fn heroic_game(dirs: &[PathBuf], runner: &str, app: &str, a: &mut About, ids: &mut Ids) {
    let store = match runner {
        "legendary" => "epic",
        "gog" => "gog",
        "nile" => "amazon",
        _ => return,
    };
    for dir in dirs {
        let cache = dir.join("store_cache");
        if runner == "legendary" {
            let library = load(cache.join("legendary_library.json"));
            let entry = library.as_ref().and_then(|l| {
                l.get("library")?.arr().iter().find(|g| g.get("app_name").and_then(Value::str) == Some(app))
            });
            if let Some(g) = entry {
                a.name = g.get("title").and_then(Value::str).map(str::to_owned);
                ids.namespace = g.get("namespace").and_then(Value::str).map(str::to_owned);
            }
        }
        let info = load(cache.join("gog_api_info.json"));
        let Some(game) = info.as_ref().and_then(|i| i.get(&format!("{store}_{app}"))?.get("game")) else {
            if a.name.is_some() {
                return;
            }
            continue;
        };
        if a.name.is_none() {
            a.name = game.get("title").and_then(Value::str).map(str::to_owned);
        }
        let modes: Vec<&str> =
            game.get("game_modes").map(Value::arr).unwrap_or_default().iter().filter_map(|m| m.get("slug")?.str()).collect();
        let shared = modes.iter().any(|m| SHARED_MODES.iter().any(|s| m.starts_with(s)));
        a.multiplayer = shared;
        let online = modes.iter().any(|m| ONLINE_MODES.iter().any(|s| m.starts_with(s)));
        a.online_only = online || shared && !modes.contains(&"single-player");
        ids.steam = game.get("releases").map(Value::arr).unwrap_or_default().iter().find_map(|r| {
            (r.get("platform_id")?.str()? == "steam").then_some(())?;
            r.get("external_id")?.str()?.parse().ok()
        });
        return;
    }
}

/// The name a flatpak app goes by in the menu: its exported .desktop file's `Name=`, per user
/// or system-wide. A game installed from Flathub has no launcher to ask, and its program
/// name says little ("supertux2", "com.shatteredpixel.shatteredpixeldungeon.jar").
pub fn flatpak_name(app: &str) -> Option<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    [format!("{home}/.local/share/flatpak"), "/var/lib/flatpak".into()]
        .iter()
        .find_map(|dir| fs::read_to_string(format!("{dir}/exports/share/applications/{app}.desktop")).ok())
        .and_then(|text| desktop_name(&text))
}

/// The name of the app-menu entry that starts this program: `Name=` of a .desktop file whose
/// `Exec=` runs it (`stub`: or a program in that folder, an Unreal game's starter). A game
/// set up by hand, by gamefix or by Lobby has no launcher to ask, and its program's name can
/// say little (Witch Cabin Cleanup is "TUE_WitchCabin-Win64-Shipping.exe"). Kept per program
/// (the games list asks every second); one with no entry is looked up again after a minute.
pub fn menu_name(program: &Path, stub: Option<&Path>) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<PathBuf, (Option<String>, Instant)>>> = Mutex::new(None);
    if let Some((name, at)) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(program) {
        if name.is_some() || at.elapsed() < Duration::from_secs(60) {
            return name.clone();
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let user = std::env::var("XDG_DATA_HOME").ok().filter(|d| d.starts_with('/')).unwrap_or(format!("{home}/.local/share"));
    let same = |a: &Path, b: &Path| a == b || fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b));
    let name = [user, "/usr/local/share".into(), "/usr/share".into()].iter().find_map(|dir| {
        let mut files: Vec<PathBuf> = fs::read_dir(format!("{dir}/applications")).ok()?.flatten().map(|e| e.path()).collect();
        files.sort();
        files.iter().filter(|f| f.extension().is_some_and(|e| e == "desktop")).find_map(|f| {
            let text = fs::read_to_string(f).ok()?;
            desktop_exec(&text).filter(|exec| exec_runs(exec, program, stub, same)).and_then(|_| desktop_name(&text))
        })
    });
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(program.to_path_buf(), (name.clone(), Instant::now()));
    name
}

/// `Exec=` of a .desktop file's main group.
fn desktop_exec(text: &str) -> Option<&str> {
    let mut main = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
        } else if let Some(exec) = line.strip_prefix("Exec=").filter(|_| main) {
            return Some(exec);
        }
    }
    None
}

/// Whether one of an Exec line's words is this program's whole path (or a .exe right in
/// `stub`). Whole paths only: a file name alone ("Game.exe") is every RPG Maker game's.
fn exec_runs(exec: &str, program: &Path, stub: Option<&Path>, same: impl Fn(&Path, &Path) -> bool) -> bool {
    exec_words(exec).iter().map(Path::new).filter(|w| w.is_absolute()).any(|w| {
        let named_alike = w.file_name().is_some_and(|n| program.file_name().is_some_and(|p| n.eq_ignore_ascii_case(p)));
        let starter = || {
            let exe = w.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
            exe && stub.is_some_and(|s| w.parent().is_some_and(|dir| same(dir, s)))
        };
        named_alike && same(w, program) || starter()
    })
}

/// An Exec line's words: split at spaces, double quotes keep a word together, a backslash
/// takes the next character as it is.
fn exec_words(exec: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            '\\' => word.extend(chars.next()),
            ' ' if !quoted => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words
}

/// `Name=` of a .desktop file's main group (not a translated `Name[..]=`, not an action's).
fn desktop_name(text: &str) -> Option<String> {
    let mut main = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
        } else if let Some(name) = line.strip_prefix("Name=").filter(|_| main) {
            return Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        }
    }
    None
}

/// AreWeAntiCheatYet's anti-cheat for a game named like one of `names` (its folder and
/// program), whatever started it. Kept per names: the games list asks every second.
pub fn listed_as(env: &HashMap<String, String>, names: &[String]) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let key = names.join("\n");
    if let Some(found) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return found.clone();
    }
    let dirs = heroic_dirs(env);
    let ids = Ids { steam: None, namespace: None };
    let found = names.iter().find_map(|n| listed_anti_cheat(&dirs, &ids, Some(n)));
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, found.clone());
    found
}

/// AreWeAntiCheatYet's entry by Steam app ID, Epic namespace or name (letters and digits only).
fn listed_anti_cheat(dirs: &[PathBuf], ids: &Ids, name: Option<&str>) -> Option<String> {
    static LIST: OnceLock<Option<Value>> = OnceLock::new();
    let simple = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let name = name.map(simple).filter(|n| !n.is_empty());
    let heroic = dirs.iter().find_map(|d| load(d.join("areweanticheatyet.json")));
    let bundled = LIST.get_or_init(|| json::parse(BUNDLED));
    let steam = ids.steam.map(|id| id.to_string());
    heroic.iter().chain(bundled).flat_map(Value::arr).find_map(|g| {
        let store = g.get("storeIds");
        let listed_steam = store.and_then(|s| s.get("steam")?.str());
        let listed_name = g.get("name").and_then(Value::str);
        if WRONG.iter().any(|&(n, id)| listed_name == Some(n) && listed_steam == Some(id)) {
            return None;
        }
        let by_steam = steam.is_some() && listed_steam == steam.as_deref();
        let namespace = store.and_then(|s| s.get("epic")?.get("namespace")?.str());
        let by_epic = ids.namespace.is_some() && namespace == ids.namespace.as_deref();
        let by_name = name.is_some() && listed_name.map(simple) == name;
        if !(by_steam || by_epic || by_name) {
            return None;
        }
        let acs: Vec<&str> = g.get("anticheats").map(Value::arr).unwrap_or_default().iter().filter_map(Value::str).collect();
        (!acs.is_empty()).then(|| acs.join(" / "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_name() {
        let spd = "[Desktop Entry]\nCategories=Game;StrategyGame;\nExec=/usr/bin/flatpak run com.shatteredpixel.shatteredpixeldungeon\nName=Shattered Pixel Dungeon\n";
        assert_eq!(desktop_name(spd).as_deref(), Some("Shattered Pixel Dungeon"));
        let st = "[Desktop Entry]\nName[de]=SuperTux Zwei\nName=SuperTux 2\n\n[Desktop Action Editor]\nName=Level Editor\n";
        assert_eq!(desktop_name(st).as_deref(), Some("SuperTux 2"));
        let action_first = "[Desktop Action New]\nName=New Window\n[Desktop Entry]\nName=Game\n";
        assert_eq!(desktop_name(action_first).as_deref(), Some("Game"));
        assert_eq!(desktop_name("[Desktop Entry]\nName=\n"), None);
    }
    #[test]
    fn menu_entry_runs_program() {
        let exec = r#"/home/p/.local/bin/lobby sandbox witch -- env "WINEPREFIX=/run/media/Games/Witch Cabin Cleanup (Windows setup)" GAMEID=umu-0 /usr/bin/umu-run "/run/media/Games/Witch Cabin Cleanup/TUE_WitchCabin/Binaries/Win64/TUE_WitchCabin-Win64-Shipping.exe" TUE_WitchCabin"#;
        let same = |a: &Path, b: &Path| a == b;
        let shipping = Path::new("/run/media/Games/Witch Cabin Cleanup/TUE_WitchCabin/Binaries/Win64/TUE_WitchCabin-Win64-Shipping.exe");
        assert!(exec_runs(exec, shipping, None, same));
        // Another game's program with the same file name, and a program named in passing.
        assert!(!exec_runs(exec, Path::new("/games/Other/TUE_WitchCabin-Win64-Shipping.exe"), None, same));
        assert!(!exec_runs("/usr/bin/java -jar /games/a.jar", Path::new("/usr/lib/jvm/bin/java"), None, same));
        // The entry starts the Unreal starter; the game runs three folders down.
        let starter = r#"umu-run "/games/New Game/NewGame.exe""#;
        let run = Path::new("/games/New Game/NewGame/Binaries/Win64/NewGame-Win64-Shipping.exe");
        assert!(exec_runs(starter, run, Some(Path::new("/games/New Game")), same));
        assert!(!exec_runs(starter, run, None, same));
        assert_eq!(exec_words(r#"a "b c" d\ e """#), ["a", "b c", "d e", ""]);
        assert_eq!(desktop_exec("[Desktop Action X]\nExec=no\n[Desktop Entry]\nExec=yes --flag\n"), Some("yes --flag"));
    }
}
