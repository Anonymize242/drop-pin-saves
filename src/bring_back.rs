//! Reads where the player is and what they carry, and puts it back after the game loaded that save.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use viper::appearance::{Item as Garment, Outfit};
use viper::{Error, Game, Item, Ped, Result, ScriptHandle, Vec3, Weapon};
use viper_rt::hooks::{self, CallSite, HookStatus};
use viper_rt::layout::game::script_thread as st;
use viper_rt::layout::game as layout;
use viper_rt::{engine, link};

use crate::logic::{dollars, you_have};
use crate::boat;
use crate::place::{Money, Gun, Place};

/// `call SetCurrentSave(slot)` where the game starts loading the slot the player confirmed. Loads
/// that are called off, and saves, don't come through here.
const LOAD_CALL_RVA: u32 = 0x028B_C87A;
/// The same call where the game works with its autosave. It comes through here every time it writes
/// one, so this alone is no sign of a load: see [`Loaded::began`].
const AUTO_CALL_RVA: u32 = 0x028B_8376;
/// The same call where the game reads a save from inside a running session: the pause menu's Load,
/// for any slot. Nothing but loads comes through here, and the other two aren't used then.
const SESSION_CALL_RVA: u32 = 0x0289_D6F0;
/// `u32`: how far that load is; 0 when there is none.
const SESSION_STEP_RVA: u32 = 0x078C_B670;
/// `u32`: how far that load is; 0 when there is none.
const AUTO_STEP_RVA: u32 = 0x078C_CD78;
/// `void SetCurrentSave(u32 slot)`: names the save the game works with, in [`SAVE_NAME_RVA`].
const SET_SAVE_RVA: u32 = 0x0289_E0E0;
/// `char[]`: that name, `SARC` and the slot.
const SAVE_NAME_RVA: u32 = 0x078B_4880;
/// `lea rcx, [SAVE_NAME]` in `SetCurrentSave`.
const SAVE_NAME_CODE_RVA: u32 = 0x0289_E0ED;
const SAVE_NAME_CODE: [u8; 7] = [0x48, 0x8D, 0x0D, 0x8C, 0x67, 0x01, 0x05];
/// `u32`: the slot being loaded; the game sets it to [`NONE`] when a session starts.
const LOAD_SLOT_RVA: u32 = 0x0692_CF18;
/// The script module that runs a story mission; only loaded during one.
const MISSION_MODULE: u32 = 0xB63F_E7D7;

const NONE: u32 = u32::MAX;
/// Set in [`LOADING`] for a load of the autosave's kind.
const AUTO: u32 = 0x100;
/// Set in [`LOADING`] for a load from inside a session.
const SESSION: u32 = 0x200;
/// How long such a load takes at least. The player from before is gone when it begins.
const SESSION_MS: u64 = 3_000;
/// The slot the game was told to load, until the mod has seen it.
static LOADING: AtomicU32 = AtomicU32::new(NONE);

/// The world has to stand still for this long after a load.
const SETTLE_MS: u64 = 2_500;
const LOAD_MS: u64 = 300_000;
/// How long the ground may take to load.
const GROUND_MS: u64 = 20_000;
const HOLD_MS: u64 = 1_000;
/// How long after a load the game may still be placing the player.
const REST_MS: u64 = 4_000;
const THINGS_MS: u64 = 20_000;
const RETRY_MS: u64 = 1_000;
/// Nearer than this, the player already is where they saved.
const CLOSE: f32 = 4.0;
/// Farther than this between two looks, the game has moved the player: nobody walks that fast.
const JUMP: f32 = 50.0;
/// The same as a speed (m/s), looked at this often: an animation the player was in can pull them back
/// to where it plays, in one long slide.
const DRAGGED: f32 = 40.0;
const LOOK_MS: u64 = 500;
/// Nobody gets this far on foot while they are watched.
const TOO_FAR: f32 = 300.0;
/// How long to watch for that after the player was put back, and how often to put them back again.
const WATCH_MS: u64 = 20_000;
const TRIES: u32 = 8;
/// A load may leave the player leaning on something, and the game pulls them back there until they
/// step away themselves. Ending that by force leaves the weapon wheel shut. This far is a step.
const STEP: f32 = 1.5;
/// More than this in one look isn't their own step.
const SHOVED: f32 = 1.0;

