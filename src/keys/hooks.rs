//! Watches which keys the user physically holds, in any window.
use super::{Key, NUMPAD, name};
use anyhow::{Context, Result};
use std::{
    io,
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering::Relaxed},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// The last key pressed by the user since `Key::pressed` was called, or 0.
static PRESSED: AtomicU16 = AtomicU16::new(0);

/// Physically held keys, by virtual-key code.
static HELD: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

const STALE_CHECK_MS: u32 = 100;

/// Marks the Ctrl and Shift events that Windows makes up itself for AltGr and the numpad.
const SIMULATED_SCAN: u32 = 0x200;

impl Key {
    /// The usable key that the user pressed since the last call, for choosing a key.
    pub fn pressed() -> Option<Self> {
        let vk = PRESSED.swap(0, Relaxed);
        name(vk).map(|_| Self(vk))
    }

    /// True while the user physically holds the key. Presses made by programs do not count.
    pub fn held(self) -> bool {
        HELD[usize::from(self.0)].load(Relaxed)
    }
}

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
pub(super) fn down_in_windows(vk: u16) -> bool {
    // SAFETY: takes any key code and touches no memory of ours.
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk.into()) } < 0;
    let other = NUMPAD.iter().find(|(numpad, _)| *numpad == vk);
    down(vk) || other.is_some_and(|(_, other)| down(*other))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
