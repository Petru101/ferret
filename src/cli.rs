// Text interface (`ferret --cli`): one command per line, used by the test scripts.

use std::io::{self, BufRead, IsTerminal, Write};
use std::time::Duration;

use crate::bar::Kind as GaugeKind;
use crate::core::{self, AutoResult, Core};
use crate::ocr::{Rect, Shown};

const HELP: &str = "vision: window, shot, numbers, watch <n>|<x y w h>, read, auto [seconds], type <n>, copy (a value with no number), moving, still, use <addr>, unpick, matches, reset, undo, redo, confirm-value <name>, forget-shapes, probe <n>, learn-shape <addr>
restarts: save <name>, player (numbers by name, Unreal), save-listed <addr> <name> [label], restore, values, others <name> [seconds] (more like it: use them in the game meanwhile), rename <name> <new name>, set <name> <n>, limit <name> [min] <max>|off, switch (all limits off/on), remove <name>, export [file], import <file>, feedback <message>
system: allow (the helper with your password, for native games under kernel.yama.ptrace_scope 1 or 2)
shared library: shared, share, take <id>, unshare <id>";

fn imported(done: core::Imported) {
    println!("imported {} (not checked yet: confirm-value <name>)", done.added.join(", "));
    for s in &done.skipped {
        println!("skipped {s}");
    }
    for (theirs, now) in &done.renamed {
        println!("renamed {theirs} to {now} (taken)");
    }
    if done.other_build {
        println!("made with another build of the game: some may not be found");
    }
}

fn bound(v: &str) -> Result<Option<f64>, String> {
    match v {
        "-" => Ok(None),
        v => core::parse_number(v).map(Some).ok_or(format!("not a number: {v}")),
    }
}

