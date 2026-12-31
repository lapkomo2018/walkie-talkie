//! Choosing a key by pressing it.
use super::App;
use crate::keys::Key;
use eframe::egui::{Button, Ui, vec2};

/// What the next pressed key will be used for.
#[derive(Clone, PartialEq)]
pub(super) enum Bind {
    Everyone,
    /// The game that runs as this program.
    Game(String),
    OtherGames,
    /// The friend with this id.
    Friend(String),
}

impl App {
    /// Shows the key; a click waits for a new one.
    pub(super) fn bind_button(&mut self, ui: &mut Ui, bind: Bind, key: Option<Key>) {
        let waiting = self.binding.as_ref().is_some_and(|(b, _)| *b == bind);
        let text = match key {
            _ if waiting => "Press a key…".to_owned(),
            Some(key) => key.to_string(),
            None => "Set a key".to_owned(),
        };
        if ui
            .add(
                Button::new(text)
                    .selected(waiting)
                    .min_size(vec2(104.0, 32.0)),
            )
            .on_hover_text("Click, then press a key or a side mouse button. Esc cancels")
            .clicked()
        {
            Key::pressed();
            self.binding = Some((bind, None));
        }
    }

    /// Takes the key when it is released, so that Alt+Tab away from the window chooses nothing.
    pub(super) fn check_binding(&mut self, focused: bool) {
        if !focused {
            self.binding = None;
        }
        let Some((bind, chosen)) = &mut self.binding else {
            return;
        };
        if let Some(key) = Key::pressed() {
            *chosen = Some(key);
        }
        let Some(key) = chosen.filter(|key| !key.held()) else {
            return;
        };
        let bind = bind.clone();
        self.binding = None;
        if key != Key::ESC {
            self.assign(bind, key);
        }
    }

    fn assign(&mut self, bind: Bind, key: Key) {
        let old = match &bind {
            Bind::Everyone => Some(self.config.talk_to_all),
            Bind::Game(exe) => self.config.games.get(exe).copied(),
            Bind::OtherGames => self.config.game_ptt,
            Bind::Friend(id) => self.config.friends.get(id).copied(),
        };
        if old == Some(key) {
            return;
        }
        // The window does not show friends who are away, so their keys must not be in the way.
        let here = self.engine.status().unwrap_or_default().friends;
        self.config
            .friends
            .retain(|id, k| *k != key || here.iter().any(|f| f.id == *id));
        if self.config.talks_with(key) {
            self.error = Some(format!("You already talk to friends with the key {key}"));
            return;
        }
        // Games may share a key: only one of them is in front.
        let for_game = matches!(bind, Bind::Game(_) | Bind::OtherGames);
        if !for_game && let Some(games) = self.config.games_with(key) {
            self.error = Some(format!("The key {key} is already push-to-talk in: {games}"));
            return;
        }
        match bind {
            Bind::Everyone => self.config.talk_to_all = key,
            Bind::Game(exe) => _ = self.config.games.insert(exe, key),
            Bind::OtherGames => self.config.game_ptt = Some(key),
            Bind::Friend(id) => _ = self.config.friends.insert(id, key),
        }
        self.error = None;
        self.save();
    }
}
