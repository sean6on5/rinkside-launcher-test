//! Roster saves: the rosters the game writes when you save them (Customize > Save > Rosters),
//! one file starting "RosterFile". Mods often share their rosters this way rather than as
//! `db/` files. Putting one in the player's saves lets the game load it like one of their own.
//!
//! The saves folder (`Config::save_dir`) holds a folder per game profile (its XUID, e.g.
//! `E000000063CD98F9`), laid out like an emulator's content folder:
//! `<xuid>/454109EC/00000001/<file>/<file>` is the save and
//! `<xuid>/454109EC/Headers/00000001/<file>.header` its name in the game (328 bytes).
//! Xenia keeps its saves the same way, but with a full console package header ("CON ").

use std::path::{Path, PathBuf};

const TITLE: &str = "454109EC";
const TITLE_ID: u32 = 0x4541_09EC;
const SAVEGAMES: &str = "00000001";
const MAGIC: &[u8] = b"RosterFile";
/// The game lists a save under Rosters by this prefix of its name.
const ROSTER_PREFIX: &str = "ROSTER1";
const HEADER_LEN: usize = 0x148;
/// Saves are a few MB; anything much bigger isn't one.
const MAX_SIZE: u64 = 64 << 20;

/// `path` is a roster save (by its first bytes).
pub fn is_roster_save(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() > MAX_SIZE {
        return false;
    }
    let mut head = [0u8; 10];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == MAGIC
}

