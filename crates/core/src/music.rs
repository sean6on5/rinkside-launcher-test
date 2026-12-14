//! The game's music: `game/audio/music/music_samples.sbs` holds every song
//! (EA SndPlayer streams, each starting `48 00 00 0C`, one after another), and
//! the end of `music_samples.sbr` is the table of where each starts: a count
//! (big-endian u32 at 0x1C), then that many big-endian u32 offsets into the
//! .sbs, last in the file, in .sbs order.
//!
//! The game's own music is `_compiled/audio/music`; RinkSide's picture packs
//! bring their own (`_mods/audio/music`, the "music" chunk). The songs the
//! player puts in go into the "My music" mod (`<install>/mods/my-music`), a
//! copy of those two files with the new streams in place and the moved
//! offsets, laid down over the packs like any mod. Removing it, or a song
//! from it, brings back RinkSide's.
//!
//! Songs are converted from .wav with EA's Sound eXchange (sx.exe, which the
//! player supplies), and decoded for listening with vgmstream-cli.

use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const SBS: &str = "music_samples.sbs";
const SBR: &str = "music_samples.sbr";
const NAMES: &str = "music_names.json";
/// The mod the player's songs go into.
pub const MOD_ID: &str = "my-music";

/// The slots: which sound each is, its category and what it was on the disc
/// (music_catalog.json, from the community's sound tables).
const CATALOG: &str = include_str!("music_catalog.json");

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Slot {
    pub index: usize,
    pub sound_id: String,
    /// "Menu Music", "Intro Music", "Team Goal Music", "Shared Goal Music",
    /// "Away Goal Music", "General Arena Music", "Organ", "Anthems", "NHL 94 Mode Music", "Other".
    pub category: String,
    /// When it plays, or what it was on the disc.
    pub description: String,
    /// The song in it now, as best known ("" when unknown).
    pub song: String,
    /// The song RinkSide (or the game) has in it, without the player's ("" when unknown).
    pub base_song: String,
    pub size: u64,
    /// The player put a song of their own in.
    pub changed: bool,
}

/// Where the music is before the player's songs: RinkSide's packs' copy, else the game's own.
/// (Mods must be out of `_mods`: `mods::remove_mods`.)
pub fn base_dir(install: &Path) -> PathBuf {
    let data = crate::packs::game_data_dir(install);
    let packs = data.join("_mods").join("audio").join("music");
    if packs.join(SBS).is_file() && packs.join(SBR).is_file() {
        packs
    } else {
        data.join("_compiled").join("audio").join("music")
    }
}

/// The "My music" mod's copy.
pub fn work_dir(install: &Path) -> PathBuf {
    crate::mods::library_dir(install).join(MOD_ID).join("files").join("audio").join("music")
}

/// The music as the game will have it: the player's copy, else the base.
fn current_dir(install: &Path) -> PathBuf {
    let work = work_dir(install);
    if work.join(SBS).is_file() && work.join(SBR).is_file() { work } else { base_dir(install) }
}

/// The .sbs offsets in `sbr`: (where the table starts, the offsets).
fn read_table(sbr: &[u8]) -> Result<(usize, Vec<u64>), String> {
    let bad = || "music_samples.sbr isn't the format this knows".to_string();
    if sbr.len() < 0x20 || &sbr[..4] != b"SBKR" {
        return Err(bad());
    }
    let count = u32::from_be_bytes(sbr[0x1C..0x20].try_into().unwrap()) as usize;
    let start = sbr.len().checked_sub(count * 4).filter(|&s| s >= 0x20).ok_or_else(bad)?;
    let offsets: Vec<u64> = sbr[start..]
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes(c.try_into().unwrap()) as u64)
        .collect();
    if offsets.windows(2).any(|w| w[0] > w[1]) {
        return Err(bad());
    }
    Ok((start, offsets))
}

/// Each slot's (offset, size) in an .sbs of `sbs_len` bytes.
fn spans(offsets: &[u64], sbs_len: u64) -> Vec<(u64, u64)> {
    offsets
        .iter()
        .enumerate()
        .map(|(i, &o)| (o, offsets.get(i + 1).copied().unwrap_or(sbs_len).saturating_sub(o)))
        .collect()
}

fn read_spans(dir: &Path) -> Result<Vec<(u64, u64)>, String> {
    let sbr = std::fs::read(dir.join(SBR)).map_err(|_| format!("the game has no {SBR} in {}", dir.display()))?;
    let len = std::fs::metadata(dir.join(SBS)).map_err(|_| format!("the game has no {SBS}"))?.len();
    let (_, offsets) = read_table(&sbr)?;
    Ok(spans(&offsets, len))
}

/// The names of the player's songs, beside the mod's files (not laid into the game).
fn names_path(install: &Path) -> PathBuf {
    crate::mods::library_dir(install).join(MOD_ID).join(NAMES)
}

