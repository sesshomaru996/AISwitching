use super::*;
use egui::{Pos2, Rect, vec2};
use std::path::Path;

fn sources(dir: &Path, check: &impl Fn(&str, &str)) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, check);
        } else if path.extension().is_some_and(|s| s == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            let file = path.to_string_lossy().replace('\\', "/");
            check(&file, &text.split_whitespace().collect::<String>());
        }
    }
}
#[test]
fn colors_live_in_the_palette() {
    sources(Path::new("src"), &|file, text| {
        if matches!(file, "src/ui_theme.rs" | "src/branding.rs") {
            return;
        }
        // Only QR black/white and the user-chosen tag colours bypass the palette.
        let mut code = text.to_owned();
        let literals = match file {
            "src/main.rs" => &[
                concat!("rect,6.0,egui::Color32::", "WHITE"),
                concat!("splat(cell)),0.0,egui::Color32::", "BLACK"),
            ][..],
            _ => &[],
        };
        for s in literals {
            code = code.replace(s, "");
        }
        for token in [
            "from_rgb",
            "from_gray",
            "from_black_alpha",
            "WHITE",
            "BLACK",
            "GOLD",
        ] {
            assert!(
                !code.contains(&format!("Color32::{token}")),
                "{file}: {token}"
            );
        }
        assert!(!code.contains(concat!("hex_color", "!")), "{file}");
    });
}
#[test]
fn typography_floor() {
    sources(Path::new("src"), &|file, text| {
        for prefix in [
            ".size(",
            "FontId::new(",
            "FontId::monospace(",
            "FontId::proportional(",
            "FontId{size:",
        ] {
            for rest in text.split(prefix).skip(1) {
                let num = rest
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .next()
                    .unwrap();
                if let Ok(size) = num.parse::<f32>() {
                    assert!(size >= 12., "{file}: {prefix}{size}");
                }
            }
        }
    });
}
#[test]
fn vietnamese_glyphs_without_fallbacks() {
    let letters = include_str!("../../tests/fixtures/vietnamese.txt").trim();
    let ctx = egui::Context::default();
    let mut defs = egui::FontDefinitions::default();
    for (name, bytes) in PLEX {
        defs.font_data
            .insert(name.into(), egui::FontData::from_static(bytes).into());
        defs.families.insert(named(name), vec![name.into()]);
    }
    ctx.set_fonts(defs);
    let _ = ctx.run(Default::default(), |ctx| {
        ctx.fonts(|fonts| {
            for (name, _) in PLEX {
                for c in letters.chars().chain(letters.to_uppercase().chars()) {
                    assert!(
                        fonts.has_glyph(&FontId::new(BODY, named(name)), c),
                        "{name}: {c}"
                    );
                }
            }
        })
    });
}

fn contrast(a: Color32, b: Color32) {
    let lum = |c: Color32| {
        let channel = |x: u8| {
            let x = x as f64 / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b()) + 0.05
    };
    let ratio = lum(a).max(lum(b)) / lum(a).min(lum(b));
    assert!(ratio >= 4.5, "{a:?} on {b:?}: {ratio}");
}
#[test]
fn all_text_contrasts() {
    contrast(PRIMARY_FILL, Palette::from_dark(true).text_strong);
    for dark in [false, true] {
        let p = Palette::from_dark(dark);
        for fg in [p.text, p.text_muted, p.text_strong, p.warning, p.active_dot] {
            for bg in [p.canvas, p.panel, p.row_selected] {
                contrast(fg, bg);
            }
        }
        for tone in [
            Tone::Neutral,
            Tone::Info,
            Tone::Success,
            Tone::Warning,
            Tone::Danger,
        ] {
            let (fill, _, fg) = p.tone(tone);
            contrast(fg, fill);
            contrast(fg, p.canvas);
        }
        use Category::*;
        for c in [
            Message, Thinking, System, Read, Edit, Command, Verify, Web, Plan, Agent, Wait, Other,
        ] {
            contrast(p.category(c), p.canvas);
            contrast(p.category(c), p.panel);
        }
    }
}

