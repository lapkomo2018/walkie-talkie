//! The state of the virtual microphone.
use super::{
    App,
    theme::{self, GREEN, RED, YELLOW},
};
use crate::driver;
use eframe::egui::{self, Ui};
use std::{
    process::Command,
    sync::mpsc::{self, TryRecvError},
    thread,
};

impl App {
    pub(super) fn virtual_mic(&mut self, ui: &mut Ui) {
        if self.installing.is_some() {
            theme::notice(ui, YELLOW, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Installing the virtual microphone.");
                });
                theme::hint(
                    ui,
                    "Windows will ask you to confirm. VB-CABLE by VB-Audio, donationware: vb-audio.com/Cable",
                );
            });
        } else if let Some(error) = self.install_error.clone() {
            theme::notice(ui, RED, |ui| {
                ui.colored_label(RED, error);
                if ui.button("Install the virtual microphone").clicked() {
                    self.install(ui.ctx());
                }
            });
        } else if let Some(error) = &self.audio_error {
            theme::notice(ui, RED, |ui| {
                ui.colored_label(RED, error);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().interact_size.y = 20.0;
                ui.add_space(2.0);
                theme::dot(ui, GREEN);
                ui.label(" Ready. Your in-game microphone:");
                ui.strong("CABLE Output");
            });
        }
        if self.cable_is_default {
            theme::notice(ui, YELLOW, |ui| {
                ui.colored_label(
                    YELLOW,
                    "Windows switched the sound to the virtual cable. Choose your headphones and microphone again.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Open Windows sound settings").clicked() {
                        let opened = Command::new("explorer").arg("ms-settings:sound").spawn();
                        self.error = opened.err().map(|e| e.to_string());
                    }
                    if ui.button("Done").clicked() {
                        self.refresh_devices();
                    }
                });
            });
        }
    }

    pub(super) fn install(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let output = self.config.output.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(driver::install_cable(&output));
            ctx.request_repaint();
        });
        self.installing = Some(rx);
        self.install_error = None;
    }

    pub(super) fn check_install(&mut self) {
        let Some(rx) = &self.installing else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(e) => Err(e.into()),
        };
        self.installing = None;
        self.install_error = result.err().map(|e| format!("{e:#}"));
        self.refresh_devices();
        if self.install_error.is_none() {
            self.start_audio();
        }
    }
}
