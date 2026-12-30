//! Keys, the microphone and the app itself.
use super::{
    App,
    binding::Bind,
    theme::{self, GREEN},
};
use crate::{config::Corner, startup, update::Updater};
use eframe::egui::{Align, ComboBox, Layout, Slider, Ui};
use std::sync::{atomic::Ordering::Relaxed, mpsc::TryRecvError};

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
            let mute = ui.checkbox(
                &mut self.config.mute_me,
                "Lower my voice in the game while a friend talks",
            );
            let mut changed = mute.changed();
            if self.config.mute_me {
                row(ui, "My voice", |ui| {
                    let slider = Slider::new(&mut self.config.my_volume, 0..=95)
                        .step_by(5.0)
                        .suffix("%");
                    changed |= ui.add(slider).changed();
                });
            }
            if changed {
                self.save();
            }
        });
    }

    pub(super) fn microphone(&mut self, ui: &mut Ui) {
        theme::card(ui, "Your microphone", |ui, title| {
            let before = self.config.mic.clone();
            let list = ComboBox::from_id_salt("mic")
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

impl App {
    pub(super) fn app(&mut self, ui: &mut Ui) {
        theme::card(ui, "App", |ui, _| {
            row(ui, "Show who is talking over the game", |ui| {
                let before = self.config.overlay;
                ComboBox::from_id_salt("overlay")
                    .selected_text(corner(before))
                    .show_ui(ui, |ui| {
                        for place in [
                            Corner::Off,
                            Corner::TopLeft,
                            Corner::TopRight,
                            Corner::BottomLeft,
                            Corner::BottomRight,
                        ] {
                            ui.selectable_value(&mut self.config.overlay, place, corner(place));
                        }
                    });
                if self.config.overlay != before {
                    self.save();
                }
            });
            if ui
                .checkbox(&mut self.autostart, "Start with Windows, near the clock")
                .changed()
                && let Err(e) = startup::set(&self.start.exe, self.autostart)
            {
                self.autostart = !self.autostart;
                self.error = Some(format!("{e:#}"));
            }
            if ui
                .checkbox(&mut self.config.update, "Install updates automatically")
                .changed()
            {
                self.save();
                self.switch_updater();
            }
            theme::hint(ui, concat!("Version ", env!("CARGO_PKG_VERSION")));
        });
    }

    /// Starts or stops looking for updates, as the settings say.
    pub(super) fn switch_updater(&mut self) {
        // A build of a developer must not turn into a release.
        let wanted = self.config.update && !cfg!(debug_assertions) && self.updated.is_none();
        self.updater = wanted.then(|| Updater::start(self.start.exe.clone()));
    }

    pub(super) fn check_update(&mut self) {
        let Some(updater) = &self.updater else { return };
        match updater.news.try_recv() {
            Ok(Ok(version)) => self.updated = Some(version),
            Ok(Err(e)) => self.error = Some(format!("{e:#}")),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.updater = None,
        }
    }

    pub(super) fn restart_notice(&mut self, ui: &mut Ui) {
        let Some(version) = &self.updated else { return };
        theme::notice(ui, GREEN, |ui| {
            row(ui, &format!("Version {version} is ready"), |ui| {
                if ui.button("Restart").clicked() {
                    self.start.restart.store(true, Relaxed);
                    self.tray.exit(ui.ctx());
                }
            });
        });
    }
}

fn corner(corner: Corner) -> &'static str {
    match corner {
        Corner::Off => "Off",
        Corner::TopLeft => "Top left",
        Corner::TopRight => "Top right",
        Corner::BottomLeft => "Bottom left",
        Corner::BottomRight => "Bottom right",
    }
}

/// A label on the left and controls on the right.
fn row(ui: &mut Ui, label: &str, controls: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), controls);
    });
}