fn input(size: Vec2) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        ..Default::default()
    }
}
#[test]
fn responsive_components_and_dialogs() {
    for dark in [false, true] {
        let ctx = test_context();
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        for catalog in [
            include_str!("../../assets/i18n/vi.json"),
            include_str!("../../assets/i18n/en.json"),
        ] {
            let strings: serde_json::Value = serde_json::from_str(catalog).unwrap();
            let title = strings["settings.general_title"].as_str().unwrap();
            let label = strings["ui.close"].as_str().unwrap();
            for width in [400., 1100.] {
                apply_style(&ctx, width < 500.);
                for frame in 0..3 {
                    let _ = ctx.run(input(vec2(width, 560.)), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            assert_eq!(palette(ui).dark, dark);
                            let start = ui.available_width();
                            let items = [
                                Icon::Quota,
                                Icon::Sessions,
                                Icon::Stats,
                                Icon::Remote,
                                Icon::Settings,
                            ]
                            .map(|icon| RailItem {
                                icon,
                                label,
                                badge: Some(1),
                            });
                            rail(ui, &items, &mut 0);
                            assert!((start - ui.available_width() - 64.).abs() < 1.);
                            let before = ui.available_width();
                            let rect = detail_panel(ui, &mut true, |ui| {
                                ui.label(title);
                            })
                            .unwrap();
                            if frame == 2 {
                                assert!((rect.width() - 300.).abs() < 1., "{rect:?}");
                                assert!(
                                    (before
                                        - ui.available_width()
                                        - if width < 1100. { 0. } else { 300. })
                                    .abs()
                                        < 1.
                                );
                            }
                            let header = page_header(ui, title, |ui| {
                                button(ui, label);
                            });
                            assert_eq!(header.height() > 52., width < 500., "{header:?}");
                            let bounds = ui.max_rect();
                            setting_row(ui, title, Some(title), |ui| {
                                let r = switch(ui, &mut false, label);
                                assert!(bounds.contains_rect(r.rect), "{bounds:?} {:?}", r.rect);
                            });
                        });
                    });
                }
            }
            for scale in [1., 1.5] {
                let size = Vec2::from(crate::MIN_WINDOW_SIZE) / scale;
                for frame in 0..3 {
                    let mut raw = input(size);
                    raw.viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    let _ = ctx.run(raw, |ctx| {
                        let modal = dialog_frame(
                            ctx,
                            "sizing".into(),
                            title,
                            640.,
                            |ui| {
                                ui.label(title.repeat(400));
                            },
                            |ui| {
                                ui.add(primary_button(label));
                            },
                        );
                        if frame == 2 {
                            assert!(
                                ctx.screen_rect().contains_rect(modal.rect),
                                "{:?} {:?}",
                                ctx.screen_rect(),
                                modal.rect
                            );
                        }
                    });
                }
            }
        }
    }
}

#[test]
fn escape_cancels_only_the_open_overlay_or_dialog() {
    for overlay in [false, true] {
        let ctx = test_context();
        let mut open = true;
        for frame in 0..3 {
            let mut raw = input(vec2(820., 560.));
            if frame == 2 {
                raw.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(raw, |ctx| {
                if overlay {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        detail_panel(ui, &mut open, |ui| {
                            ui.label(crate::i18n::t("desk.accounts"));
                        });
                    });
                } else {
                    let result = dialog(
                        ctx,
                        "test_cancel".into(),
                        crate::i18n::t("desk.accounts"),
                        |_| {},
                        |_| {},
                    );
                    open &= !result.cancelled;
                }
            });
            assert_eq!(open, frame < 2);
        }
    }
}

#[test]
fn compact_rows_and_controls_preserve_hit_targets() {
    let ctx = test_context();
    let mut height = 0.;
    for compact in [false, true] {
        apply_style(&ctx, compact);
        let _ = ctx.run(input(vec2(420., 680.)), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let label = crate::i18n::t("desk.accounts");
                let width = ui.available_width();
                let row = list_row(ui, true, label, "12:34", label);
                assert!((row.rect.width() - width).abs() < 1.);
                if compact {
                    assert!(row.rect.height() < height);
                } else {
                    height = row.rect.height();
                }
                let button = button(ui, label);
                assert!(button.rect.height() >= if compact { 32. } else { 40. });
                assert!(ui.add(primary_button(label)).rect.height() >= 44.);
                let toggle = switch(ui, &mut false, label);
                assert_eq!(toggle.rect.size(), vec2(48., 44.));
                let mut value = String::new();
                text_input(ui, label, &mut value, Some(label));
                let search = search_input(ui, &mut value, label);
                // TextEdit::rect excludes the margin in egui 0.31.
                assert_eq!(
                    search.interact_rect.height(),
                    if compact { 32. } else { CONTROL }
                );
                assert!((search.interact_rect.width() - width).abs() < 1.);
                ui.horizontal(|ui| {
                    let combo = crate::ui_theme::combo("align")
                        .selected_text(label)
                        .show_ui(ui, |_| {})
                        .response;
                    let menu = ui.menu_button(label, |_| {}).response;
                    let button = super::button(ui, label);
                    for r in [combo, menu, button] {
                        assert_eq!(r.rect.height(), search.interact_rect.height());
                        assert_eq!(r.rect.center().y, ui.max_rect().center().y);
                    }
                });
                segmented(ui, &mut 0, &[(0, label), (1, label)]);
                select(ui, label, &mut 0, &[(0, label), (1, label)]);
                tabs(ui, &mut 0, &[label, label]);
                notice(ui, Tone::Info, label, Some(label));
                let (rect, _) = ui.allocate_exact_size(vec2(120., 16.), egui::Sense::hover());
                hatch(ui.painter(), rect, palette(ui).hatch);
            });
        });
    }
}

