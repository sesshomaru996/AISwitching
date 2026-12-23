use super::*;
use crate::i18n::t;
use egui::{Align, Layout, Margin, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Quota,
    Sessions,
    Stats,
    Remote,
    Settings,
    Back,
    Refresh,
    Search,
    Close,
    Folder,
}
pub struct RailItem<'a> {
    pub icon: Icon,
    pub label: &'a str,
    pub badge: Option<u32>,
}

pub fn draw_icon(ui: &Ui, r: Rect, icon: Icon, color: Color32) {
    let paint = ui.painter();
    let pt = |x: f32, y: f32| r.center() + vec2(x - 12., y - 12.) * (20. / 24.);
    let stroke = Stroke::new(1.7_f32 * 20. / 24., color);
    let line = |points: &[(f32, f32)]| {
        paint.add(egui::Shape::line(
            points.iter().map(|&(x, y)| pt(x, y)).collect(),
            stroke,
        ))
    };
    match icon {
        Icon::Search => {
            paint.circle_stroke(pt(10., 10.), 6., stroke);
            line(&[(15., 15.), (21., 21.)]);
        }
        Icon::Quota => {
            for (y, end) in [(6., 13.), (12., 20.), (18., 10.)] {
                line(&[(4., y), (end, y)]);
            }
            line(&[(17., 4.), (17., 8.)]);
            line(&[(13., 16.), (13., 20.)]);
        }
        Icon::Sessions => {
            line(&[(4., 5.), (20., 5.), (20., 19.), (4., 19.), (4., 5.)]);
            line(&[(8., 10.), (11., 12.5), (8., 15.)]);
            line(&[(13., 15.), (16., 15.)]);
        }
        Icon::Stats => {
            for (x, y) in [(5., 10.), (12., 4.), (19., 13.)] {
                line(&[(x, 20.), (x, y)]);
            }
        }
        Icon::Remote => {
            paint.circle_stroke(r.center(), 8. * 20. / 24., stroke);
            line(&[(4., 12.), (20., 12.)]);
            for x in [9., 15.] {
                paint.add(egui::epaint::CubicBezierShape::from_points_stroke(
                    [pt(12., 4.), pt(x, 7.), pt(x, 17.), pt(12., 20.)],
                    false,
                    Color32::default(),
                    stroke,
                ));
            }
        }
        Icon::Settings => {
            for (x, y) in [(16., 8.), (8., 16.)] {
                line(&[(4., y), (x - 2., y)]);
                line(&[(x + 2., y), (20., y)]);
                paint.circle_stroke(pt(x, y), 2. * 20. / 24., stroke);
            }
        }
        Icon::Back => {
            line(&[(11., 5.), (4., 12.), (11., 19.)]);
            line(&[(4., 12.), (21., 12.)]);
        }
        Icon::Refresh => {
            line(&[
                (20., 10.),
                (17., 5.),
                (10., 4.),
                (5., 8.),
                (4., 14.),
                (9., 20.),
                (16., 19.),
                (20., 15.),
            ]);
            line(&[(20., 4.), (20., 10.), (14., 10.)]);
        }
        Icon::Close => {
            line(&[(6., 6.), (18., 18.)]);
            line(&[(6., 18.), (18., 6.)]);
        }
        Icon::Folder => {
            line(&[
                (3., 19.),
                (3., 5.),
                (9., 5.),
                (12., 8.),
                (21., 8.),
                (21., 19.),
                (3., 19.),
            ]);
        }
    }
}
fn icon_control(ui: &mut Ui, item: &RailItem<'_>, selected: bool) -> Response {
    let p = palette(ui);
    let (r, response) =
        ui.allocate_exact_size(Vec2::splat(ui.spacing().interact_size.y), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, item.label)
    });
    if selected || response.hovered() {
        ui.painter().rect_filled(
            r,
            RADIUS,
            if response.hovered() {
                p.control_border
            } else {
                p.border
            },
        );
    }
    draw_icon(
        ui,
        r,
        item.icon,
        if selected {
            p.text_strong
        } else {
            p.text_muted
        },
    );
    if let Some(n) = item.badge {
        let at = r.right_top() + vec2(-8., 8.);
        if n == 0 {
            ui.painter().circle_filled(at, 3., p.active_dot);
        } else {
            ui.painter().text(
                at,
                egui::Align2::CENTER_CENTER,
                n.min(99),
                FontId::monospace(12.),
                p.text_strong,
            );
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(item.label)
}
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    icon_control(
        ui,
        &RailItem {
            icon,
            label,
            badge: None,
        },
        false,
    )
}
pub fn rail(ui: &mut Ui, items: &[RailItem<'_>], selected: &mut usize) {
    let p = palette(ui);
    egui::SidePanel::left(ui.id().with("rail"))
        .exact_width(64.)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(p.canvas))
        .show_inside(ui, |ui| {
            let r = ui.max_rect();
            ui.painter()
                .vline(r.right() - 0.5, r.y_range(), Stroke::new(1_f32, p.border));
            ui.vertical_centered(|ui| {
                ui.spacing_mut().interact_size.y = PRIMARY_HEIGHT;
                ui.add_space(LG);
                let (logo, _) = ui.allocate_exact_size(Vec2::splat(44.), Sense::hover());
                let pt = |x: f32, y: f32| logo.center() + vec2(x - 128., y - 121.) * (24. / 256.);
                for (points, color) in [
                    (
                        vec![
                            pt(5., 230.),
                            pt(98., 32.),
                            pt(107., 17.),
                            pt(124., 12.),
                            pt(154., 12.),
                            pt(174., 58.),
                            pt(95., 230.),
                        ],
                        p.accent,
                    ),
                    (
                        vec![
                            pt(184., 79.),
                            pt(253., 230.),
                            pt(184., 230.),
                            pt(146., 148.),
                        ],
                        p.hatch,
                    ),
                ] {
                    ui.painter()
                        .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
                }
                ui.spacing_mut().item_spacing.y = 6.;
                for (i, item) in items.iter().enumerate() {
                    if icon_control(ui, item, i == *selected).clicked() {
                        *selected = i;
                    }
                }
            });
        });
}

