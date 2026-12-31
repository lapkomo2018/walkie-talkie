#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod driver;
mod engine;
mod games;
mod keys;
mod net;
mod signature;
mod startup;
mod ui;
mod update;

use anyhow::{Context, Result, anyhow, ensure};
use config::Config;
use eframe::{NativeOptions, egui};
use std::{
    env, io,
    process::Command,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use ui::App;
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
    },
    core::w,
};

fn main() {
    if let Err(e) = run() {
        let text: Vec<u16> = format!("{e:#}\0").encode_utf16().collect();
        // SAFETY: both strings end with a zero and live until the call returns.
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), w!("walkie-talkie"), MB_ICONERROR) };
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mutex = only_copy()?;
    let exe = env::current_exe().context("Could not find the app's own file")?;
    let hidden = env::args().any(|arg| arg == startup::HIDDEN);
    keys::watch()?;
    let config = Config::load()?;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))?;
    let options = NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            // A window that is about to hide must not take the focus.
            .with_active(!hidden)
            .with_inner_size([440.0, 720.0])
            .with_min_inner_size([400.0, 200.0]),
        ..Default::default()
    };
    let restart = Arc::new(AtomicBool::new(false));
    let start = ui::Start {
        exe: exe.clone(),
        hidden,
        restart: restart.clone(),
    };
    eframe::run_native(
        "walkie-talkie",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, config, start)?))),
    )
    .map_err(|e| anyhow!("{e}"))
    .context("Could not open the window")?;
    if restart.load(Relaxed) {
        // SAFETY: the handle is open and is not used again. The new copy must not find it.
        unsafe { CloseHandle(mutex) };
        Command::new(exe)
            .spawn()
            .context("Could not start the new version")?;
    }
    Ok(())
}

/// Two copies would send every voice to the game twice.
fn only_copy() -> Result<HANDLE> {
    // SAFETY: the name is a valid string. The handle stays open until the process ends.
    let (mutex, error) = unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, w!("Local\\walkie-talkie"));
        (mutex, GetLastError())
    };
    ensure!(
        !mutex.is_null(),
        io::Error::from_raw_os_error(error.cast_signed())
    );
    ensure!(
        error != ERROR_ALREADY_EXISTS,
        "The app is already running. Its icon is near the clock."
    );
    Ok(mutex)
}
