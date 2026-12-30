//! The window.
mod binding;
mod room;
mod settings;
mod theme;
mod tray;
mod virtual_mic;

use crate::{audio, config::Config, driver, engine::Engine, keys::Key};
use anyhow::Result;
use binding::Bind;
use eframe::egui::{self, Frame, Margin, Panel, RichText, ScrollArea, Ui};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use theme::{BACKGROUND, GREEN, RED, WEAK, YELLOW};
use tray::Tray;

const RETRY: Duration = Duration::from_secs(3);

pub struct App {
    engine: Engine,
    config: Config,
    mics: Vec<String>,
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
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config) -> Result<Self> {
        theme::apply(ctx);
        let room = config.room.clone();
        let mut app = Self {
            engine: Engine::new(config.clone())?,
            config,
            mics: Vec::new(),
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
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tray.check_close(ctx);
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
                    self.virtual_mic(ui);
                    self.room(ui);
                    self.keys(ui);
                    self.microphone(ui);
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
        let (color, text) = if self.engine.talking() {
            (GREEN, "You are talking through your friends")
        } else if self.engine.friends_speaking() {
            (YELLOW, "A friend is talking through you")
        } else {
            (WEAK, "Silence")
        };
        theme::notice(ui, color, |ui| {
            ui.horizontal(|ui| {
                theme::dot(ui, color);
                ui.label(RichText::new(text).color(color).strong());
            });
        });
    }
}
