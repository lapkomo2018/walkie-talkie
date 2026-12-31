//! Entering a room and the friends in it.
use super::{
    App,
    binding::Bind,
    theme::{self, ACCENT, GREEN, RED, WEAK, YELLOW},
};
use crate::{
    config,
    net::{Friend, ROOM_SIZE, RoomCode, Status},
};
use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Label, Layout, PopupCloseBehavior, RichText,
    Sense, Slider, TextEdit, Ui,
    containers::menu::{MenuButton, MenuConfig},
    vec2,
};
use std::time::{Duration, Instant};

/// How long the copy button says that the code was copied.
const COPIED: Duration = Duration::from_secs(2);

impl App {
    pub(super) fn room(&mut self, ui: &mut Ui) {
        theme::card(ui, "Room", |ui, _| match self.engine.status() {
            Some(status) => self.inside(ui, status),
            None => self.outside(ui),
        });
    }

    fn outside(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Your name");
            ui.add(TextEdit::singleline(&mut self.config.name).desired_width(f32::INFINITY))
                .labelled_by(label.id);
        });
        if ui
            .add_sized(
                [ui.available_width(), 38.0],
                Button::new(RichText::new("Create a room").color(Color32::WHITE)).fill(ACCENT),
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
            let copied = self.copied.is_some_and(|at| at.elapsed() < COPIED);
            let text = if copied { "Copied" } else { "Copy the code" };
            let button = Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT);
            if ui
                .add_sized([130.0, 32.0], button)
                .on_hover_text(
                    "Give the code only to friends: it lets people talk into your microphone",
                )
                .clicked()
            {
                ui.ctx().copy_text(self.code.clone());
                self.copied = Some(Instant::now());
            }
            if ui.button("Leave").clicked() {
                self.engine.leave();
                self.config.room = None;
                self.binding = None;
                self.save();
            }
            if !status.friends.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("{} of {ROOM_SIZE}", status.friends.len() + 1))
                        .on_hover_text("People in the room, including you");
                });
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
        for friend in status.friends {
            ui.push_id(friend.id, |ui| self.friend(ui, friend));
        }
    }

    fn friend(&mut self, ui: &mut Ui, friend: Friend) {
        let Friend {
            id,
            name,
            ping,
            relay,
            ..
        } = friend;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            let color = avatar(&name);
            let letter = name.chars().next().into_iter().flat_map(char::to_uppercase);
            ui.painter()
                .circle_filled(rect.center(), 14.0, color.gamma_multiply(0.25));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                letter.collect::<String>(),
                FontId::proportional(14.0),
                color,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let key = self.config.friends.get(&id).copied();
                self.friend_menu(ui, id, &name, key.is_some());
                self.bind_button(ui, Bind::Friend(id), key);
                if let Some(ping) = ping {
                    let ms = ping.as_millis().max(1);
                    let color = match ms {
                        ..100 => GREEN,
                        100..200 => YELLOW,
                        _ => RED,
                    };
                    theme::dot(ui, color);
                    let (text, hint) = if relay {
                        (
                            format!("{ms} ms · relay"),
                            "Ping: the time to this friend and back. There is no direct connection, so the voice goes through a relay server, which may add delay",
                        )
                    } else {
                        (format!("{ms} ms"), "Ping: the time to this friend and back")
                    };
                    ui.label(RichText::new(text).small().color(WEAK))
                        .on_hover_text(hint);
                }
                if self.config.volume(id, &name) == 0 {
                    ui.label(RichText::new("muted").small().color(WEAK));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(format!("{} · {}", name, &id.to_string()[..8])).truncate()).on_hover_text(id.to_string());
                });
            });
        });
    }

    fn friend_menu(&mut self, ui: &mut Ui, id: iroh::EndpointId, name: &str, has_key: bool) {
        let button = theme::small_button("•••").min_size(theme::SMALL);
        let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let menu = |ui: &mut Ui| {
            if (self.config.old_keys.contains_key(name)
                || self.config.old_volumes.contains_key(name))
                && ui.button("Import old settings for this name").clicked()
            {
                self.config.claim(name, id);
                self.save();
            }
            let label = ui.label("Volume in the game");
            let mut volume = self.config.volume(id, name);
            let slider = Slider::new(&mut volume, 0..=200).step_by(5.0).suffix("%");
            if ui.add(slider).labelled_by(label.id).changed() {
                if volume == 100 && !self.config.old_volumes.contains_key(name) {
                    self.config.volumes.remove(&id);
                } else {
                    self.config.volumes.insert(id, volume);
                }
                self.save();
            }
            if has_key && ui.button("Remove the key").clicked() {
                self.config.friends.remove(&id);
                self.save();
                ui.close();
            }
        };
        ui.scope(|ui| {
            ui.spacing_mut().button_padding.x = 4.0;
            MenuButton::from_button(button)
                .config(config)
                .ui(ui, menu)
                .0
                .on_hover_text("Volume and key");
        });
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

/// Always the same color for the same name.
fn avatar(name: &str) -> Color32 {
    const COLORS: [Color32; 6] = [
        Color32::from_rgb(110, 190, 255),
        Color32::from_rgb(255, 170, 110),
        Color32::from_rgb(190, 160, 255),
        Color32::from_rgb(110, 220, 200),
        Color32::from_rgb(255, 150, 190),
        Color32::from_rgb(220, 210, 110),
    ];
    let sum: usize = name.bytes().map(usize::from).sum();
    COLORS[sum % COLORS.len()]
}
