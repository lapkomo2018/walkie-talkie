//! Global key state and the automatic press of the game's push-to-talk key.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fmt, io,
    ptr::null_mut,
    str::FromStr,
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// A keyboard key or mouse button, by Windows virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Key(u16);

/// Keys other than letters, digits, F1-F24 and Num0-Num9.
const NAMED: [(&str, u16); 43] = [
    ("Num+", VK_ADD),
    ("Num-", VK_SUBTRACT),
    ("Num*", VK_MULTIPLY),
    ("Num/", VK_DIVIDE),
    ("Num.", VK_DECIMAL),
    ("Mouse3", VK_MBUTTON),
    ("Mouse4", VK_XBUTTON1),
    ("Mouse5", VK_XBUTTON2),
    ("LAlt", VK_LMENU),
    ("RAlt", VK_RMENU),
    ("LCtrl", VK_LCONTROL),
    ("RCtrl", VK_RCONTROL),
    ("LShift", VK_LSHIFT),
    ("RShift", VK_RSHIFT),
    ("CapsLock", VK_CAPITAL),
    ("Space", VK_SPACE),
    ("Tab", VK_TAB),
    ("Enter", VK_RETURN),
    ("Backspace", VK_BACK),
    ("Esc", VK_ESCAPE),
    ("Insert", VK_INSERT),
    ("Delete", VK_DELETE),
    ("Home", VK_HOME),
    ("End", VK_END),
    ("PageUp", VK_PRIOR),
    ("PageDown", VK_NEXT),
    ("Up", VK_UP),
    ("Down", VK_DOWN),
    ("Left", VK_LEFT),
    ("Right", VK_RIGHT),
    ("`", VK_OEM_3),
    ("-", VK_OEM_MINUS),
    ("=", VK_OEM_PLUS),
    ("[", VK_OEM_4),
    ("]", VK_OEM_6),
    ("\\", VK_OEM_5),
    ("<", VK_OEM_102),
    (";", VK_OEM_1),
    ("'", VK_OEM_7),
    (",", VK_OEM_COMMA),
    (".", VK_OEM_PERIOD),
    ("/", VK_OEM_2),
    ("ScrollLock", VK_SCROLL),
];

/// The name shown to the user, or `None` for keys that cannot be used.
fn name(vk: u16) -> Option<String> {
    Some(match vk {
        // Letters and digits have their ASCII codes.
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        VK_NUMPAD0..=VK_NUMPAD9 => format!("Num{}", vk - VK_NUMPAD0),
        _ => NAMED.iter().find(|(_, key)| *key == vk)?.0.to_owned(),
    })
}

impl FromStr for Key {
    type Err = anyhow::Error;
    fn from_str(text: &str) -> Result<Self> {
        (0..256)
            .find(|&vk| name(vk).is_some_and(|n| n.eq_ignore_ascii_case(text.trim())))
            .map(Self)
            .with_context(|| format!("Unknown key '{text}'"))
    }
}

impl TryFrom<String> for Key {
    type Error = anyhow::Error;
    fn try_from(name: String) -> Result<Self> {
        name.parse()
    }
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.to_string()
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&name(self.0).unwrap_or_default())
    }
}

/// The last key pressed by the user since `Key::pressed` was called, or 0.
static PRESSED: AtomicU16 = AtomicU16::new(0);

/// Physically held keys, by virtual-key code.
static HELD: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

const STALE_CHECK_MS: u32 = 100;

/// Marks the Ctrl and Shift events that Windows makes up itself for AltGr and the numpad.
const SIMULATED_SCAN: u32 = 0x200;

/// What the numpad keys turn into while NumLock is off or Shift is down.
const NUMPAD: [(u16, u16); 11] = [
    (VK_NUMPAD0, VK_INSERT),
    (VK_NUMPAD1, VK_END),
    (VK_NUMPAD2, VK_DOWN),
    (VK_NUMPAD3, VK_NEXT),
    (VK_NUMPAD4, VK_LEFT),
    (VK_NUMPAD5, VK_CLEAR),
    (VK_NUMPAD6, VK_RIGHT),
    (VK_NUMPAD7, VK_HOME),
    (VK_NUMPAD8, VK_UP),
    (VK_NUMPAD9, VK_PRIOR),
    (VK_DECIMAL, VK_DELETE),
];

