//! Numbers the saves in the game's own Load screen, and lists the empty slots there too.
//!
//! One list draws both of the game's screens, Load and Save. On the Save screen the game adds a row
//! "Empty Slot" for every slot without a save; asked to do the same for Load, it does nothing. The mod
//! has it add the same rows there. The game itself makes them rows that can't be chosen on Load.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, Ordering};

use viper_rt::hooks::{self, CallSite, HookStatus};
use viper_rt::{engine, link};

use crate::logic::{self, SLOTS};

/// `void Fill(List*)`: adds the empty slots, on the Save screen only, once every save has its row.
const FILL_RVA: u32 = 0x0239_78A0;
const FILL_CALL_RVA: u32 = 0x0239_7714;
/// `const char* Title(u32 slot)`: "Day Release (19%)", for the row being filled in.
const TITLE_RVA: u32 = 0x0289_6DA0;
const TITLE_CALL_RVA: u32 = 0x0239_80F8;
/// `void Choose(List*, Event*)`: a row was selected.
const CHOOSE_RVA: u32 = 0x0239_7B90;
const CHOOSE_CALL_RVA: u32 = 0x0239_778F;
/// `bool IsEmpty(u32 slot)`.
const IS_EMPTY_RVA: u32 = 0x0289_4FE0;
/// `Row* RowOf(List*, u32 slot)`: the row of a slot, added at the end if it has none.
const ROW_RVA: u32 = 0x0239_7DB0;
/// `void SetText(char**, const char*)`: keeps a copy.
const SET_TEXT_RVA: u32 = 0x00C1_B970;
/// What `Fill` ends with to have the list drawn anew: `Changed(Bindings(), &rows, Kind(&kind), 2)`.
const BINDINGS_RVA: u32 = 0x0239_7D90;
const KIND_RVA: u32 = 0x014F_55E0;
const CHANGED_RVA: u32 = 0x0151_7F60;
/// Calls in the game's code that show what the functions the mod calls itself are.
const PROOF: [(u32, u32); 6] = [
    (0x0239_78B9, IS_EMPTY_RVA),
    (0x0239_78C9, ROW_RVA),
    (0x0239_8104, SET_TEXT_RVA),
    (0x0239_7A70, BINDINGS_RVA),
    (0x0239_7A80, KIND_RVA),
    (0x0239_7A9B, CHANGED_RVA),
];

const LIST_ROWS: usize = 0xD8;
const LIST_ROW_TABLE: usize = 0xF8;
/// `u32`: which screen.
const LIST_SCREEN: usize = 0x208;
const LOAD_SCREEN: u32 = 1;
/// In the table of functions of the list's rows: how many there are.
const ROWS_COUNT: usize = 0x78;
const ROW_SLOT: usize = 0x30;
const ROW_TEXT: usize = 0x38;
const EVENT_ROW: usize = 0x28;

/// The title last handed to the game, which copies it at once.
static TITLE: AtomicPtr<Vec<u8>> = AtomicPtr::new(core::ptr::null_mut());

/// The game's function at `rva`.
macro_rules! game_fn {
    ($rva:expr, $t:ty) => {
        core::mem::transmute::<usize, $t>(link::game_addr($rva) as usize)
    };
}

unsafe fn is_empty(slot: u32) -> bool {
    game_fn!(IS_EMPTY_RVA, extern "C" fn(u32) -> bool)(slot)
}

/// Up to the 0, and no longer than the game's own titles can be.
unsafe fn text(at: *const u8) -> Vec<u8> {
    (0..0x80).map(|i| *at.add(i)).take_while(|&c| c != 0).collect()
}

extern "C" fn title(slot: u32) -> *const u8 {
    // SAFETY: the function this call was for; it returns a text that ends with 0.
    unsafe {
        let own = game_fn!(TITLE_RVA, extern "C" fn(u32) -> *const u8)(slot);
        if own.is_null() || slot >= SLOTS {
            return own;
        }
        let new = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(logic::numbered(slot, &text(own))));
        let old = TITLE.swap(new, Ordering::AcqRel);
        if !old.is_null() {
            drop(alloc::boxed::Box::from_raw(old));
        }
        (*new).as_ptr()
    }
}

