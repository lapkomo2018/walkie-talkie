//! Finding sound devices by name.
use anyhow::{Context, Result};
use cpal::{
    Device,
    traits::{DeviceTrait, HostTrait},
};

/// Names of all inputs and outputs, for the user to pick from. The Windows defaults come first.
pub fn devices() -> Result<(Vec<String>, Vec<String>)> {
    let host = cpal::default_host();
    let inputs = host
        .input_devices()
        .context("Could not list the microphones")?;
    let outputs = host
        .output_devices()
        .context("Could not list the sound devices")?;
    let names =
        |devices: Vec<(String, Device)>| devices.into_iter().map(|(name, _)| name).collect();
    Ok((
        names(named(inputs, host.default_input_device())),
        names(named(outputs, host.default_output_device())),
    ))
}

/// Puts `first` at the start. Skips devices that disappear while being listed.
pub(super) fn named(
    devices: impl Iterator<Item = Device>,
    first: Option<Device>,
) -> Vec<(String, Device)> {
    let mut devices: Vec<_> = devices
        .filter_map(|d| Some((d.description().ok()?.name().to_owned(), d)))
        .collect();
    if let Some(first) = first.and_then(|d| d.id().ok()) {
        devices.sort_by_key(|(_, d)| d.id().ok().as_ref() != Some(&first));
    }
    devices
}

/// Finds the device with `part` in its name, or returns the list of names.
pub(super) fn find<D>(devices: Vec<(String, D)>, part: &str) -> Result<(String, D), String> {
    let part = part.trim().to_lowercase();
    let names = devices.iter().map(|(name, _)| name.as_str());
    let names = names.collect::<Vec<_>>().join("\n  ");
    devices
        .into_iter()
        .filter_map(|d| Some((d.0.to_lowercase().find(&part)?, d)))
        // The match closest to the start, so that "CABLE Input" is not "Hi-Fi Cable Input".
        .min_by_key(|(at, _)| *at)
        .map(|(_, device)| device)
        .ok_or(names)
}

/// True if what is played into `output` comes out of `mic`. Both ends of a cable are called
/// "CABLE Input (VB-Audio Virtual Cable)", with the same part in the brackets.
pub(super) fn same_cable(mic: &str, output: &str) -> bool {
    let driver = |name: &str| Some(name.split_once('(')?.1.to_lowercase());
    driver(output).is_some_and(|d| d.contains("cable") && driver(mic) == Some(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_devices_by_part_of_the_name() {
        let devices = || {
            let names = [
                "Hi-Fi Cable Input (VB-Audio Hi-Fi Cable)",
                "CABLE Input (VB-Audio Virtual Cable)",
            ];
            names.map(|name| (name.to_owned(), ())).to_vec()
        };
        assert!(
            find(devices(), "cable input")
                .unwrap()
                .0
                .starts_with("CABLE")
        );
        assert!(find(devices(), "hi-fi").unwrap().0.starts_with("Hi-Fi"));
        let names = find(devices(), "Speakers").unwrap_err();
        assert_eq!(names.lines().count(), 2);
    }

    #[test]
    fn detects_the_cable_as_microphone() {
        let output = "CABLE Input (VB-Audio Virtual Cable)";
        assert!(same_cable("CABLE Output (VB-Audio Virtual Cable)", output));
        assert!(!same_cable("CABLE-A Output (VB-Audio Cable A)", output));
        assert!(!same_cable("Microphone (USB Headset)", output));
        assert!(!same_cable(
            "Microphone (USB Headset)",
            "Speakers (USB Headset)"
        ));
    }
}
