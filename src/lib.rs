//! Drop Pin Saves: has the game save, and keeps a dated copy of that save.
//!
//! The game itself writes the save, as one of its autosaves. The mod waits for the finished files,
//! copies them to `saved-games` next to the game, and files the same save under one of the game's 15
//! manual slots, which its own Load menu lists. It never writes to the autosave.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod bring_back;
mod logic;
mod place;
#[cfg(test)]
mod tests;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use bring_back::{BringBack, Loaded};
use logic::{Files, Save, SLOTS};
use place::Place;
use viper::files::game_folder;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{stats, Flow, Game, Mod, Result};
use viper_rt::sys::{self, WidePath};

#[cfg(not(test))]
viper::register!(register);

const TICK_MS: u64 = 250;
/// While the player is put back in their place.
const FAST_MS: u64 = 40;
/// How long the game may take to finish a save.
const SAVE_MS: u64 = 30_000;
/// How long to wait for a save that is already running, or for the game to agree to one.
const START_MS: u64 = 5_000;
const LOOK_EVERY_MS: u64 = 500;
const MAX_FILE: usize = 64 << 20;

struct GameFiles;

fn wide(path: &str) -> WidePath {
    WidePath::join(&[], path)
}

impl Files for GameFiles {
    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        sys::list_dir(&wide(dir)).unwrap_or_default().into_iter().map(|e| (e.name, e.is_dir)).collect()
    }
    fn read(&self, file: &str) -> Option<Vec<u8>> {
        sys::read_file(&wide(file), MAX_FILE)
    }
    fn make_dir(&self, dir: &str) -> bool {
        sys::create_dir(&wide(dir))
    }
    fn write(&self, file: &str, data: &[u8]) -> bool {
        sys::write_file_atomic(&wide(file), data)
    }
    fn rename(&self, from: &str, to: &str) -> bool {
        sys::rename_replace(&wide(from), &wide(to))
    }
}

enum Step {
    Idle,
    /// Asked for; the game hasn't started saving yet.
    Asked { until: u64, slot: Option<u32> },
    /// The game is saving: what was there before, and the new save as last seen.
    Saving { before: Vec<Save>, seen: Option<Save>, until: u64, look_at: u64, slot: Option<u32>, place: Option<Place> },
}

struct State {
    step: Step,
    /// A slot with a save in it that was selected once in the menu.
    replace: Option<u32>,
    /// The game was saving, and where the player was when it began.
    was_saving: bool,
    place: Option<Place>,
    /// When to look at the autosave that was just written.
    read_at: Option<u64>,
    /// The autosave known already.
    autosave: Option<u64>,
    loaded: Option<Loaded>,
    back: Option<BringBack>,
    /// A save without a place was loaded: say so once the player is there.
    no_place: bool,
}

fn places() -> String {
    format!("{}{}", game_folder(), place::FOLDER)
}

/// The save in a slot; [`SLOTS`] is the autosave.
fn save_in(slot: u32) -> Option<Save> {
    logic::story_saves(&GameFiles, &data_dir()).into_iter().find(|s| logic::manual_slot(s).unwrap_or(SLOTS) == slot)
}

type Shared = Rc<RefCell<State>>;

fn data_dir() -> String {
    format!("{}data", game_folder())
}

fn library() -> String {
    format!("{}{}", game_folder(), logic::LIBRARY)
}

fn tell(g: &Game<'_>, text: &str) {
    viper::log!("{text}");
    let _ = g.notify(text);
}

impl State {
    fn new() -> Self {
        State {
            step: Step::Idle,
            replace: None,
            was_saving: false,
            place: None,
            read_at: None,
            autosave: None,
            loaded: None,
            back: None,
            no_place: false,
        }
    }

    /// Where the player is; while they are still being put back, where they are going.
    fn look(&self, g: &Game<'_>) -> Option<Place> {
        match &self.back {
            Some(b) => Some(b.place().clone()),
            None => bring_back::look(g).inspect_err(|e| viper::log!("the place can't be read: {e}")).ok(),
        }
    }

    /// Remembers the place of every save the game makes on its own.
    fn watch_autosave(&mut self, g: &Game<'_>) {
        let saving = stats::is_saving(g);
        if saving && !self.was_saving {
            self.place = self.look(g);
        } else if !saving && self.was_saving {
            self.read_at = Some(g.now_ms() + 1_000);
        }
        self.was_saving = saving;
        if saving || self.read_at.is_none_or(|at| g.now_ms() < at) {
            return;
        }
        self.read_at = None;
        let (Some(save), Some(place)) = (save_in(SLOTS), self.place.take()) else { return };
        let id = place::id_of(&save);
        // The same save as before: this one failed or went elsewhere.
        if id.is_some() && id != self.autosave {
            self.autosave = id;
            let ok = place::write(&GameFiles, &places(), &save, &place, false);
            viper::log!("place of the autosave kept: {ok}, {}", bring_back::describe(&place));
        }
    }

