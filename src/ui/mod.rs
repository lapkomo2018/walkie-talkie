//! The window.
mod binding;
mod diagnostics;
mod overlay;
mod room;
mod settings;
mod theme;
mod tray;
mod virtual_mic;

use crate::{
    audio,
    config::Config,
    driver,
    engine::{Engine, Voices},
    keys::Key,
    startup,
    update::Updater,
};
use anyhow::Result;
use binding::Bind;
use eframe::egui::{self, Frame, Label, Margin, Panel, RichText, ScrollArea, Ui, ViewportCommand};
use overlay::Overlay;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, mpsc},
    time::{Duration, Instant},
};
use theme::{BACKGROUND, GREEN, RED, WEAK, YELLOW};
use tray::Tray;

const RETRY: Duration = Duration::from_secs(3);

/// How the app was started, and how to start it again.
pub struct Start {
    pub exe: PathBuf,
    /// Only the icon near the clock is shown.
    pub hidden: bool,
    /// Set to start the app again after it closes.
    pub restart: Arc<AtomicBool>,
}

pub struct App {
    start: Start,
    engine: Engine,
    config: Config,
    mics: Vec<String>,
    /// The programs that were running when the list of games was opened.
    programs: Vec<String>,
    /// Windows uses the virtual cable as the default speakers or microphone.
    cable_is_default: bool,
    code: String,
    copied: Option<Instant>,
    /// What a key is being chosen for, and the key while it is still held.
    binding: Option<(Bind, Option<Key>)>,
    installing: Option<mpsc::Receiver<Result<()>>>,
    install_error: Option<String>,
    audio_error: Option<String>,
    audio_tried: Instant,
    /// The last thing the user did that did not work.
    error: Option<String>,
    tray: Tray,
    overlay: Overlay,
    voices: Voices,
    /// Windows starts the app by itself.
    autostart: bool,
    updater: Option<Updater>,
    /// The version that a restart brings.
    updated: Option<String>,
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config, start: Start) -> Result<Self> {
        theme::apply(ctx);
        let room = config.room.clone();
        let mut app = Self {
            engine: Engine::new(config.clone())?,
            config,
            mics: Vec::new(),
            programs: Vec::new(),
            cable_is_default: false,
            code: room.clone().unwrap_or_default(),
            copied: None,
            binding: None,
            installing: None,
            install_error: None,
            audio_error: None,
            audio_tried: Instant::now(),
            error: None,
            tray: Tray::new(ctx)?,
            overlay: Overlay::new()?,
            voices: Voices::default(),
            autostart: startup::enabled(&start.exe),
            updater: None,
            updated: None,
            start,
        };
        app.refresh_devices();
        // Installing the cable may make it the default microphone, so the real one is saved now.
        if app.config.mic.is_empty()
            && let Some(mic) = app.mics.first()
        {
            app.config.mic = mic.clone();
        }
        app.save();
        match driver::needs_cable(&app.config.output) {
            Ok(true) => app.install(ctx),
            _ => app.start_audio(),
        }
        if room.is_some() {
            app.join();
        }
        app.switch_updater();
        if app.start.hidden {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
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

    /// Ties the settings that were saved by name to the friends who have it now.
    fn recognize_friends(&mut self) {
        let friends = self.engine.status().unwrap_or_default().friends;
        let moved = friends.iter().filter(|f| self.config.recognize(f)).count();
        if moved > 0 {
            self.save();
        }
    }

    fn start_audio(&mut self) {
        self.audio_tried = Instant::now();
        self.audio_error = self.engine.start_audio().err().map(|e| format!("{e:#}"));
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tray.check_close(ctx);
        self.check_install();
        self.check_update();
        self.recognize_friends();
        self.voices = self.engine.voices();
        if let Err(e) = self.overlay.update(self.config.overlay, &self.voices) {
            self.error = Some(format!("{e:#}"));
        }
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
        Panel::bottom("live")
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(BACKGROUND).inner_margin(Margin::same(12)))
            .show(ui, |ui| self.live(ui));
        let margin = Margin {
            bottom: 0,
            ..Margin::same(12)
        };
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BACKGROUND).inner_margin(margin))
            .show(ui, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    self.restart_notice(ui);
                    self.virtual_mic(ui);
                    self.room(ui);
                    self.keys(ui);
                    self.games(ui);
                    self.microphone(ui);
                    self.app(ui);
                    self.diagnostics(ui);
                });
            });
    }
}

impl App {
    /// Who is talking right now, and what went wrong; always in sight.
    fn live(&mut self, ui: &mut Ui) {
        if let Some(error) = self.error.clone() {
            theme::notice(ui, RED, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("OK").clicked() {
                            self.error = None;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(error).color(RED)).wrap());
                        });
                    });
                });
            });
        }
        let (color, text) = if let Some(friends) = &self.voices.mine {
            (GREEN, format!("You are talking through {friends}"))
        } else if let Some(friends) = &self.voices.friends {
            (YELLOW, format!("Talking through you: {friends}"))
        } else {
            (WEAK, "Silence".to_owned())
        };
        theme::notice(ui, color, |ui| {
            ui.horizontal(|ui| {
                theme::dot(ui, color);
                ui.add(Label::new(RichText::new(text).color(color).strong()).truncate());
            });
        });
    }
}
