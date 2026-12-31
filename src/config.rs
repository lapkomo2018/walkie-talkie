//! The settings file, `%APPDATA%\walkie-talkie\config.toml`.
use crate::{games, keys::Key};
use anyhow::{Context, Result};
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, io::ErrorKind, mem, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub name: String,
    /// Part of the microphone's name; empty = the Windows default.
    pub mic: String,
    /// Part of the name of the virtual cable's playback end.
    pub output: String,
    pub talk_to_all: Key,
    /// The push-to-talk key of the games that are not in `games`.
    pub game_ptt: Option<Key>,
    /// The program of the game -> its push-to-talk key.
    pub games: BTreeMap<String, Key>,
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
    /// Legacy settings are claimed explicitly in the member menu.
    #[serde(rename = "friends", skip_serializing_if = "BTreeMap::is_empty")]
    pub old_keys: BTreeMap<String, Key>,
    #[serde(rename = "volumes", skip_serializing_if = "BTreeMap::is_empty")]
    pub old_volumes: BTreeMap<String, u8>,
    #[serde(rename = "peer_keys")]
    pub friends: BTreeMap<EndpointId, Key>,
    #[serde(rename = "peer_volumes")]
    pub volumes: BTreeMap<EndpointId, u8>,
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
            games: games::KNOWN
                .iter()
                .filter_map(|(exe, _, key)| Some(((*exe).to_owned(), key.parse().ok()?)))
                .collect(),
            mute_me: false,
            my_volume: 0,
            room: None,
            overlay: Corner::default(),
            update: true,
            old_keys: BTreeMap::new(),
            old_volumes: BTreeMap::new(),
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

/// One authenticated endpoint per Windows profile on this PC. Never share its private file.
pub fn identity() -> Result<SecretKey> {
    let base = env::var_os("LOCALAPPDATA").context("No local profile directory")?;
    let dir = PathBuf::from(base).join("walkie-talkie");
    fs::create_dir_all(&dir)?;
    identity_at(&dir.join("identity.key")).context("Could not load local identity")
}

fn identity_at(path: &std::path::Path) -> Result<SecretKey> {
    use std::io::Write;
    match fs::File::create_new(path) {
        Ok(mut file) => {
            let key = SecretKey::generate();
            file.write_all(&key.to_bytes())?;
            file.sync_all()?;
            Ok(key)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let bytes: [u8; 32] = fs::read(path)?
                .try_into()
                .ok()
                .context("Damaged identity.key")?;
            Ok(SecretKey::from_bytes(&bytes))
        }
        Err(e) => Err(e.into()),
    }
}

impl Config {
    /// The saved settings, or the default ones on the first run.
    pub fn load() -> Result<Self> {
        let path = path()?;
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).with_context(|| {
                format!(
                    "The settings file is damaged. Delete it to start over: {}",
                    path.display()
                )
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("Could not read {}", path.display())),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let mut config: Self = toml::from_str(text)?;
        // The default keys of games must not take the keys that the user already talks with.
        let games = mem::take(&mut config.games);
        config.games = games
            .into_iter()
            .filter(|(_, key)| !config.talks_with(*key))
            .collect();
        Ok(config)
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

    pub fn claim(&mut self, name: &str, id: EndpointId) {
        if let Some(key) = self.old_keys.remove(name)
            && !self.talks_with(key)
            && self.games_with(key).is_none()
        {
            self.friends.entry(id).or_insert(key);
        }
        if let Some(volume) = self.old_volumes.remove(name) {
            self.volumes.entry(id).or_insert(volume);
        }
    }

    pub fn volume(&self, id: EndpointId, name: &str) -> u8 {
        self.volumes
            .get(&id)
            .or_else(|| self.old_volumes.get(name).filter(|v| **v == 0))
            .copied()
            .unwrap_or(100)
    }

    /// The push-to-talk key of the game that runs as `exe`.
    pub fn game_key(&self, exe: Option<&str>) -> Option<Key> {
        let game = |exe: &str| self.games.iter().find(|(g, _)| g.eq_ignore_ascii_case(exe));
        exe.and_then(game).map(|(_, key)| *key).or(self.game_ptt)
    }

    /// Whether the user talks to friends with this key.
    pub fn talks_with(&self, key: Key) -> bool {
        self.talk_to_all == key || self.friends.values().any(|k| *k == key)
    }

    /// The games that listen while this key is held.
    pub fn games_with(&self, key: Key) -> Option<String> {
        let games = self.games.iter().filter(|(_, k)| **k == key);
        let mut titles: Vec<_> = games.map(|(exe, _)| games::title(exe)).collect();
        if self.game_ptt == Some(key) {
            titles.push("any other game");
        }
        (!titles.is_empty()).then(|| titles.join(", "))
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
            .insert(SecretKey::generate().public(), "Mouse4".parse().unwrap());
        config.volumes.insert(SecretKey::generate().public(), 40);
        let text = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
    }

    #[test]
    fn identity_survives_restart_and_does_not_silently_change() {
        let path = env::temp_dir().join(SecretKey::generate().public().to_string());
        let id = identity_at(&path).unwrap().public();
        assert_eq!(identity_at(&path).unwrap().public(), id);
        fs::write(&path, [0; 2]).unwrap();
        assert!(identity_at(&path).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn name_settings_need_explicit_confirmation() {
        let mut c = Config::parse("[friends]\nBob = 'F9'\n[volumes]\nBob = 0").unwrap();
        let a = SecretKey::generate().public();
        let b = SecretKey::generate().public();
        assert!(c.friends.is_empty());
        assert_eq!(c.volume(a, "Bob"), 0);
        c.claim("Bob", a);
        c.claim("Bob", b);
        assert_eq!(c.friends.get(&a), Some(&"F9".parse().unwrap()));
        assert!(!c.friends.contains_key(&b));
        assert_eq!((c.volume(a, "Bob"), c.volume(b, "Bob")), (0, 100));
    }

    #[test]
    fn every_game_has_its_key() {
        let key = |name: &str| name.parse::<Key>().unwrap();
        let mut config = Config::default();
        assert_eq!(config.games.len(), games::KNOWN.len());
        assert_eq!(config.game_key(Some("DOTA2.exe")), Some(key("G")));
        assert_eq!(config.game_key(Some("other.exe")), None);
        config.game_ptt = Some(key("T"));
        assert_eq!(config.game_key(Some("other.exe")), Some(key("T")));
        assert_eq!(config.game_key(None), Some(key("T")));
        assert_eq!(
            config.games_with(key("T")).as_deref(),
            Some("ROB RUN, PUBG, any other game")
        );
        assert_eq!(config.games_with(Key::F8), None);
    }

    #[test]
    fn default_games_leave_my_keys_alone() {
        let config = Config::parse("talk_to_all = \"G\"\n[friends]\nBob = \"K\"").unwrap();
        assert!(!config.games.contains_key("dota2.exe"));
        assert!(config.games.contains_key("cs2.exe"));
        assert_eq!(config.games.len(), games::KNOWN.len() - 1);
        let removed = Config::parse("[games]").unwrap();
        assert!(removed.games.is_empty(), "removed games must not return");
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name(" Zoë ").as_deref(), Some("Zoë"));
        assert_eq!(clean_name("  "), None);
        assert_eq!(clean_name("a\nb"), None);
        assert_eq!(clean_name(&"é".repeat(17)), None);
    }
}
