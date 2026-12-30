//! Keys and the microphone.
use super::{App, binding::Bind, theme};
use eframe::egui::{self, Align, Layout, Ui};

impl App {
    pub(super) fn keys(&mut self, ui: &mut Ui) {
        theme::card(ui, "Keys", |ui, _| {
            row(ui, "Talk to everyone", |ui| {
                theme::clear_button(ui, false, "");
                self.bind_button(ui, Bind::Everyone, Some(self.config.talk_to_all));
            });
            row(ui, "Push-to-talk key in your game", |ui| {
                let key = self.config.game_ptt;
                if theme::clear_button(ui, key.is_some(), "No push-to-talk key") {
                    self.config.game_ptt = None;
                    self.save();
                }
                self.bind_button(ui, Bind::Game, key);
            });
            theme::hint(
                ui,
                "The app holds this key while a friend talks through you. Check that your game allows it.",
            );
            if ui
                .checkbox(
                    &mut self.config.mute_me,
                    "Mute me in the game while a friend talks",
                )
                .changed()
            {
                self.save();
            }
        });
    }

    pub(super) fn microphone(&mut self, ui: &mut Ui) {
        theme::card(ui, "Your microphone", |ui, title| {
            let before = self.config.mic.clone();
            let list = egui::ComboBox::from_id_salt("mic")
                .width(ui.available_width())
                .truncate()
                .selected_text(&before)
                .show_ui(ui, |ui| {
                    for mic in &self.mics {
                        ui.selectable_value(&mut self.config.mic, mic.clone(), mic);
                    }
                });
            // Something may have been plugged in since the last time.
            if list.response.labelled_by(title).clicked() {
                self.refresh_devices();
            }
            if self.config.mic != before {
                self.save();
                self.start_audio();
            }
        });
    }
}

/// A label on the left and controls on the right.
fn row(ui: &mut Ui, label: &str, controls: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), controls);
    });
}
