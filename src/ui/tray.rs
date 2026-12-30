//! The icon near the clock: it opens the hidden window and closes the app.
use anyhow::Result;
use eframe::egui::{Context, ViewportCommand};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

const EXIT: &str = "exit";
const ICON_SIZE: u32 = 32;

pub(super) struct Tray {
    /// Dropping it removes the icon.
    _icon: TrayIcon,
    exiting: Arc<AtomicBool>,
}

impl Tray {
    pub(super) fn new(ctx: &Context) -> Result<Self> {
        let menu = Menu::with_items(&[
            &MenuItem::new("Open", true, None),
            &MenuItem::with_id(EXIT, "Exit", true, None),
        ])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("walkie-talkie")
            .with_icon(Icon::from_rgba(draw_icon(), ICON_SIZE, ICON_SIZE)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;

        let exiting = Arc::new(AtomicBool::new(false));
        let (window, exit) = (ctx.clone(), exiting.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == EXIT {
                exit.store(true, Relaxed);
                window.send_viewport_cmd(ViewportCommand::Close);
            } else {
                open(&window);
            }
        })));
        let window = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open(&window);
            }
        }));
        Ok(Self {
            _icon: icon,
            exiting,
        })
    }

    /// Closing the window only hides it; the app ends from the icon's menu.
    pub(super) fn check_close(&self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting.load(Relaxed) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }
}

fn open(window: &Context) {
    window.send_viewport_cmd(ViewportCommand::Visible(true));
    window.send_viewport_cmd(ViewportCommand::Minimized(false));
    window.send_viewport_cmd(ViewportCommand::Focus);
}

/// A green walkie-talkie: an antenna and a body with a screen and a speaker.
fn draw_icon() -> Vec<u8> {
    let pixel = |x, y| match (x, y) {
        (11..=20, 11..=15) | (11..=20, 19 | 22 | 25) => [25, 45, 35, 255],
        (8..=11, 1..=7) | (8..=23, 8..=30) => [90, 200, 120, 255],
        _ => [0; 4],
    };
    (0..ICON_SIZE)
        .flat_map(|y| (0..ICON_SIZE).flat_map(move |x| pixel(x, y)))
        .collect()
}