/// Starts watching the keyboard and mouse. Call once, before `Key::held`.
pub fn watch() -> Result<()> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().name("keys".into()).spawn(move || {
        let installed = install_hooks();
        let failed = installed.is_err();
        let _ = tx.send(installed);
        if failed {
            return;
        }
        let mut doubted = [false; 256];
        let mut msg = MSG::default();
        // SAFETY: `msg` is a valid place for the message.
        while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
            if msg.message == WM_TIMER {
                clear_stale(&mut doubted, down_in_windows);
            }
        }
    })?;
    rx.recv()?.context("Could not watch the keys")
}

/// The hooks live as long as the calling thread, which must then run a message loop.
fn install_hooks() -> io::Result<()> {
    // SAFETY: the procedures match their hook types and are never unloaded.
    let installed = unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        !SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_keyboard), module, 0).is_null()
            && !SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0).is_null()
            && SetTimer(null_mut(), 0, STALE_CHECK_MS, None) != 0
    };
    if installed {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

unsafe extern "system" fn on_keyboard(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION Windows passes a valid KBDLLHOOKSTRUCT.
        record(keyboard_change(unsafe {
            &*(data as *const KBDLLHOOKSTRUCT)
        }));
    }
    // SAFETY: passes on exactly what Windows gave us.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION Windows passes a valid MSLLHOOKSTRUCT.
        record(mouse_change(message as u32, unsafe {
            &*(data as *const MSLLHOOKSTRUCT)
        }));
    }
    // SAFETY: passes on exactly what Windows gave us.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

fn record(change: Option<(u16, bool)>) {
    if let Some((vk, down)) = change
        && let Some(held) = HELD.get(usize::from(vk))
    {
        held.store(down, Relaxed);
        if down {
            PRESSED.store(vk, Relaxed);
        }
    }
}

/// The key that the user pressed (true) or released (false).
fn keyboard_change(event: &KBDLLHOOKSTRUCT) -> Option<(u16, bool)> {
    if event.flags & LLKHF_INJECTED != 0 || event.scanCode & SIMULATED_SCAN != 0 {
        return None;
    }
    let mut vk = event.vkCode as u16;
    // One name per numpad key, or Shift pressed in between would hide the release.
    if event.flags & LLKHF_EXTENDED == 0
        && let Some((numpad, _)) = NUMPAD.iter().find(|(_, other)| *other == vk)
    {
        vk = *numpad;
    }
    Some((vk, event.flags & LLKHF_UP == 0))
}

fn mouse_change(message: u32, event: &MSLLHOOKSTRUCT) -> Option<(u16, bool)> {
    if event.flags & LLMHF_INJECTED != 0 {
        return None;
    }
    let side_button = || match (event.mouseData >> 16) as u16 {
        XBUTTON1 => Some(VK_XBUTTON1),
        XBUTTON2 => Some(VK_XBUTTON2),
        _ => None,
    };
    match message {
        WM_MBUTTONDOWN => Some((VK_MBUTTON, true)),
        WM_MBUTTONUP => Some((VK_MBUTTON, false)),
        WM_XBUTTONDOWN => Some((side_button()?, true)),
        WM_XBUTTONUP => Some((side_button()?, false)),
        _ => None,
    }
}

/// Forgets keys whose release the hooks never saw.
// The lock screen and UAC prompts hide releases from the hooks, but there GetAsyncKeyState reports
// every key as up, even one that a program holds. It may only clear a key, never set one. It lags
// behind the hook a little, so a key must look released twice in a row.
fn clear_stale(doubted: &mut [bool; 256], down_in_windows: impl Fn(u16) -> bool) {
    for (vk, (held, doubted)) in (0..).zip(HELD.iter().zip(doubted)) {
        let doubt = held.load(Relaxed) && !down_in_windows(vk);
        if doubt && *doubted {
            held.store(false, Relaxed);
        }
        *doubted = doubt;
    }
}