fn run_command(core: &mut Core, line: &str) -> Result<(), String> {
    let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
    let arg = arg.trim();
    match cmd {
        "sandbox" => core::sandbox_report().iter().for_each(|l| println!("{l}")),
        "games" => {
            for g in core.games() {
                let id = g.app_id.map(|id| format!("  [SteamAppId={id}]")).unwrap_or_default();
                let refused = match &g.refused {
                    Some(core::Refusal::AntiCheat(ac)) => format!("  [refused: {ac}]"),
                    Some(core::Refusal::AntiCheatElsewhere(ac)) => format!("  [refused: {ac} runs on the computer]"),
                    Some(core::Refusal::OnlineOnly) => "  [refused: online only]".into(),
                    Some(core::Refusal::Vac) => "  [refused: Valve Anti-Cheat]".into(),
                    Some(core::Refusal::FlagsEdits) => "  [refused: flags edited characters online]".into(),
                    None => String::new(),
                };
                let ships = g.ships.as_ref().map(|ac| format!("  [ships {ac}]")).unwrap_or_default();
                let mp = if g.multiplayer { "  [multiplayer]" } else { "" };
                let marks = if g.marks_accounts { "  [marks edited accounts]" } else { "" };
                let boards = if g.leaderboards { "  [leaderboards]" } else { "" };
                let resident = g.resident.as_ref().map(|ac| format!("  [{ac} always on]")).unwrap_or_default();
                let name = g.name.map(|n| format!("  ({n})")).unwrap_or_default();
                println!("{:>7}  {}{name}{id}{refused}{ships}{mp}{marks}{boards}{resident}", g.pid, g.exe);
            }
        }
        "attach" => {
            let pid = arg.parse().map_err(|_| "usage: attach <pid>")?;
            core.attach(pid)?;
        }
        // The helper again through pkexec (the desktop asks for the password): for native games
        // on systems with kernel.yama.ptrace_scope 1 or 2.
        "allow" => core.allow_with_password().map(|_| println!("helper runs with your password"))?,
        "window" => core.start_capture().map(|_| println!("capturing window"))?,
        "shot" => println!("saved {}", core.frame()?.display()),
        "numbers" => {
            let (frame, words) = core.numbers()?;
            for (i, w) in words.iter().enumerate() {
                let r = w.rect;
                println!("{i:>3}  {:<12} at {},{} {}x{}  conf {:.0}", w.text, r.x, r.y, r.w, r.h, w.conf);
            }
            println!("{} numbers found (frame: {})", words.len(), frame.display());
        }
        "watch" => {
            let nums: Vec<u32> = arg.split_whitespace().filter_map(|n| n.parse().ok()).collect();
            let area = match nums.as_slice() {
                [i] => core.word_area(*i as usize).ok_or("no such number, run `numbers` first")?,
                [x, y, w, h] => Rect { x: *x, y: *y, w: *w, h: *h },
                _ => return Err("usage: watch <n> | watch <x> <y> <w> <h>".into()),
            };
            core.set_area(area);
            println!("watching {},{} {}x{}", area.x, area.y, area.w, area.h);
            match core.read()? {
                Some(n) => println!("reads {n}"),
                None => println!("no number read there yet (crop: {})", core::cache_dir().join("area.png").display()),
            }
        }
        "bar" => {
            let nums: Vec<u32> = arg.split_whitespace().filter_map(|n| n.parse().ok()).collect();
            let [x, y, w, h] = nums[..] else { return Err("usage: bar <x> <y> <w> <h> (around a bar or a row of icons)".into()) };
            core.set_area(Rect { x, y, w, h });
            core.read_picked()?;
            match core.pick_bar()? {
                GaugeKind::Bar => println!("watching a bar at {x},{y} {w}x{h}"),
                GaugeKind::Icons => println!("watching a row of icons at {x},{y} {w}x{h}"),
            }
        }
        "read" => println!("{:?}", core.read()?),
        // The value types new searches look for, as the window's More menu sets them: `types
        // i32,f32,f64,xor`, or `types` for all.
        "types" => {
            let kinds: Option<Vec<core::Kind>> = arg.split(',').filter(|k| !k.trim().is_empty()).map(|k| core::Kind::parse(k.trim())).collect();
            core.scan_kinds = kinds.ok_or("usage: types [i32,f32,f64,xor,u16]")?;
            println!("searching {}", if core.scan_kinds.is_empty() { "all types".to_owned() } else { arg.to_owned() });
        }
        "auto" => match core.auto(Duration::from_secs(arg.parse().unwrap_or(600)))? {
            AutoResult::Found(loc) => println!("found it at 0x{:x} ({})", loc.addr, loc.kind.describe()),
            AutoResult::Several(n) => println!("{n} candidates left"),
            AutoResult::PutBack(n) => println!("{n} candidates left; the game put every test value back"),
            AutoResult::Unsure(why) => println!("{why} Kept: 1 candidate left"),
            AutoResult::Check(n) => println!("{n} candidates left; the game changed one of them: type the number it shows now"),
            AutoResult::StartedOver(why, n, _) => println!("{why} {n} candidates left"),
        },
        "type" => match core.typed(crate::ocr::Shown::parse(arg).ok_or("usage: type <n> (1250, 1.5, 3:17)")?)? {
            AutoResult::Found(loc) => println!("found it at 0x{:x} ({})", loc.addr, loc.kind.describe()),
            AutoResult::Several(n) => println!("{n} candidates left"),
            AutoResult::PutBack(n) => println!("{n} candidates left; the game put every test value back"),
            AutoResult::Unsure(why) => println!("{why} Kept: 1 candidate left"),
            AutoResult::Check(n) => println!("{n} candidates left; the game changed one of them: type the number it shows now"),
            AutoResult::StartedOver(why, n, _) => println!("{why} {n} candidates left"),
        },
        "copy" => {
            core.copy_memory()?;
            println!("copied: now moving or still, or down, up, same or changed");
        }
        // No Number?'s readings, one at a time (the window takes one every 2 s).
        "moving" | "still" => {
            let motion = if cmd == "moving" { core::Motion::Moving } else { core::Motion::Still };
            println!("{} candidates left", core.phase_step(motion)?);
        }
        // No Number?'s other way: what the value did since the last answer.
        "down" | "up" | "same" | "changed" => {
            let how = core::Compare::parse(cmd).ok_or("usage: down|up|same|changed")?;
            println!("{} candidates left", core.compare_step(how)?);
        }
        // Use This One on a listed place, and taking it back as a failed save does.
        "use" => {
            let loc = core::parse_loc(arg).ok_or("usage: use <hex addr[:type]>")?;
            core.choose(loc)?;
            println!("picked 0x{:x}", loc.addr);
        }
        // Tests: a place found another way becomes the only match.
        "track" => {
            let locs: Option<Vec<_>> = arg.split_whitespace().map(core::parse_loc).collect();
            core.track(&locs.filter(|l| !l.is_empty()).ok_or("usage: track <hex addr[:type]>...")?)?;
            println!("tracking {arg}");
        }
        "unpick" => match core.unpick() {
            Some(n) => println!("took back the pick: {n} candidates"),
            None => println!("the last step wasn't a pick: nothing taken back"),
        },
        "try" => {
            let (loc, v) = arg.split_once(' ').ok_or("usage: try <hex addr[:type]> <n>")?;
            let loc = core::parse_loc(loc).ok_or("usage: try <hex addr[:type]> <n>")?;
            let (left, msg) = core.try_match(loc, v.trim())?;
            println!("{msg} ({} left)", left.len());
        }
        "matches" => {
            for m in core.matches() {
                println!("0x{:x} = {}{}", m.loc.addr, m.value, m.about.map_or(String::new(), |a| format!("  ({a})")));
            }
        }
        "reset" => core.reset(),
        "undo" => {
            let (n, what) = core.undo()?;
            println!("undid {what}: {n} candidates");
        }
        "confirm-value" => println!("{}", core.confirm_paths(arg)?),
        "forget-shapes" => println!("forgot {}", core::kinds_of_places(core.forget_shapes()?)),
        "redo" => {
            let (n, what) = core.redo()?;
            println!("redid {what}: {n} candidates");
        }
        "learn-shape" => core.learn_shape(core::parse_loc(arg).ok_or("usage: learn-shape <hex addr[:type]>")?),
        "probe" => {
            let n = Shown::parse(arg).ok_or("usage: probe <the number the game shows now>")?;
            // No number to check it against here: the one the game changed is taken.
            if let core::Probed::Moved(places) = core.probe(&n)? {
                core.choose(places[0].0)?;
            }
        }
        "save" => {
            core.save(arg)?;
        }
        // The Browse tab's list: the player's numbers by name (Unreal games).
        "player" => {
            for o in core.player_values()? {
                println!("{} ({}, {:?}{})", o.name, o.class, o.belongs, if o.more { ", more" } else { "" });
                for f in o.fields {
                    println!("  {}  {} = {}", f.loc, f.label, f.value.map_or("?".into(), |v| core::number_text(v, None)));
                }
            }
        }
        // One-click tweaks (Unreal's, RPG Maker's): "tweaks" lists them, "tweak <id> on|off".
        "tweaks" => {
            for t in core.tweaks()? {
                println!("{} {}{}", t.id, if t.on { "on" } else { "off" }, if t.waiting { ", waiting" } else { "" });
            }
        }
        "tweak" => {
            let (id, state) = arg.split_once(' ').ok_or("usage: tweak <id> on|off")?;
            core.set_tweak(id, state.trim() == "on")?;
        }
        "save-listed" => {
            let usage = "usage: save-listed <hex addr:type> <name> [the list's label]";
            let (loc, rest) = arg.split_once(' ').ok_or(usage)?;
            let (name, label) = match rest.split_once(' ') {
                Some((n, l)) => (n, Some(l)),
                None => (rest, None),
            };
            core.save_listed(name, core::parse_loc(loc).ok_or(usage)?, label)?;
        }
        "restore" => core.restore()?,
        "export" => {
            let export = core.export()?;
            for l in &export.left_out {
                eprintln!("left out {l}");
            }
            match arg {
                "" => print!("{}", export.text),
                path => {
                    std::fs::write(path, &export.text).map_err(|e| e.to_string())?;
                    println!("exported {} values to {path}", export.count);
                }
            }
        }
        // Sends a report with Ferret's log, as Send Feedback does (tests: FERRET_SERVER).
        "feedback" => {
            let report = crate::feedback::Report {
                id: crate::online::new_id(),
                message: arg.to_owned(),
                contact: String::new(),
                game: None,
                log: crate::feedback::log_text(),
                profile: None,
            };
            report.send()?;
            println!("feedback sent as {}", report.id);
        }
        "import" => {
            let text = std::fs::read_to_string(arg).map_err(|e| format!("usage: import <file>: {e}"))?;
            imported(core.import(&text, None)?);
        }
        // The shared library (library.rs): uploads for this game, sharing its values, taking
        // one, deleting one's own.
        "shared" => {
            let (game, steam, build) = core.library_key()?;
            for p in crate::library::list(&game, steam.as_deref())? {
                let same = if p.build.is_some() && p.build == build { "  [this build]" } else { "" };
                let mine = if p.mine { "  [mine]" } else { "" };
                println!("{}  {}  worked {} failed {}  {}{same}{mine}", p.id, p.day, p.worked, p.failed, p.names);
            }
        }
        "share" => {
            let export = core.export()?;
            println!("shared as {}", crate::library::upload(&export.text)?);
        }
        "take" => {
            let id = crate::online::parse_id(arg).ok_or("usage: take <upload id>")?;
            let text = crate::library::download(&id)?;
            imported(core.import(&text, Some(&id))?);
        }
        "report" => {
            let id = crate::online::parse_id(arg).ok_or("usage: report <upload id>")?;
            crate::library::report(&id)?;
            println!("reported {id}");
        }
        "unshare" => {
            let id = crate::online::parse_id(arg).ok_or("usage: unshare <upload id>")?;
            crate::library::delete(&id)?;
            println!("deleted {id}");
        }
        "others" => {
            let (name, secs) = arg.split_once(' ').unwrap_or((arg, "30"));
            let secs = secs.trim().parse().map_err(|_| "usage: others <name> [seconds]")?;
            println!("{}", core.find_others(name, Duration::from_secs(secs))?);
        }
        "rename" => {
            let (name, to) = arg.split_once(' ').ok_or("usage: rename <name> <new name>")?;
            println!("renamed {name} to {}", core.rename(name, to)?);
        }
        "move" => {
            let mut words = arg.split_whitespace();
            let (Some(name), Some(how), Some(to)) = (words.next(), words.next(), words.next()) else {
                return Err("usage: move <name> before|after <other name>".into());
            };
            core.move_value(name, to, how == "after")?;
            println!("moved {name} {how} {to}");
        }
        "remove" => {
            core.remove(arg)?;
            println!("removed {arg}");
        }
        "values" => {
            for v in core.values()? {
                let limit = v
                    .limit_state
                    .map(|s| format!("  kept {}, {s}", core::limit_text(v.min, v.max)))
                    .unwrap_or_default();
                let value = v.value.map_or("??".into(), |n| core::number_text(n, v.decimals));
                let doubt = v.doubtful.map(|d| format!("  not written: {d}")).unwrap_or_default();
                let places = if v.places > 1 { format!("  in {} places", v.places) } else { String::new() };
                println!("{:<12} {value} (at 0x{:x}, {}){places}{limit}{doubt}", v.name, v.addr, v.kind.describe());
            }
        }
        "switch" => {
            let (on, names) = core.switch_limits()?;
            println!("limits {}: {}", if on { "on" } else { "off" }, names.join(", "));
        }
        "limit" => {
            let f: Vec<&str> = arg.split_whitespace().collect();
            let usage = "usage: limit <name> <max> | limit <name> <min> <max> | limit <name> off";
            let (min, max) = match f.get(1..).unwrap_or_default() {
                ["off"] => (None, None),
                [max] => (None, bound(max)?),
                [min, max] => (bound(min)?, bound(max)?),
                _ => return Err(usage.into()),
            };
            core.limit(f.first().ok_or(usage)?, min, max)?;
        }
        "set" if arg.split_whitespace().next().is_some_and(|n| n.parse::<f64>().is_err()) => {
            let mut it = arg.split_whitespace();
            let name = it.next().unwrap_or_default();
            let value = it.next().and_then(core::parse_number).ok_or("usage: set <name> <n>")?;
            core.set(name, value)?;
        }
        _ => {
            for l in core.raw(line) {
                println!("{l}");
            }
            if cmd == "help" || cmd == "?" {
                println!("{HELP}");
            }
        }
    }
    Ok(())
}

pub fn run() {
    let mut core = match Core::new(Box::new(|msg| println!("{msg}")), "ferret-cli.log") {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let interactive = io::stdin().is_terminal();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if interactive {
            print!("> ");
            io::stdout().flush().ok();
        }
        let Some(Ok(line)) = lines.next() else { break };
        let line = line.trim().to_owned();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !interactive {
            println!("> {line}");
        }
        if line == "quit" || line == "exit" {
            break;
        }
        // A helper that stopped is started again first (the log says so).
        core.check_helper();
        if let Err(e) = run_command(&mut core, &line) {
            println!("error: {e}");
        }
        // And one the command found gone: killed while Windows didn't report it ended yet, it
        // answered nothing, and its limits waited for the next command to hold again.
        core.check_helper();
        io::stdout().flush().ok();
    }
}