extern "C" fn on_load(slot: u32) -> usize {
    LOADING.store(slot, Ordering::Release);
    set_current(slot)
}

extern "C" fn on_auto_load(slot: u32) -> usize {
    LOADING.store(slot | AUTO, Ordering::Release);
    set_current(slot)
}

extern "C" fn on_session_load(slot: u32) -> usize {
    LOADING.store(slot | SESSION, Ordering::Release);
    set_current(slot)
}

fn set_current(slot: u32) -> usize {
    // SAFETY: the function these calls were for; the sites were verified when they were redirected.
    unsafe {
        let real: extern "C" fn(u32) -> usize = core::mem::transmute(link::game_addr(SET_SAVE_RVA));
        real(slot)
    }
}

/// Has the game tell the mod which slot it loads.
pub fn watch_loads() -> core::result::Result<(), String> {
    let sites = [(LOAD_CALL_RVA, on_load as *const ()), (AUTO_CALL_RVA, on_auto_load as *const ()), (SESSION_CALL_RVA, on_session_load as *const ())]
        .map(|(call_rva, to)| CallSite { call_rva, original_rva: SET_SAVE_RVA, replacement: to as *const _ });
    // SAFETY: the sites are checked before they are changed, the replacements have the function's
    // signature, and the mod stays loaded as long as the game.
    match unsafe { hooks::redirect_with_tail_jumps(hooks::game_base(), hooks::game_size(), &sites, &[]) }? {
        HookStatus::Installed => Ok(()),
        HookStatus::AlreadyPatched => Err("another mod already watches the game's loads".into()),
    }
}

/// The slot whose name the game last set: the loaded one, until it saves.
pub fn current_slot() -> Option<u32> {
    // SAFETY: the code that uses the name is checked first; the name is part of the game's data.
    unsafe {
        if engine::rd::<[u8; 7]>(link::game_addr(SAVE_NAME_CODE_RVA)) != SAVE_NAME_CODE {
            return None;
        }
        let name = engine::rd::<[u8; 9]>(link::game_addr(SAVE_NAME_RVA));
        let digits = name.strip_prefix(b"SARC")?.strip_suffix(&[0])?;
        core::str::from_utf8(digits).ok()?.parse().ok().filter(|&s| s <= crate::logic::SLOTS)
    }
}

/// Whether a story mission runs.
pub fn on_mission() -> bool {
    let ok = |p: usize| (0x10000..0x0000_8000_0000_0000).contains(&p) && p & 7 == 0;
    let mut open: Vec<usize> = Vec::new();
    // SAFETY: the way VIper walks the same tables: every pointer is checked before use.
    unsafe {
        let n = engine::rd::<u16>(link::game_addr(layout::SCRIPT_THREAD_COUNT)) as usize;
        let table = engine::rd::<usize>(link::game_addr(layout::SCRIPT_THREADS));
        if !ok(table) {
            return false;
        }
        for i in 0..n.min(1024) {
            let t = engine::rd::<usize>(table + 8 * i);
            if !ok(t) || engine::rd::<u32>(t + st::ID) == 0 || !st::STATE_LIVE.contains(&engine::rd::<u8>(t + st::STATE)) {
                continue;
            }
            let p = engine::rd::<usize>(t + st::PROGRAM);
            if ok(p) && !open.contains(&p) {
                open.push(p);
            }
        }
        let mut i = 0;
        while i < open.len() && open.len() < 400 {
            let p = open[i];
            i += 1;
            if engine::rd::<u32>(p + st::PROGRAM_HASH) == MISSION_MODULE {
                return true;
            }
            let count = engine::rd::<u32>(p + st::PROGRAM_IMPORT_COUNT) as usize;
            let imports = engine::rd::<usize>(p + st::PROGRAM_IMPORTS);
            if count > 1000 || !ok(imports) {
                continue;
            }
            for k in 0..count {
                let m = engine::rd::<usize>(imports + st::PROGRAM_IMPORT_STRIDE * k);
                if ok(m) && !open.contains(&m) {
                    open.push(m);
                }
            }
        }
    }
    false
}

