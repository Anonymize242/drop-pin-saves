use crate::logic::*;
use std::path::PathBuf;

pub struct Disk;
impl Files for Disk {
    fn list(&self, d: &str) -> Vec<(String, bool)> {
        std::fs::read_dir(d)
            .map(|r| r.flatten().map(|e| (e.file_name().into_string().unwrap(), e.path().is_dir())).collect())
            .unwrap_or_default()
    }
    fn read(&self, f: &str) -> Option<Vec<u8>> {
        std::fs::read(f).ok()
    }
    fn make_dir(&self, d: &str) -> bool {
        let _ = std::fs::create_dir(d);
        std::path::Path::new(d).is_dir()
    }
    fn write(&self, f: &str, b: &[u8]) -> bool {
        std::fs::write(f, b).is_ok()
    }
    fn rename(&self, a: &str, b: &str) -> bool {
        std::fs::rename(a, b).is_ok()
    }
}

fn root(name: &str) -> String {
    let p: PathBuf = std::env::temp_dir().join(format!("save-now-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p.to_str().unwrap().into()
}

const KEY: &str = "7952987A\\saves\\0009\\user\\SARC0015~ab";

fn put(root: &str, version: u64, time: u64, title: &str, body: &[u8]) {
    let at = format!("{root}\\data\\{KEY}\\v{version}");
    std::fs::create_dir_all(&at).unwrap();
    let mut h = vec![6u8; 16];
    h.extend(time.to_le_bytes());
    h.extend([0xE0; 12]);
    h.extend(title.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes));
    for (n, b) in [("0", body), ("1", &h[..]), ("manifest", b"m")] {
        std::fs::write(format!("{at}\\{n}"), b).unwrap();
    }
}

#[test]
fn a_new_save_is_found_and_kept_whole() {
    let r = root("keep");
    put(&r, 206, 1_798_509_552, "(Autosave) Gear Up", b"old");
    std::fs::create_dir_all(format!("{r}\\data\\7952987A\\saves\\0009\\user\\Player~cd\\v1")).unwrap();
    let data = format!("{r}\\data");
    let before = story_saves(&Disk, &data);
    assert_eq!((before.len(), before[0].version, before[0].title().as_str()), (1, 206, "Gear Up"));
    assert!(new_save(&before, &story_saves(&Disk, &data)).is_none());
    put(&r, 207, 1_798_509_600, "(Autosave) What: Next?", b"new");
    let now = story_saves(&Disk, &data);
    let new = new_save(&before, &now).unwrap();
    let lib = format!("{r}\\saved-games");
    let name = keep(&Disk, &lib, new, "").unwrap();
    assert_eq!(name, "2026-12-29 02-00-00 What_ Next_");
    assert_eq!(story_saves(&Disk, &format!("{lib}\\{name}")), now);
    assert_ne!(keep(&Disk, &lib, new, "").unwrap(), name, "a second copy never replaces the first");
    assert_eq!(kept(&Disk, &lib).len(), 2);
    assert_eq!(story_saves(&Disk, &data), now, "the game's own save is untouched");
}

#[test]
fn a_half_written_save_is_not_a_save() {
    let r = root("half");
    put(&r, 5, 1_798_509_552, "A", b"good");
    put(&r, 6, 1_798_509_553, "A", b"bad");
    std::fs::remove_file(format!("{r}\\data\\{KEY}\\v6\\manifest")).unwrap();
    assert_eq!(story_saves(&Disk, &format!("{r}\\data"))[0].version, 5);
}

/// `SAVES` names a copy of a real data folder.
#[test]
#[ignore]
fn real_saves_are_read_and_kept() {
    let data = std::env::var("SAVES").unwrap();
    let saves = story_saves(&Disk, &data);
    assert!(!saves.is_empty());
    let lib = format!("{}\\saved-games", root("real"));
    for s in &saves {
        assert!(s.title().is_ascii() && !s.title().contains("Autosave"), "{}", s.title());
        let name = keep(&Disk, &lib, s, "").unwrap();
        println!("{} v{} -> {name}", s.key, s.version);
        assert_eq!(story_saves(&Disk, &format!("{lib}\\{name}")), [s.clone()]);
    }
}

/// `SAVES` names a copy of a real data folder: its autosave goes into manual slots, unharmed.
#[test]
#[ignore]
fn a_real_save_fits_a_manual_slot() {
    let from = std::env::var("SAVES").unwrap();
    let auto = story_saves(&Disk, &from).into_iter().find(|s| manual_slot(s).is_none()).unwrap();
    assert!(is_sound(&auto.files), "the game's own save passes the checks");
    let r = root("slots");
    let (data, lib) = (format!("{r}\\data"), format!("{r}\\saved-games"));
    std::fs::create_dir_all(format!("{data}\\{}", auto.key.rsplit_once('\\').unwrap().0)).unwrap();
    assert!(write_container(&Disk, &format!("{data}\\{}", auto.key), &auto));
    keep(&Disk, &lib, &auto, "").unwrap();
    keep(&Disk, &lib, &auto, "").unwrap();
    assert_eq!(fill_slots(&Disk, &data, &lib), 1, "the same moment is added once");
    assert_eq!(fill_slots(&Disk, &data, &lib), 0);
    let all = story_saves(&Disk, &data);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1], auto, "the autosave is untouched");
    let s = &all[0];
    assert_eq!(manual_slot(s), Some(0));
    assert!(is_sound(&s.files) && same_moment(s, &auto));
    assert_eq!((s.title(), s.time()), (auto.title(), auto.time()));
    assert_eq!(&s.files["0"][0x128..0x130], b"SARC0000");
    let named: Vec<u8> = "Slot 1: ".encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(s.files["0"][0x28..].starts_with(&named) && s.files["1"][0x24..].starts_with(&named));
    assert_eq!(s.files["manifest"].len(), auto.files["manifest"].len());
    // Taking it back to the autosave's name gives the manifest and folder the game made.
    assert_eq!(free_slot(&Disk, &data, &auto), Some(1));
    for slot in 1..SLOTS {
        put_in_slot(&Disk, &data, &auto, slot).unwrap();
    }
    assert_eq!(free_slot(&Disk, &data, &auto), None);
    put_in_slot(&Disk, &data, &auto, 3).unwrap();
    assert_eq!(story_saves(&Disk, &data).len(), 16);
    assert!(put_in_slot(&Disk, &data, &auto, 15).is_err(), "never the autosave's slot");
    let mut bad = auto.clone();
    bad.files.get_mut("0").unwrap()[0x4000] ^= 1;
    assert!(put_in_slot(&Disk, &data, &bad, 0).is_err(), "a damaged save is refused");
}

