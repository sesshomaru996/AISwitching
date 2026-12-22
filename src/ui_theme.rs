use crate::sessions::timeline::Category;
use eframe::egui::{self, Color32, FontFamily, FontId, Margin, RichText, Stroke, Vec2};

#[path = "ui/components.rs"]
mod components;
pub use components::*;
#[cfg(test)]
#[path = "ui/tests.rs"]
mod tests;

pub const XS: f32 = 4.;
pub const SM: f32 = 8.;
pub const MD: f32 = 12.;
pub const LG: f32 = 16.;
pub const XL: f32 = 24.;
pub const RADIUS: u8 = 8;
pub const CONTROL: f32 = 40.;
pub const PRIMARY_HEIGHT: f32 = 44.;
pub const PAGE: f32 = 22.;
pub const PANEL: f32 = 18.;
pub const SECTION: f32 = 16.;
pub const BODY: f32 = 14.;
pub const SECONDARY: f32 = 13.;
// White on the mockup primary is only 4.44:1. Keep the token; darken button surfaces.
const PRIMARY_FILL: Color32 = Color32::from_rgb(116, 100, 223);
const PRIMARY: Color32 = Color32::from_rgb(117, 102, 224);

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
    pub panel: Color32,
    pub border: Color32,
    pub row_selected: Color32,
    pub control_border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_strong: Color32,
    pub primary: Color32,
    pub bar_active: Color32,
    pub bar_other: Color32,
    pub accent: Color32,
    pub active_dot: Color32,
    pub warning: Color32,
    pub hatch: Color32,
    // P4: retire the old surface names with the old cards.
    pub surface: Color32,
    pub surface_subtle: Color32,
    pub surface_hover: Color32,
    pub border_strong: Color32,
    pub primary_soft: Color32,
}
impl Palette {
    pub fn from_dark(dark: bool) -> Self {
        let choose = |a: u32, b: u32| {
            let [_, r, g, b] = if dark { a } else { b }.to_be_bytes();
            Color32::from_rgb(r, g, b)
        };
        let panel = choose(0x1B1C20, 0xF0F0F4);
        let control_border = choose(0x3A3B43, 0xC6C6D0);
        let row_selected = choose(0x24252B, 0xE8E5FA);
        let border = choose(0x2A2B30, 0xDDDDE5);
        Self {
            dark,
            canvas: choose(0x131417, 0xFAFAFB),
            panel,
            border,
            row_selected,
            control_border,
            divider: choose(0x34353C, 0xDDDDE5),
            text: choose(0xECECEF, 0x1A1B20),
            text_muted: choose(0xA3A4AD, 0x5D5E69),
            text_strong: choose(0xFFFFFF, 0x1A1B20),
            primary: PRIMARY,
            bar_active: Color32::from_rgb(106, 91, 214),
            bar_other: choose(0x4A4B57, 0xA6A7B4),
            accent: choose(0x8B7BF0, 0x5945CD),
            active_dot: choose(0xA99DFF, 0x5945CD),
            warning: choose(0xF0906F, 0xA83A14),
            hatch: choose(0xF0764F, 0xD9531E),
            surface: panel,
            surface_subtle: panel,
            surface_hover: border,
            border_strong: control_border,
            primary_soft: row_selected,
        }
    }
    pub fn tone(self, tone: Tone) -> (Color32, Color32, Color32) {
        let fg = match tone {
            Tone::Neutral => self.text,
            Tone::Info => self.active_dot,
            Tone::Success => {
                if self.dark {
                    Color32::from_rgb(118, 216, 184)
                } else {
                    Color32::from_rgb(6, 106, 74)
                }
            }
            Tone::Warning => self.warning,
            Tone::Danger => {
                if self.dark {
                    Color32::from_rgb(255, 154, 164)
                } else {
                    Color32::from_rgb(166, 26, 48)
                }
            }
        };
        (
            self.panel.lerp_to_gamma(fg, 0.045),
            self.border.lerp_to_gamma(fg, 0.28),
            fg,
        )
    }
    pub fn marker(self, c: Category) -> &'static str {
        use Category::*;
        match c {
            Message => "M",
            Thinking => "…",
            System => "S",
            Read => "R",
            Edit => "E",
            Command => ">",
            Verify => "✓",
            Web => "W",
            Plan => "P",
            Agent => "A",
            Wait => "=",
            Other => "·",
        }
    }
    pub fn chart(self, i: usize) -> Color32 {
        [
            self.active_dot,
            self.tone(Tone::Success).2,
            self.warning,
            self.bar_active,
        ][i % 4]
    }
    pub fn category(self, c: Category) -> Color32 {
        use Category::*;
        match c {
            Read | Message => self.active_dot,
            Edit | Command | Thinking => self.active_dot.lerp_to_gamma(self.text, 0.38),
            Verify => self.tone(Tone::Success).2,
            Web => self.tone(Tone::Success).2.lerp_to_gamma(self.text, 0.55),
            Agent => self.text_strong,
            Plan | Wait => self.warning,
            System | Other => self.text_muted,
        }
    }
}

