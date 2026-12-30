//! Colors, fonts and the shared parts of the window.
use eframe::egui::{
    self, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Margin, RichText, Stroke, TextStyle, Ui, Vec2, epaint::Shadow, style::WidgetVisuals,
    vec2,
};
use std::{fs, sync::Arc};

pub(super) const GREEN: Color32 = Color32::from_rgb(92, 208, 134);
pub(super) const YELLOW: Color32 = Color32::from_rgb(255, 194, 75);
pub(super) const RED: Color32 = Color32::from_rgb(255, 128, 118);
/// The background of the main button.
pub(super) const ACCENT: Color32 = Color32::from_rgb(29, 122, 70);
pub(super) const BACKGROUND: Color32 = Color32::from_rgb(18, 21, 24);
const CARD: Color32 = Color32::from_rgb(27, 32, 36);
const FIELD: Color32 = Color32::from_rgb(14, 17, 19);
const BUTTON: Color32 = Color32::from_rgb(43, 50, 56);
const LINE: Color32 = Color32::from_rgb(55, 64, 71);
pub(super) const TEXT: Color32 = Color32::from_rgb(228, 233, 236);
pub(super) const WEAK: Color32 = Color32::from_rgb(150, 162, 171);

pub(super) fn apply(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_fonts(fonts());
    ctx.all_styles_mut(|style| {
        let bold = FontFamily::Name("bold".into());
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.5)),
            (TextStyle::Body, FontId::proportional(14.5)),
            (TextStyle::Button, FontId::proportional(14.5)),
            (TextStyle::Heading, FontId::new(16.0, bold)),
            (TextStyle::Monospace, FontId::monospace(13.5)),
        ]
        .into();
        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(8.0, 8.0);
        spacing.button_padding = vec2(12.0, 6.0);
        // As high as a button, so that labels next to buttons are centered.
        spacing.interact_size.y = 32.0;
        spacing.icon_width = 18.0;
        spacing.icon_width_inner = 10.0;

        let visuals = &mut style.visuals;
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = CARD;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.popup_shadow = Shadow {
            offset: [0, 6],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(110),
        };
        visuals.menu_corner_radius = CornerRadius::same(8);
        visuals.extreme_bg_color = FIELD;
        visuals.weak_text_color = Some(WEAK);
        visuals.selection.bg_fill = ACCENT;
        visuals.slider_trailing_fill = true;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        let look = |fill: Color32, line: Color32, text: Color32| WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: Stroke::new(1.0, line),
            corner_radius: CornerRadius::same(8),
            fg_stroke: Stroke::new(1.0, text),
            expansion: 0.0,
        };
        let widgets = &mut visuals.widgets;
        widgets.noninteractive = look(CARD, LINE, TEXT);
        widgets.inactive = look(BUTTON, LINE, TEXT);
        widgets.hovered = look(Color32::from_rgb(54, 63, 70), GREEN, Color32::WHITE);
        widgets.active = look(Color32::from_rgb(64, 75, 83), GREEN, Color32::WHITE);
        widgets.open = look(BUTTON, GREEN, TEXT);
    });
}

/// The fonts of Windows, or the built-in ones if they are missing.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let mut bold = fonts.families[&FontFamily::Proportional].clone();
    for (file, family) in [
        (
            "segoeui.ttf",
            fonts.families.entry(FontFamily::Proportional).or_default(),
        ),
        ("seguisb.ttf", &mut bold),
    ] {
        if let Ok(data) = fs::read(format!(r"C:\Windows\Fonts\{file}")) {
            let data = Arc::new(FontData::from_owned(data));
            fonts.font_data.insert(file.to_owned(), data);
            family.insert(0, file.to_owned());
        }
    }
    fonts.families.insert(FontFamily::Name("bold".into()), bold);
    fonts
}

/// A group of controls with a title, whose id `contents` receives.
pub(super) fn card(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui, Id)) {
    panel(CARD, LINE).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let title = ui.heading(title).id;
        contents(ui, title);
    });
}

/// Something that needs the user's attention.
pub(super) fn notice(ui: &mut Ui, color: Color32, contents: impl FnOnce(&mut Ui)) {
    panel(color.gamma_multiply(0.1), color.gamma_multiply(0.5)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
    });
}

fn panel(fill: Color32, line: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(14, 10))
}

/// A small filled circle in a line of text.
pub(super) fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center() + vec2(0.0, 1.0), 4.0, color);
}

/// The size of a small button at the right edge.
pub(super) const SMALL: Vec2 = vec2(26.0, 32.0);

/// A small cross, or an empty place of the same size, so that the keys stay in one column.
pub(super) fn clear_button(ui: &mut Ui, shown: bool, hint: &str) -> bool {
    if !shown {
        ui.allocate_space(SMALL);
        return false;
    }
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = 4.0;
        ui.add_sized(SMALL, small_button("×"))
            .on_hover_text(hint)
            .clicked()
    })
    .inner
}

/// A button without a frame.
pub(super) fn small_button(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(WEAK)).frame_when_inactive(false)
}

pub(super) fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(WEAK));
}
