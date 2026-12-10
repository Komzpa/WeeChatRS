use egui::{Context, Id, Response};
#[cfg(test)]
use egui::OpenUrl;

/// The parent chat row owns click sensing for its context menu. Use the
/// label's clipped rectangle to recover a primary click on this child.
pub fn primary_hit(response: &Response) -> bool {
    let ctx = &response.ctx;
    let click_at = ctx.input(|i| {
        i.pointer
            .interact_pos()
            .filter(|p| i.pointer.primary_clicked() && response.interact_rect.contains(*p))
    });
    click_at.is_some_and(|p| ctx.layer_id_at(p) == Some(response.layer_id))
}

/// Lay out the same egui label and retain the geometry of each rendered line.
pub fn layout(ui: &mut egui::Ui, label: egui::Label) -> (Response, Vec<egui::Rect>) {
    let (origin, galley, response) = label.layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
    });
    let rows = galley
        .rows
        .iter()
        .map(|row| {
            row.rect_without_leading_space()
                .translate(origin.to_vec2())
                .intersect(ui.clip_rect())
        })
        .collect();
    if ui.is_rect_visible(response.rect) {
        let color = ui.visuals().text_color();
        let mut shape = egui::epaint::TextShape::new(origin, galley.clone(), color);
        if response.has_focus() || response.highlighted() {
            shape.underline = egui::Stroke::new(1.0, color);
        }
        if ui.style().interaction.selectable_labels {
            egui::text_selection::LabelSelectionState::label_text_selection(
                ui,
                &response,
                origin,
                galley,
                color,
                shape.underline,
            );
        } else {
            ui.painter().add(shape);
        }
    }
    (response, rows)
}

pub fn claim(response: &Response, click: Option<egui::Pos2>, rows: &[egui::Rect]) -> bool {
    let ctx = &response.ctx;
    click.is_some_and(|point| {
        ctx.layer_id_at(point) == Some(response.layer_id)
            && rows.iter().any(|rect| rect.contains(point))
    }) && claim_frame(ctx)
}

pub(crate) fn claim_frame(ctx: &Context) -> bool {
    let id = Id::unique(("chat-link-open", ctx.viewport_id()));
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|data| {
        if data.get_temp::<u64>(id) == Some(frame) {
            return false;
        }
        data.insert_temp(id, frame);
        true
    })
}