pub fn page_header(ui: &mut Ui, title: &str, actions: impl FnOnce(&mut Ui)) -> Rect {
    let width = ui.available_width();
    ui.vertical(|ui| {
        ui.set_min_width(width);
        let heading = semibold(title).size(PAGE);
        let needed = ui
            .painter()
            .layout_no_wrap(
                title.into(),
                FontId::new(PAGE, named("semibold")),
                palette(ui).text,
            )
            .size()
            .x;
        let wrap = width - needed < 420.;
        if wrap {
            ui.label(heading.clone());
        }
        ui.spacing_mut().interact_size.y = PRIMARY_HEIGHT;
        ui.horizontal(|ui| {
            if width < 800. {
                ui.spacing_mut().button_padding.x = 5.;
                ui.spacing_mut().item_spacing.x = XS;
            }
            if !wrap {
                ui.label(heading);
            }
            ui.with_layout(
                Layout::right_to_left(Align::Center).with_main_wrap(true),
                actions,
            );
        });
    })
    .response
    .rect
}

pub fn cell(ui: &Ui, r: Rect, text: &str, font: FontId, color: Color32, align: egui::Align2) {
    let painter = ui.painter_at(r);
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width());
    let g = painter.layout_job(job);
    let pos = align.align_size_within_rect(g.size(), r).min;
    painter.galley(pos, g, color);
}

pub fn row_height(ui: &Ui) -> f32 {
    if ui.spacing().interact_size.y < CONTROL {
        56.
    } else {
        64.
    }
}

pub fn list_row(ui: &mut Ui, selected: bool, title: &str, meta: &str, second: &str) -> Response {
    state_row(
        ui,
        selected,
        title,
        meta,
        second,
        "",
        palette(ui).text_muted,
    )
}