/// Whether programs see the key as down, no matter who pressed it.
fn down_in_windows(vk: u16) -> bool {
    // SAFETY: takes any key code and touches no memory of ours.
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk.into()) } < 0;
    let other = NUMPAD.iter().find(|(numpad, _)| *numpad == vk);
    down(vk) || other.is_some_and(|(_, other)| down(*other))
}

impl Key {
    pub const F8: Self = Self(VK_F8);
    pub const ESC: Self = Self(VK_ESCAPE);

    /// The usable key that the user pressed since the last call, for choosing a key.
    pub fn pressed() -> Option<Self> {
        let vk = PRESSED.swap(0, Relaxed);
        name(vk).map(|_| Self(vk))
    }

    /// True while the user physically holds the key. Presses made by programs do not count.
    pub fn held(self) -> bool {
        HELD[usize::from(self.0)].load(Relaxed)
    }

    /// Presses or releases the key for all programs. Returns false if Windows refused.
    fn send(self, down: bool) -> bool {
        let mouse = |flags, button: u16| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    mouseData: button.into(),
                    ..Default::default()
                },
            },
        };
        let side_button = if down {
            MOUSEEVENTF_XDOWN
        } else {
            MOUSEEVENTF_XUP
        };
        let input = match self.0 {
            VK_MBUTTON if down => mouse(MOUSEEVENTF_MIDDLEDOWN, 0),
            VK_MBUTTON => mouse(MOUSEEVENTF_MIDDLEUP, 0),
            VK_XBUTTON1 => mouse(side_button, XBUTTON1),
            VK_XBUTTON2 => mouse(side_button, XBUTTON2),
            vk => {
                let (scan, extended) = scan_code(vk);
                let mut flags = KEYEVENTF_SCANCODE;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wScan: scan,
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                }
            }
        };
        // SAFETY: one valid INPUT with its true size.
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) == 1 }
    }
}

/// The key's scan code, which games read instead of the virtual key, and its "extended" flag.
fn scan_code(vk: u16) -> (u16, bool) {
    // SAFETY: takes any key code and touches no memory of ours.
    let scan = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC_EX) };
    // For arrows, Home and so on Windows answers with the numpad key that shares the code.
    let shared = NUMPAD.iter().any(|(_, other)| *other == vk);
    ((scan & 0xFF) as u16, shared || scan >> 8 == 0xE0)
}

/// How long the local voice already sent to the cable may still reach the game.
const DRAIN: Duration = Duration::from_millis(20);
/// How long the game may still listen after the key is released.
const RELEASE_TAIL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
enum Hold {
    Idle,
    /// Friends speak, the mic is muted, the key is not pressed yet.
    Draining(Instant),
    /// Friends speak and the key is down, by us or by the user.
    Down,
    /// We released the key, the mic is still muted.
    Released(Instant),
}

impl Hold {
    /// Returns the next state and the key event to send (true = press).
    /// `held`: the user physically holds the key. `down`: the game sees it as down.
    fn step(self, speaking: bool, held: bool, down: bool, now: Instant) -> (Self, Option<bool>) {
        match (speaking, self) {
            // The key is the user's: their own release will end it.
            (true, _) if held => (Self::Down, None),
            (false, _) if held => (Self::Idle, None),
            (true, Self::Idle) => (Self::Draining(now), None),
            (true, Self::Draining(since)) if now - since < DRAIN => (self, None),
            // Also presses again after the user's own release of the key.
            (true, _) => (Self::Down, (!down).then_some(true)),
            (false, Self::Down) => (Self::Released(now), Some(false)),
            (false, Self::Released(since)) if now - since < RELEASE_TAIL => (self, None),
            (false, _) => (Self::Idle, None),
        }
    }

    /// While only we hold the key, the user does not know that the game is listening.
    fn mic_open(self, held: bool) -> bool {
        held || matches!(self, Self::Idle)
    }
}

/// Holds the game's push-to-talk key while friends speak.
pub struct Ptt {
    key: Key,
    hold: Hold,
}

impl Ptt {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            hold: Hold::Idle,
        }
    }

    /// Call every few milliseconds. Returns false while the game listens only because of friends.
    pub fn tick(&mut self, friends_speaking: bool, now: Instant) -> bool {
        let held = self.key.held();
        let down = down_in_windows(self.key.0);
        let (next, event) = self.hold.step(friends_speaking, held, down, now);
        // Windows refuses input on the lock screen. Stay in the old state to try again.
        if event.is_none_or(|press| self.key.send(press)) {
            self.hold = next;
        }
        self.hold.mic_open(held)
    }
}

