use crate::branding;
use eframe::egui::{self, Color32, Margin, RichText, Stroke, Vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub canvas: Color32,
    pub surface: Color32,
    pub surface_subtle: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub primary: Color32,
    pub primary_soft: Color32,
}

impl Palette {
    pub fn from_dark(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                dark: true,
                canvas: rgb(13, 17, 27),
                surface: rgb(22, 28, 43),
                surface_subtle: rgb(17, 22, 35),
                surface_hover: rgb(32, 41, 63),
                border: rgb(42, 52, 74),
                border_strong: rgb(62, 76, 108),
                text_strong: rgb(238, 243, 252),
                text: rgb(212, 222, 239),
                text_muted: rgb(142, 156, 182),
                primary: branding::PRIMARY,
                primary_soft: rgb(46, 54, 108),
            }
        } else {
            Self {
                dark: false,
                canvas: rgb(243, 246, 252),
                surface: Color32::WHITE,
                surface_subtle: rgb(236, 241, 250),
                surface_hover: rgb(226, 233, 247),
                border: rgb(214, 222, 237),
                border_strong: rgb(184, 196, 220),
                text_strong: rgb(20, 29, 51),
                text: rgb(37, 49, 75),
                text_muted: rgb(88, 103, 134),
                primary: rgb(67, 56, 202),
                primary_soft: rgb(226, 231, 255),
            }
        }
    }

    pub fn tone(self, tone: Tone) -> (Color32, Color32, Color32) {
        let rgb = Color32::from_rgb;
        if self.dark {
            match tone {
                Tone::Neutral => (rgb(34, 42, 60), rgb(58, 70, 96), rgb(200, 211, 230)),
                Tone::Info => (rgb(25, 45, 76), rgb(58, 104, 168), rgb(144, 204, 255)),
                Tone::Success => (rgb(22, 58, 46), rgb(48, 134, 102), rgb(118, 232, 184)),
                Tone::Warning => (rgb(62, 46, 20), rgb(166, 122, 42), rgb(255, 210, 122)),
                Tone::Danger => (rgb(66, 28, 34), rgb(166, 62, 74), rgb(255, 164, 174)),
            }
        } else {
            match tone {
                Tone::Neutral => (rgb(235, 240, 249), rgb(202, 212, 230), rgb(54, 68, 97)),
                Tone::Info => (rgb(227, 238, 255), rgb(154, 186, 242), rgb(25, 70, 168)),
                Tone::Success => (rgb(224, 247, 237), rgb(134, 204, 175), rgb(6, 106, 74)),
                Tone::Warning => (rgb(254, 242, 218), rgb(222, 170, 80), rgb(138, 72, 4)),
                Tone::Danger => (rgb(253, 232, 235), rgb(226, 152, 162), rgb(166, 26, 48)),
            }
        }
    }
}

pub fn palette(ui: &egui::Ui) -> Palette {
    Palette::from_dark(ui.visuals().dark_mode)
}

pub fn apply_style(ctx: &egui::Context, compact: bool) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = if compact { egui::vec2(6.0, 5.0) } else { egui::vec2(8.0, 7.0) };
        style.spacing.interact_size.y = if compact { 24.0 } else { 30.0 };
        style.spacing.button_padding = if compact { egui::vec2(8.0, 3.0) } else { egui::vec2(11.0, 5.0) };
        style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(21.0));
        style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));

        let v = &mut style.visuals;
        let p = Palette::from_dark(v.dark_mode);
        let (_, _, info_fg) = p.tone(Tone::Info);
        let (_, _, warn_fg) = p.tone(Tone::Warning);
        let (_, _, danger_fg) = p.tone(Tone::Danger);

        v.panel_fill = p.canvas;
        v.faint_bg_color = p.surface;
        v.window_fill = p.surface;
        v.extreme_bg_color = p.surface_subtle;
        v.selection.bg_fill = p.primary_soft;
        v.selection.stroke.color = if p.dark { p.text_strong } else { p.primary };
        v.hyperlink_color = info_fg;
        v.warn_fg_color = warn_fg;
        v.error_fg_color = danger_fg;

        let border = Stroke::new(1.0_f32, p.border);
        v.window_stroke = Stroke::new(1.0_f32, p.border_strong);
        v.window_corner_radius = egui::CornerRadius::same(10);
        v.widgets.noninteractive.bg_stroke = border;
        v.widgets.noninteractive.fg_stroke.color = p.text;
        v.widgets.inactive.fg_stroke.color = p.text;
        v.widgets.inactive.weak_bg_fill = p.surface_subtle;
        v.widgets.hovered.weak_bg_fill = p.surface_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
        v.widgets.active.weak_bg_fill = p.primary_soft;

        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.noninteractive,
        ] {
            w.corner_radius = egui::CornerRadius::same(7);
            w.expansion = 0.0;
        }
    });
}

pub fn card_margin(ui: &egui::Ui) -> i8 {
    if ui.spacing().interact_size.y <= 25.0 { 11 } else { 15 }
}