pub fn state_row(
    ui: &mut Ui,
    selected: bool,
    title: &str,
    meta: &str,
    second: &str,
    state: &str,
    ink: Color32,
) -> Response {
    let p = palette(ui);
    let height = row_height(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let bg = ui.painter().add(egui::Shape::Noop);
    let area = rect.shrink2(vec2(MD, 0.));
    for (dy, left, font, right, end_font, color) in [
        (
            -11.,
            title,
            FontId::new(BODY, named("semibold")),
            meta,
            FontId::monospace(SECONDARY),
            p.text_muted,
        ),
        (
            11.,
            second,
            FontId::proportional(SECONDARY),
            state,
            FontId::proportional(SECONDARY),
            ink,
        ),
    ] {
        let y = area.center().y + dy;
        let mut line = area;
        line.set_top(y - 11.);
        line.set_bottom(y + 11.);
        if !right.is_empty() {
            let end = ui
                .painter()
                .layout_no_wrap(right.into(), end_font.clone(), color);
            let width = end.size().x.min(area.width() * 0.55);
            let mut tail = line;
            tail.set_left(area.right() - width);
            cell(ui, tail, right, end_font, color, egui::Align2::RIGHT_CENTER);
            line.set_right(tail.left() - SM);
        }
        cell(
            ui,
            line,
            left,
            font,
            if dy < 0. { p.text } else { p.text_muted },
            egui::Align2::LEFT_CENTER,
        );
    }
    r.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!("{title} {meta} {second} {state}"),
        )
    });
    if selected || r.hovered() || r.has_focus() {
        ui.painter().set(
            bg,
            egui::Shape::rect_filled(
                r.rect,
                RADIUS,
                if r.hovered() {
                    p.border
                } else {
                    p.row_selected
                },
            ),
        );
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}
pub fn section(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    title: &str,
    summary: &str,
    default_open: bool,
    body: impl FnOnce(&mut Ui),
) {
    let id = ui.make_persistent_id(id);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), CONTROL), Sense::click());
    if r.clicked()
        || r.has_focus()
            && ui.input(|i| {
                i.key_pressed(if state.is_open() {
                    egui::Key::ArrowLeft
                } else {
                    egui::Key::ArrowRight
                })
            })
    {
        state.toggle(ui);
    }
    let open = state.is_open();
    state.store(ui.ctx());
    r.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::CollapsingHeader,
            ui.is_enabled(),
            open,
            format!(
                "{title} {summary} {}",
                t(if open {
                    "section.expanded"
                } else {
                    "section.collapsed"
                })
            ),
        )
    });
    let p = palette(ui);
    let paint = ui.painter();
    paint.hline(rect.x_range(), rect.top(), Stroke::new(1_f32, p.divider));
    if r.hovered() || r.has_focus() {
        paint.rect_filled(rect, RADIUS, p.row_selected);
    }
    let center = rect.right_center() - vec2(MD, 0.);
    let v = egui::Vec2::angled(state.openness(ui.ctx()) * std::f32::consts::FRAC_PI_2) * 4.;
    for sign in [-1., 1.] {
        paint.line_segment(
            [center - v * 0.5 + v.rot90() * sign, center + v * 0.5],
            Stroke::new(1.6_f32, p.text_muted),
        );
    }
    let mut area = rect;
    area.max.x -= XL;
    if !summary.is_empty() {
        let font = FontId::proportional(SECONDARY);
        let width = paint
            .layout_no_wrap(summary.into(), font.clone(), p.text_muted)
            .size()
            .x;
        let mut tail = area;
        tail.min.x = area.right() - width.min(area.width() * 0.4);
        cell(
            ui,
            tail,
            summary,
            font,
            p.text_muted,
            egui::Align2::RIGHT_CENTER,
        );
        area.max.x = tail.left() - SM;
    }
    cell(
        ui,
        area,
        title,
        FontId::new(BODY, named("semibold")),
        p.text,
        egui::Align2::LEFT_CENTER,
    );
    r.on_hover_text(format!("{title} {summary}"))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if open {
        ui.add_space((SM - ui.spacing().item_spacing.y).max(0.));
        ui.push_id(id, body);
        ui.add_space((SM - ui.spacing().item_spacing.y).max(0.));
    }
}