extern "C" fn fill(list: usize) {
    // SAFETY: the list the game called this with, and its own functions, used as it does on the Save
    // screen; `watch` checked that they are where they should be.
    unsafe {
        game_fn!(FILL_RVA, extern "C" fn(usize))(list);
        let mut added = 0;
        for slot in (0..SLOTS).filter(|&s| is_empty(s)) {
            let row = game_fn!(ROW_RVA, extern "C" fn(usize, u32) -> usize)(list, slot);
            if row == 0 || engine::rd::<u32>(row + ROW_SLOT) != slot {
                continue;
            }
            let own = engine::rd::<usize>(row + ROW_TEXT);
            let own = if own == 0 { b"Empty Slot".to_vec() } else { text(own as *const u8) };
            let new = logic::numbered(slot, &own);
            game_fn!(SET_TEXT_RVA, extern "C" fn(usize, *const u8))(row + ROW_TEXT, new.as_ptr());
            added += 1;
        }
        if added > 0 {
            let mut kind = 0u32;
            game_fn!(KIND_RVA, extern "C" fn(*mut u32))(&mut kind);
            let bindings = game_fn!(BINDINGS_RVA, extern "C" fn() -> usize)();
            game_fn!(CHANGED_RVA, extern "C" fn(usize, usize, *const u32, u32))(bindings, list + LIST_ROWS, &kind, 2);
        }
        viper::log!("save list: screen {}, {added} empty slots listed", engine::rd::<u32>(list + LIST_SCREEN));
    }
}

extern "C" fn choose(list: usize, event: usize) {
    // SAFETY: as in the function this call was for, which looks the row up the same way.
    unsafe {
        if engine::rd::<u32>(list + LIST_SCREEN) == LOAD_SCREEN {
            let at = engine::rd::<u32>(event + EVENT_ROW);
            let functions = engine::rd::<usize>(list + LIST_ROWS);
            let count = core::mem::transmute::<usize, extern "C" fn(usize) -> u32>(engine::rd(functions + ROWS_COUNT));
            if at < count(list + LIST_ROWS) {
                let row = engine::rd::<usize>(engine::rd::<usize>(list + LIST_ROW_TABLE) + 8 * at as usize);
                if row != 0 && is_empty(engine::rd(row + ROW_SLOT)) {
                    viper::log!("save list: an empty slot was chosen, nothing to load");
                    return;
                }
            }
        }
        game_fn!(CHOOSE_RVA, extern "C" fn(usize, usize))(list, event);
    }
}

/// Changes the list, if this is the game's code the mod knows.
pub fn watch() -> core::result::Result<(), String> {
    // SAFETY: inside the game's code.
    let same = PROOF.iter().all(|&(call, to)| unsafe { logic::calls(call, engine::rd(link::game_addr(call) as usize)) == Some(to) });
    if !same {
        return Err("the game's list of saves isn't the one this mod knows".into());
    }
    let sites = [
        (FILL_CALL_RVA, FILL_RVA, fill as *const ()),
        (TITLE_CALL_RVA, TITLE_RVA, title as *const ()),
        (CHOOSE_CALL_RVA, CHOOSE_RVA, choose as *const ()),
    ]
    .map(|(call_rva, original_rva, to)| CallSite { call_rva, original_rva, replacement: to as *const _ });
    // SAFETY: the sites are checked before they are changed, the replacements have the functions'
    // signatures, and the mod stays loaded as long as the game.
    match unsafe { hooks::redirect_with_tail_jumps(hooks::game_base(), hooks::game_size(), &sites, &[]) }? {
        HookStatus::Installed => Ok(()),
        HookStatus::AlreadyPatched => Err("another mod already changes the game's list of saves".into()),
    }
}