fn utf16be(raw: &[u8]) -> String {
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// The name a save's header gives it in the game (with its "ROSTER1" prefix), from the
/// launcher's own headers or Xenia's ("CON " packages: the display name at 0x411).
fn header_display_name(header: &[u8]) -> Option<String> {
    let name = match header.get(..4)? {
        b"CON " | b"LIVE" | b"PIRS" => utf16be(header.get(0x411..0x411 + 256)?),
        _ if header.len() >= HEADER_LEN => utf16be(header.get(8..8 + 256)?),
        _ => return None,
    };
    Some(name).filter(|n| !n.is_empty())
}

/// The header beside a save laid out like the game's (…/00000001/<file>/<file>).
fn header_beside(save: &Path) -> Option<PathBuf> {
    let file = save.file_name()?;
    let slot = save.parent()?;
    let savegames = slot.parent()?;
    let title = savegames.parent()?;
    Some(title.join("Headers").join(savegames.file_name()?).join(format!("{}.header", file.to_string_lossy())))
}

/// What to call a picked save: its name in the game without the prefix ("" when it has
/// none), from the header beside it; else its file name.
pub fn save_name(save: &Path) -> String {
    let display = header_beside(save).and_then(|h| std::fs::read(h).ok()).and_then(|h| header_display_name(&h));
    match display {
        Some(d) => d.strip_prefix(ROSTER_PREFIX).unwrap_or(&d).trim().to_string(),
        None => save.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    }
}

/// Every roster save in a folder and its subfolders (a mod's), as paths.
pub fn find_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let p = e.path();
            if kind.is_dir() {
                stack.push(p);
            } else if kind.is_file() && p.extension().is_none() && is_roster_save(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// The game profiles in a saves folder (folders named by a 16-digit XUID), as (folder, XUID).
fn profiles(save_dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut out: Vec<(PathBuf, u64)> = std::fs::read_dir(save_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let xuid = (name.len() == 16).then(|| u64::from_str_radix(&name, 16).ok()).flatten()?;
            Some((e.path(), xuid))
        })
        .collect();
    out.sort();
    out
}

/// The launcher's 328-byte header: device 1, save game, the name, the file's name, profile, title.
fn make_header(display: &str, file: &str, xuid: u64) -> Vec<u8> {
    let mut h = vec![0u8; HEADER_LEN];
    h[0..4].copy_from_slice(&1u32.to_be_bytes());
    h[4..8].copy_from_slice(&1u32.to_be_bytes());
    for (i, u) in display.encode_utf16().take(127).enumerate() {
        h[8 + 2 * i..10 + 2 * i].copy_from_slice(&u.to_be_bytes());
    }
    let name = file.as_bytes();
    h[0x108..0x108 + name.len().min(41)].copy_from_slice(&name[..name.len().min(41)]);
    h[0x138..0x140].copy_from_slice(&xuid.to_be_bytes());
    h[0x140..0x144].copy_from_slice(&TITLE_ID.to_be_bytes());
    h
}

/// The time now (UTC) as the game names its saves: yyyymmddhhmmss.
fn now_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Puts a roster save into every game profile in `save_dir`, named `name` in the game.
/// Returns how many profiles got it; an error when there are none yet (the game makes one
/// the first time it starts) or it isn't a roster save.
pub fn install(save_dir: &Path, save: &Path, name: &str) -> Result<usize, String> {
    if !is_roster_save(save) {
        return Err("that isn't a roster save (the game's saved rosters start with \"RosterFile\")".into());
    }
    let profiles = profiles(save_dir);
    if profiles.is_empty() {
        return Err("start the game once first, so it makes your profile's saves folder".into());
    }
    let data = std::fs::read(save).map_err(|e| format!("can't read {}: {e}", save.display()))?;
    let display = format!("{ROSTER_PREFIX}{}", name.trim());
    let stamp = now_stamp();
    for (dir, xuid) in &profiles {
        let title = dir.join(TITLE);
        let headers = title.join("Headers").join(SAVEGAMES);
        // Already there (the same rosters): only its name changes.
        let same = std::fs::read_dir(title.join(SAVEGAMES)).into_iter().flatten().flatten().find_map(|e| {
            let f = e.file_name().to_string_lossy().into_owned();
            let p = e.path().join(&f);
            (std::fs::metadata(&p).map(|m| m.len() == data.len() as u64).unwrap_or(false) && std::fs::read(&p).ok()? == data).then_some(f)
        });
        if let Some(file) = same {
            std::fs::create_dir_all(&headers).map_err(|e| e.to_string())?;
            std::fs::write(headers.join(format!("{file}.header")), make_header(&display, &file, *xuid))
                .map_err(|e| format!("can't write the save's name: {e}"))?;
            record(save_dir, dir, &file, true);
            continue;
        }
        // A file name of its own (the game's are "ROSTER <date>"), never over one of the player's.
        let mut n = 0;
        let file = loop {
            let f = if n == 0 { format!("ROSTER {stamp}") } else { format!("ROSTER {stamp}-{n}") };
            if !title.join(SAVEGAMES).join(&f).exists() {
                break f;
            }
            n += 1;
        };
        let folder = title.join(SAVEGAMES).join(&file);
        std::fs::create_dir_all(&folder).and_then(|_| std::fs::create_dir_all(&headers)).map_err(|e| e.to_string())?;
        std::fs::write(folder.join(&file), &data).map_err(|e| format!("can't write the save: {e}"))?;
        std::fs::write(headers.join(format!("{file}.header")), make_header(&display, &file, *xuid))
            .map_err(|e| format!("can't write the save's name: {e}"))?;
        record(save_dir, dir, &file, true);
    }
    Ok(profiles.len())
}

/// Takes the copies of `save` (the same bytes) out of every game profile in `save_dir`,
/// so the game can't load them; the player's other saves stay. How many went.
pub fn uninstall(save_dir: &Path, save: &Path) -> usize {
    let Ok(data) = std::fs::read(save) else { return 0 };
    let mut gone = 0;
    for (dir, _) in profiles(save_dir) {
        let title = dir.join(TITLE);
        for e in std::fs::read_dir(title.join(SAVEGAMES)).into_iter().flatten().flatten() {
            let f = e.file_name().to_string_lossy().into_owned();
            let p = e.path().join(&f);
            let same = std::fs::metadata(&p).map(|m| m.len() == data.len() as u64).unwrap_or(false)
                && std::fs::read(&p).map(|b| b == data).unwrap_or(false);
            if same && std::fs::remove_dir_all(e.path()).is_ok() {
                let _ = std::fs::remove_file(title.join("Headers").join(SAVEGAMES).join(format!("{f}.header")));
                record(save_dir, &dir, &f, false);
                gone += 1;
            }
        }
    }
    gone
}

/// The launcher's list of the roster saves it put in the game's saves ("<profile>/<file>" a line),
/// so it can take them out again even after their mod is gone from the library.
const RECORD: &str = "launcher-roster-saves.txt";

fn record_lines(save_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(save_dir.join(RECORD)).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect()
}

fn record(save_dir: &Path, profile: &Path, file: &str, add: bool) {
    let key = format!("{}/{file}", profile.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let mut lines = record_lines(save_dir);
    lines.retain(|l| *l != key);
    if add {
        lines.push(key);
    }
    let _ = std::fs::write(save_dir.join(RECORD), lines.join("\n"));
}

/// Takes out every roster save the launcher put in (as listed in its record) whose bytes aren't
/// one of `keep`: the rosters of mods that were switched off or removed. How many went.
pub fn uninstall_all_except(save_dir: &Path, keep: &[PathBuf]) -> usize {
    let keep: Vec<Vec<u8>> = keep.iter().filter_map(|k| std::fs::read(k).ok()).collect();
    let mut gone = 0;
    for key in record_lines(save_dir) {
        let Some((profile, file)) = key.split_once('/') else { continue };
        let title = save_dir.join(profile).join(TITLE);
        let folder = title.join(SAVEGAMES).join(file);
        let kept = std::fs::read(folder.join(file)).map(|b| keep.contains(&b)).unwrap_or(false);
        if kept {
            continue;
        }
        if !folder.exists() || std::fs::remove_dir_all(&folder).is_ok() {
            let _ = std::fs::remove_file(title.join("Headers").join(SAVEGAMES).join(format!("{file}.header")));
            record(save_dir, &save_dir.join(profile), file, false);
            gone += 1;
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brings_in_a_xenia_roster_save() {
        let dir = std::env::temp_dir().join(format!("rinkside-roster-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Xenia's: content/<xuid>/454109EC/00000001/ROSTER 1/ROSTER 1 and a CON header.
        let xenia = dir.join("xenia/E030000005B40256").join(TITLE);
        let slot = xenia.join(SAVEGAMES).join("ROSTER 1");
        std::fs::create_dir_all(&slot).unwrap();
        let save = slot.join("ROSTER 1");
        std::fs::write(&save, b"RosterFile\0\0rest").unwrap();
        let mut con = vec![0u8; 0x1000];
        con[..4].copy_from_slice(b"CON ");
        for (i, u) in "ROSTER1Legacy Mod".encode_utf16().enumerate() {
            con[0x411 + 2 * i..0x413 + 2 * i].copy_from_slice(&u.to_be_bytes());
        }
        std::fs::create_dir_all(xenia.join("Headers").join(SAVEGAMES)).unwrap();
        std::fs::write(xenia.join("Headers").join(SAVEGAMES).join("ROSTER 1.header"), con).unwrap();
        assert_eq!(save_name(&save), "Legacy Mod");
        assert_eq!(find_in(&dir.join("xenia")), vec![save.clone()]);

        let saves = dir.join("saves");
        std::fs::create_dir_all(saves.join("cache")).unwrap();
        assert!(install(&saves, &save, "Legacy Mod").is_err()); // no profile yet
        std::fs::create_dir_all(saves.join("E000000063CD98F9")).unwrap();
        assert_eq!(install(&saves, &save, "Legacy Mod").unwrap(), 1);
        assert_eq!(install(&saves, &save, "Fantasy League").unwrap(), 1); // the same save, renamed
        let headers: Vec<_> = std::fs::read_dir(saves.join("E000000063CD98F9").join(TITLE).join("Headers").join(SAVEGAMES))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(headers.len(), 1);
        let h = std::fs::read(&headers[0]).unwrap();
        assert_eq!(h.len(), HEADER_LEN);
        assert_eq!(header_display_name(&h).unwrap(), "ROSTER1Fantasy League");
        assert_eq!(&h[0x138..0x140], &0xE000000063CD98F9u64.to_be_bytes());
        assert_eq!(&h[0x140..0x144], &[0x45, 0x41, 0x09, 0xEC]);
        let file = headers[0].file_stem().unwrap().to_string_lossy().into_owned();
        let copied = saves.join("E000000063CD98F9").join(TITLE).join(SAVEGAMES).join(&file).join(&file);
        assert_eq!(std::fs::read(&copied).unwrap(), b"RosterFile\0\0rest");
        assert_eq!(save_name(&copied), "Fantasy League");
        assert!(install(&saves, &dir.join("nope"), "x").is_err());
        assert_eq!(uninstall(&saves, &save), 1);
        assert!(!copied.exists());
        assert_eq!(std::fs::read_dir(saves.join("E000000063CD98F9").join(TITLE).join("Headers").join(SAVEGAMES)).unwrap().count(), 0);
        // Put in again, then its mod is gone: the record still takes it out; kept ones stay.
        install(&saves, &save, "Legacy Mod").unwrap();
        assert_eq!(uninstall_all_except(&saves, &[save.clone()]), 0);
        assert_eq!(uninstall_all_except(&saves, &[]), 1);
        assert_eq!(std::fs::read_dir(saves.join("E000000063CD98F9").join(TITLE).join(SAVEGAMES)).unwrap().count(), 0);
        assert!(record_lines(&saves).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