fn pair(ui: &mut Ui, label: &str, value: &str, color: Color32, numeric: bool) {
    let muted = palette(ui).text_muted;
    let label_font = FontId::proportional(SECONDARY);
    let font = if numeric {
        FontId::monospace(BODY)
    } else {
        FontId::proportional(BODY)
    };
    let w = |text: &str, font| {
        ui.painter()
            .layout_no_wrap(text.into(), font, color)
            .size()
            .x
    };
    let inline = !label.contains('\n')
        && !value.contains('\n')
        && w(label, label_font.clone()) + MD + w(value, font.clone()) <= ui.available_width();
    let left = RichText::new(label).font(label_font).color(muted);
    let right = RichText::new(value).font(font).color(color);
    if inline {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 22.), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_height(22.);
            ui.label(left);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(right);
            });
        });
    } else {
        ui.add(egui::Label::new(left).wrap());
        ui.add(egui::Label::new(right).wrap());
    }
}

pub fn key_value(ui: &mut Ui, label: &str, value: &str) {
    pair(
        ui,
        label,
        value,
        palette(ui).text,
        value.chars().any(|c| c.is_ascii_digit())
            && value.trim_end_matches(" USD").trim_end_matches(" ms").chars().all(|c| c.is_ascii_digit() || " :/.,%$≈→·-+".contains(c)),
    );
}

pub fn meter(ui: &Ui, rect: Rect, percent: f32, color: Color32) {
    ui.painter().rect_filled(rect, 2., palette(ui).divider);
    let width = rect.width() * (percent / 100.).clamp(0., 1.);
    if width > 0. {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(width, rect.height())),
            2.,
            color,
        );
    }
}

pub fn meter_row(
    ui: &mut Ui,
    label: &str,
    percent: Option<f32>,
    reset: &str,
    threshold: Option<f32>,
) {
    let p = palette(ui);
    let (color, text) = match (percent, threshold) {
        (Some(n), Some(low)) if n < low => (p.warning, p.warning),
        (Some(_), Some(_)) => (p.bar_active, p.text_strong),
        _ => (p.text_muted, p.text_muted),
    };
    let value = percent.map_or_else(|| t("seven.disabled").into(), |n| format!("{n:.0}%"));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = XS;
        pair(ui, label, &value, text, percent.is_some());
        ui.add_space(2.);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), XS), Sense::hover());
        meter(ui, rect, percent.unwrap_or_default(), color);
        if !reset.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(reset).size(SECONDARY).color(p.text_muted)).wrap(),
            );
        }
    });
}

pub fn list_item(ui: &mut Ui, title: &str, meta: &str, badge: &str) -> Response {
    list_row(ui, false, title, badge, meta).on_hover_text(format!("{title}\n{meta} {badge}"))
}

pub fn section_label(ui: &mut Ui, title: &str) {
    ui.label(semibold(title).size(SECTION));
}

pub fn detail_panel(ui: &mut Ui, open: &mut bool, body: impl FnOnce(&mut Ui)) -> Option<Rect> {
    if !*open {
        return None;
    }
    let ctx = ui.ctx().clone();
    let frame = egui::Frame::NONE.fill(palette(ui).panel).inner_margin(16);
    let screen = ctx.screen_rect();
    if screen.width() >= 1100. {
        return Some(
            egui::SidePanel::right(ui.id().with("detail"))
                .resizable(false)
                .exact_width(300.)
                .frame(frame)
                .show_inside(ui, body)
                .response
                .rect,
        );
    }
    let id = ui.id().with("detail_overlay");
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, Vec2::ZERO))
        .frame(frame)
        .show(&ctx, |ui| {
            ui.set_width(screen.width().min(300.) - 32.);
            ui.set_min_height(screen.height() - 32.);
            let close = ui
                .horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        icon_button(ui, Icon::Close, t("ui.close")).clicked()
                    })
                    .inner
                })
                .inner;
            egui::ScrollArea::vertical().show(ui, body);
            close
        });
    if modal.inner || modal.should_close() {
        *open = false;
    }
    Some(modal.response.rect)
}

