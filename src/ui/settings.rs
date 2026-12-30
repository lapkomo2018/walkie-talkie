//! Keys and the microphone.
use super::{App, binding::Bind};
use eframe::egui::{self, Align, Layout, Ui};

impl App {
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        ui.heading("Settings");
        row(ui, "Talk to everyone", |ui| {
            self.bind_button(ui, Bind::Everyone, Some(self.config.talk_to_all));
        });
        row(ui, "Push-to-talk key in your game", |ui| {
            let key = self.config.game_ptt;
            if key.is_some()
                && ui
                    .button("×")
                    .on_hover_text("No push-to-talk key")
                    .clicked()
            {
                self.config.game_ptt = None;
                self.save();
            }
            self.bind_button(ui, Bind::Game, key);
        });
        ui.small("The app holds this key while a friend talks through you. Check that your game allows it.");
        if ui
            .checkbox(
                &mut self.config.mute_me,
                "Mute me in the game while a friend talks",
            )
            .changed()
        {
            self.save();
        }
        let label = ui.label("Your microphone");
        let before = self.config.mic.clone();
        egui::ComboBox::from_id_salt("mic")
            .width(ui.available_width())
            .truncate()
            .selected_text(&before)
            .show_ui(ui, |ui| {
                for mic in &self.mics {
                    ui.selectable_value(&mut self.config.mic, mic.clone(), mic);
                }
            })
            .response
            .labelled_by(label.id);
        if self.config.mic != before {
            self.save();
            self.start_audio();
        }
        if ui.button("Refresh the list").clicked() {
            self.refresh_devices();
        }
    }
}

/// A label on the left and controls on the right.
fn row(ui: &mut Ui, label: &str, controls: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), controls);
    });
}
