//! Values are read only when the user opens this panel.
use super::{App, theme};
use eframe::egui::{Grid, Ui};

impl App {
    pub(super) fn diagnostics(&self, ui: &mut Ui) {
        ui.collapsing("Voice diagnostics", |ui| {
            let (stats, voices) = self.engine.diagnostics();
            let friends = self.engine.status().unwrap_or_default().friends;
            let relays = friends.iter().filter(|f| f.relay).count();
            ui.label(format!("{} connected · {relays} relayed", friends.len()));
            if !friends.is_empty() {
                Grid::new("voice_links").striped(true).show(ui, |ui| {
                    for label in ["Friend", "RTT", "Jitter", "Queued"] {
                        ui.strong(label);
                    }
                    ui.end_row();
                    for f in friends {
                        let (jitter_us, queued_ms) = voices[f.slot];
                        ui.label(f.name.chars().take(12).collect::<String>());
                        ui.label(
                            f.ping
                                .map_or_else(|| "…".into(), |p| format!("{} ms", p.as_millis())),
                        );
                        ui.label(format!("{:.1} ms", jitter_us as f64 / 1000.0));
                        ui.label(format!("{queued_ms} ms"));
                        ui.end_row();
                    }
                });
            }
            ui.separator();
            theme::hint(
                ui,
                "Since launch · voice datagrams only, excluding transport overhead",
            );
            let missing = stats.missing.get();
            let total = missing.saturating_add(stats.decoded.get());
            let loss = 100.0 * missing as f64 / total.max(1) as f64;
            for (name, value) in [
                ("Sequence gaps (estimated loss)", format!("{loss:.1}%")),
                (
                    "Sent / received (KiB)",
                    format!(
                        "{} / {}",
                        stats.sent_bytes.get() / 1024,
                        stats.received_bytes.get() / 1024
                    ),
                ),
                (
                    "Decoded / concealed",
                    format!("{} / {}", stats.decoded.get(), stats.concealed.get()),
                ),
                ("Late or duplicate", stats.rejected.get().to_string()),
                ("Malformed", stats.invalid.get().to_string()),
                (
                    "Send / receive drops",
                    format!("{} / {}", stats.send_drops.get(), stats.receive_drops.get()),
                ),
                (
                    "Capture frames dropped",
                    stats.capture_drops.get().to_string(),
                ),
                (
                    "Mixer busy (2.5 ms chunks)",
                    stats.busy_chunks.get().to_string(),
                ),
                ("Device xruns", stats.xruns.get().to_string()),
            ] {
                ui.horizontal(|ui| {
                    ui.label(name);
                    ui.strong(value);
                });
            }
        });
    }
}