pub fn button_widget(label: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(label)
}
pub fn labeled_combo(label: &str) -> egui::ComboBox {
    egui::ComboBox::from_label(label)
}
pub fn combo(id: impl std::hash::Hash) -> egui::ComboBox {
    egui::ComboBox::from_id_salt(id)
}
pub fn check(ui: &mut Ui, value: &mut bool, label: impl Into<egui::WidgetText>) -> Response {
    // The button radius would make a small box look like a radio button.
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for state in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            state.corner_radius = 4.into();
        }
        ui.checkbox(value, label)
    })
    .inner
}
pub fn button(ui: &mut Ui, label: impl Into<RichText>) -> Response {
    center_button(
        ui,
        button_widget(semibold(label)),
        ui.spacing().interact_size.y,
    )
}
pub fn full_menu(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui)) -> Response {
    let button = button_widget(semibold(label)).min_size(vec2(ui.available_width(), ui.spacing().interact_size.y));
    // Only the button is centred; its menu keeps the normal alignment.
    let layout = *ui.layout();
    ui.vertical_centered(|ui| {
        egui::menu::menu_custom_button(ui, button, |ui| {
            ui.with_layout(layout, body);
        })
        .response
    })
    .inner
}

/// A menu button centred like the buttons beside it, also in a top-aligned row.
pub fn menu(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui)) -> Response {
    let mut rect = ui.available_rect_before_wrap();
    rect.set_height(ui.spacing().interact_size.y);
    let layout = if ui.layout().prefer_right_to_left() {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    let response = child.menu_button(semibold(label), body).response;
    ui.advance_cursor_after_rect(response.rect);
    response
}
pub fn quiet_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(egui::Button::new(semibold(label).color(palette(ui).active_dot)).frame(false))
}
pub fn segmented<T: PartialEq + Clone>(
    ui: &mut Ui,
    current: &mut T,
    choices: &[(T, &str)],
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        for (value, label) in choices {
            changed |= segment(ui, current, value.clone(), label);
        }
    });
    changed
}
pub fn nav_row(ui: &mut Ui, selected: bool, label: &str) -> Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.), Sense::click());
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, label));
    if selected || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            RADIUS,
            if response.has_focus() {
                p.row_selected
            } else {
                p.border
            },
        );
    }
    cell(
        ui,
        rect.shrink2(vec2(10., 0.)),
        label,
        FontId::new(BODY, named("medium")),
        p.text,
        egui::Align2::LEFT_CENTER,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
pub fn tabs(ui: &mut Ui, current: &mut usize, labels: &[&str]) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        for (i, label) in labels.iter().enumerate() {
            changed |= ui.selectable_value(current, i, semibold(*label)).changed();
        }
    });
    changed
}
pub fn select<T: PartialEq + Clone>(
    ui: &mut Ui,
    label: &str,
    current: &mut T,
    choices: &[(T, &str)],
) {
    let text = choices
        .iter()
        .find(|(v, _)| v == current)
        .map_or("", |(_, s)| *s);
    ui.horizontal(|ui| {
        let caption = ui.label(label);
        egui::ComboBox::from_id_salt(label)
            .selected_text(semibold(text))
            .show_ui(ui, |ui| {
                for (value, s) in choices {
                    ui.selectable_value(current, value.clone(), *s);
                }
            })
            .response
            .labelled_by(caption.id);
    });
}
pub fn input<'a>(ui: &Ui, value: &'a mut dyn egui::TextBuffer) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(value)
        .desired_width(f32::INFINITY)
        .min_size(vec2(0., ui.spacing().interact_size.y))
        .margin(Margin::symmetric(10, 2))
        .vertical_align(Align::Center)
}