pub fn named(name: &'static str) -> FontFamily {
    FontFamily::Name(name.into())
}
pub fn semibold(text: impl Into<RichText>) -> RichText {
    text.into().family(named("semibold"))
}
pub fn mono(text: impl Into<RichText>) -> RichText {
    text.into().family(FontFamily::Monospace)
}

const PLEX: [(&str, &[u8]); 5] = [
    (
        "regular",
        include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    ),
    (
        "medium",
        include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    ),
    (
        "semibold",
        include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    ),
    (
        "mono",
        include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    ),
    (
        "mono-medium",
        include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
    ),
];
pub fn configure_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions};
    let mut fonts = FontDefinitions::default();
    for file in ["segoeui", "seguisb", "consola", "segmdl2", "seguisym"] {
        if let Ok(bytes) = std::fs::read(format!(r"C:\Windows\Fonts\{file}.ttf")) {
            fonts
                .font_data
                .insert(file.into(), FontData::from_owned(bytes).into());
        }
    }
    let defaults = fonts.families[&FontFamily::Proportional].clone();
    for (name, data) in PLEX {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
        let family = match name {
            "regular" => FontFamily::Proportional,
            "mono" => FontFamily::Monospace,
            _ => named(name),
        };
        let mut chain = vec![name.to_owned()];
        if name.starts_with("mono") {
            chain.push("consola".into());
        }
        if name == "semibold" {
            chain.push("seguisb".into());
        }
        chain.extend(["segoeui", "segmdl2", "seguisym"].map(String::from));
        chain.retain(|n| fonts.font_data.contains_key(n));
        chain.extend(defaults.iter().cloned());
        fonts.families.insert(family, chain);
    }
    ctx.set_fonts(fonts);
    ctx.on_end_pass(
        "interactive feedback",
        std::sync::Arc::new(|ctx| {
            let p = Palette::from_dark(ctx.style().visuals.dark_mode);
            // Explicit fills on legacy buttons bypass egui's hovered widget style.
            let hovered =
                ctx.interaction_snapshot(|s| s.hovered.iter().copied().collect::<Vec<_>>());
            for id in hovered {
                if let Some(r) = ctx.read_response(id)
                    && r.enabled()
                    && r.sense.senses_click()
                    && r.sense.is_focusable()
                    && !r.sense.senses_drag()
                {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    ctx.layer_painter(r.layer_id)
                        .with_clip_rect(r.interact_rect)
                        .rect_filled(r.rect, RADIUS, p.accent.gamma_multiply(0.08));
                }
            }
            if let Some(r) = ctx
                .memory(|m| m.focused())
                .and_then(|id| ctx.read_response(id))
            {
                ctx.layer_painter(r.layer_id)
                    .with_clip_rect(r.interact_rect)
                    .rect_stroke(
                        r.rect,
                        RADIUS,
                        Stroke::new(2_f32, p.accent),
                        egui::StrokeKind::Inside,
                    );
            }
        }),
    );
}
#[cfg(test)]
pub(crate) fn test_context() -> egui::Context {
    let ctx = egui::Context::default();
    crate::configure_fonts_and_theme(&ctx);
    ctx
}

fn animations() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled = 1i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        );
    }
    enabled != 0
}

pub fn palette(ui: &egui::Ui) -> Palette {
    Palette::from_dark(ui.visuals().dark_mode)
}

