//! Reads where the player is and what they carry, and puts it back after the game loaded that save.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use viper::appearance::{Item as Garment, Outfit};
use viper::{Error, Game, Item, Model, Ped, Result, ScriptHandle, Vec3, Weapon};
use viper_rt::hooks::{self, CallSite, HookStatus};
use viper_rt::layout::game::script_thread as st;
use viper_rt::layout::game as layout;
use viper_rt::{engine, link};

use crate::place::{Gun, Place};

/// `call SetCurrentSave(slot)` where the game starts loading the slot the player confirmed. Loads
/// that are called off, and saves, don't come through here.
const LOAD_CALL_RVA: u32 = 0x028B_C87A;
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
/// The slot the game was told to load, until the mod has seen it.
static LOADING: AtomicU32 = AtomicU32::new(NONE);

/// The world has to stand still for this long after a load.
const SETTLE_MS: u64 = 2_500;
const LOAD_MS: u64 = 300_000;
/// How long the ground may take to load.
const GROUND_MS: u64 = 10_000;
const HOLD_MS: u64 = 1_000;
const THINGS_MS: u64 = 20_000;
const RETRY_MS: u64 = 1_000;
/// Nearer than this, the player already is where they saved.
const CLOSE: f32 = 4.0;

extern "C" fn on_load(slot: u32) -> usize {
    LOADING.store(slot, Ordering::Release);
    // SAFETY: the function the call was for; the site was verified when it was redirected.
    unsafe {
        let real: extern "C" fn(u32) -> usize = core::mem::transmute(link::game_addr(SET_SAVE_RVA));
        real(slot)
    }
}

/// Has the game tell the mod which slot it loads.
pub fn watch_loads() -> core::result::Result<(), String> {
    let site = CallSite { call_rva: LOAD_CALL_RVA, original_rva: SET_SAVE_RVA, replacement: on_load as *const () as *const _ };
    // SAFETY: the site is checked before it is changed, `on_load` has the function's signature, and
    // the mod stays loaded as long as the game.
    match unsafe { hooks::redirect_with_tail_jumps(hooks::game_base(), hooks::game_size(), &[site], &[]) }? {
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
    before: Option<ScriptHandle>,
    since: u64,
}

impl Loaded {
    /// The load the player just confirmed, if any.
    pub fn take(g: &Game<'_>) -> Option<Loaded> {
        let slot = LOADING.swap(NONE, Ordering::AcqRel);
        let before = g.player().ok().and_then(|p| p.handle().ok());
        (slot != NONE).then(|| Loaded { slot, before, since: g.now_ms() })
    }

    /// `Some(true)` once the new session runs, `Some(false)` if the load came to nothing.
    pub fn is_in(&self, g: &Game<'_>) -> Option<bool> {
        // SAFETY: a `u32` of the game's data, written only by the code around the checked call.
        let reset = unsafe { engine::rd::<u32>(link::game_addr(LOAD_SLOT_RVA)) } == NONE;
        let me = g.player().ok().and_then(|p| p.handle().ok());
        if me.is_some() && (reset || self.before.is_some() && me != self.before) {
            return Some(true);
        }
        (g.now_ms().saturating_sub(self.since) > LOAD_MS).then_some(false)
    }
}

enum Step {
    Settle { me: Option<ScriptHandle>, since: u64 },
    Hold { since: u64 },
    Car { since: u64, next: u64 },
    Things { since: u64, next: u64, clothes: bool },
    Hand { at: u64 },
}

/// Putting one place back, a little every update.
pub struct BringBack {
    place: Place,
    step: Step,
    started: u64,
    /// The position was left alone, for a mission.
    stayed: bool,
}

impl BringBack {
    pub fn new(g: &Game<'_>, place: Place) -> Self {
        let now = g.now_ms();
        BringBack { place, step: Step::Settle { me: None, since: now }, started: now, stayed: false }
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
        let Ok(me) = g.player() else {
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
                let mission = p.mission || on_mission();
                self.stayed = mission;
                if mission || here.distance(to) < CLOSE {
                    viper::log!("position left alone: mission {mission}, {:.1} m away", here.distance(to));
                    self.step = Step::Things { since: now, next: now, clothes: false };
                } else {
                    viper::log!("moving from ({:.1}, {:.1}, {:.1})", here.x, here.y, here.z);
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
                    self.step = Step::Car { since: now, next: now };
                }
            }
            Step::Car { since, next } => {
                if now < next {
                    return None;
                }
                // The model may still have to be loaded.
                self.step = match car(g, p) {
                    Err(Error::ModelStreaming) if now.saturating_sub(since) < GROUND_MS => Step::Car { since, next: now + 250 },
                    r => {
                        if p.vehicle.is_some() {
                            viper::log!("vehicle: {r:?}");
                        }
                        Step::Things { since: now, next: now, clothes: false }
                    }
                };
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
                return Some(if self.stayed { "Your things are back. Missions choose their own starting place." } else { "Back where you saved." });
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
        "at ({:.1}, {:.1}, {:.1}), mission {}, vehicle {:x?}, held {:x?}, {} weapons, {} supplies, {} clothes, health {}",
        p.at[0],
        p.at[1],
        p.at[2],
        p.mission,
        p.vehicle,
        p.held,
        p.weapons.len(),
        p.items.iter().map(|i| i.1).sum::<u32>(),
        p.clothes.len(),
        p.health
    )
}

/// The vehicle they sat in: one of the same model, under them.
fn car(g: &Game<'_>, place: &Place) -> Result<()> {
    let Some(model) = place.vehicle else { return Ok(()) };
    let me = g.player()?;
    if me.vehicle()?.is_some() {
        return Ok(());
    }
    let v = g.spawn_vehicle(Model::from_hash(model), Vec3::new(place.at[0], place.at[1], place.at[2] + 0.3), place.heading)?;
    me.enter(&v)
}
