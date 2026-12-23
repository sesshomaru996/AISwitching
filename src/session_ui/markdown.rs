//! Render untrusted session Markdown as native text. No HTML, URL handlers or image loads.
use super::egui;
use egui::{Align, FontSelection, RichText, Ui, text::LayoutJob};
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
struct Text {
    job: LayoutJob,
    strong: bool,
    emphasis: bool,
    strike: bool,
    heading: bool,
    code: bool,
    link: Option<String>,
}

impl Text {
    fn push(&mut self, ui: &Ui, text: &str) {
        let p = crate::ui_theme::palette(ui);
        let mut run = RichText::new(text)
            .size(crate::ui_theme::BODY)
            .color(p.text);
        if self.heading {
            run = run.size(crate::ui_theme::SECTION);
        }
        if self.strong || self.heading {
            run = crate::ui_theme::semibold(run).color(p.text_strong);
        }
        if self.emphasis {
            run = run.italics();
        }
        if self.strike {
            run = run.strikethrough();
        }
        if self.code {
            run = run.monospace();
        }
        if self.link.is_some() {
            run = run.color(p.active_dot);
        }
        run.append_to(
            &mut self.job,
            ui.style(),
            FontSelection::Default,
            Align::Center,
        );
    }

    fn flush(&mut self, ui: &mut Ui) {
        if !self.job.text.is_empty() {
            ui.add(egui::Label::new(std::mem::take(&mut self.job)).wrap());
        }
    }
}

pub(super) fn show(ui: &mut Ui, markdown: &str) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut text = Text::default();
    let mut lists = Vec::new();
    let mut rows = Vec::new();
    let mut align = Vec::new();
    let mut cells = Vec::new();
    let mut header = false;
    for e in Parser::new_ext(markdown, options) {
        match e {
            Event::Start(Tag::Table(columns)) => {
                text.flush(ui);
                align = columns;
            }
            Event::Start(Tag::TableHead) => header = true,
            Event::Start(Tag::TableCell) => text.strong = header,
            Event::End(TagEnd::TableCell) => {
                cells.push(std::mem::take(&mut text.job));
                text.strong = false;
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                rows.push(std::mem::take(&mut cells));
                header = false;
            }
            Event::End(TagEnd::Table) => table(ui, &align, std::mem::take(&mut rows)),
            Event::Start(Tag::Strong) => text.strong = true,
            Event::End(TagEnd::Strong) => text.strong = header,
            Event::Start(Tag::Emphasis) => text.emphasis = true,
            Event::End(TagEnd::Emphasis) => text.emphasis = false,
            Event::Start(Tag::Strikethrough) => text.strike = true,
            Event::End(TagEnd::Strikethrough) => text.strike = false,
            Event::Start(Tag::Heading { .. }) => text.heading = true,
            Event::End(TagEnd::Heading(_)) => {
                text.heading = false;
                text.flush(ui);
            }
            Event::Start(Tag::CodeBlock(_)) => {
                text.flush(ui);
                text.code = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                text.code = false;
                egui::Frame::NONE
                    .fill(crate::ui_theme::palette(ui).panel)
                    .inner_margin(12)
                    .corner_radius(crate::ui_theme::RADIUS)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        text.flush(ui);
                    });
            }
            Event::Code(code) => {
                RichText::new(code.as_ref()).code().append_to(
                    &mut text.job,
                    ui.style(),
                    FontSelection::Default,
                    Align::Center,
                );
            }
            Event::Start(Tag::Link { dest_url, .. }) => text.link = Some(dest_url.into_string()),
            Event::End(TagEnd::Link) => {
                if let Some(url) = text.link.take() {
                    if !text.job.text.ends_with(&url) && !url.starts_with("data:") {
                        text.push(ui, &format!(" ({url})"));
                    }
                }
            }
            Event::Start(Tag::List(first)) => {
                text.flush(ui);
                lists.push(first);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                text.push(ui, &"   ".repeat(lists.len().saturating_sub(1).min(20)));
                if let Some(Some(n)) = lists.last_mut() {
                    text.push(ui, &format!("{n}. "));
                    *n = n.saturating_add(1);
                } else {
                    text.push(ui, "• ");
                }
            }
            Event::TaskListMarker(checked) => text.push(ui, if checked { "[x] " } else { "[ ] " }),
            Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::HtmlBlock) => text.flush(ui),
            Event::Rule => {
                text.flush(ui);
                ui.separator();
            }
            Event::Text(s) | Event::InlineHtml(s) | Event::Html(s) => text.push(ui, &s),
            Event::HardBreak | Event::SoftBreak => text.push(ui, "\n"),
            _ => {}
        }
    }
    text.flush(ui);
}

fn table(ui: &mut Ui, align: &[Alignment], rows: Vec<Vec<LayoutJob>>) {
    let cols = align.len().max(1);
    let width = (ui.available_width() / cols as f32 - 12.).clamp(110., 340.);
    let id = ui.next_auto_id();
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        egui::Grid::new(id.with("table"))
            .striped(true)
            .num_columns(cols)
            .max_col_width(width)
            .spacing([12., 6.])
            .show(ui, |ui| {
                for row in rows {
                    for (cell, alignment) in row.into_iter().zip(align) {
                        let align = match alignment {
                            Alignment::Right => Align::RIGHT,
                            Alignment::Center => Align::Center,
                            _ => Align::LEFT,
                        };
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 0.),
                            egui::Layout::top_down(align),
                            |ui| {
                                ui.add(egui::Label::new(cell).wrap());
                            },
                        );
                    }
                    ui.end_row();
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_grid_separates_cells_preserving_text_and_fences() {
        let ctx = crate::ui_theme::test_context();
        let markdown = "| **Account** | Value |\n| --- | ---: |\n| A\\|B | `5%` |\n\n```\n| plain | text |\n```";
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(ui, markdown));
        });
        let find = |name: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().trim() == name => Some(t.pos),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert!(find("Account").x < find("Value").x);
        assert!(find("A|B").y > find("Account").y);
        assert!(find("A|B").x < find("5%").x);
        assert!(find("| plain | text |").y > find("A|B").y);
    }

    #[test]
    fn wide_grid_scrolls_inside_narrow_conversation() {
        let ctx = crate::ui_theme::test_context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(300., 400.),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let bounds = ui.max_rect();
                show(ui, "| One | Two | Three | Four |\n| --- | :---: | ---: | --- |\n| X | | 25 | Supercalifragilisticexpialidocious |");
                assert!(ui.min_rect().right() <= bounds.right() + 1.);
            });
        });
    }
}