pub fn apply_style(ctx: &egui::Context, compact: bool) {
    let animate = animations();
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = if compact {
            egui::vec2(XS, XS)
        } else {
            egui::vec2(SM, SM)
        };
        style.spacing.interact_size.y = if compact { 32.0 } else { CONTROL };
        style.spacing.button_padding = if compact {
            egui::vec2(8.0, 3.0)
        } else {
            egui::vec2(11.0, 5.0)
        };
        style.text_styles.insert(
            egui::TextStyle::Heading,
            FontId::new(PAGE, named("semibold")),
        );
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));

        style.text_styles.insert(
            egui::TextStyle::Button,
            FontId::new(BODY, named("semibold")),
        );
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(BODY));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, FontId::monospace(BODY));
        style.animation_time = if animate { 0.1 } else { 0. };
        let v = &mut style.visuals;
        v.interact_cursor = Some(egui::CursorIcon::PointingHand);
        let p = Palette::from_dark(v.dark_mode);
        let (_, _, info_fg) = p.tone(Tone::Info);
        let (_, _, warn_fg) = p.tone(Tone::Warning);
        let (_, _, danger_fg) = p.tone(Tone::Danger);

        v.panel_fill = p.canvas;
        v.faint_bg_color = p.surface;
        v.window_fill = p.surface;
        v.extreme_bg_color = p.surface_subtle;
        v.selection.bg_fill = p.primary_soft;
        v.selection.stroke.color = if p.dark { p.text_strong } else { p.accent };
        v.hyperlink_color = info_fg;
        v.warn_fg_color = warn_fg;
        v.error_fg_color = danger_fg;

        let border = Stroke::new(1.0_f32, p.border);
        v.window_stroke = Stroke::new(1.0_f32, p.border_strong);
        v.window_corner_radius = egui::CornerRadius::same(RADIUS);
        v.widgets.noninteractive.bg_stroke = border;
        v.widgets.noninteractive.fg_stroke.color = p.text;
        v.widgets.inactive.fg_stroke.color = p.text;
        v.widgets.inactive.bg_fill = p.panel;
        v.widgets.hovered.bg_fill = p.surface_hover;
        v.widgets.active.bg_fill = p.row_selected;
        v.widgets.active.bg_stroke = Stroke::new(2_f32, p.accent);
        v.widgets.open.bg_fill = p.panel;
        v.widgets.open.bg_stroke = Stroke::new(1_f32, p.control_border);
        v.widgets.noninteractive.bg_fill = p.panel;
        v.widgets.noninteractive.weak_bg_fill = p.panel;
        v.widgets.inactive.weak_bg_fill = p.panel;
        v.widgets.inactive.bg_stroke = Stroke::new(1_f32, p.control_border);
        v.widgets.hovered.fg_stroke.color = p.text_strong;
        v.widgets.active.fg_stroke.color = p.text_strong;
        v.widgets.open.fg_stroke.color = p.text;
        v.widgets.open.weak_bg_fill = p.row_selected;

        v.widgets.hovered.weak_bg_fill = p.surface_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
        v.widgets.active.weak_bg_fill = p.primary_soft;

        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
            &mut v.widgets.noninteractive,
        ] {
            w.corner_radius = egui::CornerRadius::same(RADIUS);
            w.expansion = 0.0;
        }
    });
}

pub fn card_margin(ui: &egui::Ui) -> i8 {
    if ui.spacing().interact_size.y <= 32.0 {
        8
    } else {
        16
    }
}

// P4 will remove the card, inset and eyebrow adapters.
pub fn section_eyebrow(ui: &mut egui::Ui, text: &str) {
    let p = palette(ui);
    ui.add_space(4.0);
    ui.label(semibold(text).size(SECONDARY).color(p.text_muted));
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
        .corner_radius(RADIUS)
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let font = egui::FontId::proportional(15.5);
                    let heading = match icon {
                        Some(ch) if ui.fonts(|f| f.has_glyph(&font, ch)) => {
                            format!("{ch}  {title}")
                        }
                        _ => title.to_owned(),
                    };
                    ui.label(semibold(heading).size(SECTION).color(p.text_strong));
                    if let Some(sub) = subtitle {
                        ui.label(RichText::new(sub).size(12.0).color(p.text_muted));
                    }
                });
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    header_right,
                );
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
        .corner_radius(RADIUS)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
}

