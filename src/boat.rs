//! The boat a player saved in or near: without one, a load can leave them swimming far from land.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;

use viper::{Error, Game, Model, Vec3};
use viper_rt::layout::game::archetype;
use viper_rt::link::game_addr;
use viper_rt::{engine, math};

/// `Archetype* (u64 model, u32* id, u8 0)`, and its first bytes.
const ARCHETYPE: (u32, [u8; 16]) =
    (0x000B_F810, [0x56, 0x57, 0x55, 0x53, 0x48, 0x85, 0xc9, 0x74, 0x4b, 0x44, 0x8b, 0x15, 0xb4, 0x64, 0x61, 0x07]);
/// In a vehicle's model: what sort it is (0 car, 1 plane, 5 helicopter, 7 motorbike, 8 bicycle...).
const SORT: usize = 0x1DC;
const BOAT: u32 = 9;
const KAYAK: u32 = 10;
/// A boat this near was left there to come back to, also by a diver.
const LEFT: f32 = 200.0;
/// One of the same model this near is the boat itself.
const THERE: f32 = 60.0;
/// Distances from the player a boat is put at, and the room and depth it needs.
const RINGS: [f32; 4] = [12.0, 18.0, 28.0, 42.0];
const ROOM: f32 = 9.0;
const DEPTH: f32 = 1.5;

pub fn is_boat(model: u64) -> bool {
    if !engine::lookup_model(model).is_some_and(|m| m.kind == archetype::TYPE_VEHICLE) {
        return false;
    }
    // SAFETY: the function's first bytes are compared before it is called, and it only looks the
    // model up; a vehicle's model has the field.
    unsafe {
        if engine::rd::<[u8; 16]>(game_addr(ARCHETYPE.0)) != ARCHETYPE.1 {
            return false;
        }
        let f: extern "C" fn(u64, *mut u32, u8) -> usize = core::mem::transmute(game_addr(ARCHETYPE.0));
        let at = f(model, &mut 0, 0);
        at != 0 && matches!(engine::rd::<u32>(at + SORT), BOAT | KAYAK)
    }
}

/// The boat a player on foot was in last, if it is near.
pub fn left_near(g: &Game<'_>, at: Vec3) -> Option<u64> {
    let v = g.vehicle_from_handle(viper::commands::player_vehicle(g))?;
    let model = v.model().ok()?.hash();
    (v.position().ok()?.distance(at) < LEFT && is_boat(model)).then_some(model)
}

/// Open water near the player, and which way a boat faces there.
fn spot(g: &Game<'_>, at: Vec3) -> Option<(Vec3, f32)> {
    let others: Vec<Vec3> = g.vehicles().iter().filter_map(|v| v.position().ok()).collect();
    RINGS.iter().flat_map(|&r| (0..12).map(move |i| (r, i as f32 * 0.5236))).find_map(|(r, turn)| {
        let p = at + math::forward(turn) * r;
        let w = g.water_height(p).ok().flatten()?;
        let p = Vec3::new(p.x, p.y, w + 0.5);
        let deep = engine::ground_z(p).is_none_or(|z| w - z > DEPTH);
        // Nothing above it either, like a pier.
        let open = engine::ground_z(p + Vec3::new(0.0, 0.0, 12.0)).is_none_or(|z| w - z > DEPTH);
        (deep && open && others.iter().all(|o| o.distance(p) > ROOM)).then_some((p, turn))
    })
}

/// Puts a boat of this model on the water by the player, unless one is there.
pub fn bring(g: &Game<'_>, model: u64, at: Vec3) {
    let model = Model::from_hash(model);
    if g.vehicles().iter().any(|v| v.model() == Ok(model) && v.position().is_ok_and(|p| p.distance(at) < THERE)) {
        viper::log!("boat: {model} is there already");
        return;
    }
    let Some((to, heading)) = spot(g, at) else {
        viper::log!("boat: no open water for {model}");
        return;
    };
    let made = Rc::new(Cell::new(false));
    let made1 = made.clone();
    g.sequence("save_now_boat")
        .then(move |g| {
            if !g.request_model(model)? {
                return Err(Error::ModelStreaming);
            }
            let r = g.spawn_vehicle(model, to, heading).map(|_| ());
            viper::log!("boat: {model} at {:.1} {:.1} {:.1}: {r:?}", to.x, to.y, to.z);
            made1.set(r.is_ok());
            Ok(())
        })
        .wait(350)
        .then(move |g| {
            g.release_model(model);
            if made.get() { g.notify("Your boat is on the water near you.") } else { Ok(()) }
        })
        .start();
}