fn read_names(install: &Path) -> Map<String, Value> {
    match std::fs::read(names_path(install)).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Every slot, with the song in it now.
pub fn list_slots(install: &Path) -> Result<Vec<Slot>, String> {
    let dir = current_dir(install);
    let now = read_spans(&dir)?;
    let catalog: Vec<Value> = serde_json::from_str(CATALOG).unwrap_or_default();
    let names = read_names(install);
    let base = read_spans(&base_dir(install)).ok();
    Ok(now
        .iter()
        .enumerate()
        .map(|(i, &(_, size))| {
            let c = catalog.get(i).cloned().unwrap_or(Value::Null);
            let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let stock = c.get("stock").and_then(Value::as_u64).unwrap_or(0);
            let base_size = base.as_ref().and_then(|b| b.get(i)).map(|s| s.1).unwrap_or(stock);
            let changed = names.contains_key(&i.to_string());
            // A song the sound tables know, by size (padded to 16 bytes, or not), or the disc's.
            let known = |size: u64| {
                c.get("names")
                    .and_then(Value::as_object)
                    .and_then(|m| m.iter().find(|(k, _)| k.parse::<u64>().map(|k| k <= size && size < k + 16).unwrap_or(false)))
                    .and_then(|(_, v)| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| if size == stock { text("desc") } else { String::new() })
            };
            // A song the player put in, a known song by its size, or the disc's.
            let song = names
                .get(&i.to_string())
                .and_then(|n| {
                    // Its size before the padding to the next 16 bytes.
                    let put = n.get("size").and_then(Value::as_u64)?;
                    (put <= size && size < put + 16).then(|| n.get("name"))?
                })
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| known(size));
            Slot {
                index: i,
                sound_id: text("id"),
                category: match text("cat") {
                    s if s.is_empty() => "Other".into(),
                    s => s,
                },
                description: text("desc"),
                base_song: known(base_size),
                song,
                size,
                changed,
            }
        })
        .collect())
}

fn read_at(path: &Path, offset: u64, size: u64) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; size as usize];
    f.read_exact(&mut buf).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    Ok(buf)
}

/// Writes slot `index` as a stand-alone stream (.sps) to `out`; `base`: the
/// song RinkSide has in it rather than the player's.
pub fn extract_slot(install: &Path, index: usize, base: bool, out: &Path) -> Result<(), String> {
    let dir = if base { base_dir(install) } else { current_dir(install) };
    let (sbr, sbs) = (dir.join(SBR), dir.join(SBS));
    let len = std::fs::metadata(&sbs).map_err(|e| e.to_string())?.len();
    let table = std::fs::read(&sbr).map_err(|e| e.to_string())?;
    let (offset, size) = *spans(&read_table(&table)?.1, len).get(index).ok_or("no such song slot")?;
    let data = read_at(&sbs, offset, size)?;
    if let Some(p) = out.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(out, data).map_err(|e| e.to_string())
}

/// What a slot gets: a stream (.sps) and the name to show for it, or None for RinkSide's song.
pub type Replacement = Option<(Vec<u8>, String)>;