pub fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    switch(ui, on, crate::i18n::t("ui.low_quota"))
}
pub fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let desired_size = Vec2::new(48., 44.);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, label)
    });

    if ui.is_rect_visible(rect) {
        let rect = rect.shrink2(egui::vec2(0., 8.));
        let how_on = if ui.style().animation_time == 0. {
            u8::from(*on) as f32
        } else {
            ui.ctx().animate_bool_responsive(response.id, *on)
        };
        let p = palette(ui);
        let off_fill = if response.hovered() {
            p.bar_other
        } else {
            p.control_border
        };
        let track_fill = if ui.is_enabled() {
            off_fill.lerp_to_gamma(p.primary, how_on)
        } else {
            p.divider
        };
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, radius, track_fill);
        if response.has_focus() || response.hovered() {
            let ring = if ui.is_enabled() {
                p.border_strong
            } else {
                p.border
            };
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0_f32, ring),
                egui::StrokeKind::Outside,
            );
        }
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        ui.painter()
            .circle_filled(center, radius - 2.5, Color32::WHITE);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn toggle_row(
    ui: &mut egui::Ui,
    on: &mut bool,
    label: &str,
    hint: Option<&str>,
) -> egui::Response {
    let mut response = None;
    setting_row(ui, label, hint, |ui| response = Some(switch(ui, on, label)));
    response.unwrap()
}
pub fn setting_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: Option<&str>,
    control: impl FnOnce(&mut egui::Ui),
) {
    let p = palette(ui);
    let width = ui.available_width();
    let (line, _) = ui.allocate_exact_size(egui::vec2(width, 1.), egui::Sense::hover());
    ui.painter().rect_filled(line, 0, p.divider);
    let copy = |ui: &mut egui::Ui| {
        ui.add(egui::Label::new(RichText::new(label).family(named("medium")).size(15.)).wrap());
        if let Some(hint) = hint {
            ui.add(egui::Label::new(RichText::new(hint).size(BODY).color(p.text_muted)).wrap());
        }
    };
    if width < 520. {
        copy(ui);
        ui.horizontal_wrapped(control);
    } else {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(width * 0.42);
                copy(ui);
            });
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                control,
            );
        });
    }
}
pub fn status_pill(ui: &mut egui::Ui, tone: Tone, text: &str) {
    let (fill, border, fg) = palette(ui).tone(tone);
    ui.add(
        egui::Button::new(semibold(text).size(SECONDARY).color(fg))
            .sense(egui::Sense::hover())
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(RADIUS)
            .truncate(),
    )
    .on_hover_text(text);
}

// P4 keeps notice and removes this wrapping banner adapter.
pub fn banner(ui: &mut egui::Ui, tone: Tone, text: &str, action: impl FnOnce(&mut egui::Ui)) {
    let (fill, border, fg) = palette(ui).tone(tone);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(text).size(SECONDARY).color(fg)).wrap());
                action(ui);
            });
        });
}

pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(semibold(text).color(Color32::WHITE))
        .min_size(egui::vec2(0., PRIMARY_HEIGHT))
        .fill(PRIMARY_FILL)
        .stroke(Stroke::NONE)
        .corner_radius(RADIUS)
}

pub fn enabled_primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let p = palette(ui);
    let button = if enabled {
        primary_button(text)
    } else {
        egui::Button::new(semibold(text).color(p.text))
            .min_size(egui::vec2(0., PRIMARY_HEIGHT))
            .fill(p.divider)
            .stroke(Stroke::NONE)
    };
    ui.add_enabled(enabled, button)
}

pub fn danger_button(ui: &egui::Ui, text: &str) -> egui::Button<'static> {
    let (fill, border, fg) = palette(ui).tone(Tone::Danger);
    egui::Button::new(semibold(text).color(fg))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(RADIUS)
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
        (
            p.row_selected,
            Stroke::new(1.0_f32, p.accent),
            if p.dark { p.text_strong } else { p.accent },
        )
    } else {
        (
            p.surface_subtle,
            Stroke::new(1.0_f32, p.control_border),
            p.text_muted,
        )
    };
    let response = ui.add(
        egui::Button::new(semibold(label).size(BODY).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(RADIUS),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), active, label)
    });
    let clicked = response.clicked();
    if clicked {
        *current = value;
    }
    clicked
}
