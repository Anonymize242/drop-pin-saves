//! Puts a save kept by Drop Pin Saves back in place of the game's own, keeping the replaced one first.

extern crate alloc;

#[path = "../../src/logic.rs"]
pub mod logic;

use logic::{Files, Save, LIBRARY};
use std::fs;
use std::path::Path;

pub struct Disk;

impl Files for Disk {
    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
        rd.flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.path().is_dir()))).collect()
    }
    fn read(&self, file: &str) -> Option<Vec<u8>> {
        fs::read(file).ok()
    }
    fn make_dir(&self, dir: &str) -> bool {
        let _ = fs::create_dir(dir);
        Path::new(dir).is_dir()
    }
    fn write(&self, file: &str, data: &[u8]) -> bool {
        fs::write(file, data).is_ok()
    }
    fn rename(&self, from: &str, to: &str) -> bool {
        !Path::new(to).exists() && fs::rename(from, to).is_ok()
    }
}

pub struct Entry {
    pub name: String,
    pub saves: Vec<Save>,
}

fn library(root: &str) -> String {
    format!("{root}\\{LIBRARY}")
}

/// The game's current autosave. The manual slots are loaded in the game itself.
pub fn current(root: &str) -> Vec<Save> {
    let mut saves = logic::story_saves(&Disk, &format!("{root}\\data"));
    saves.retain(|s| logic::manual_slot(s).is_none());
    saves
}

/// The kept saves, newest first.
pub fn entries(root: &str) -> Vec<Entry> {
    let lib = library(root);
    let mut out: Vec<Entry> = logic::kept(&Disk, &lib)
        .into_iter()
        .map(|name| Entry { saves: logic::story_saves(&Disk, &format!("{lib}\\{name}")), name })
        .filter(|e| !e.saves.is_empty())
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse((e.saves[0].time(), e.name.clone())));
    out
}

/// Keeps a copy of each current save that isn't kept yet. Returns how many were added.
pub fn keep_current(root: &str, note: &str) -> Result<usize, String> {
    let have: Vec<Save> = entries(root).into_iter().flat_map(|e| e.saves).collect();
    let mut added = 0;
    for s in current(root).iter().filter(|s| !have.contains(s)) {
        logic::keep(&Disk, &library(root), s, note)?;
        added += 1;
    }
    Ok(added)
}

/// Makes the kept save `name` the game's own. The current save is kept first, and stays in place
/// if anything goes wrong. The game must not be running.
pub fn load(root: &str, name: &str) -> Result<(), String> {
    let entry = entries(root).into_iter().find(|e| e.name == name).ok_or("That save is no longer there.")?;
    keep_current(root, " (before loading)")?;
    let work = format!("{}\\.loading", library(root));
    for save in &entry.saves {
        let target = format!("{root}\\data\\{}", save.key);
        if !Path::new(&target).parent().is_some_and(Path::is_dir) {
            return Err("The game's save folder isn't there. Start the game once first.".into());
        }
        // Only this program's own leftovers live here.
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).map_err(|e| format!("Nothing was changed: {e}"))?;
        let (fresh, old) = (format!("{work}\\new"), format!("{work}\\old"));
        if !logic::write_container(&Disk, &fresh, save) {
            return Err("The save couldn't be copied. Nothing was changed.".into());
        }
        let had = Path::new(&target).exists();
        if had {
            fs::rename(&target, &old).map_err(|e| format!("The current save is in use. Nothing was changed: {e}"))?;
        }
        let placed = fs::rename(&fresh, &target);
        if placed.is_err() || !current(root).contains(save) {
            if placed.is_ok() {
                let _ = fs::rename(&target, &fresh);
            }
            if had && fs::rename(&old, &target).is_err() {
                return Err(format!("The save couldn't be loaded, and your current one is now in {old}."));
            }
            return Err("The save couldn't be loaded. Your current save is back in place.".into());
        }
    }
    // The replaced save is in the library by now.
    let _ = fs::remove_dir_all(&work);
    Ok(())
}