/// Writes the "My music" copy with the slots in `changes` replaced (from the
/// current music); nothing is replaced unless both new files are written.
pub fn replace_slots(install: &Path, changes: &BTreeMap<usize, Replacement>) -> Result<(), String> {
    let (from, base, dir) = (current_dir(install), base_dir(install), work_dir(install));
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't write {}: {e}", dir.display()))?;
    let meta = dir.parent().and_then(Path::parent).and_then(Path::parent).map(|m| m.join("mod.json"));
    if let Some(meta) = meta.filter(|m| !m.is_file()) {
        let _ = std::fs::write(meta, r#"{"name": "My music", "description": "Songs put in on the Music page"}"#);
    }
    let (src_sbs, src_sbr) = (from.join(SBS), from.join(SBR));
    let (sbs_path, sbr_path) = (dir.join(SBS), dir.join(SBR));
    let sbr = std::fs::read(&src_sbr).map_err(|e| e.to_string())?;
    let (table_at, offsets) = read_table(&sbr)?;
    let len = std::fs::metadata(&src_sbs).map_err(|e| e.to_string())?.len();
    let now = spans(&offsets, len);
    let base_sbs = base.join(SBS);
    let disc_len = std::fs::metadata(&base_sbs).map_err(|e| e.to_string())?.len();
    let disc = spans(&read_table(&std::fs::read(base.join(SBR)).map_err(|e| e.to_string())?)?.1, disc_len);
    for (&i, r) in changes {
        if i >= now.len() {
            return Err("no such song slot".into());
        }
        if let Some((data, _)) = r {
            if data.len() < 16 || data[0] != 0x48 {
                return Err("that isn't a converted song (.sps)".into());
            }
        }
    }

    let new_sbs = dir.join(format!("{SBS}.new"));
    let result = (|| -> Result<Vec<u64>, String> {
        let mut src = std::fs::File::open(&src_sbs).map_err(|e| e.to_string())?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(&new_sbs).map_err(|e| e.to_string())?);
        let w = |out: &mut std::io::BufWriter<std::fs::File>, b: &[u8]| out.write_all(b).map_err(|e| format!("can't write the music: {e}"));
        // The header before the first song.
        let first = now.first().map(|s| s.0).unwrap_or(0);
        let mut head = vec![0u8; first as usize];
        src.read_exact(&mut head).map_err(|e| e.to_string())?;
        w(&mut out, &head)?;
        let mut pos = first;
        let mut new_offsets = Vec::with_capacity(now.len());
        for (i, &(offset, size)) in now.iter().enumerate() {
            new_offsets.push(pos);
            let data = match changes.get(&i) {
                Some(Some((data, _))) => data.clone(),
                Some(None) => {
                    let (o, n) = *disc.get(i).ok_or("RinkSide's music has fewer songs")?;
                    read_at(&base_sbs, o, n)?
                }
                None => read_at(&src_sbs, offset, size)?,
            };
            w(&mut out, &data)?;
            pos += data.len() as u64;
            // Songs start on 16-byte boundaries, as on the disc.
            let pad = (16 - pos % 16) % 16;
            if pad > 0 && i + 1 < now.len() {
                w(&mut out, &vec![0u8; pad as usize])?;
                pos += pad;
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        if pos > u32::MAX as u64 {
            return Err("the music would be bigger than the game can address (4 GB)".into());
        }
        Ok(new_offsets)
    })();
    let new_offsets = match result {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_file(&new_sbs);
            return Err(e);
        }
    };
    let mut table = sbr[..table_at].to_vec();
    for o in new_offsets {
        table.extend_from_slice(&(o as u32).to_be_bytes());
    }
    let new_sbr = dir.join(format!("{SBR}.new"));
    std::fs::write(&new_sbr, &table).map_err(|e| e.to_string())?;
    writable(&sbs_path);
    writable(&sbr_path);
    std::fs::rename(&new_sbs, &sbs_path).map_err(|e| format!("can't write {}: {e}", sbs_path.display()))?;
    std::fs::rename(&new_sbr, &sbr_path).map_err(|e| format!("can't write {}: {e}", sbr_path.display()))?;

    // The names of what the player put in, with its size (a later change by other means shows as unknown).
    let mut names = read_names(install);
    for (i, r) in changes {
        match r {
            Some((data, name)) => {
                names.insert(i.to_string(), serde_json::json!({"name": name, "size": data.len()}));
            }
            None => {
                names.remove(&i.to_string());
            }
        }
    }
    let _ = std::fs::write(names_path(install), Value::Object(names).to_string());
    Ok(())
}

/// Files copied off a disc can be read-only, which stops them being replaced on Windows.
fn writable(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

/// Every song back to RinkSide's: the "My music" mod goes (take mods out first).
pub fn restore_all(install: &Path) -> Result<(), String> {
    let dir = crate::mods::library_dir(install).join(MOD_ID);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("can't remove {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Converts a .wav to a game stream (.sps) with EA's Sound eXchange, with the
/// settings that play in the game without the EA Trax player locking up.
pub fn encode_wav(sx: &Path, wav: &Path, out: &Path) -> Result<Vec<u8>, String> {
    if let Some(p) = out.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::remove_file(out);
    let mut cmd = Command::new(sx);
    cmd.args(["-sndplayer", "-fileformatversion1", "-ealayer3_int", "-playlocstream", "-vbr100"])
        .arg(wav)
        .arg(format!("-={}", out.display()));
    crate::launch::hide_console(&mut cmd);
    let r = cmd.output().map_err(|e| format!("can't run {}: {e}", sx.display()))?;
    match std::fs::read(out) {
        Ok(b) if !b.is_empty() => Ok(b),
        _ => Err(format!(
            "sx.exe didn't convert it: {}",
            String::from_utf8_lossy(&r.stdout).lines().chain(String::from_utf8_lossy(&r.stderr).lines()).last().unwrap_or("no output")
        )),
    }
}

/// Decodes any stream vgmstream reads (.sps, .wav ...) to a .wav to listen to.
pub fn decode(vgmstream: &Path, input: &Path, out_wav: &Path) -> Result<(), String> {
    if let Some(p) = out_wav.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let mut cmd = Command::new(vgmstream);
    cmd.arg("-i").arg("-o").arg(out_wav).arg(input);
    crate::launch::hide_console(&mut cmd);
    let r = cmd.output().map_err(|e| format!("can't run vgmstream: {e}"))?;
    if r.status.success() && out_wav.is_file() {
        Ok(())
    } else {
        Err(format!("couldn't decode it: {}", String::from_utf8_lossy(&r.stderr).lines().last().unwrap_or("")))
    }
}

/// vgmstream-cli in `tools` (fetched there on Windows), or on the PATH.
pub fn find_vgmstream(tools: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "vgmstream-cli.exe" } else { "vgmstream-cli" };
    let here = tools.join("vgmstream").join(name);
    if here.is_file() {
        return Some(here);
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| p.is_file()))
}

/// Windows: downloads vgmstream's release into `tools/vgmstream`.
pub fn fetch_vgmstream(tools: &Path) -> Result<PathBuf, String> {
    if !cfg!(windows) {
        return Err("install vgmstream-cli (your package manager, or vgmstream.org) to listen to songs".into());
    }
    let dir = tools.join("vgmstream");
    let _ = std::fs::create_dir_all(&dir);
    let zip = tools.join("vgmstream-win64.zip");
    let url = "https://github.com/vgmstream/vgmstream/releases/latest/download/vgmstream-win64.zip";
    let mut body = Vec::new();
    ureq::get(url)
        .call()
        .map_err(|e| format!("couldn't download vgmstream: {e}"))?
        .into_reader()
        .read_to_end(&mut body)
        .map_err(|e| format!("couldn't download vgmstream: {e}"))?;
    std::fs::write(&zip, body).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-Command", "Expand-Archive", "-Force", "-LiteralPath"]).arg(&zip).arg("-DestinationPath").arg(&dir);
    crate::launch::hide_console(&mut cmd);
    let _ = cmd.output();
    let _ = std::fs::remove_file(&zip);
    find_vgmstream(tools).ok_or_else(|| "vgmstream didn't unpack".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(tag: u8, len: usize) -> Vec<u8> {
        let mut s = vec![0x48, 0, 0, 0x0C];
        s.resize(len, tag);
        s
    }

    /// A small bank: header, three songs (16-aligned), the table.
    fn bank(dir: &Path) {
        let mut sbs = b"SBKS".to_vec();
        sbs.resize(16, 0);
        let mut offsets = Vec::new();
        for (tag, len) in [(1u8, 32), (2, 48), (3, 20)] {
            offsets.push(sbs.len() as u32);
            sbs.extend(song(tag, len));
        }
        let mut sbr = b"SBKR".to_vec();
        sbr.resize(0x1C, 0);
        sbr.extend(3u32.to_be_bytes());
        sbr.resize(0x40, 0);
        for o in offsets {
            sbr.extend(o.to_be_bytes());
        }
        let game = dir.join("game/_compiled/audio/music");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join(SBS), sbs).unwrap();
        std::fs::write(game.join(SBR), sbr).unwrap();
    }

    #[test]
    fn replaces_and_restores_songs() {
        let dir = std::env::temp_dir().join(format!("rinkside-music-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        bank(&dir);
        let before = list_slots(&dir).unwrap();
        assert_eq!(before.iter().map(|s| s.size).collect::<Vec<_>>(), [32, 48, 20]);

        let mut changes = BTreeMap::new();
        changes.insert(1, Some((song(9, 70), "New song".to_string())));
        replace_slots(&dir, &changes).unwrap();
        let after = list_slots(&dir).unwrap();
        assert_eq!(after.iter().map(|s| s.size).collect::<Vec<_>>(), [32, 80, 20]);
        assert_eq!(after[1].song, "New song");
        assert!(after[1].changed && !after[0].changed && !after[2].changed);
        let out = dir.join("x.sps");
        extract_slot(&dir, 1, false, &out).unwrap();
        assert_eq!(&std::fs::read(&out).unwrap()[..70], &song(9, 70)[..]);
        extract_slot(&dir, 2, false, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), song(3, 20));
        extract_slot(&dir, 1, true, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), song(2, 48));

        // One back to the disc's.
        let mut back = BTreeMap::new();
        back.insert(1, None);
        replace_slots(&dir, &back).unwrap();
        let again = list_slots(&dir).unwrap();
        assert_eq!(again.iter().map(|s| s.size).collect::<Vec<_>>(), [32, 48, 20]);
        assert!(!again[1].changed);

        replace_slots(&dir, &changes).unwrap();
        assert!(work_dir(&dir).join(SBS).is_file());
        assert_eq!(crate::mods::read_mod(&crate::mods::library_dir(&dir).join(MOD_ID)).unwrap().name, "My music");
        restore_all(&dir).unwrap();
        assert!(!work_dir(&dir).exists());
        assert_eq!(list_slots(&dir).unwrap().iter().map(|s| s.size).collect::<Vec<_>>(), [32, 48, 20]);
        assert!(replace_slots(&dir, &[(0, Some((b"nope".to_vec(), String::new())))].into_iter().collect()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
