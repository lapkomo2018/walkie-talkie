//! Entering a room and the friends in it.
use super::{App, YELLOW, binding::Bind};
use crate::{
    config,
    net::{Friend, ROOM_SIZE, RoomCode, Status},
};
use eframe::egui::{self, Align, Button, Color32, Layout, TextEdit, Ui};

const ACCENT: Color32 = Color32::from_rgb(35, 105, 65);

impl App {
    pub(super) fn room(&mut self, ui: &mut Ui) {
        ui.heading("Room");
        match self.engine.status() {
            Some(status) => self.inside(ui, status),
            None => self.outside(ui),
        }
    }

    fn outside(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Your name");
            ui.add(TextEdit::singleline(&mut self.config.name).desired_width(f32::INFINITY))
                .labelled_by(label.id);
        });
        if ui
            .add_sized(
                [ui.available_width(), 36.0],
                Button::new("Create a room").fill(ACCENT),
            )
            .clicked()
        {
            self.code = RoomCode::new().to_string();
            self.join();
        }
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clicked = ui
                    .add_enabled(!self.code.trim().is_empty(), Button::new("Join"))
                    .clicked();
                let field = ui.add(
                    TextEdit::singleline(&mut self.code)
                        .hint_text("or paste a friend's code")
                        .desired_width(f32::INFINITY),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if clicked || enter {
                    self.join();
                }
            });
        });
    }

    fn inside(&mut self, ui: &mut Ui, status: Status) {
        ui.horizontal(|ui| {
            if ui
                .button("Copy the code")
                .on_hover_text(
                    "Give the code only to friends: it lets people talk into your microphone",
                )
                .clicked()
            {
                ui.ctx().copy_text(self.code.clone());
            }
            if ui.button("Leave").clicked() {
                self.engine.leave();
                self.config.room = None;
                self.binding = None;
                self.save();
            }
        });
        if let Some(problem) = &status.problem {
            ui.colored_label(YELLOW, problem);
        }
        if status.friends.is_empty() {
            ui.weak(if status.online {
                "Nobody else is here yet. Send your friends the code."
            } else {
                "Connecting…"
            });
            return;
        }
        ui.weak(format!(
            "{} of {ROOM_SIZE} in the room",
            status.friends.len() + 1
        ));
        for Friend { slot, name, ping } in status.friends {
            ui.push_id(slot, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&name);
                    if let Some(ping) = ping {
                        ui.weak(format!("{} ms", ping.as_millis().max(1)))
                            .on_hover_text("Ping: the time to this friend and back");
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let key = self.config.friends.get(&name).copied();
                        if key.is_some() && ui.button("×").on_hover_text("Remove the key").clicked()
                        {
                            self.config.friends.remove(&name);
                            self.save();
                        }
                        self.bind_button(ui, Bind::Friend(name), key);
                    });
                });
            });
        }
    }

    /// Enters the room whose code is in the text field.
    pub(super) fn join(&mut self) {
        let Some(name) = config::clean_name(&self.config.name) else {
            self.error =
                Some("Enter your name, up to 32 letters (fewer in non-Latin alphabets)".into());
            return;
        };
        match self.code.parse::<RoomCode>() {
            Ok(room) => {
                self.error = None;
                self.code = room.to_string();
                self.config.name = name;
                self.config.room = Some(self.code.clone());
                self.save();
                self.engine.enter(room);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}
