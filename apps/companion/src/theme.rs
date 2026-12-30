//! The Codync look in egui: the apps' neutral inks and fills, one accent, no borders around filled things.

use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle, Theme, Vec2};

/// The colors a view picks by role.
#[derive(Clone, Copy)]
pub struct Palette {
    pub page: Color32,
    pub card: Color32,
    pub control: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub red: Color32,
}

const LIGHT: Palette = Palette {
    page: Color32::from_rgb(255, 255, 255),
    card: Color32::from_rgb(244, 244, 244),
    control: Color32::from_rgb(230, 230, 230),
    hover: Color32::from_rgb(218, 218, 218),
    text: Color32::from_rgb(26, 26, 28),
    secondary: Color32::from_rgb(98, 98, 102),
    green: Color32::from_rgb(22, 128, 74),
    amber: Color32::from_rgb(158, 96, 0),
    red: Color32::from_rgb(200, 38, 38),
};

const DARK: Palette = Palette {
    page: Color32::from_rgb(24, 24, 25),
    card: Color32::from_rgb(36, 36, 38),
    control: Color32::from_rgb(54, 54, 57),
    hover: Color32::from_rgb(68, 68, 72),
    text: Color32::from_rgb(236, 236, 238),
    secondary: Color32::from_rgb(160, 160, 166),
    green: Color32::from_rgb(80, 200, 130),
    amber: Color32::from_rgb(236, 168, 64),
    red: Color32::from_rgb(255, 110, 105),
};

pub fn palette(ui: &egui::Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

/// Spacing steps.
pub const TIGHT: f32 = 6.0;
pub const GAP: f32 = 10.0;
pub const ROOMY: f32 = 16.0;
const RADIUS: u8 = 14;

pub fn apply(ctx: &egui::Context) {
    for (theme, colors) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = Vec2::splat(GAP);
            style.spacing.button_padding = Vec2::new(14.0, 7.0);
            style.spacing.interact_size.y = 30.0;
            for (role, size) in [
                (TextStyle::Body, 14.0),
                (TextStyle::Button, 14.0),
                (TextStyle::Small, 12.0),
                (TextStyle::Heading, 18.0),
            ] {
                style.text_styles.insert(role, FontId::proportional(size));
            }
            let visuals = &mut style.visuals;
            visuals.panel_fill = colors.page;
            visuals.window_fill = colors.page;
            visuals.text_edit_bg_color = Some(colors.control);
            visuals.override_text_color = Some(colors.text);
            let widgets = &mut visuals.widgets;
            for (widget, fill) in [
                (&mut widgets.noninteractive, colors.card),
                (&mut widgets.inactive, colors.control),
                (&mut widgets.hovered, colors.hover),
                (&mut widgets.active, colors.hover),
                (&mut widgets.open, colors.hover),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::NONE;
                widget.corner_radius = CornerRadius::same(RADIUS);
                widget.expansion = 0.0;
            }
        });
    }
}

/// A filled card, as wide as the page.
pub fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    let fill = palette(ui).card;
    egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(RADIUS)).inner_margin(ROOMY).show(ui, |ui| {
        ui.set_width(ui.available_width());
        content(ui);
    });
}
