//! Drop Pin Saves: has the game save, and keeps a dated copy of that save.
//!
//! The game itself writes the save, as one of its autosaves. The mod waits for the finished files,
//! copies them to `saved-games` next to the game, and files the same save under one of the game's 15
//! manual slots, which its own Load menu lists. It never writes to the autosave.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod boat;
mod bring_back;
mod load_list;
mod logic;
mod place;
#[cfg(test)]
mod tests;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use bring_back::{BringBack, Loaded, Rest};
use logic::{Files, Save, SLOTS};
use place::Place;
use viper::files::game_folder;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{stats, Flow, Game, Mod, Result};
use viper_rt::bus;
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
    /// Either a load of the autosave or the game writing it, and where that save was made.
    maybe: Option<(Loaded, bool, Option<Place>)>,
    /// Where the save that is being loaded was made; `Some(None)` if that isn't known.
    coming: Option<Option<Place>>,
    back: Option<BringBack>,
    rest: Rest,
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

/// Whether there is a save in a slot, and where it was made.
fn saved_at(slot: u32) -> (bool, Option<Place>) {
    let save = save_in(slot);
    let place = save.as_ref().and_then(|s| place::read(&GameFiles, &places(), s));
    (save.is_some(), place)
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
            maybe: None,
            coming: None,
            back: None,
            rest: Rest::default(),
            no_place: false,
        }
    }

    /// Where the player is; while they are still being put back, where they are going.
    fn look(&self, g: &Game<'_>) -> Option<Place> {
        if let Some(Some(p)) = &self.coming {
            return Some(p.clone());
        }
        match self.back.as_ref().filter(|b| b.is_load() && b.on_the_way()) {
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

    /// Reads where `slot` was saved. Right away: the game may write its next autosave over it.
    fn coming(&mut self, slot: u32) {
        let (found, place) = saved_at(slot);
        self.expect(slot, found, place);
    }

    fn expect(&mut self, slot: u32, found: bool, place: Option<Place>) {
        viper::log!("loaded slot {}: save found {found}, place known {}", slot + 1, place.is_some());
        self.no_place = found && place.is_none();
        self.coming = Some(place);
    }

    /// Starts putting the player back there, now that its world is loaded.
    fn arrived(&mut self, g: &Game<'_>) {
        self.rest = Rest::start();
        self.back = self.coming.take().flatten().map(|p| BringBack::new(g, p));
    }

    fn watch_load(&mut self, g: &Game<'_>) {
        if let Some(l) = Loaded::take(g) {
            viper::log!("before: {}", bring_back::describe_money(bring_back::money(g)));
            if l.unsure() {
                // Read now: if it is a save, the new one takes its place in a moment.
                let (found, place) = saved_at(l.slot);
                self.maybe = Some((l, found, place));
            } else {
                viper::log!("the game loads slot {} ({})", l.slot + 1, l.route());
                self.coming(l.slot);
                (self.back, self.loaded, self.maybe) = (None, Some(l), None);
            }
        }
        if let Some((mut l, found, place)) = self.maybe.take() {
            match l.began(g, stats::is_saving(g)) {
                None => self.maybe = Some((l, found, place)),
                Some(true) => {
                    viper::log!("the game loads slot {} ({})", l.slot + 1, l.route());
                    self.expect(l.slot, found, place);
                    (self.back, self.loaded) = (None, Some(l));
                }
                Some(false) => viper::log!("the game wrote its autosave; you stay where you are"),
            }
        }
        if let Some(l) = &mut self.loaded {
            match l.is_in(g) {
                None => return,
                Some(true) => {
                    viper::log!("its world is there");
                    self.arrived(g);
                }
                Some(false) => {
                    viper::log!("nothing was loaded");
                    (self.coming, self.no_place) = (None, false);
                }
            }
            self.loaded = None;
        }
        self.rest.tick(g);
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

    /// Takes the player to where the save in `slot` was made, or the newest one.
    fn go_to(&mut self, g: &Game<'_>, slot: Option<u32>) {
        if self.loaded.is_some() || self.back.as_ref().is_some_and(BringBack::on_the_way) {
            return tell(g, "Walk a step first, then you are put back.");
        }
        let Some((slot, _, place)) = saved_places().into_iter().find(|s| slot.is_none_or(|n| n == s.0)) else {
            return tell(g, "No save in a slot has a position kept with it yet.");
        };
        match BringBack::go(g, &place, self.rest.place()) {
            Ok(b) => {
                viper::log!("going to the place of slot {}: {}", slot + 1, bring_back::describe(&place));
                self.back = Some(b);
            }
            Err(e) => tell(g, &format!("Can't go there: {e}")),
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
                        viper::log!("saving with {}", bring_back::describe_money(place.as_ref().and_then(|p| p.money)));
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
                            (Ok(n), Ok(name)) => tell(g, &format!("Saved as Save {}: {name}", n + 1)),
                            (Ok(n), Err(e)) => tell(g, &format!("Saved as Save {}. No extra copy: {e}", n + 1)),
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

struct SaveMenu {
    state: Shared,
    /// The slots on the open load page.
    saves: Vec<u32>,
}

const PAGE_MAIN: u32 = 0;
const PAGE_SAVE: u32 = 1;
const PAGE_LOAD: u32 = 2;

/// On the first page.
const ROW_TO_SAVE: usize = 0;
/// On the save page; the slots come after it.
const ROW_SAVE: usize = 0;
const FIRST_SLOT: usize = 1;
/// On the load page; the saves with a place come after them.
const ROW_HOW: usize = 0;
const ROW_LAST: usize = 1;
const FIRST_PLACE: usize = 2;

/// The saves in manual slots that have a place, newest first.
fn saved_places() -> Vec<(u32, Save, Place)> {
    let mut all: Vec<(u32, Save, Place)> = slots()
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let s = s?;
            let place = place::read(&GameFiles, &places(), &s)?;
            Some((i as u32, s, place))
        })
        .collect();
    all.sort_by_key(|(_, s, _)| core::cmp::Reverse(s.time()));
    all
}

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

fn main_rows() -> Vec<Row> {
    alloc::vec![
        Row::submenu("Save").description("Save the game now, into the next empty slot or one you pick."),
        Row::submenu("Load").description("How to load a save, and teleports to where your saves were made."),
    ]
}

/// How to load, the newest save's place, then every save's.
fn load_rows(saves: &[u32]) -> Vec<Row> {
    let slots = slots();
    let label = |n: u32| {
        slots
            .get(n as usize)
            .and_then(Option::as_ref)
            .map_or_else(String::new, |s| format!("{} {}", s.title(), logic::stamp(s.time().unwrap_or(0))))
    };
    let mut rows = alloc::vec![
        Row::action("Real Load")
            .detail("Pause menu")
            .description("Pause the game and choose Load there. Cash, cops, story and everything else go back to that save."),
        Row::action("Teleport Only: Last Save")
            .detail(saves.first().map_or_else(|| String::from("None"), |n| format!("Save {}", n + 1)))
            .description("NOT a load. Only moves you to that spot, on foot. Cash, cops and story stay as they are now."),
    ];
    rows.extend(saves.iter().map(|&n| {
        Row::action(format!("Teleport Only: Save {}", n + 1))
            .detail(label(n))
            .description("NOT a load. Only moves you to that spot, on foot. Cash, cops and story stay as they are now.")
    }));
    rows
}

/// "Save Now", then the manual slots. `replace`: the slot that was selected once.
fn save_rows(replace: Option<u32>) -> Vec<Row> {
    let slots = slots();
    let next = match slots.iter().position(Option::is_none) {
        Some(i) => format!("Save {}", i + 1),
        None => String::from("Slots full"),
    };
    let mut rows = alloc::vec![Row::action("Save Now")
        .detail(next)
        .description("Saves into the next empty slot. Load it from the game's own Load menu.")];
    for (i, s) in slots.iter().enumerate() {
        let row = Row::action(format!("Save {}", i + 1));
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
        self.state.borrow_mut().replace = None;
        Ok(Page::new(PAGE_MAIN, "Drop Pin Saves", main_rows()))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let Event::Selected { page, row } = event else { return Ok(()) };
        let mut st = self.state.borrow_mut();
        match (page, row) {
            (PAGE_MAIN, ROW_TO_SAVE) => {
                st.replace = None;
                menu.push(Page::new(PAGE_SAVE, "Save", save_rows(None)));
                return Ok(());
            }
            (PAGE_MAIN, _) => {
                self.saves = saved_places().into_iter().map(|(n, ..)| n).collect();
                menu.push(Page::new(PAGE_LOAD, "Load", load_rows(&self.saves)));
                return Ok(());
            }
            (PAGE_LOAD, ROW_HOW) => {
                menu.close();
                return tell_ok(g, "Pause the game, choose Load and pick a save. Then take a step to be put back where you saved.");
            }
            (PAGE_LOAD, ROW_LAST) => {
                menu.close();
                st.go_to(g, None);
                return Ok(());
            }
            (PAGE_LOAD, _) => {
                let Some(&n) = self.saves.get(row - FIRST_PLACE) else { return Ok(()) };
                menu.close();
                st.go_to(g, Some(n));
                return Ok(());
            }
            (PAGE_SAVE, _) => {}
            _ => return Ok(()),
        }
        let slot = if row == ROW_SAVE { None } else { Some((row - FIRST_SLOT) as u32) };
        if let Some(n) = slot {
            if st.replace != slot && slots().get(n as usize).is_some_and(Option::is_some) {
                st.replace = slot;
                if let Some(page) = menu.page_mut() {
                    page.set_rows(save_rows(slot));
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

fn tell_ok(g: &Game<'_>, text: &str) -> Result<()> {
    tell(g, text);
    Ok(())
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

/// What the "VIper Mods" list calls the mod. VIper makes that name from the package's, which also names
/// the folder of the mod's settings, so only the listed title is changed.
const LIST_TITLE: &str = "Save, Load Now";

fn set_list_title() {
    let Ok(bus) = bus::Bus::open() else { return };
    let mut lock = bus.lock();
    let block = lock.block();
    let me = block.mods.iter().position(|m| bus::name_of(&m.name) == env!("CARGO_PKG_NAME"));
    let Some(owner) = me.map(|i| i as u16 + 1) else { return };
    for e in block.exports.iter_mut().filter(|e| e.owner == owner && e.kind == bus::KIND_MENU) {
        bus::put_name(&mut e.help, LIST_TITLE);
    }
}

fn register(m: &mut Mod) {
    m.description("Save whenever you like, and keep every save.");
    let state: Shared = Rc::new(RefCell::new(State::new()));
    m.mod_menu(SaveMenu { state: state.clone(), saves: Vec::new() });

    let st = state.clone();
    m.unbound_action("save_now", move |g| {
        st.borrow_mut().ask(g, None);
        Ok(())
    });

    let st = state.clone();
    m.unbound_action("go_to_last_save", move |g| {
        st.borrow_mut().go_to(g, None);
        Ok(())
    });

    m.on_start(move |g| {
        set_list_title();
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
            match load_list::watch() {
                Ok(()) => viper::log!("save list: numbered, with the empty slots"),
                Err(e) => viper::log!("save list: left as it is: {e}"),
            }
            // The session the mod starts in was loaded before it could watch.
            if let Some(slot) = bring_back::current_slot() {
                st.coming(slot);
                st.arrived(g);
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