pub fn section_eyebrow(ui: &mut egui::Ui, text: &str) {
    let p = palette(ui);
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(11.5).strong().color(p.text_muted));
}

pub fn section_card(
    ui: &mut egui::Ui,
    icon: Option<char>,
    title: &str,
    subtitle: Option<&str>,
    header_right: impl FnOnce(&mut egui::Ui),
    body: impl FnOnce(&mut egui::Ui),
) {
    let p = palette(ui);
    let pad = card_margin(ui);
    egui::Frame::NONE
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(10.0)
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let font = egui::FontId::proportional(15.5);
                    let heading = match icon {
                        Some(ch) if ui.fonts(|f| f.has_glyph(&font, ch)) => format!("{ch}  {title}"),
                        _ => title.to_owned(),
                    };
                    ui.label(RichText::new(heading).size(15.5).strong().color(p.text_strong));
                    if let Some(sub) = subtitle {
                        ui.label(RichText::new(sub).size(12.0).color(p.text_muted));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), header_right);
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
            body(ui);
        });
}

pub fn inset_box(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    let p = palette(ui);
    egui::Frame::NONE
        .fill(p.surface_subtle)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(8.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
}

pub fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired_size = Vec2::new(34.0, 19.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, ""));

    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let p = palette(ui);
        let off_fill = if p.dark { Color32::from_rgb(56, 66, 88) } else { Color32::from_rgb(184, 194, 214) };
        let track_fill = if ui.is_enabled() {
            off_fill.lerp_to_gamma(p.primary, how_on)
        } else {
            off_fill.gamma_multiply(0.55)
        };
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, radius, track_fill);
        if response.has_focus() || response.hovered() {
            let ring = if ui.is_enabled() { p.border_strong } else { p.border };
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, ring), egui::StrokeKind::Outside);
        }
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        ui.painter().circle_filled(center, radius - 2.5, Color32::WHITE);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn toggle_row(ui: &mut egui::Ui, on: &mut bool, label: &str, hint: Option<&str>) -> egui::Response {
    let p = palette(ui);
    let mut toggled = None;
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.set_min_width(width);
        let label_width = (width - 48.0).max(120.0);
        ui.vertical(|ui| {
            ui.set_max_width(label_width);
            ui.add(egui::Label::new(RichText::new(label).color(p.text)).wrap());
            if let Some(hint) = hint {
                ui.add(egui::Label::new(RichText::new(hint).size(11.5).color(p.text_muted)).wrap());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            toggled = Some(toggle_switch(ui, on));
        });
    });
    toggled.unwrap()
}

pub fn setting_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: Option<&str>,
    control: impl FnOnce(&mut egui::Ui),
) {
    let p = palette(ui);
    ui.vertical(|ui| {
        ui.label(RichText::new(label).strong().size(13.0).color(p.text_strong));
        if let Some(hint) = hint {
            ui.add(egui::Label::new(RichText::new(hint).size(11.5).color(p.text_muted)).wrap());
        }
        ui.add_space(3.0);
        ui.horizontal_wrapped(control);
    });
}

pub fn status_pill(ui: &mut egui::Ui, tone: Tone, text: &str) {
    let (fill, border, fg) = palette(ui).tone(tone);
    ui.add(
        egui::Button::new(RichText::new(text).size(11.5).strong().color(fg))
            .sense(egui::Sense::hover())
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(99.0)
            .truncate(),
    )
    .on_hover_text(text);
}

pub fn banner(
    ui: &mut egui::Ui,
    tone: Tone,
    text: &str,
    action: impl FnOnce(&mut egui::Ui),
) {
    let (fill, border, fg) = palette(ui).tone(tone);
    let response = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(text).size(12.5).color(fg)).wrap());
                action(ui);
            });
        })
        .response;
    let rect = response.rect;
    let stripe = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 3.5, rect.max.y));
    ui.painter().rect_filled(stripe, egui::CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }, fg);
}

pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
        .fill(branding::PRIMARY)
        .corner_radius(7.0)
}

pub fn danger_button(ui: &egui::Ui, text: &str) -> egui::Button<'static> {
    let (fill, border, fg) = palette(ui).tone(Tone::Danger);
    egui::Button::new(RichText::new(text).color(fg).strong())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(7.0)
}

pub fn segmented_pill<T: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    value: T,
    label: &str,
) -> bool {
    let active = *current == value;
    let p = palette(ui);
    let (fill, stroke, fg) = if active {
        (p.primary_soft, Stroke::new(1.0_f32, p.primary), if p.dark { p.text_strong } else { p.primary })
    } else {
        (p.surface_subtle, Stroke::new(1.0_f32, p.border), p.text_muted)
    };
    let clicked = ui
        .add(
            egui::Button::new(RichText::new(label).size(12.5).color(fg))
                .fill(fill)
                .stroke(stroke)
                .corner_radius(99.0),
        )
        .clicked();
    if clicked {
        *current = value;
    }
    clicked
}