pub fn multiline<'a>(ui: &Ui, value: &'a mut dyn egui::TextBuffer) -> egui::TextEdit<'a> {
    egui::TextEdit::multiline(value)
        .desired_width(f32::INFINITY)
        .min_size(vec2(0., ui.spacing().interact_size.y))
        .margin(Margin::symmetric(10, 8))
}

pub fn text_input(ui: &mut Ui, label: &str, value: &mut String, error: Option<&str>) -> Response {
    let caption = ui.label(label);
    let r = ui.add(input(ui, value)).labelled_by(caption.id);
    if let Some(message) = error {
        ui.colored_label(palette(ui).tone(Tone::Danger).2, message);
    }
    r
}
pub fn search_input(ui: &mut Ui, value: &mut String, label: &str) -> Response {
    let r = ui.add(input(ui, value).hint_text(label));
    r.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), label));
    r
}
pub fn notice(ui: &mut Ui, tone: Tone, text: &str, action: Option<&str>) -> (bool, bool) {
    notice_actions(ui, tone, text, action, Some(t("ui.close")))
}
pub fn notice_actions(
    ui: &mut Ui,
    tone: Tone,
    text: &str,
    action: Option<&str>,
    secondary: Option<&str>,
) -> (bool, bool) {
    let mut clicked = false;
    let mut dismissed = false;
    let (fill, border, fg) = palette(ui).tone(tone);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1_f32, border))
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 4))
        .show(ui, |ui| {
            // Static notes, such as a data loss warning, must be readable in full.
            if action.is_none() && secondary.is_none() {
                ui.set_min_width(ui.available_width());
                ui.add_space(XS);
                ui.add(egui::Label::new(RichText::new(text).color(fg)).wrap());
                ui.add_space(XS);
                return;
            }
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(label) = secondary {
                        dismissed = if label == t("ui.close") {
                            icon_button(ui, Icon::Close, label).clicked()
                        } else {
                            quiet_button(ui, label).clicked()
                        };
                    }
                    if let Some(label) = action {
                        clicked = quiet_button(ui, label).clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(fg)).truncate())
                            .on_hover_text(text);
                    });
                })
            });
        });
    (clicked, dismissed)
}
/// A dismissible notice that shows its whole text, on as many lines as it needs.
pub fn wrapped_notice(ui: &mut Ui, tone: Tone, text: &str) -> bool {
    let (fill, border, fg) = palette(ui).tone(tone);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1_f32, border))
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 4))
        .show(ui, |ui| {
            let (width, button) = (ui.available_width(), ui.spacing().interact_size.y);
            let room = width - button - ui.spacing().item_spacing.x;
            let text = ui.painter().layout(text.into(), FontId::proportional(BODY), fg, room);
            let size = vec2(width, button.max(text.size().y + 2. * XS));
            let layout = Layout::right_to_left(Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                let closed = icon_button(ui, Icon::Close, t("ui.close")).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.label(text));
                closed
            })
            .inner
        })
        .inner
}
// A notice floating at the bottom of the window, so it never moves the page.
pub fn toast(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    tone: Tone,
    text: &str,
    action: Option<&str>,
) -> (bool, bool) {
    let ctx = ui.ctx().clone();
    let width = (ctx.screen_rect().width() - 32.).clamp(1., 480.);
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_BOTTOM, vec2(0., -16.))
        .show(&ctx, |ui| {
            ui.set_width(width);
            egui::Frame::NONE
                .fill(palette(ui).panel)
                .corner_radius(RADIUS)
                .show(ui, |ui| notice(ui, tone, text, action))
                .inner
        })
        .inner
}
// A fixed slot, so nothing moves; short work never shows a spinner.
pub fn busy(ui: &mut Ui, since: Option<std::time::Instant>) {
    let (rect, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
    let Some(since) = since else { return };
    let wait = std::time::Duration::from_millis(150).saturating_sub(since.elapsed());
    if !wait.is_zero() {
        ui.ctx().request_repaint_after(wait);
    } else if ui.style().animation_time > 0. {
        egui::Spinner::new().paint_at(ui, rect);
    } else {
        let color = palette(ui).text_muted;
        ui.painter()
            .circle_stroke(rect.center(), 6., Stroke::new(2_f32, color));
    }
}
pub fn empty_state(ui: &mut Ui, title: &str, text: &str, action: impl FnOnce(&mut Ui)) {
    ui.vertical_centered(|ui| {
        section_label(ui, title);
        ui.colored_label(palette(ui).text_muted, text);
        action(ui);
    });
}
pub fn loading_state(ui: &mut Ui) {
    ui.horizontal(|ui| {
        if ui.style().animation_time > 0. {
            ui.spinner();
        }
        ui.label(t("ui.loading"));
    });
}
pub fn error_state(ui: &mut Ui, message: &str, retry: impl FnOnce()) -> bool {
    let (clicked, dismissed) = notice(ui, Tone::Danger, message, Some(t("ui.retry")));
    if clicked {
        retry();
    }
    dismissed
}

// Inset the diagonal endpoints by half a stroke, including along the corner arcs.
pub fn hatch(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(1.);
    if !r.is_positive() {
        return;
    }
    let radius = (RADIUS as f32 - 1.).min(r.width().min(r.height()) * 0.5);
    let inner = r.shrink(radius);
    let inside = |pt: egui::Pos2| inner.distance_to_pos(pt) <= radius;
    let mut d = 0.;
    while d < r.width() + r.height() {
        let at = |x: f32| r.min + vec2(x, d - x);
        let lo = (d - r.height()).max(0.);
        let hi = d.min(r.width());
        let mid = (lo + hi) * 0.5;
        if inside(at(mid)) {
            let end = |mut x: f32| {
                let mut y = mid;
                for _ in 0..8 {
                    if inside(at(x)) {
                        break;
                    }
                    let z = (x + y) * 0.5;
                    if inside(at(z)) {
                        y = z;
                    } else {
                        x = z;
                    }
                }
                at(if inside(at(x)) { x } else { y })
            };
            painter.line_segment([end(lo), end(hi)], Stroke::new(2_f32, color));
        }
        d += 7. * std::f32::consts::SQRT_2;
    }
}

pub struct DialogResponse<T> {
    pub inner: T,
    pub cancelled: bool,
    pub rect: Rect,
}

// Actions flow right-to-left: supply the primary first so it is visually last.
pub fn dialog<T>(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    body: impl FnOnce(&mut Ui) -> T,
    actions: impl FnOnce(&mut Ui),
) -> DialogResponse<T> {
    dialog_frame(ctx, id, title, 480., body, actions)
}
pub fn dialog_frame<T>(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut Ui) -> T,
    actions: impl FnOnce(&mut Ui),
) -> DialogResponse<T> {
    let p = Palette::from_dark(ctx.style().visuals.dark_mode);
    let screen = ctx.screen_rect();
    let width = if width > 480. { 640_f32 } else { 480_f32 };
    let frame = egui::Frame::NONE
        .inner_margin(16)
        .fill(p.panel)
        .stroke(Stroke::new(1_f32, p.control_border))
        .corner_radius(RADIUS);
    let height_id = id.with("footer-height");
    let footer = ctx.data(|d| d.get_temp::<f32>(height_id)).unwrap_or(44.);
    let modal = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        ui.set_width((width.min(screen.width() - 16.) - 34.).max(1.));
        ui.set_max_height(screen.height() - 50.);
        let header = ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = PRIMARY_HEIGHT;
            ui.allocate_ui_with_layout(
                [ui.available_width() - 52., 44.].into(),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(semibold(title).size(PANEL))
                            .halign(Align::Min)
                            .truncate(),
                    );
                },
            );
            icon_button(ui, Icon::Close, t("ui.close")).clicked()
        });
        let max = (screen.height()
            - 50.
            - header.response.rect.height()
            - footer
            - 2. * ui.spacing().item_spacing.y)
            .max(1.);
        let content = egui::ScrollArea::vertical()
            .max_height(max)
            .auto_shrink([false, true])
            .show(ui, body);
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = PRIMARY_HEIGHT;
            ui.with_layout(
                Layout::right_to_left(Align::Center).with_main_wrap(true),
                actions,
            )
        });
        let h = row.response.rect.height();
        if (h - footer).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(height_id, h));
            ui.ctx().request_discard("dialog footer height");
        }
        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("dialog-bounds"),
                (header.response.rect, row.response.rect),
            )
        });
        (header.inner, content.inner)
    });
    DialogResponse {
        cancelled: modal.inner.0 || modal.should_close(),
        rect: modal.response.rect,
        inner: modal.inner.1,
    }
}