#[test]
fn rail_hit_area_selects_and_exposes_a_focus_ring() {
    let ctx = test_context();
    let mut selected = 0;
    let mut pointer = Pos2::ZERO;
    for frame in 0..4 {
        let mut raw = input(vec2(820., 560.));
        if frame == 1 || frame == 2 {
            raw.events.push(egui::Event::PointerMoved(pointer));
            raw.events.push(egui::Event::PointerButton {
                pos: pointer,
                button: egui::PointerButton::Primary,
                pressed: frame == 1,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let label = crate::i18n::t("desk.sessions");
                let items = [Icon::Quota, Icon::Sessions].map(|icon| RailItem {
                    icon,
                    label,
                    badge: None,
                });
                pointer = ui.max_rect().min
                    + vec2(32., LG + 44. + ui.spacing().item_spacing.y + 44. + 6. + 22.);
                rail(ui, &items, &mut selected);
                if frame == 3 {
                    button(ui, label).request_focus();
                }
            });
        });
        if frame == 1 {
            assert_eq!(
                output.platform_output.cursor_icon,
                egui::CursorIcon::PointingHand
            );
        }
        if frame == 3 {
            let accent = Palette::from_dark(true).accent;
            assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Rect(r) if r.stroke.width==2. && r.stroke.color==accent)));
        }
    }
    assert_eq!(selected, 1);
}
#[test]
fn desktop_controls_are_shared() {
    sources(Path::new("src"), &|path, compact| {
        // components.rs owns dialog_frame and the narrow detail overlay (a modal side sheet).
        if path.ends_with("ui/components.rs") {
            return;
        }

        assert!(!compact.contains(concat!("Collapsing", "Header")), "{path}");
        for item in [
            "Window", "Modal", "Button", "ComboBox", "TextEdit", "Checkbox",
        ] {
            assert!(
                !compact.contains(&format!("egui::{item}")),
                "{}: {item}",
                path
            );
        }
        for item in [
            "collapsing",
            "checkbox",
            "button",
            "text_edit_singleline",
            "text_edit_multiline",
        ] {
            assert!(!compact.contains(&format!(".{item}(")), "{}: {item}", path);
        }
    });
}

#[test]
fn narrow_detail_rows_wrap_without_clipping_or_overlap() {
    let ctx = test_context();
    for vi in [false, true] {
        crate::i18n::TEST_VI.set(vi);
        for scale in [1., 1.5] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(280., 900.))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let label = crate::i18n::t("seven.group_hint");
            let value = "long-unbroken-value-0123456789012345678901234567890123456789";
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        key_value(ui, label, value);
                        let before = ui.cursor().top();
                        key_value(ui, crate::i18n::t("seven.reset"), "15:30");
                        assert!((28.0..=32.0).contains(&(ui.cursor().top() - before)));
                        meter_row(ui, label, Some(11.), "15:30", Some(15.));
                        meter_row(ui, label, None, "", None);
                    });
            });
            let mut rects: Vec<Rect> = vec![];
            for shape in out.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    let r = text.galley.rect.translate(text.pos.to_vec2());
                    assert!(
                        !text.galley.elided && r.left() >= -0.5 && r.right() <= 280.5,
                        "{r:?}"
                    );
                    assert!(
                        rects.iter().all(|other| !other.intersects(r.shrink(0.5))),
                        "{r:?} {rects:?}"
                    );
                    rects.push(r);
                }
            }
            assert_eq!(rects.len(), 9);
            assert!((rects[0].left() - rects[1].left()).abs() < 1.);
        }
    }
    crate::i18n::TEST_VI.set(false);
}

#[test]
fn focused_section_toggles_and_remembers_its_state() {
    let ctx = test_context();
    let frame = |key: Option<egui::Key>| {
        let mut open = false;
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.memory_mut(|m| m.request_focus(ui.next_auto_id()));
                section(ui, "test", "Title", "2", false, |_| open = true);
            });
        });
        open
    };
    assert!(!frame(None));
    assert!(frame(Some(egui::Key::Enter)));
    assert!(frame(None));
    assert!(!frame(Some(egui::Key::ArrowLeft)));
}
