//! Finding the game's saves and copying them, through any file system. Shared with the save picker.
//!
//! A runtime keeps each save in a folder of its own: `data\<title>\saves\<user>\<id>\<container>\
//! v<N>\`, holding `0` (the save), `1` (its header: time and name) and `manifest`. Story saves are
//! the containers whose name starts with `SARC`; the others hold settings and the profile.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Where kept saves go, next to the game.
pub const LIBRARY: &str = "saved-games";
const STORY: &str = "SARC";
const HEADER_TIME: usize = 0x10;
const HEADER_TITLE: usize = 0x24;
const HEADER: &str = "1";
const MANIFEST: &str = "manifest";
const DEPTH: u32 = 5;
const DATA: &str = "0";

/// The manual slots of the game's own Load menu: containers `SARC0000` to `SARC0014`. The autosave
/// is `SARC0015`.
pub const SLOTS: u32 = 15;
/// What `0` starts with: its title, the name of its slot, a checksum of these bytes, its size. The
/// rest is the save itself, which doesn't know its slot.
pub const DATA_HEAD: usize = 0x170;
const DATA_TITLE: usize = 0x28;
const DATA_SLOT: usize = 0x128;
const DATA_SUM: usize = 0x160;
const DATA_SIZE: usize = 0x168;
const DATA_SEED: u32 = 0x4BF6_72ED;
/// In `1`: the size and checksum of `0`, and a checksum of `1` itself.
const HEADER_LEN: usize = 0x128;
const HEADER_SIZE: usize = 4;
const HEADER_DATA_SUM: usize = 8;
const HEADER_SUM: usize = 0xC;
const TITLE_LEN: usize = 0x100;

pub trait Files {
    /// `(name, is a folder)` of everything in a folder.
    fn list(&self, dir: &str) -> Vec<(String, bool)>;
    fn read(&self, file: &str) -> Option<Vec<u8>>;
    /// The parent must exist. True if the folder exists afterwards.
    fn make_dir(&self, dir: &str) -> bool;
    fn write(&self, file: &str, data: &[u8]) -> bool;
    fn rename(&self, from: &str, to: &str) -> bool;
}

/// The files of one version of a save, by name.
pub type Contents = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Save {
    /// The container's path inside the data folder.
    pub key: String,
    pub version: u64,
    pub files: Contents,
}

impl Save {
    /// When it was saved (Unix seconds).
    pub fn time(&self) -> Option<u64> {
        let b = self.files.get(HEADER)?.get(HEADER_TIME..HEADER_TIME + 8)?;
        let t = u64::from_le_bytes(b.try_into().ok()?);
        (1_500_000_000..4_000_000_000).contains(&t).then_some(t)
    }

    /// The name the game gave it, without its "(Autosave)" or a slot's number.
    pub fn title(&self) -> String {
        let units: Vec<u16> = self
            .files
            .get(HEADER)
            .and_then(|h| h.get(HEADER_TITLE..))
            .unwrap_or_default()
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .skip_while(|&u| u == 0)
            .take_while(|&u| u != 0)
            .collect();
        let name = String::from_utf16_lossy(&units);
        let name = bare(&name);
        String::from(if name.is_empty() { "Save" } else { name })
    }
}