fn clothes(g: &Game<'_>, me: &Ped<'_>) -> Result<Vec<(u32, u32)>> {
    let o = Outfit::of(g, me)?;
    let mut items: Vec<_> = o.items(g).iter().map(|i| (i.hash, i.variant)).collect();
    o.release(g);
    items.sort_unstable();
    Ok(items)
}

/// Things like snacks and body armour. The rest of the inventory (money, story items) is the
/// game's own business, and its save has it.
fn supplies(g: &Game<'_>, me: &Ped<'_>) -> Result<Vec<(u32, u32)>> {
    let kind = g.item_info(Item::BODY_ARMOR).ok_or(Error::NotFound)?.kind;
    let all = me.items()?;
    Ok(all.into_iter().filter(|(i, n)| *n > 0 && g.item_info(*i).is_some_and(|d| d.kind == kind)).map(|(i, n)| (i.hash(), n)).collect())
}

/// Whether the player has this weapon only in their vehicle or put away. The game's own save brings
/// those back, a moment later than the rest: giving them as well would double them.
fn only_stored(me: &Ped<'_>, weapon: Weapon) -> bool {
    // In an item: which store it belongs to, and its mark.
    const PLACE: usize = 0x40;
    const MARK: usize = 0x58;
    if !me.is_alive() {
        return false;
    }
    // SAFETY: a live ped, its own inventory and the items in it.
    unsafe {
        let inventory = engine::inventory(me.entity().address());
        if inventory == 0 {
            return false;
        }
        let items = engine::find_items(inventory, weapon.hash());
        !items.is_empty() && items.into_iter().all(|i| crate::place::stored(engine::rd(i + PLACE), engine::rd(i + MARK)))
    }
}

fn weapons(me: &Ped<'_>) -> Vec<Gun> {
    engine::weapon_items()
        .into_iter()
        .map(|w| Weapon::from_hash(w.hash))
        .filter(|&w| me.has_weapon(w) == Ok(true) && !only_stored(me, w))
        .map(|w| Gun { hash: w.hash(), ammo: me.ammo(w).unwrap_or(0), clip: me.clip(w).unwrap_or(0) })
        .collect()
}

/// What the player has in cash and in the bank, and how wanted they are.
pub fn money(g: &Game<'_>) -> Option<Money> {
    let me = g.player().ok()?;
    let w = me.wallet().ok()?;
    Some(Money { cash: w.cash, bank: w.bank, wanted: me.wanted_level().ok()? })
}

pub fn describe_money(m: Option<Money>) -> String {
    m.map_or_else(
        || String::from("money not known"),
        |m| format!("cash {}, bank {}, wanted level {}", dollars(m.cash), dollars(m.bank), m.wanted),
    )
}

/// Where the player is now, and what they have.
pub fn look(g: &Game<'_>) -> Result<Place> {
    let me = g.player()?;
    let car = me.vehicle()?;
    let (at, heading) = match &car {
        Some(v) => (v.position()?, v.heading()?),
        None => (me.position()?, me.heading()?),
    };
    Ok(Place {
        at: [at.x, at.y, at.z],
        heading,
        who: me.model()?.hash(),
        health: me.health()?,
        mission: on_mission(),
        money: money(g),
        boat: if car.is_none() { boat::left_near(g, at) } else { None },
        vehicle: car.and_then(|v| Some(v.model().ok()?.hash())),
        held: me.weapon_in_hand()?.map(|w| w.hash()),
        weapons: weapons(&me),
        items: supplies(g, &me).unwrap_or_default(),
        clothes: clothes(g, &me).unwrap_or_default(),
    })
}

/// Which slot was loaded, and whether its world is there yet.
pub struct Loaded {
    pub slot: u32,
    /// Loaded the way the game loads its autosave.
    auto: bool,
    /// Loaded from inside a running session.
    session: bool,
    before: Option<ScriptHandle>,
    since: u64,
    /// Where the player was last seen, and whether the world has changed since the load began.
    last: Option<Vec3>,
    changed: bool,
    /// When the game was done with the file.
    done: Option<u64>,
}

