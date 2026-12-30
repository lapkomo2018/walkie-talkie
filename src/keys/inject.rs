//! Presses keys for the game.
use super::{Key, NUMPAD};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

impl Key {
    /// Presses or releases the key for all programs. Returns false if Windows refused.
    pub(super) fn send(self, down: bool) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