pub fn status_pill(ui: &mut egui::Ui, tone: Tone, text: &str) {
    let (fill, _, fg) = palette(ui).tone(tone);
    let galley = egui::WidgetText::from(semibold(text).size(SECONDARY).color(fg))
        .into_galley(ui, Some(egui::TextWrapMode::Truncate), (ui.available_width() - 2. * SM).max(1.), egui::TextStyle::Body);
    let size = vec2(galley.size().x + 2. * SM, 22.);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, RADIUS, fill);
    ui.painter().galley(rect.center() - galley.size() / 2., galley, fg);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    response.on_hover_text(text);
}

fn center_button(ui: &mut Ui, button: egui::Button<'_>, height: f32) -> Response {
    if ui.layout().is_horizontal() && ui.layout().vertical_align() == Align::Center {
        return ui.add(button);
    }
    let mut rect = ui.available_rect_before_wrap();
    rect.set_height(height);
    let layout = if ui.layout().prefer_right_to_left() {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    let response = child.add(button);
    ui.advance_cursor_after_rect(response.rect);
    response
}
pub fn primary_button(text: &str) -> impl egui::Widget + use<> {
    let button = primary_widget(text);
    move |ui: &mut Ui| center_button(ui, button, PRIMARY_HEIGHT)
}
pub fn primary_widget(text: &str) -> egui::Button<'static> {
    egui::Button::new(semibold(text).color(ON_PRIMARY))
        .min_size(egui::vec2(0., PRIMARY_HEIGHT))
        .fill(PRIMARY_FILL)
        .stroke(Stroke::NONE)
        .corner_radius(RADIUS)
}

