//! The window: a list of kept saves and a Load button. Lives next to `larp.exe`.
#![windows_subsystem = "windows"]

use save_picker::logic::Save;
use save_picker::{current, entries, keep_current, load};
use std::cell::RefCell;
use std::ptr::null;

type Wnd = isize;

#[repr(C)]
struct WndClass {
    style: u32,
    proc: extern "system" fn(Wnd, u32, usize, isize) -> isize,
    extra: [i32; 2],
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    wnd: Wnd,
    msg: u32,
    w: usize,
    l: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(c: *const WndClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, text: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Wnd, id: isize, inst: isize, p: usize) -> Wnd;
    fn DefWindowProcW(w: Wnd, m: u32, a: usize, b: isize) -> isize;
    fn GetMessageW(m: *mut Msg, w: Wnd, a: u32, b: u32) -> i32;
    fn IsDialogMessageW(w: Wnd, m: *const Msg) -> i32;
    fn TranslateMessage(m: *const Msg) -> i32;
    fn DispatchMessageW(m: *const Msg) -> isize;
    fn PostQuitMessage(c: i32);
    fn SendMessageW(w: Wnd, m: u32, a: usize, b: isize) -> isize;
    fn SetWindowTextW(w: Wnd, t: *const u16) -> i32;
    fn MessageBoxW(w: Wnd, t: *const u16, c: *const u16, k: u32) -> i32;
    fn LoadCursorW(i: isize, n: usize) -> isize;
    fn SetFocus(w: Wnd) -> Wnd;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateFontW(h: i32, w: i32, e: i32, o: i32, weight: i32, i: u32, u: u32, s: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, name: *const u16) -> isize;
}
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(w: Wnd, op: *const u16, file: *const u16, args: *const u16, dir: *const u16, show: i32) -> isize;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(n: *const u16) -> isize;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(s: isize, e: *mut ProcessEntry) -> i32;
    fn Process32NextW(s: isize, e: *mut ProcessEntry) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn FileTimeToSystemTime(f: *const u64, s: *mut [u16; 8]) -> i32;
    fn SystemTimeToTzSpecificLocalTime(z: *const u8, u: *const [u16; 8], l: *mut [u16; 8]) -> i32;
}

const TITLE: &str = "GTA VI Save Picker";
const LIST: isize = 101;
const LOAD: isize = 102;
const KEEP: isize = 103;
const FOLDER: isize = 104;
const WM_DESTROY: u32 = 2;
const WM_SETFONT: u32 = 0x30;
const WM_COMMAND: u32 = 0x111;
const LB_ADDSTRING: u32 = 0x180;
const LB_RESETCONTENT: u32 = 0x184;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LBN_DBLCLK: usize = 2;

#[derive(Default)]
struct App {
    root: String,
    names: Vec<String>,
    list: Wnd,
    status: Wnd,
}
thread_local!(static APP: RefCell<App> = RefCell::default());

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn ask(wnd: Wnd, text: &str, kind: u32) -> i32 {
    unsafe { MessageBoxW(wnd, w(text).as_ptr(), w(TITLE).as_ptr(), kind) }
}
const INFO: u32 = 0x40;
const WARNING: u32 = 0x30;
const YES_NO: u32 = 0x24;
const YES: i32 = 6;

/// Whether the game runs; if that can't be told, it is taken to be running.
fn game_running() -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(2, 0);
        if snap == -1 {
            return true;
        }
        let mut e: ProcessEntry = std::mem::zeroed();
        e.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        let mut found = !more;
        while more && !found {
            let n = e.exe.iter().position(|&c| c == 0).unwrap_or(260);
            found = String::from_utf16_lossy(&e.exe[..n]).eq_ignore_ascii_case("larp.exe");
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// The save's time on this PC's clock.
fn when(save: &Save) -> String {
    let Some(t) = save.time() else { return "unknown time".into() };
    let ft = (t + 11_644_473_600) * 10_000_000;
    let (mut utc, mut l) = ([0u16; 8], [0u16; 8]);
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc);
        SystemTimeToTzSpecificLocalTime(null(), &utc, &mut l);
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS.get((l[1] as usize).wrapping_sub(1)).unwrap_or(&"?");
    let hour = if l[4] % 12 == 0 { 12 } else { l[4] % 12 };
    format!("{} {month} {}, {hour}:{:02}:{:02} {}", l[3], l[0], l[5], l[6], if l[4] < 12 { "AM" } else { "PM" })
}