/// The game's checksum: Jenkins' one-at-a-time over signed bytes.
fn sum(bytes: &[u8], seed: u32) -> u32 {
    let mut h = seed;
    for &b in bytes {
        h = h.wrapping_add(b as i8 as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn data_sum(data: &[u8]) -> u32 {
    let mut head = data[..DATA_HEAD].to_vec();
    head[DATA_SUM..DATA_SUM + 4].fill(0);
    sum(&head, DATA_SEED)
}

fn header_sum(h: &[u8]) -> u32 {
    [(0x10, 8), (HEADER_TITLE, TITLE_LEN), (0x18, 4), (0x1C, 4), (0x20, 4), (HEADER_DATA_SUM, 4)]
        .iter()
        .fold(0, |seed, &(at, len)| sum(&h[at..at + len], seed))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// Whether the game would take this save: sizes and checksums are right.
pub fn is_sound(files: &Contents) -> bool {
    let (Some(d), Some(h)) = (files.get(DATA), files.get(HEADER)) else { return false };
    d.len() > DATA_HEAD
        && h.len() == HEADER_LEN
        && u32_at(d, DATA_SIZE) as usize == d.len()
        && u32_at(d, DATA_SUM) == data_sum(d)
        && u32_at(h, HEADER_SIZE) as usize == d.len()
        && u32_at(h, HEADER_DATA_SUM) == sum(d, 0)
        && u32_at(h, HEADER_SUM) == header_sum(h)
}

fn slot_name(slot: u32) -> String {
    format!("{STORY}{slot:04}")
}

/// The folder of a slot: its name and that name's FNV-1a hash.
fn slot_folder(slot: u32) -> String {
    let name = slot_name(slot);
    let hash = name.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3));
    format!("{name}~{hash:016x}")
}

fn manifest(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for s in [name, name, "Save Game Data", "Save Game Header"] {
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.as_bytes());
    }
    out
}

/// A row of the game's list of saves with the number the mod's menu has for the slot, ending with 0.
pub fn numbered(slot: u32, title: &[u8]) -> Vec<u8> {
    let mut out = format!("Save {}: ", slot + 1).into_bytes();
    out.extend(title.iter().copied().take_while(|&c| c != 0));
    out.push(0);
    out
}

/// Where the `call` at `rva` goes, given its bytes.
pub fn calls(rva: u32, code: [u8; 5]) -> Option<u32> {
    let far = i32::from_le_bytes([code[1], code[2], code[3], code[4]]);
    (code[0] == 0xE8).then(|| (rva + 5).wrapping_add_signed(far))
}

/// A title without what stands in front of it: the game's "(Autosave) ", this mod's "Slot 3: ".
fn bare(title: &str) -> &str {
    let mut t = title.trim();
    loop {
        let slot = t.strip_prefix("Slot ").and_then(|r| r.split_once(": "));
        t = match (t.strip_prefix("(Autosave)"), slot) {
            (Some(rest), _) => rest.trim_start(),
            (_, Some((n, rest))) if n.parse().is_ok_and(|n: u32| (1..=SLOTS).contains(&n)) => rest.trim_start(),
            _ => return t,
        };
    }
}

/// Puts the slot's number, as the mod's menu counts, in front of a title.
fn number_title(field: &mut [u8], slot: u32) {
    let units: Vec<u16> = field.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    let old = String::from_utf16_lossy(&units);
    let new = format!("Slot {}: {}", slot + 1, bare(&old));
    field.fill(0);
    // The last unit stays 0: the end of the text.
    let room = field.len() / 2 - 1;
    let mut at = 0;
    for c in new.chars() {
        let mut pair = [0; 2];
        let c = c.encode_utf16(&mut pair);
        if at + c.len() > room {
            break;
        }
        for u in c {
            field[2 * at..2 * at + 2].copy_from_slice(&u.to_le_bytes());
            at += 1;
        }
    }
}

/// The manual slot a save is in; `None` for the autosave.
pub fn manual_slot(save: &Save) -> Option<u32> {
    let name = save.key.rsplit('\\').next()?.split('~').next()?;
    name.strip_prefix(STORY)?.parse().ok().filter(|&s| s < SLOTS)
}

/// The same moment of the game, whatever slot it is in.
pub fn same_moment(a: &Save, b: &Save) -> bool {
    let body = |s: &Save| s.files.get(DATA).and_then(|d| d.get(DATA_HEAD..)).map(<[u8]>::to_vec);
    body(a).is_some() && body(a) == body(b)
}

/// `save` as the game would have written it into manual slot `slot`, with the slot's number in its name.
pub fn for_slot(save: &Save, slot: u32) -> Option<Save> {
    if slot >= SLOTS || !is_sound(&save.files) {
        return None;
    }
    let (parents, _) = save.key.rsplit_once('\\')?;
    let name = slot_name(slot);
    let mut files = save.files.clone();
    let d = files.get_mut(DATA)?;
    // Only a save that says which slot it is from, where it is expected to.
    if !d[DATA_SLOT..].starts_with(STORY.as_bytes()) || name.len() != 8 {
        return None;
    }
    number_title(&mut d[DATA_TITLE..DATA_TITLE + TITLE_LEN], slot);
    d[DATA_SLOT..DATA_SLOT + 8].copy_from_slice(name.as_bytes());
    let head = data_sum(d);
    put_u32(d, DATA_SUM, head);
    let whole = sum(d, 0);
    let h = files.get_mut(HEADER)?;
    number_title(&mut h[HEADER_TITLE..HEADER_TITLE + TITLE_LEN], slot);
    put_u32(h, HEADER_DATA_SUM, whole);
    let own = header_sum(h);
    put_u32(h, HEADER_SUM, own);
    files.insert(MANIFEST.into(), manifest(&name));
    is_sound(&files).then(|| Save { key: format!("{parents}\\{}", slot_folder(slot)), version: 1, files })
}

/// The first manual slot without a save.
pub fn free_slot(fs: &impl Files, data: &str, save: &Save) -> Option<u32> {
    let (parents, _) = save.key.rsplit_once('\\')?;
    let there = fs.list(&format!("{data}\\{parents}"));
    // Any folder of that slot counts, even one that can't be read.
    (0..SLOTS).find(|&s| !there.iter().any(|e| e.0.starts_with(&slot_name(s))))
}

/// Puts `save` into manual slot `slot`, so that the game's Load menu lists it. A save that is there
/// is replaced.
pub fn put_in_slot(fs: &impl Files, data: &str, save: &Save, slot: u32) -> Result<(), &'static str> {
    let mut new = for_slot(save, slot).ok_or("this save isn't in the known format")?;
    let dir = format!("{data}\\{}", new.key);
    if let Some((version, _)) = newest(fs, &dir) {
        new.version = version;
    }
    write_container(fs, &dir, &new).then_some(()).ok_or("the slot couldn't be written")
}