#[cfg(test)]
pub fn open_once(ctx: &Context, url: &str) {
    if claim_frame(ctx) {
        ctx.open_url(OpenUrl::new_tab(url));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Sense};

    fn parsed_link(response: &Response, url: &str) {
        if primary_hit(response) {
            open_once(&response.ctx, url);
        }
    }

    const FIRST: &str = "https://example.org/first";
    const SECOND: &str = "https://example.org/second";

    fn click(pos: Pos2, pressed: bool) -> RawInput {
        RawInput {
            events: vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        }
    }

    fn opened(mut output: egui::FullOutput) -> Vec<String> {
        output.textures_delta.clear();
        output
            .platform_output
            .commands
            .into_iter()
            .filter_map(|command| match command {
                egui::OutputCommand::OpenUrl(url) => Some(url.url),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn adjacent_irc_relay_links_open_the_clicked_url_exactly_once() {
        use crate::fork::tests::fixtures;
        use serde_json::json;

        let mut app = fixtures::app();
        fixtures::buffers(&mut app, "relay", vec![fixtures::irc_channel(7)]);
        fixtures::snapshot(
            &mut app,
            "relay",
            7,
            vec![fixtures::line(
                9,
                &format!("{FIRST} {SECOND}"),
                json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
            )],
        );
        let buffer = app.buffer_by_id("relay/7").unwrap();
        assert!(app.fork.matrix.buffer(&buffer.id).is_none());
        let ctx = Context::default();
        let rects = std::cell::Cell::new([Rect::NOTHING; 2]);
        let draw = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let mut links = [Rect::NOTHING; 2];
                let mut index = 0;
                for section in &buffer.messages[0].parsed_message {
                    let response = ui.add(egui::Label::new(&section.text).sense(Sense::hover()));
                    if let Some(url) = &section.url {
                        links[index] = response.rect;
                        index += 1;
                        parsed_link(&response, url);
                    }
                }
                assert_eq!(index, links.len());
                rects.set(links);
            });
        };
        assert!(opened(ctx.run_ui(RawInput::default(), draw)).is_empty());
        for (rect, expected) in rects.get().into_iter().zip([FIRST, SECOND]) {
            let pos = rect.center();
            assert!(opened(ctx.run_ui(click(pos, true), draw)).is_empty());
            assert_eq!(opened(ctx.run_ui(click(pos, false), draw)), [expected]);
        }
    }

    #[test]
    fn wrapped_link_cannot_take_the_next_links_click() {
        let ctx = Context::default();
        let click_target = std::cell::Cell::new(None);
        let draw = |ui: &mut egui::Ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(150.0, 0.0),
                egui::Layout::left_to_right(egui::Align::TOP).with_main_wrap(true),
                |ui| {
                    ui.set_width(150.0);
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let (first, first_rows) = layout(
                        ui,
                        egui::Label::new("https://example.org/aaaaaaaaaaaaaa")
                            .sense(Sense::hover()),
                    );
                    let (second, second_rows) =
                        layout(ui, egui::Label::new("next").sense(Sense::hover()));
                    let point = second_rows[0].center();
                    assert!(first_rows.len() > 1);
                    assert!(first.rect.contains(point));
                    assert!(!first_rows.iter().any(|r| r.contains(point)));
                    click_target.set(Some(point));
                    for (response, rows, url) in
                        [(first, first_rows, FIRST), (second, second_rows, SECOND)]
                    {
                        let click = ui.input(|i| {
                            i.pointer.interact_pos().filter(|p| {
                                i.pointer.primary_clicked() && response.rect.contains(*p)
                            })
                        });
                        if claim(&response, click, &rows) {
                            ui.ctx().open_url(OpenUrl::new_tab(url));
                        }
                    }
                },
            );
        };
        assert!(opened(ctx.run_ui(RawInput::default(), draw)).is_empty());
        let point = click_target.get().unwrap();
        assert!(opened(ctx.run_ui(click(point, true), draw)).is_empty());
        assert_eq!(opened(ctx.run_ui(click(point, false), draw)), [SECOND]);
    }

    #[test]
    fn foreground_menu_blocks_the_link_underneath() {
        let ctx = Context::default();
        let point = std::cell::Cell::new(egui::Pos2::ZERO);
        let draw = |ui: &mut egui::Ui| {
            let (response, rows) = layout(ui, egui::Label::new(SECOND).sense(Sense::hover()));
            let pos = rows[0].center();
            point.set(pos);
            egui::Area::new(Id::unique("test-row-menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos - egui::vec2(14., 8.))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label("Open URL");
                    });
                });
            let click = ui.input(|input| {
                input
                    .pointer
                    .interact_pos()
                    .filter(|_| input.pointer.primary_clicked())
            });
            if claim(&response, click, &rows) {
                ui.ctx().open_url(OpenUrl::new_tab(SECOND));
            }
        };
        assert!(opened(ctx.run_ui(RawInput::default(), draw)).is_empty());
        assert!(opened(ctx.run_ui(RawInput::default(), draw)).is_empty());
        let point = point.get();
        assert!(ctx
            .layer_id_at(point)
            .is_some_and(|layer| layer.order == egui::Order::Foreground));
        assert!(opened(ctx.run_ui(click(point, true), draw)).is_empty());
        assert!(opened(ctx.run_ui(click(point, false), draw)).is_empty());
    }

    #[test]
    fn intercepted_primary_click_still_hits_child_control() {
        let ctx = Context::default();
        let pos = egui::pos2(20.0, 20.0);
        let draw = |ui: &mut egui::Ui| {
            let row = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 30.0));
            ui.interact(row, Id::unique("row"), Sense::click());
            let link = ui.interact(row, Id::unique("link"), Sense::hover());
            assert!(!link.clicked());
            parsed_link(&link, FIRST);
        };
        assert!(opened(ctx.run_ui(RawInput::default(), draw)).is_empty());
        assert!(opened(ctx.run_ui(click(pos, true), draw)).is_empty());
        assert_eq!(opened(ctx.run_ui(click(pos, false), draw)), [FIRST]);
    }

    #[test]
    fn one_pointer_click_cannot_be_retargeted_by_a_later_link() {
        let ctx = Context::default();
        let output = ctx.run_ui(RawInput::default(), |ui| {
            open_once(ui.ctx(), FIRST);
            open_once(ui.ctx(), SECOND);
        });
        assert_eq!(opened(output), [FIRST]);
        assert_eq!(
            opened(ctx.run_ui(RawInput::default(), |ui| open_once(ui.ctx(), SECOND))),
            [SECOND]
        );
    }
}
