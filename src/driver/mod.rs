//! Installs the virtual microphone.
use crate::audio;
use anyhow::{Context, Result, bail, ensure};
use std::{
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

// The driver may not be bundled without a license, so it comes from its author's site.
const INSTALL: &str = include_str!("install.ps1");

fn has_output(name: &str) -> Result<bool> {
    let name = name.to_lowercase();
    let outputs = audio::devices()?.1;
    Ok(outputs.iter().any(|o| o.to_lowercase().contains(&name)))
}

/// True if the configured output is VB-CABLE and it is not installed.
pub fn needs_cable(output: &str) -> Result<bool> {
    Ok(output.to_lowercase().contains("cable input") && !has_output(output)?)
}

/// Downloads and installs VB-CABLE. Takes a while; Windows asks the user to confirm.
pub fn install_cable(output: &str) -> Result<()> {
    let result = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            INSTALL,
        ])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("Could not start the installation")?;
    ensure!(
        result.status.success(),
        "Could not install: {}",
        String::from_utf8_lossy(&result.stdout).trim()
    );
    for _ in 0..20 {
        if has_output(output)? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(500));
    }
    bail!(
        "The microphone did not appear. If you declined the driver, install it again, otherwise restart the PC"
    )
}