/// Puts the library's saves that aren't in the Load menu yet into free slots, newest first as long
/// as there is room. Replaces nothing. Returns how many were added.
pub fn fill_slots(fs: &impl Files, data: &str, library: &str) -> usize {
    let mut there: Vec<Save> = story_saves(fs, data).into_iter().filter(|s| manual_slot(s).is_some()).collect();
    let mut all: Vec<Save> = kept(fs, library).iter().flat_map(|n| story_saves(fs, &format!("{library}\\{n}"))).collect();
    all.sort_by_key(|s| core::cmp::Reverse(s.time()));
    let mut new: Vec<Save> = Vec::new();
    for s in all {
        if !there.iter().chain(&new).any(|t| same_moment(t, &s)) {
            new.push(s);
        }
    }
    new.truncate((SLOTS as usize).saturating_sub(there.len()));
    let mut added = 0;
    for s in new.into_iter().rev() {
        let Some(slot) = free_slot(fs, data, &s) else { break };
        if put_in_slot(fs, data, &s, slot).is_ok() {
            there.push(s);
            added += 1;
        }
    }
    added
}

fn version_of(name: &str) -> Option<u64> {
    name.strip_prefix('v').filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// The newest complete version in a container.
fn newest(fs: &impl Files, dir: &str) -> Option<(u64, Contents)> {
    let mut versions: Vec<u64> = fs.list(dir).iter().filter(|e| e.1).filter_map(|e| version_of(&e.0)).collect();
    versions.sort_unstable();
    versions.into_iter().rev().find_map(|v| {
        let at = format!("{dir}\\v{v}");
        let mut files = Contents::new();
        for (name, is_dir) in fs.list(&at) {
            if !is_dir {
                let data = fs.read(&format!("{at}\\{name}"))?;
                files.insert(name, data);
            }
        }
        let whole = ["0", HEADER, MANIFEST].iter().all(|n| files.get(*n).is_some_and(|d| !d.is_empty()));
        whole.then_some((v, files))
    })
}

/// Every story save in a data folder.
pub fn story_saves(fs: &impl Files, data: &str) -> Vec<Save> {
    let mut out = Vec::new();
    let mut open: Vec<(String, u32)> = fs
        .list(data)
        .into_iter()
        .filter(|e| e.1 && fs.list(&format!("{data}\\{}", e.0)).iter().any(|s| s.1 && s.0 == "saves"))
        .map(|e| (format!("{}\\saves", e.0), 0))
        .collect();
    while let Some((key, depth)) = open.pop() {
        for (name, is_dir) in fs.list(&format!("{data}\\{key}")) {
            let child = format!("{key}\\{name}");
            if !is_dir {
                continue;
            }
            if name.starts_with(STORY) {
                if let Some((version, files)) = newest(fs, &format!("{data}\\{child}")) {
                    out.push(Save { key: child, version, files });
                }
            } else if depth < DEPTH && version_of(&name).is_none() {
                open.push((child, depth + 1));
            }
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// The autosave in `now` that wasn't there `before`.
pub fn new_save<'a>(before: &[Save], now: &'a [Save]) -> Option<&'a Save> {
    now.iter().filter(|s| manual_slot(s).is_none() && !before.contains(s)).max_by_key(|s| s.time())
}

/// `YYYY-MM-DD HH-MM-SS` for Unix seconds.
pub fn stamp(secs: u64) -> String {
    let (days, s) = ((secs / 86_400) as i64, secs % 86_400);
    // Days to a date, with years starting in March.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let m = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}-{:02}-{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn file_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*.".contains(c) { '_' } else { c }).take(60).collect();
    String::from(s.trim())
}

/// Writes `save` as its container `dir`; the folder it is in must exist. True once what is on disk
/// is what was meant to be there.
pub fn write_container(fs: &impl Files, dir: &str, save: &Save) -> bool {
    let at = format!("{dir}\\v{}", save.version);
    fs.make_dir(dir)
        && fs.make_dir(&at)
        && save.files.iter().all(|(name, data)| fs.write(&format!("{at}\\{name}"), data))
        && newest(fs, dir).is_some_and(|(v, files)| v == save.version && files == save.files)
}

/// The finished entries of the library.
pub fn kept(fs: &impl Files, library: &str) -> Vec<String> {
    let mut names: Vec<String> =
        fs.list(library).into_iter().filter(|e| e.1 && !e.0.starts_with('.') && !e.0.ends_with(".part")).map(|e| e.0).collect();
    names.sort();
    names
}

/// Keeps a copy of `save` in the library and returns the copy's name. It gets that name only once
/// it is complete and has been read back.
pub fn keep(fs: &impl Files, library: &str, save: &Save, note: &str) -> Result<String, &'static str> {
    if !fs.make_dir(library) {
        return Err("the saved-games folder can't be made");
    }
    let taken: Vec<String> = fs.list(library).into_iter().map(|e| e.0).collect();
    let base = format!("{} {}{note}", stamp(save.time().unwrap_or(0)), file_name(&save.title()));
    let name = (1..1000)
        .map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") })
        .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n) || t.eq_ignore_ascii_case(&format!("{n}.part"))))
        .ok_or("there are too many copies of this save")?;
    let part = format!("{library}\\{name}.part");
    let mut at = part.clone();
    let mut made = fs.make_dir(&at);
    let (parents, _) = save.key.rsplit_once('\\').ok_or("the save has no folder")?;
    for p in parents.split('\\') {
        at = format!("{at}\\{p}");
        made = made && fs.make_dir(&at);
    }
    if !made || !write_container(fs, &format!("{part}\\{}", save.key), save) {
        return Err("the copy couldn't be written");
    }
    if !fs.rename(&part, &format!("{library}\\{name}")) {
        return Err("the copy couldn't be named");
    }
    Ok(name)
}

