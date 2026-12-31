//! Games: which one is in front, which programs are open, and the usual push-to-talk keys.
use std::{env, path::Path, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        System::Threading::*,
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

/// The program, the name shown to the user and the default push-to-talk key.
pub const KNOWN: [(&str, &str, &str); 7] = [
    ("cs2.exe", "Counter-Strike 2", "K"),
    ("dota2.exe", "Dota 2", "G"),
    ("ProjectZomboid64.exe", "Project Zomboid", "LAlt"),
    ("TslGame.exe", "PUBG", "T"),
    ("ROB RUN.exe", "ROB RUN", "T"),
    ("RustClient.exe", "Rust", "V"),
    ("VALORANT-Win64-Shipping.exe", "VALORANT", "V"),
];

/// The name of the game as the user knows it.
pub fn title(exe: &str) -> &str {
    match KNOWN.iter().find(|(known, ..)| *known == exe) {
        Some((_, title, _)) => title,
        None => {
            let name = exe.strip_suffix(".exe").unwrap_or(exe);
            // What Unreal Engine adds to the name of every game.
            name.strip_suffix("-Win64-Shipping").unwrap_or(name)
        }
    }
}

/// The program that gets the pressed keys.
pub struct Front {
    window: HWND,
    pid: u32,
    exe: Option<String>,
}

impl Front {
    pub fn new() -> Self {
        Self {
            window: null_mut(),
            pid: 0,
            exe: None,
        }
    }

    /// The file name of the program, or `None` if Windows does not tell it.
    pub fn exe(&mut self) -> Option<&str> {
        // SAFETY: takes nothing.
        let window = unsafe { GetForegroundWindow() };
        // Nothing is in front for a moment while the user switches windows.
        if !window.is_null() {
            let pid = pid(window);
            if (window, pid) != (self.window, self.pid) {
                self.window = window;
                self.pid = pid;
                self.exe = path(pid).as_deref().and_then(file_name);
            }
        }
        self.exe.as_deref()
    }
}

/// The programs with a window, except this one and the parts of Windows.
pub fn open_programs() -> Vec<String> {
    let mut pids: Vec<u32> = Vec::new();
    // SAFETY: `add_pid` gets the pointer to `pids` only during this call.
    unsafe { EnumWindows(Some(add_pid), &raw mut pids as LPARAM) };
    pids.sort_unstable();
    pids.dedup();
    let windows = env::var("SystemRoot").unwrap_or_default().to_lowercase();
    let mut programs: Vec<_> = pids
        .into_iter()
        .filter(|pid| *pid != std::process::id())
        .filter_map(path)
        .filter(|path| !Path::new(&path.to_lowercase()).starts_with(&windows))
        .filter_map(|path| file_name(&path))
        .collect();
    programs.sort_by_key(|exe| exe.to_lowercase());
    programs.dedup();
    programs
}

unsafe extern "system" fn add_pid(window: HWND, pids: LPARAM) -> BOOL {
    // SAFETY: `open_programs` passes a valid pointer, and nobody else uses it meanwhile.
    let pids = unsafe { &mut *(pids as *mut Vec<u32>) };
    // SAFETY: a window that is gone only makes the calls fail.
    if unsafe { IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) > 0 } {
        pids.push(pid(window));
    }
    1
}

fn pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is a valid place for the answer.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

fn path(pid: u32) -> Option<String> {
    let mut path = [0; 1024];
    let mut len = path.len() as u32;
    // SAFETY: `len` is the size of `path`, and the handle is closed once.
    let found = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        found
    };
    (found != 0).then(|| String::from_utf16_lossy(&path[..len as usize]))
}

fn file_name(path: &str) -> Option<String> {
    Some(Path::new(path).file_name()?.to_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_programs() {
        assert_eq!(title("TslGame.exe"), "PUBG");
        assert_eq!(title("domekeeper.exe"), "domekeeper");
        assert_eq!(title("Subnautica2-Win64-Shipping.exe"), "Subnautica2");
        let me = path(std::process::id()).unwrap();
        assert_eq!(
            Path::new(&me).file_name(),
            env::current_exe().unwrap().file_name()
        );
        assert_eq!(path(0), None);
    }
}