impl Drop for Ptt {
    fn drop(&mut self) {
        if matches!(self.hold, Hold::Down) && !self.key.held() {
            self.key.send(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_names() {
        for (name, vk) in [
            ("F8", VK_F8),
            ("V", VK_V),
            ("F9", VK_F9),
            ("LAlt", VK_LMENU),
            ("CapsLock", VK_CAPITAL),
            ("Mouse3", VK_MBUTTON),
            (" mouse5 ", VK_XBUTTON2),
            ("z", VK_Z),
            ("0", VK_0),
            ("F1", VK_F1),
            ("F10", VK_F10),
            ("f24", VK_F24),
            ("Num9", VK_NUMPAD9),
            ("num+", VK_ADD),
            ("\\", VK_OEM_5),
        ] {
            assert_eq!(name.parse::<Key>().unwrap(), Key(vk), "{name}");
        }
    }

    #[test]
    fn every_name_reads_back_as_the_same_key() {
        let keys: Vec<_> = (0..256).filter(|&vk| name(vk).is_some()).collect();
        assert_eq!(keys.len(), 26 + 10 + 24 + 10 + NAMED.len());
        for vk in keys {
            assert_eq!(Key(vk).to_string().parse::<Key>().unwrap(), Key(vk));
        }
    }

    #[test]
    fn rejects_unknown_names() {
        for name in [
            "", "F0", "F25", "F01", "Mouse1", "Mouse2", "Num10", "é", "AA",
        ] {
            let error = name.parse::<Key>().unwrap_err().to_string();
            assert!(error.contains(&format!("'{name}'")), "{error}");
        }
    }

    #[test]
    fn scan_codes_tell_twin_keys_apart() {
        for (name, code) in [
            ("F24", (0x76, false)),
            ("LAlt", (0x38, false)),
            ("RAlt", (0x38, true)),
            ("Num8", (0x48, false)),
            ("Up", (0x48, true)),
            ("Delete", (0x53, true)),
            ("Num/", (0x35, true)),
        ] {
            assert_eq!(scan_code(name.parse::<Key>().unwrap().0), code, "{name}");
        }
    }

    #[test]
    fn keyboard_events_count_only_when_physical() {
        let change = |vk: u16, scan, flags| {
            keyboard_change(&KBDLLHOOKSTRUCT {
                vkCode: vk.into(),
                scanCode: scan,
                flags,
                ..Default::default()
            })
        };
        assert_eq!(change(VK_V, 0x2F, 0), Some((VK_V, true)));
        assert_eq!(change(VK_V, 0x2F, LLKHF_UP), Some((VK_V, false)));
        assert_eq!(change(VK_V, 0x2F, LLKHF_INJECTED), None);
        // AltGr is RAlt, not LCtrl.
        assert_eq!(change(VK_LCONTROL, 0x21D, 0), None);
        assert_eq!(
            change(VK_RMENU, 0x38, LLKHF_EXTENDED),
            Some((VK_RMENU, true))
        );
        // Num7 pressed with NumLock on, released with Shift down.
        assert_eq!(change(VK_NUMPAD7, 0x47, 0), Some((VK_NUMPAD7, true)));
        assert_eq!(change(VK_HOME, 0x47, LLKHF_UP), Some((VK_NUMPAD7, false)));
        assert_eq!(change(VK_HOME, 0x47, LLKHF_EXTENDED), Some((VK_HOME, true)));
    }

    #[test]
    fn mouse_events_count_only_when_physical() {
        let change = |message, button: u16, flags| {
            let event = MSLLHOOKSTRUCT {
                mouseData: u32::from(button) << 16,
                flags,
                ..Default::default()
            };
            mouse_change(message, &event)
        };
        assert_eq!(change(WM_MBUTTONDOWN, 0, 0), Some((VK_MBUTTON, true)));
        assert_eq!(
            change(WM_XBUTTONDOWN, XBUTTON1, 0),
            Some((VK_XBUTTON1, true))
        );
        assert_eq!(
            change(WM_XBUTTONUP, XBUTTON2, 0),
            Some((VK_XBUTTON2, false))
        );
        assert_eq!(change(WM_XBUTTONDOWN, XBUTTON1, LLMHF_INJECTED), None);
        assert_eq!(change(WM_MOUSEMOVE, 0, 0), None);
    }

    #[test]
    fn forgets_a_key_whose_release_was_missed() {
        let key = Key(VK_F23);
        let mut doubted = [false; 256];
        record(Some((key.0, true)));
        clear_stale(&mut doubted, |_| false);
        assert!(key.held(), "Windows may lag behind the hook");
        clear_stale(&mut doubted, |_| true);
        clear_stale(&mut doubted, |_| false);
        assert!(key.held(), "the doubt was cleared");
        clear_stale(&mut doubted, |_| false);
        assert!(!key.held());
        clear_stale(&mut doubted, |_| true);
        assert!(!key.held(), "a program's press does not count");
    }

    /// The game's view of the key, driven by the user and by `Hold`.
    struct Game {
        start: Instant,
        hold: Hold,
        held: bool,
        down: bool,
    }

    impl Game {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                hold: Hold::Idle,
                held: false,
                down: false,
            }
        }

        fn user(&mut self, holds: bool) {
            self.held = holds;
            self.down = holds;
        }

        /// Returns the event sent and whether the mic is open.
        fn at(&mut self, ms: u64, speaking: bool) -> (Option<bool>, bool) {
            let now = self.start + Duration::from_millis(ms);
            let (next, event) = self.hold.step(speaking, self.held, self.down, now);
            self.hold = next;
            self.down = event.unwrap_or(self.down);
            (event, self.hold.mic_open(self.held))
        }
    }

    const PRESS: Option<bool> = Some(true);
    const RELEASE: Option<bool> = Some(false);

    #[test]
    fn mutes_then_presses_and_releases_then_opens() {
        let mut game = Game::new();
        assert_eq!(game.at(0, false), (None, true));
        assert_eq!(game.at(5, true), (None, false));
        assert_eq!(game.at(24, true), (None, false));
        assert_eq!(game.at(25, true), (PRESS, false));
        assert_eq!(game.at(30, true), (None, false));
        assert_eq!(game.at(100, false), (RELEASE, false));
        assert_eq!(game.at(149, false), (None, false));
        assert_eq!(game.at(150, false), (None, true));
    }

    #[test]
    fn short_noise_never_presses() {
        let mut game = Game::new();
        assert_eq!(game.at(0, true), (None, false));
        assert_eq!(game.at(10, false), (None, true));
    }

    #[test]
    fn friends_resume_while_the_mic_is_still_muted() {
        let mut game = Game::new();
        game.at(0, true);
        game.at(20, true);
        assert_eq!(game.at(100, false), (RELEASE, false));
        assert_eq!(game.at(110, true), (PRESS, false));
    }

    #[test]
    fn users_own_hold_is_kept_and_replaced_when_it_ends() {
        let mut game = Game::new();
        game.user(true);
        assert_eq!(game.at(0, false), (None, true));
        assert_eq!(game.at(5, true), (None, true));
        assert_eq!(game.at(50, true), (None, true));
        game.user(false);
        assert_eq!(game.at(55, true), (PRESS, false));
        assert_eq!(game.at(60, false), (RELEASE, false));
    }

    #[test]
    fn user_joins_our_hold_and_outlasts_it() {
        let mut game = Game::new();
        game.at(0, true);
        assert_eq!(game.at(20, true), (PRESS, false));
        game.user(true);
        assert_eq!(game.at(25, true), (None, true));
        assert_eq!(game.at(30, false), (None, true));
        game.user(false);
        assert_eq!(game.at(35, false), (None, true));
    }

    #[test]
    fn user_joins_our_hold_and_leaves_first() {
        let mut game = Game::new();
        game.at(0, true);
        game.at(20, true);
        game.user(true);
        assert_eq!(game.at(25, true), (None, true));
        game.user(false);
        assert_eq!(game.at(30, true), (PRESS, false));
    }
}
