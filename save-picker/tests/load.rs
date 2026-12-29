use save_picker::{current, entries, keep_current, load};
use std::{fs, path::Path};

const USER: &str = "data\\7952987A\\saves\\0009\\user";

fn root(name: &str) -> String {
    let p = std::env::temp_dir().join(format!("save-picker-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p.to_str().unwrap().into()
}

fn put(root: &str, container: &str, version: u64, time: u64, body: &[u8]) {
    let c = format!("{root}\\{USER}\\{container}");
    let _ = fs::remove_dir_all(&c);
    let at = format!("{c}\\v{version}");
    fs::create_dir_all(&at).unwrap();
    let mut h = vec![6u8; 16];
    h.extend(time.to_le_bytes());
    h.extend([0xE0; 12]);
    h.extend("(Autosave) Gear Up".encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    for (n, b) in [("0", body), ("1", &h[..]), ("manifest", b"m")] {
        fs::write(format!("{at}\\{n}"), b).unwrap();
    }
}

#[test]
fn loading_swaps_the_save_and_keeps_the_replaced_one() {
    let r = root("load");
    put(&r, "Player~cd", 3, 1_798_509_000, b"profile");
    put(&r, "SARC0015~ab", 206, 1_798_509_552, b"early");
    let early = current(&r);
    assert_eq!(keep_current(&r, "").unwrap(), 1);
    assert_eq!(keep_current(&r, "").unwrap(), 0, "already kept");
    let name = entries(&r)[0].name.clone();
    put(&r, "SARC0015~ab", 300, 1_798_519_552, b"late");
    let late = current(&r);
    load(&r, &name).unwrap();
    assert_eq!(current(&r), early);
    let all = entries(&r);
    assert_eq!(all.len(), 2);
    assert!(all[0].name.ends_with("(before loading)"));
    assert_eq!(all[0].saves, late);
    assert_eq!(fs::read(format!("{r}\\{USER}\\Player~cd\\v3\\0")).unwrap(), b"profile");
    let back = all[0].name.clone();
    load(&r, &back).unwrap();
    assert_eq!(current(&r), late, "and back again");
    assert_eq!(entries(&r).len(), 2);
    assert!(!Path::new(&format!("{r}\\saved-games\\.loading")).exists());
}

#[test]
fn a_save_in_use_is_left_alone() {
    use std::os::windows::fs::OpenOptionsExt;
    let r = root("busy");
    put(&r, "SARC0015~ab", 1, 1_798_509_552, b"early");
    keep_current(&r, "").unwrap();
    let name = entries(&r)[0].name.clone();
    put(&r, "SARC0015~ab", 2, 1_798_519_552, b"late");
    let late = current(&r);
    // Shared for reading only, so its folder can't be moved.
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(format!("{r}\\{USER}\\SARC0015~ab\\v2\\0")).unwrap();
    let result = load(&r, &name);
    drop(held);
    assert!(result.unwrap_err().contains("Nothing was changed"));
    assert_eq!(current(&r), late);
}

/// `ROOT` names a folder holding a copy of a real `data` folder.
#[test]
#[ignore]
fn a_real_save_survives_a_round_trip() {
    let r = std::env::var("ROOT").unwrap();
    let real = current(&r);
    assert!(!real.is_empty());
    keep_current(&r, "").unwrap();
    let name = entries(&r)[0].name.clone();
    println!("{name}");
    let f = format!("{r}\\data\\{}\\v{}\\0", real[0].key, real[0].version);
    fs::write(&f, b"another save").unwrap();
    load(&r, &name).unwrap();
    assert_eq!(current(&r), real);
    assert_eq!(entries(&r).len(), 2);
}