pub fn enabled_primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let p = palette(ui);
    let button = if enabled {
        primary_widget(text)
    } else {
        egui::Button::new(semibold(text).color(p.text))
            .min_size(egui::vec2(0., PRIMARY_HEIGHT))
            .fill(p.divider)
            .stroke(Stroke::NONE)
    };
    ui.add_enabled(enabled, move |ui: &mut Ui| {
        center_button(ui, button, PRIMARY_HEIGHT)
    })
}

pub fn danger_button(ui: &egui::Ui, text: &str) -> egui::Button<'static> {
    let (fill, border, fg) = palette(ui).tone(Tone::Danger);
    egui::Button::new(semibold(text).color(fg))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(RADIUS)
}

pub fn segment<T: PartialEq>(ui: &mut egui::Ui, current: &mut T, value: T, label: &str) -> bool {
    let active = *current == value;
    let p = palette(ui);
    let fill = if active {
        p.row_selected
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if active { p.accent } else { p.control_border };
    let text = if active { p.text_strong } else { p.text_muted };
    let response = ui.add(
        button_widget(egui::RichText::new(label).size(BODY).color(text))
            .selected(active)
            .fill(fill)
            .stroke((1., stroke))
            .corner_radius(RADIUS),
    );
    if response.clicked() {
        *current = value;
    }
    response.clicked()
}
