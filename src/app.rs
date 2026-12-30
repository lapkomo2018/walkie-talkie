//! The window.
use crate::{
    audio,
    config::{self, Config},
    engine::Engine,
    keys::Key,
    net::{ROOM_SIZE, RoomCode, Status},
    setup,
};
use anyhow::Result;
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, TextEdit, Ui};
use std::{
    process::Command,
    sync::mpsc::{self, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const GREEN: Color32 = Color32::from_rgb(90, 200, 120);
const YELLOW: Color32 = Color32::from_rgb(235, 185, 80);
const ACCENT: Color32 = Color32::from_rgb(35, 105, 65);
const RED: Color32 = Color32::from_rgb(240, 110, 100);
const RETRY: Duration = Duration::from_secs(3);

/// What the next pressed key will be used for.
#[derive(Clone, PartialEq)]
enum Bind {
    Everyone,
    Game,
    Friend(String),
}

pub struct App {
    engine: Engine,
    config: Config,
    mics: Vec<String>,
    /// Windows uses the virtual cable as the default speakers or microphone.
    cable_is_default: bool,
    code: String,
    /// What a key is being chosen for, and the key while it is still held.
    binding: Option<(Bind, Option<Key>)>,
    installing: Option<mpsc::Receiver<Result<()>>>,
    install_error: Option<String>,
    audio_error: Option<String>,
    audio_tried: Instant,
    /// The last thing the user did that did not work.
    error: Option<String>,
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config) -> Result<Self> {
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
            // As high as a button, so that labels next to buttons are centered.
            style.spacing.interact_size.y = 30.0;
            for font in style.text_styles.values_mut() {
                font.size *= 1.15;
            }
        });
        let room = config.room.clone();
        let mut app = Self {
            engine: Engine::new(config.clone())?,
            config,
            mics: Vec::new(),
            cable_is_default: false,
            code: room.clone().unwrap_or_default(),
            binding: None,
            installing: None,
            install_error: None,
            audio_error: None,
            audio_tried: Instant::now(),
            error: None,
        };
        app.refresh_devices();
        // Installing the cable may make it the default microphone, so the real one is saved now.
        if app.config.mic.is_empty()
            && let Some(mic) = app.mics.first()
        {
            app.config.mic = mic.clone();
        }
        app.save();
        match setup::needs_cable(&app.config.output) {
            Ok(true) => app.install(ctx),
            _ => app.start_audio(),
        }
        if room.is_some() {
            app.join();
        }
        Ok(app)
    }

    fn refresh_devices(&mut self) {
        match audio::devices() {
            Ok((mut inputs, outputs)) => {
                let is_cable = |name: &String| name.to_lowercase().contains("cable");
                self.cable_is_default =
                    inputs.first().is_some_and(is_cable) || outputs.first().is_some_and(is_cable);
                inputs.retain(|name| !is_cable(name));
                self.mics = inputs;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn save(&mut self) {
        self.engine.set_config(self.config.clone());
        if let Err(e) = self.config.save() {
            self.error = Some(format!("{e:#}"));
        }
    }

    fn start_audio(&mut self) {
        self.audio_tried = Instant::now();
        self.audio_error = self.engine.start_audio().err().map(|e| format!("{e:#}"));
    }

    fn install(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let output = self.config.output.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(setup::install_cable(&output));
            ctx.request_repaint();
        });
        self.installing = Some(rx);
        self.install_error = None;
    }

    fn check_install(&mut self) {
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

    /// Enters the room whose code is in the text field.
    fn join(&mut self) {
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

    /// Takes the key when it is released, so that Alt+Tab away from the window chooses nothing.
    fn check_binding(&mut self, focused: bool) {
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
            Bind::Game => self.config.game_ptt,
            Bind::Friend(name) => self.config.friends.get(name).copied(),
        };
        if old == Some(key) {
            return;
        }
        // The window does not show friends who are away, so their keys must not be in the way.
        let here = self.engine.status().unwrap_or_default().friends;
        self.config
            .friends
            .retain(|name, k| *k != key || here.iter().any(|(_, n)| n == name));
        if self.config.uses(key) {
            self.error = Some(format!("The key {key} is already taken"));
            return;
        }
        match bind {
            Bind::Everyone => self.config.talk_to_all = key,
            Bind::Game => self.config.game_ptt = Some(key),
            Bind::Friend(name) => _ = self.config.friends.insert(name, key),
        }
        self.error = None;
        self.save();
    }

    /// Shows the key; a click waits for a new one.
    fn bind_button(&mut self, ui: &mut Ui, bind: Bind, key: Option<Key>) {
        let waiting = self.binding.as_ref().is_some_and(|(b, _)| *b == bind);
        let text = match key {
            _ if waiting => "Press a key…".to_owned(),
            Some(key) => key.to_string(),
            None => "Choose".to_owned(),
        };
        if ui
            .add(Button::new(text).selected(waiting))
            .on_hover_text("Click, then press a key or a side mouse button. Esc cancels")
            .clicked()
        {
            Key::pressed();
            self.binding = Some((bind, None));
        }
    }

    fn virtual_mic(&mut self, ui: &mut Ui) {
        if self.installing.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Installing the virtual microphone. Windows will ask you to confirm.");
            });
            ui.small("VB-CABLE by VB-Audio, donationware: vb-audio.com/Cable");
        } else if let Some(error) = self.install_error.clone() {
            ui.colored_label(RED, error);
            if ui.button("Install the virtual microphone").clicked() {
                self.install(ui.ctx());
            }
        } else if let Some(error) = &self.audio_error {
            ui.colored_label(RED, error);
        } else {
            ui.colored_label(
                GREEN,
                "Ready. In the game, choose the microphone CABLE Output",
            );
        }
        if self.cable_is_default {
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
        }
    }

    fn room(&mut self, ui: &mut Ui) {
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
        for (slot, name) in status.friends {
            ui.push_id(slot, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&name);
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

    fn settings(&mut self, ui: &mut Ui) {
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

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.check_install();
        self.check_binding(ctx.input(|i| i.raw.focused));
        // A device was unplugged or is not there yet.
        if self.engine.audio_works() {
            self.install_error = None;
        } else if self.installing.is_none() && self.audio_tried.elapsed() > RETRY {
            self.start_audio();
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        if self.binding.is_some() {
            // Otherwise Space or Enter would also press the focused button.
            ui.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.virtual_mic(ui);
                ui.separator();
                self.room(ui);
                ui.separator();
                self.settings(ui);
                if let Some(error) = &self.error {
                    ui.separator();
                    ui.colored_label(RED, error);
                }
                ui.separator();
                let (color, text) = if self.engine.talking() {
                    (GREEN, "You are talking through your friends")
                } else if self.engine.friends_speaking() {
                    (YELLOW, "A friend is talking through you")
                } else {
                    (Color32::GRAY, "Silence")
                };
                ui.label(RichText::new(text).color(color).strong());
            });
        });
    }
}