impl Loaded {
    /// The load the player just confirmed, if any.
    pub fn take(g: &Game<'_>) -> Option<Loaded> {
        let load = LOADING.swap(NONE, Ordering::AcqRel);
        if load == NONE {
            return None;
        }
        let me = g.player().ok();
        Some(Loaded {
            slot: load & !(AUTO | SESSION),
            auto: load & AUTO != 0,
            session: load & SESSION != 0,
            before: me.as_ref().and_then(|p| p.handle().ok()),
            since: g.now_ms(),
            last: me.as_ref().and_then(|p| p.position().ok()),
            changed: false,
            done: None,
        })
    }

    /// Whether this may just as well be the game writing its autosave.
    pub fn unsure(&self) -> bool {
        self.auto && !self.changed
    }

    /// Tells a load of the autosave from the game writing one: `Some(true)` for a load, which takes
    /// the player's world away.
    pub fn began(&mut self, g: &Game<'_>, saving: bool) -> Option<bool> {
        let handle = g.player().ok().and_then(|p| p.handle().ok());
        let began = crate::logic::load_began(saving, self.before, handle, g.now_ms().saturating_sub(self.since));
        self.changed |= began == Some(true);
        began
    }

    pub fn route(&self) -> &'static str {
        match (self.auto, self.session) {
            (true, _) => "autosave route",
            (_, true) => "session route",
            _ => "slot route",
        }
    }

    /// `Some(true)` once the new session runs, `Some(false)` if the load came to nothing.
    pub fn is_in(&mut self, g: &Game<'_>) -> Option<bool> {
        let now = g.now_ms();
        let me = g.player().ok();
        let handle = me.as_ref().and_then(|p| p.handle().ok());
        let at = me.as_ref().and_then(|p| p.position().ok());
        let jumped = matches!((at, self.last), (Some(a), Some(b)) if a.distance(b) > JUMP);
        self.changed |= handle.is_none() || self.before.is_some() && handle != self.before || jumped;
        self.last = at.or(self.last);
        // SAFETY: `u32`s of the game's data, written only by the code around the checked calls.
        let (slot, step, reading) = unsafe {
            (
                engine::rd::<u32>(link::game_addr(LOAD_SLOT_RVA)),
                engine::rd::<u32>(link::game_addr(AUTO_STEP_RVA)),
                engine::rd::<u32>(link::game_addr(SESSION_STEP_RVA)),
            )
        };
        let ready = if self.auto {
            if step == 0 {
                self.done.get_or_insert(now);
            } else {
                self.done = None;
            }
            // The old world may still stand for a moment after the file was read.
            self.done.is_some() && self.changed
        } else if self.session {
            reading == 0 && now.saturating_sub(self.since) >= SESSION_MS
        } else {
            slot == NONE || self.before.is_some() && handle != self.before
        };
        if handle.is_some() && ready {
            return Some(true);
        }
        (now.saturating_sub(self.since) > LOAD_MS).then_some(false)
    }
}

/// Where a load left the player, until they step away from it.
#[derive(Default)]
pub struct Rest {
    at: Option<Vec3>,
    /// The player was seen since the load.
    seen: bool,
    until: u64,
}

impl Rest {
    pub fn start() -> Self {
        Rest { at: Some(Vec3::new(0.0, 0.0, 0.0)), seen: false, until: 0 }
    }

    pub fn place(&self) -> Option<Vec3> {
        self.at
    }

    pub fn tick(&mut self, g: &Game<'_>) {
        let (Some(at), Some(here)) = (self.at, g.player().ok().and_then(|p| p.position().ok())) else { return };
        let now = g.now_ms();
        if !core::mem::replace(&mut self.seen, true) {
            self.until = now + REST_MS;
        } else if g.cutscene_active() {
            self.until = self.until.max(now + SETTLE_MS);
        }
        if now < self.until {
            self.at = Some(here);
        } else if here.distance(at) >= STEP {
            self.at = None;
        }
    }
}