/// The game names its autosave both when it loads it and when it writes it. Only a load takes the
/// player from before away. `None` while it can't be told yet.
pub fn load_began<H: PartialEq>(saving: bool, before: Option<H>, now: Option<H>, waited_ms: u64) -> Option<bool> {
    const GIVE_UP_MS: u64 = 60_000;
    if saving {
        return Some(false);
    }
    if now.is_none() || before.is_some() && now != before {
        return Some(true);
    }
    (waited_ms > GIVE_UP_MS).then_some(false)
}

#[cfg(test)]
#[test]
fn rows_have_the_menus_numbers() {
    assert_eq!(numbered(0, b"Day Release (19%)"), b"Save 1: Day Release (19%)\0");
    assert_eq!(numbered(14, b"Empty Slot\0x"), b"Save 15: Empty Slot\0");
}

#[test]
fn a_call_shows_where_it_goes() {
    // As in the game: 23978b9 calls 2894fe0.
    let [a, b, c, d] = (0x0289_4FE0u32 - 0x0239_78BE).to_le_bytes();
    assert_eq!(calls(0x0239_78B9, [0xE8, a, b, c, d]), Some(0x0289_4FE0));
    assert_eq!(calls(0x0239_78B9, [0xE9, a, b, c, d]), None);
    assert_eq!(calls(0x0239_78B9, [0xE8, 0xFB, 0xFF, 0xFF, 0xFF]), Some(0x0239_78B9));
}

