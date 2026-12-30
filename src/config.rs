//! The settings file, `%APPDATA%\walkie-talkie\config.toml`.
use crate::keys::Key;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, io::ErrorKind, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub name: String,
    /// Part of the microphone's name; empty = the Windows default.
    pub mic: String,
    /// Part of the name of the virtual cable's playback end.
    pub output: String,
    pub talk_to_all: Key,
    pub game_ptt: Option<Key>,
    /// Lowers the local voice in the game to `my_volume` while a friend talks.
    pub mute_me: bool,
    /// Percent.
    pub my_volume: u8,
    /// The code of the room to enter on start.
    pub room: Option<String>,
    /// Where on the screen the names of those who talk appear.
    pub overlay: Corner,
    /// Installs new versions by itself.
    pub update: bool,
    /// Friend's name -> key to talk through that friend only.
    pub friends: BTreeMap<String, Key>,
    /// Friend's name -> how loud the friend is in the game, in percent. Nobody here is at 100.
    pub volumes: BTreeMap<String, u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    Off,
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: env::var("USERNAME").unwrap_or_default(),
            mic: String::new(),
            output: "CABLE Input".into(),
            talk_to_all: Key::F8,
            game_ptt: None,
            mute_me: false,
            my_volume: 0,
            room: None,
            overlay: Corner::default(),
            update: true,
            friends: BTreeMap::new(),
            volumes: BTreeMap::new(),
        }
    }
}

/// The name as others will see it, or `None` if it does not fit.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    let fits = (1..=32).contains(&name.len()) && !name.contains(char::is_control);
    fits.then(|| name.to_owned())
}

fn path() -> Result<PathBuf> {
    let base = env::var_os("APPDATA").context("Windows does not say where to keep the settings")?;
    Ok(PathBuf::from(base)
        .join("walkie-talkie")
        .join("config.toml"))
}

impl Config {
    /// The saved settings, or the default ones on the first run.
    pub fn load() -> Result<Self> {
        let path = path()?;
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| {
                format!(
                    "The settings file is damaged. Delete it to start over: {}",
                    path.display()
                )
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("Could not read {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = path()?;
        let failed = || format!("Could not save {}", path.display());
        fs::create_dir_all(path.parent().with_context(failed)?).with_context(failed)?;
        // A crash in the middle must not damage the old file.
        let new = path.with_extension("new");
        fs::write(&new, toml::to_string(self)?).with_context(failed)?;
        fs::rename(&new, &path).with_context(failed)
    }

    pub fn volume(&self, friend: &str) -> u8 {
        self.volumes.get(friend).copied().unwrap_or(100)
    }

    /// Whether the key already does something.
    pub fn uses(&self, key: Key) -> bool {
        self.talk_to_all == key
            || self.game_ptt == Some(key)
            || self.friends.values().any(|k| *k == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_the_file() {
        let mut config = Config {
            name: "Zoë \"Zoe\" \\".into(),
            mic: "Micrófono (2- USB)".into(),
            game_ptt: Some("V".parse().unwrap()),
            room: Some("code".into()),
            mute_me: true,
            ..Config::default()
        };
        config
            .friends
            .insert("Bob = [x]".into(), "Mouse4".parse().unwrap());
        config.volumes.insert("Bob = [x]".into(), 40);
        let text = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name(" Zoë ").as_deref(), Some("Zoë"));
        assert_eq!(clean_name("  "), None);
        assert_eq!(clean_name("a\nb"), None);
        assert_eq!(clean_name(&"é".repeat(17)), None);
    }
}