enum Step {
    Settle { me: Option<ScriptHandle>, since: u64 },
    /// Until the player steps away from where the game put them.
    Wait { from: Vec3, last: Vec3 },
    Hold { since: u64 },
    Things { since: u64, next: u64, clothes: bool },
    Hand { at: u64 },
    /// Back in place; a mission that starts now may still move the player.
    Watch { until: u64, last: Vec3, seen: u64 },
}

/// Putting one place back, a little every update.
pub struct BringBack {
    place: Place,
    step: Step,
    started: u64,
    /// How often the player was put in place.
    placed: u32,
    /// Only the position is wanted.
    only_go: bool,
    /// The player was told they are back.
    told: bool,
    /// They were asked to take a step.
    asked: bool,
}

impl BringBack {
    pub fn new(g: &Game<'_>, place: Place) -> Self {
        let now = g.now_ms();
        BringBack { place, step: Step::Settle { me: None, since: now }, started: now, placed: 0, only_go: false, told: true, asked: false }
    }

    /// Takes the player to a saved place, as they are now.
    pub fn go(g: &Game<'_>, place: &Place, resting: Option<Vec3>) -> Result<Self> {
        let me = g.player()?;
        if me.model()?.hash() != place.who {
            return Err(Error::Refused("that save is the other character's"));
        }
        if me.vehicle()?.is_some() {
            return Err(Error::Refused("get out of the vehicle first"));
        }
        if g.cutscene_active() || !me.is_alive() {
            return Err(Error::Refused("not right now"));
        }
        let now = g.now_ms();
        let place = Place { at: place.at, heading: place.heading, who: place.who, ..Place::default() };
        let (step, placed) = match resting {
            Some(from) => (Step::Wait { from, last: me.position()? }, 0),
            None => (Step::Hold { since: now }, 1),
        };
        Ok(BringBack { place, step, started: now, placed, only_go: true, told: true, asked: false })
    }

    /// Whether this belongs to a load: until it is done, the player isn't where they belong.
    pub fn is_load(&self) -> bool {
        !self.only_go
    }

    /// Whether the player still is on the way there.
    pub fn on_the_way(&self) -> bool {
        !matches!(self.step, Step::Watch { .. })
    }