fn refresh() {
    APP.with(|a| {
        let mut a = a.borrow_mut();
        let (all, now) = (entries(&a.root), current(&a.root));
        unsafe {
            SendMessageW(a.list, LB_RESETCONTENT, 0, 0);
            for e in &all {
                let s = &e.saves[0];
                let note = if e.name.contains("(before loading)") { "   (kept before a load)" } else { "" };
                let here = if e.saves.iter().all(|s| now.contains(s)) { "   << current save" } else { "" };
                SendMessageW(a.list, LB_ADDSTRING, 0, w(&format!("{}   {}{note}{here}", when(s), s.title())).as_ptr() as isize);
            }
            SendMessageW(a.list, LB_SETCURSEL, 0, 0);
            let text = match now.iter().max_by_key(|s| s.time()) {
                Some(s) => format!("Current save: {}, {}", s.title(), when(s)),
                None => "No game save found. This program belongs in the LMB folder, next to larp.exe.".into(),
            };
            SetWindowTextW(a.status, w(&text).as_ptr());
        }
        a.names = all.into_iter().map(|e| e.name).collect();
    });
}

fn on_load(wnd: Wnd) {
    let (root, name) = APP.with(|a| {
        let a = a.borrow();
        let i = unsafe { SendMessageW(a.list, LB_GETCURSEL, 0, 0) };
        (a.root.clone(), usize::try_from(i).ok().and_then(|i| a.names.get(i).cloned()))
    });
    let Some(name) = name else {
        ask(wnd, "Pick a save in the list first.", INFO);
        return;
    };
    let closed = || !game_running() || {
        ask(wnd, "Close the game first, then try again.", WARNING);
        false
    };
    if !closed() || ask(wnd, "Load this save?\n\nYour current save is kept in the list first.", YES_NO) != YES || !closed() {
        return;
    }
    let result = load(&root, &name);
    refresh();
    match result {
        Ok(()) => ask(wnd, "Loaded. Start the game and continue the story.", INFO),
        Err(e) => ask(wnd, &e, WARNING),
    };
}

fn on_keep(wnd: Wnd) {
    let root = APP.with(|a| a.borrow().root.clone());
    if game_running() {
        ask(wnd, "The game is running. Use Drop Pin Saves in its mod menu instead.", INFO);
        return;
    }
    let result = keep_current(&root, "");
    refresh();
    match result {
        Ok(0) => ask(wnd, "Your current save is already in the list, or there is none.", INFO),
        Ok(_) => ask(wnd, "Kept a copy of your current save.", INFO),
        Err(e) => ask(wnd, &format!("No copy was made: {e}"), WARNING),
    };
}

extern "system" fn on_message(wnd: Wnd, msg: u32, a: usize, b: isize) -> isize {
    match msg {
        WM_COMMAND => match ((a & 0xFFFF) as isize, a >> 16) {
            (LOAD, 0) | (LIST, LBN_DBLCLK) => on_load(wnd),
            (KEEP, 0) => on_keep(wnd),
            (FOLDER, 0) => {
                let dir = APP.with(|a| format!("{}\\saved-games", a.borrow().root));
                let _ = std::fs::create_dir(&dir);
                unsafe { ShellExecuteW(wnd, w("open").as_ptr(), w(&dir).as_ptr(), null(), null(), 1) };
            }
            _ => {}
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(wnd, msg, a, b) },
    }
    0
}

fn main() {
    let root = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned())).unwrap_or_default();
    unsafe {
        let inst = GetModuleHandleW(null());
        let class = w("SavePicker");
        // Arrow cursor; the dialog background colour.
        let c = WndClass { style: 0, proc: on_message, extra: [0; 2], instance: inst, icon: 0, cursor: LoadCursorW(0, 32512), background: 16, menu: null(), name: class.as_ptr() };
        RegisterClassW(&c);
        // Title bar, close and minimise buttons, not resizable.
        let wnd = CreateWindowExW(0, class.as_ptr(), w(TITLE).as_ptr(), 0x00CA_0000, i32::MIN, i32::MIN, 640, 460, 0, 0, inst, 0);
        let font = CreateFontW(-15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w("Segoe UI").as_ptr());
        let child = |class: &str, text: &str, style: u32, ex: u32, r: [i32; 4], id: isize| {
            let h = CreateWindowExW(ex, w(class).as_ptr(), w(text).as_ptr(), 0x5000_0000 | style, r[0], r[1], r[2], r[3], wnd, id, inst, 0);
            SendMessageW(h, WM_SETFONT, font as usize, 1);
            h
        };
        let status = child("STATIC", "", 0, 0, [14, 12, 600, 22], 0);
        let list = child("LISTBOX", "", 0x0021_0101, 0x200, [14, 40, 596, 318], LIST);
        child("BUTTON", "Load this save", 0x0001_0001, 0, [14, 370, 150, 34], LOAD);
        child("BUTTON", "Keep a copy of the current save", 0x0001_0000, 0, [174, 370, 250, 34], KEEP);
        child("BUTTON", "Open folder", 0x0001_0000, 0, [490, 370, 120, 34], FOLDER);
        APP.with(|a| *a.borrow_mut() = App { root, names: Vec::new(), list, status });
        refresh();
        extern "system" {
            fn ShowWindow(w: Wnd, c: i32) -> i32;
        }
        ShowWindow(wnd, 1);
        SetFocus(list);
        let mut m = Msg::default();
        while GetMessageW(&mut m, 0, 0, 0) > 0 {
            if IsDialogMessageW(wnd, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