    /// Starts putting the player back where they were when `slot` was saved.
    fn loaded(&mut self, g: &Game<'_>, slot: u32) {
        let save = save_in(slot);
        let place = save.as_ref().and_then(|s| place::read(&GameFiles, &places(), s));
        viper::log!("loaded slot {}: save found {}, place known {}", slot + 1, save.is_some(), place.is_some());
        self.no_place = save.is_some() && place.is_none();
        self.back = place.map(|p| BringBack::new(g, p));
    }

    fn watch_load(&mut self, g: &Game<'_>) {
        if let Some(l) = Loaded::take(g) {
            viper::log!("the game loads slot {}", l.slot + 1);
            (self.back, self.loaded) = (None, Some(l));
        }
        if let Some(l) = &self.loaded {
            let slot = l.slot;
            match l.is_in(g) {
                None => return,
                Some(true) => self.loaded(g, slot),
                Some(false) => viper::log!("nothing was loaded"),
            }
            self.loaded = None;
        }
        if self.no_place && !g.cutscene_active() && g.player().is_ok_and(|me| me.is_alive()) {
            self.no_place = false;
            tell(g, "This save has no position kept with it. Save again to keep one.");
        }
        if let Some(text) = self.back.as_mut().and_then(|b| b.tick(g)) {
            self.back = None;
            if !text.is_empty() {
                tell(g, text);
            }
        }
    }

    fn ask(&mut self, g: &Game<'_>, slot: Option<u32>) {
        if !matches!(self.step, Step::Idle) {
            return tell(g, "Already saving...");
        }
        self.step = Step::Asked { until: g.now_ms() + START_MS, slot };
    }

    fn tick(&mut self, g: &Game<'_>) {
        let now = g.now_ms();
        self.step = match core::mem::replace(&mut self.step, Step::Idle) {
            Step::Idle => Step::Idle,
            Step::Asked { until, slot } => {
                let place = self.look(g);
                let before = if stats::is_saving(g) { None } else { Some(logic::story_saves(&GameFiles, &data_dir())) };
                match before {
                    Some(before) if stats::autosave(g).is_ok() => {
                        tell(g, "Saving...");
                        Step::Saving { before, seen: None, until: now + SAVE_MS, look_at: now + LOOK_EVERY_MS, slot, place }
                    }
                    _ if now < until => Step::Asked { until, slot },
                    _ => {
                        tell(g, "The game won't save right now. Try again in a moment.");
                        Step::Idle
                    }
                }
            }
            step @ Step::Saving { look_at, .. } if now < look_at => step,
            Step::Saving { before, seen, until, slot, place, .. } => {
                let saves = logic::story_saves(&GameFiles, &data_dir());
                match logic::new_save(&before, &saves) {
                    // The same twice in a row, and the game says it is done: nothing is still being written.
                    Some(new) if seen.as_ref() == Some(new) && !stats::is_saving(g) => {
                        if let Some(p) = &place {
                            if !place::write(&GameFiles, &places(), new, p, true) {
                                viper::log!("the place couldn't be kept");
                            }
                        }
                        let copy = logic::keep(&GameFiles, &library(), new, "");
                        match (file_away(new, slot), copy) {
                            (Ok(n), Ok(name)) => tell(g, &format!("Saved in slot {}: {name}", n + 1)),
                            (Ok(n), Err(e)) => tell(g, &format!("Saved in slot {}. No extra copy: {e}", n + 1)),
                            (Err(e), Ok(_)) => tell(g, &format!("Saved to saved-games only: {e}.")),
                            (Err(e), Err(_)) => tell(g, &format!("The game saved, but no copy was kept: {e}.")),
                        }
                        Step::Idle
                    }
                    _ if now >= until => {
                        tell(g, "No new save showed up, so no copy was kept.");
                        Step::Idle
                    }
                    new => Step::Saving { seen: new.cloned(), before, until, look_at: now + LOOK_EVERY_MS, slot, place },
                }
            }
        };
    }
}

struct SaveMenu(Shared);

const ROW_SAVE: usize = 0;

/// The manual slots as the Load menu has them.
fn slots() -> [Option<Save>; SLOTS as usize] {
    let mut out = [const { None }; SLOTS as usize];
    for s in logic::story_saves(&GameFiles, &data_dir()) {
        if let Some(slot) = logic::manual_slot(&s) {
            out[slot as usize] = Some(s);
        }
    }
    out
}

