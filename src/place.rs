//! What a save of the game leaves out: where the player stood and what they carried. Kept as a small
//! text file per save, found again by the save's own contents, so it works in any slot.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::logic::{Files, Save};

/// Next to the game.
pub const FOLDER: &str = "saved-places";
const AUTOSAVE: &str = "autosave";
const VERSION: &str = "save-now place 1";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gun {
    pub hash: u32,
    pub ammo: u32,
    pub clip: u32,
}

/// Cash carried, money in the bank, and the wanted level.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Money {
    pub cash: i64,
    pub bank: i64,
    pub wanted: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub at: [f32; 3],
    pub heading: f32,
    /// The character's model: the other one is never given this one's things.
    pub who: u64,
    pub health: i32,
    /// Saved during a mission: the game picks the place itself.
    pub mission: bool,
    /// The model of the vehicle they sat in. Only noted, unless it is a boat: a new one of the same
    /// model can look quite different.
    pub vehicle: Option<u64>,
    /// The boat they had left close by.
    pub boat: Option<u64>,
    /// Only noted, never given: the game's own save has them. Tells whether a load went back.
    pub money: Option<Money>,
    pub held: Option<u32>,
    pub weapons: Vec<Gun>,
    pub items: Vec<(u32, u32)>,
    pub clothes: Vec<(u32, u32)>,
}

impl Place {
    pub fn to_text(&self, save: u64) -> String {
        let mut s = format!(
            "{VERSION}\nsave {save:016x}\nat {} {} {} {}\nwho {:x}\nhealth {}\nmission {}\n",
            self.at[0], self.at[1], self.at[2], self.heading, self.who, self.health, u8::from(self.mission)
        );
        if let Some(v) = self.vehicle {
            s += &format!("vehicle {v:x}\n");
        }
        if let Some(b) = self.boat {
            s += &format!("boat {b:x}\n");
        }
        if let Some(m) = self.money {
            s += &format!("money {} {} {}\n", m.cash, m.bank, m.wanted);
        }
        if let Some(h) = self.held {
            s += &format!("held {h:x}\n");
        }
        for w in &self.weapons {
            s += &format!("weapon {:x} {} {}\n", w.hash, w.ammo, w.clip);
        }
        for (kind, list) in [("item", &self.items), ("clothes", &self.clothes)] {
            for (hash, n) in list {
                s += &format!("{kind} {hash:x} {n}\n");
            }
        }
        s + "end\n"
    }

    /// The save it belongs to, and the place. `None` for a damaged file.
    pub fn from_text(text: &str) -> Option<(u64, Place)> {
        let mut lines = text.lines();
        if lines.next()? != VERSION {
            return None;
        }
        let (mut p, mut save, mut placed) = (Place::default(), None, false);
        for line in lines {
            let mut w = line.split(' ');
            let kind = w.next()?;
            let mut hex = || u64::from_str_radix(w.next()?, 16).ok();
            match kind {
                "save" => save = Some(hex()?),
                "at" => {
                    let n: Vec<f32> = w.map(|v| v.parse().ok().filter(|f: &f32| f.is_finite())).collect::<Option<_>>()?;
                    let [x, y, z, h] = n[..] else { return None };
                    (p.at, p.heading, placed) = ([x, y, z], h, true);
                }
                "who" => p.who = hex()?,
                "health" => p.health = w.next()?.parse().ok()?,
                "mission" => p.mission = w.next()? != "0",
                "vehicle" => p.vehicle = Some(hex()?),
                "boat" => p.boat = Some(hex()?),
                "money" => {
                    let mut n = || w.next()?.parse().ok();
                    p.money = Some(Money { cash: n()?, bank: n()?, wanted: n()?.try_into().ok()? });
                }
                "held" => p.held = Some(hex()? as u32),
                "weapon" => {
                    let hash = hex()? as u32;
                    p.weapons.push(Gun { hash, ammo: w.next()?.parse().ok()?, clip: w.next()?.parse().ok()? });
                }
                "item" | "clothes" => {
                    let hash = hex()? as u32;
                    let list = if kind == "item" { &mut p.items } else { &mut p.clothes };
                    list.push((hash, w.next()?.parse().ok()?));
                }
                "end" => return Some((save.filter(|_| placed)?, p)),
                _ => {}
            }
        }
        None
    }
}

/// Names a save by its contents, whatever slot it is in.
pub fn id_of(save: &Save) -> Option<u64> {
    let body = save.files.get("0")?.get(crate::logic::DATA_HEAD..)?;
    Some(body.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)))
}

/// Keeps `place` for `save`: for good if `slot`, else only until the next autosave.
pub fn write(fs: &impl Files, folder: &str, save: &Save, place: &Place, slot: bool) -> bool {
    let Some(id) = id_of(save) else { return false };
    let name = if slot { format!("{id:016x}") } else { AUTOSAVE.into() };
    fs.make_dir(folder) && fs.write(&format!("{folder}\\{name}.txt"), place.to_text(id).as_bytes())
}

pub fn read(fs: &impl Files, folder: &str, save: &Save) -> Option<Place> {
    let id = id_of(save)?;
    [format!("{id:016x}"), AUTOSAVE.into()].iter().find_map(|n| {
        let text = String::from_utf8(fs.read(&format!("{folder}\\{n}.txt"))?).ok()?;
        Place::from_text(&text).filter(|(s, _)| *s == id).map(|(_, p)| p)
    })
}

/// Whether an inventory item is a weapon of the vehicle's loadout, or one that was put away.
pub fn stored(place: u32, mark: u32) -> bool {
    const IN_VEHICLE: u32 = 0xB0D7_7466;
    const PUT_AWAY: u32 = 0xC000_0100;
    place == IN_VEHICLE || mark & 0xFFFF_FF00 == PUT_AWAY
}