#[test]
fn titles_say_their_slot() {
    let field = |t: &str| -> Vec<u8> {
        let mut f: Vec<u8> = t.encode_utf16().flat_map(u16::to_le_bytes).collect();
        f.resize(TITLE_LEN, 0);
        f
    };
    for t in ["(Autosave) Donnie's Drop", "Donnie's Drop", "Slot 3: Donnie's Drop", "(Autosave) Slot 3: Donnie's Drop"] {
        let mut f = field(t);
        number_title(&mut f, 14);
        assert_eq!(f, field("Slot 15: Donnie's Drop"), "{t}");
    }
    assert_eq!(bare("Slot 99: x"), "Slot 99: x");
    assert_eq!(bare("Slot Machine: x"), "Slot Machine: x");
    // Too long: cut, never in the middle of a character, and still ended.
    let mut f = field(&"\u{1F697}".repeat(63));
    number_title(&mut f, 0);
    assert_eq!(f[TITLE_LEN - 2..], [0, 0]);
    let units: Vec<u16> = f.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    assert!(String::from_utf16(&units).unwrap().starts_with("Slot 1: \u{1F697}"));
}

#[cfg(test)]
#[test]
fn slot_names_match_the_games_own() {
    // Folder and manifest the game made for its autosave.
    assert_eq!(slot_folder(15), "SARC0015~f3ad35e1a05a7da0");
    assert_eq!(manifest("SARC0015").len(), 62);
    assert_eq!(&manifest("SARC0015")[..12], b"\x08\0\0\0SARC0015");
}

#[cfg(test)]
mod load_tests {
    use super::*;

    #[test]
    fn writing_the_autosave_is_no_load() {
        // The game saves while the player walks on.
        assert_eq!(load_began(false, Some(1), Some(1), 0), None);
        assert_eq!(load_began(true, Some(1), Some(1), 100), Some(false));
        // Even if the save itself was missed, the same player is still there.
        assert_eq!(load_began(false, Some(1), Some(1), 15_000), None);
        assert_eq!(load_began(false, Some(1), Some(1), 60_001), Some(false));
        // A load: the player goes, or is another one.
        assert_eq!(load_began(false, Some(1), None, 500), Some(true));
        assert_eq!(load_began(false, Some(1), Some(2), 500), Some(true));
        assert_eq!(load_began::<u32>(false, None, None, 500), Some(true));
    }
}

/// The player's money in words. Cash is left out at 0, which reads as if all money were gone.
pub fn you_have(cash: i64, bank: i64) -> String {
    let bank = dollars(bank);
    if cash == 0 {
        format!("You have {bank} in the bank.")
    } else {
        format!("You have {bank} in the bank and {} in cash.", dollars(cash))
    }
}

/// `1234567` as "$1,234,567".
pub fn dollars(n: i64) -> String {
    let digits = format!("{}", n.unsigned_abs());
    let mut out = String::from(if n < 0 { "-$" } else { "$" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