/// `ROOT` names a folder with `data` and `saved-games`: puts every kept save into its Load menu.
#[test]
#[ignore]
fn fill_a_real_load_menu() {
    let Ok(r) = std::env::var("ROOT") else { return };
    let (data, lib) = (format!("{r}\\data"), format!("{r}\\saved-games"));
    let before = story_saves(&Disk, &data);
    println!("added {}", fill_slots(&Disk, &data, &lib));
    let after = story_saves(&Disk, &data);
    assert!(before.iter().all(|s| after.contains(s)), "nothing that was there has changed");
    for s in &after {
        assert!(is_sound(&s.files));
        println!("{} v{} {} {}", s.key, s.version, s.title(), stamp(s.time().unwrap()));
    }
}

fn save_with(name: &str, slot_mark: u8, body: u8) -> Save {
    let mut data = vec![slot_mark; 0x170];
    data.extend([body; 64]);
    Save { key: format!("t\\{name}"), version: 1, files: [("0".to_string(), data)].into() }
}

#[test]
fn a_place_is_found_again_by_its_save() {
    use crate::place::*;
    let dir = format!("{}\\saved-places", root("place"));
    let p = Place {
        at: [-4932.625, -2544.1, 3.3],
        heading: -1.25,
        who: 0xDEAD_BEEF_0000_0001,
        health: 150,
        mission: false,
        vehicle: Some(0xABC),
        boat: Some(0x56A1_339A_B42C_C155),
        money: Some(crate::place::Money { cash: 1250, bank: -40, wanted: 2 }),
        held: Some(0x34A6_7B97),
        weapons: vec![Gun { hash: 0x34A6_7B97, ammo: 0, clip: 0 }, Gun { hash: 7, ammo: 120, clip: 12 }],
        items: vec![(0xA4D3_299C, 2)],
        clothes: vec![(1, 0), (2, 5)],
    };
    let auto = save_with("SARC0015~a", 1, 9);
    assert!(read(&Disk, &dir, &auto).is_none());
    assert!(write(&Disk, &dir, &auto, &p, false));
    let slot = save_with("SARC0003~b", 2, 9);
    assert_eq!(read(&Disk, &dir, &slot), Some(p.clone()), "the same moment in another slot");
    assert!(write(&Disk, &dir, &slot, &p, true));
    let later = Place { at: [0.0; 3], ..p.clone() };
    let next = save_with("SARC0015~a", 1, 10);
    assert!(read(&Disk, &dir, &next).is_none(), "another save's place is never used");
    assert!(write(&Disk, &dir, &next, &later, false));
    assert_eq!(read(&Disk, &dir, &slot), Some(p.clone()), "a slot keeps its place after the next autosave");
    assert_eq!(read(&Disk, &dir, &next), Some(later));
    let text = p.to_text(1);
    for cut in 0..text.len() - 4 {
        assert!(Place::from_text(&text[..cut]).is_none(), "a half written file is not used");
    }
    assert!(Place::from_text(&text.replace("-2544.1", "NaN")).is_none());
}

#[test]
fn weapons_left_in_the_vehicle_are_not_given_twice() {
    use crate::place::stored;
    assert!(stored(0xB0D7_7466, 0xC000_0003) && stored(0xB0D7_7466, 0xC000_0103));
    assert!(stored(0x1D27_57A5, 0xC000_0103));
    assert!(!stored(0x1D27_57A5, 0xC000_0003) && !stored(0x7A78_C04D, 0) && !stored(0x7A78_C04D, 0xC000_0003));
}

#[test]
fn money_reads_like_money() {
    use crate::logic::{dollars, you_have};
    assert_eq!(you_have(0, 14_312), "You have $14,312 in the bank.");
    assert_eq!(you_have(250, 0), "You have $0 in the bank and $250 in cash.");
    for (n, t) in [(0, "$0"), (999, "$999"), (1000, "$1,000"), (1_234_567, "$1,234,567"), (-40, "-$40")] {
        assert_eq!(dollars(n), t);
    }
}