    /// The place being put back.
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// `Some(text)` when done, with what to tell the player.
    pub fn tick(&mut self, g: &Game<'_>) -> Option<&'static str> {
        let now = g.now_ms();
        let p = &self.place;
        let to = Vec3::new(p.at[0], p.at[1], p.at[2]);
        let (left, sat_in) = (p.boat, p.vehicle);
        let Ok(me) = g.player() else {
            if !self.on_the_way() {
                return Some("");
            }
            self.step = Step::Settle { me: None, since: now };
            return (now.saturating_sub(self.started) > LOAD_MS).then_some("");
        };
        match self.step {
            Step::Settle { me: seen, since } => {
                let handle = me.handle().ok();
                let busy = g.cutscene_active() || !me.is_alive() || me.health().unwrap_or(0) <= 0;
                if busy || handle.is_none() || handle != seen {
                    self.step = Step::Settle { me: handle, since: now };
                    return (now.saturating_sub(self.started) > LOAD_MS).then_some("");
                }
                if now.saturating_sub(since) < SETTLE_MS {
                    return None;
                }
                if let Ok(has) = look(g) {
                    viper::log!("the game's save brought back: {}", describe(&has));
                    viper::log!("saved with it: {}", describe(p));
                }
                if me.model().map(|m| m.hash()) != Ok(p.who) {
                    viper::log!("another character: nothing changed");
                    return Some("");
                }
                let here = me.position().ok()?;
                viper::log!("money when saved: {}; now: {}", describe_money(p.money), describe_money(money(g)));
                viper::log!("mission when saved: {}, now: {}, {:.1} m away", p.mission, on_mission(), here.distance(to));
                if here.distance(to) < CLOSE {
                    viper::log!("already there");
                    self.step = Step::Things { since: now, next: now, clothes: false };
                } else {
                    self.step = Step::Wait { from: here, last: here };
                }
            }
            Step::Wait { from, last } => {
                let here = me.position().ok()?;
                if g.cutscene_active() || !me.is_alive() || here.distance(last) > SHOVED {
                    self.step = Step::Wait { from: here, last: here };
                } else if !matches!(me.vehicle(), Ok(None)) {
                    viper::log!("in a vehicle before being put back; left there");
                    return Some("Use Go to Last Save in the mod menu to go back.");
                } else if here.distance(from) < STEP {
                    if !self.asked {
                        self.asked = true;
                        let _ = g.notify("Walk a step to go back to where you saved.");
                    }
                    self.step = Step::Wait { from, last: here };
                } else {
                    viper::log!("stepped away; moving from ({:.1}, {:.1}, {:.1})", here.x, here.y, here.z);
                    self.placed += 1;
                    self.step = Step::Hold { since: now };
                }
            }
            Step::Hold { since } => {
                // Held in place until there is ground to stand on.
                let _ = g.request_collision_at(to);
                let _ = me.teleport(to);
                let _ = me.set_heading(p.heading);
                let ground = engine::ground_z(to + Vec3::UP * 0.5).filter(|z| to.z - z < 3.0);
                let waited = now.saturating_sub(since);
                if waited >= HOLD_MS && ground.is_some() || waited >= GROUND_MS {
                    viper::log!("placed after {waited} ms, ground {ground:?}");
                    if ground.is_none() {
                        // Saved in the air: down to the ground. A floor that isn't there: up to the
                        // terrain, so nobody falls through the map. On water neither changes a thing.
                        let below = engine::ground_z(to + Vec3::UP * 0.5);
                        let floor = below.or_else(|| engine::terrain_height(to.x, to.y).filter(|&h| to.z < h));
                        if let Some(h) = floor {
                            let _ = me.teleport(Vec3::new(to.x, to.y, h + 1.0));
                            self.place.at[2] = h + 1.0;
                        }
                    }
                    // Only a boat: on land, a new car could look nothing like the one they had.
                    if let Some(b) = left.or(sat_in.filter(|&v| boat::is_boat(v))).filter(|_| !self.only_go && self.placed == 1) {
                        boat::bring(g, b, to);
                    }
                    self.step = if self.only_go || self.placed > 1 {
                        Step::Watch { until: now + WATCH_MS, last: to, seen: now }
                    } else {
                        Step::Things { since: now, next: now, clothes: false }
                    };
                    if !self.only_go && !self.told {
                        self.told = true;
                        let _ = g.notify("Back where you saved.");
                    }
                    if self.only_go && self.placed == 1 {
                        let _ = g.notify("Moved there. Nothing was loaded: cash, cops and story are as they were. To go back in time, pause and choose Load.");
                    }
                }
            }
            Step::Things { since, next, clothes: dressed } => {
                if now < next {
                    return None;
                }
                let missing = give_things(g, p, dressed);
                if missing == 0 || now.saturating_sub(since) >= THINGS_MS {
                    if missing > 0 {
                        viper::log!("{missing} thing(s) couldn't be given back");
                    }
                    self.step = Step::Hand { at: now + RETRY_MS };
                } else {
                    self.step = Step::Things { since, next: now + RETRY_MS, clothes: true };
                }
            }
            Step::Hand { at } => {
                if now < at {
                    return None;
                }
                if me.weapon_in_hand().ok().flatten().map(|w| w.hash()) != p.held && matches!(me.vehicle(), Ok(None)) {
                    let _ = match p.held {
                        Some(w) => me.select_weapon(Weapon::from_hash(w)),
                        None => me.holster_weapon(),
                    };
                }
                if p.health > 0 {
                    let _ = me.set_health(p.health);
                }
                let at = me.position().unwrap_or(to);
                viper::log!("done: {:.1} m from the saved place, mission {}", at.distance(to), on_mission());
                self.told = at.distance(to) <= JUMP;
                let mut text = String::from(if self.told { "Back where you saved." } else { "The game moved you. Walk a step to go back." });
                if let Some(m) = money(g) {
                    viper::log!("after the load: {}", describe_money(Some(m)));
                    text += &format!(" {}", you_have(m.cash, m.bank));
                }
                let _ = g.notify(&text);
                // Pulled away already: the first look sees that as one long way from the right place.
                let (last, seen) = if at.distance(to) > JUMP { (to, now.saturating_sub(LOOK_MS)) } else { (at, now) };
                self.step = Step::Watch { until: now + WATCH_MS, last, seen };
            }
            Step::Watch { until, last, seen } => {
                if !me.is_alive() || now >= until {
                    let off = me.position().map_or(-1.0, |at| at.distance(to));
                    viper::log!("watch over: {off:.1} m from the saved place, alive {}", me.is_alive());
                    return Some("");
                }
                if !matches!(me.vehicle(), Ok(None)) {
                    // On their way already.
                    viper::log!("watch over: in a vehicle");
                    return Some("");
                }
                let here = me.position().ok()?;
                let passed = now.saturating_sub(seen);
                if passed < LOOK_MS {
                    return None;
                }
                // Falling is no reason to go back up.
                let level = Vec3::new(here.x, here.y, last.z);
                if level.distance(last) <= DRAGGED * passed as f32 / 1000.0 && level.distance(to) < TOO_FAR {
                    self.step = Step::Watch { until, last: here, seen: now };
                } else if g.cutscene_active() {
                    // Not in the middle of a scene; the time to watch starts when it is over.
                    self.step = Step::Watch { until: now + WATCH_MS, last, seen: now.saturating_sub(LOOK_MS) };
                } else if self.placed >= TRIES {
                    viper::log!("the game moved the player {:.1} m away; left there", here.distance(to));
                    return Some("The game keeps moving you. Use Go to Last Save in the mod menu.");
                } else {
                    viper::log!("the game moved the player {:.1} m away; waiting for a step", here.distance(to));
                    self.asked = false;
                    self.step = Step::Wait { from: here, last: here };
                }
            }
        }
        None
    }
}

/// Gives what is missing; takes nothing away. Returns how much still is.
fn give_things(g: &Game<'_>, p: &Place, dressed: bool) -> usize {
    let Ok(me) = g.player() else { return 1 };
    let mut missing = 0;
    for w in &p.weapons {
        let weapon = Weapon::from_hash(w.hash);
        if me.has_weapon(weapon) != Ok(true) {
            missing += 1;
            if let Err(e) = me.give_weapon(weapon, w.ammo) {
                viper::log!("{weapon}: {e}");
            }
        } else if w.ammo > 0 && me.ammo(weapon).is_ok_and(|have| have < w.ammo) {
            missing += 1;
            let _ = me.set_ammo(weapon, w.ammo);
        } else if w.clip > 0 {
            let _ = me.set_clip(weapon, w.clip);
        }
    }
    for &(hash, count) in &p.items {
        let item = Item::from_hash(hash);
        let have = me.item_count(item).unwrap_or(count);
        if have < count {
            missing += 1;
            let _ = me.give_item(item, count - have);
        }
    }
    if !dressed && !p.clothes.is_empty() && clothes(g, &me).is_ok_and(|now| now != p.clothes) {
        missing += 1;
        if let Err(e) = dress(g, &me, &p.clothes) {
            viper::log!("clothes: {e}");
        }
    }
    missing
}

fn dress(g: &Game<'_>, me: &Ped<'_>, items: &[(u32, u32)]) -> Result<()> {
    let o = Outfit::new(g)?;
    let all = items.iter().try_for_each(|&(hash, variant)| o.add(g, Garment { hash, variant }));
    let r = all.and_then(|()| {
        o.apply(g, me, |_, r| {
            viper::log!("clothes put back: {r:?}");
            Ok(())
        })
    });
    // `apply` works from a copy.
    o.release(g);
    r
}

pub fn describe(p: &Place) -> String {
    format!(
        "at ({:.1}, {:.1}, {:.1}), mission {}, vehicle {:x?}, boat {:x?}, held {:x?}, {} weapons, {} supplies, {} clothes, health {}",
        p.at[0],
        p.at[1],
        p.at[2],
        p.mission,
        p.vehicle,
        p.boat,
        p.held,
        p.weapons.len(),
        p.items.iter().map(|i| i.1).sum::<u32>(),
        p.clothes.len(),
        p.health
    )
}