/// "Save Now", then the manual slots. `replace`: the slot that was selected once.
fn rows(replace: Option<u32>) -> Vec<Row> {
    let slots = slots();
    let next = match slots.iter().position(Option::is_none) {
        Some(i) => format!("Slot {}", i + 1),
        None => String::from("Slots full"),
    };
    let mut rows = alloc::vec![Row::action("Save Now")
        .detail(next)
        .description("Saves into the next empty slot. Load it from the game's own Load menu.")];
    for (i, s) in slots.iter().enumerate() {
        let row = Row::action(format!("Slot {}", i + 1));
        rows.push(match s {
            _ if replace == Some(i as u32) => row.detail("Replace?").description("Select again to save over this slot."),
            Some(s) => row
                .detail(format!("{} {}", s.title(), logic::stamp(s.time().unwrap_or(0))))
                .description("Has a save. Selecting it twice saves over it."),
            None => row.detail("Empty").description("Saves into this slot."),
        });
    }
    rows
}

impl MenuHandler for SaveMenu {
    fn open(&mut self, _: &Game<'_>) -> Result<Page> {
        self.0.borrow_mut().replace = None;
        Ok(Page::new(0, "Drop Pin Saves", rows(None)))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let Event::Selected { row, .. } = event else { return Ok(()) };
        let mut st = self.0.borrow_mut();
        let slot = match row {
            ROW_SAVE => None,
            _ => Some(row as u32 - 1),
        };
        if let Some(n) = slot {
            if st.replace != slot && slots().get(n as usize).is_some_and(Option::is_some) {
                st.replace = slot;
                if let Some(page) = menu.page_mut() {
                    page.set_rows(rows(slot));
                }
                return Ok(());
            }
        }
        st.replace = None;
        menu.close();
        st.ask(g, slot);
        Ok(())
    }
}

/// Copies a finished save into a manual slot (the next free one, if none was picked).
fn file_away(save: &Save, slot: Option<u32>) -> core::result::Result<u32, &'static str> {
    let data = data_dir();
    let slot = slot.or_else(|| logic::free_slot(&GameFiles, &data, save)).ok_or("all 15 slots are full; pick one to replace")?;
    if let Some(Some(old)) = slots().get(slot as usize) {
        let lib = library();
        let have = logic::kept(&GameFiles, &lib)
            .iter()
            .any(|n| logic::story_saves(&GameFiles, &format!("{lib}\\{n}")).iter().any(|s| logic::same_moment(s, old)));
        if !have {
            logic::keep(&GameFiles, &lib, old, " (replaced)")?;
        }
    }
    logic::put_in_slot(&GameFiles, &data, save, slot).map(|()| slot)
}

fn register(m: &mut Mod) {
    m.description("Save whenever you like, and keep every save.");
    let state: Shared = Rc::new(RefCell::new(State::new()));
    m.mod_menu(SaveMenu(state.clone()));

    let st = state.clone();
    m.unbound_action("save_now", move |g| {
        st.borrow_mut().ask(g, None);
        Ok(())
    });

    m.on_start(move |g| {
        let saves = logic::story_saves(&GameFiles, &data_dir());
        // Once only: a slot deleted in the game stays deleted.
        if g.store().get_bool("slots_filled") != Some(true) {
            let added = logic::fill_slots(&GameFiles, &data_dir(), &library());
            viper::log!("{added} kept save(s) added to the Load menu");
            let _ = g.store().set("slots_filled", true);
        }
        viper::log!("{} story save(s) in {}; {} kept in {}", saves.len(), data_dir(), logic::kept(&GameFiles, &library()).len(), library());
        for s in &saves {
            viper::log!("  {} v{} \"{}\" {}", s.key, s.version, s.title(), logic::stamp(s.time().unwrap_or(0)));
        }
        {
            let mut st = state.borrow_mut();
            st.autosave = save_in(SLOTS).as_ref().and_then(place::id_of);
            if let Err(e) = bring_back::watch_loads() {
                viper::log!("loads can't be followed, so only the first one brings you back: {e}");
            }
            // The session the mod starts in was loaded before it could watch.
            if let Some(slot) = bring_back::current_slot() {
                st.loaded(g, slot);
            }
        }
        let st = state.clone();
        g.every(FAST_MS, move |g| {
            st.borrow_mut().watch_load(g);
            Ok(Flow::Continue)
        });
        let st = state.clone();
        g.every(TICK_MS, move |g| {
            let mut st = st.borrow_mut();
            st.watch_autosave(g);
            st.tick(g);
            Ok(Flow::Continue)
        });
        Ok(())
    });
}
