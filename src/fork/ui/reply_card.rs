use crate::fork::matrix::replies::ReplyTarget;
use crate::ui::app::WeeChatApp;

pub fn menu_item(app: &mut WeeChatApp, ui: &mut egui::Ui) -> bool {
    if app.fork.reply.as_ref().is_some_and(ReplyTarget::is_sending) {
        return false;
    }
    let reply = app
        .fork
        .row_menu
        .as_ref()
        .and_then(|row| ReplyTarget::from_row(app, row));
    if let Some(reply) = reply {
        if ui.button("Reply").clicked() {
            app.fork.reply = Some(reply);
            app.focus_input = true;
            return true;
        }
    }
    false
}

pub fn composer_strip(app: &mut WeeChatApp, ui: &mut egui::Ui) {
    let Some(reply) = &app.fork.reply else { return };
    if let Some(reason) = reply.reason(app) {
        ui.weak(reason);
    }
    let cancel = ui
        .horizontal(|ui| {
            let cancel = ui
                .add_enabled(!reply.is_sending(), egui::Button::new("Cancel reply"))
                .clicked();
            let title = if reply.sender.is_empty() {
                "Replying".into()
            } else {
                format!("Replying to {}", reply.sender)
            };
            ui.label(egui::RichText::new(title).strong());
            ui.add(egui::Label::new(&reply.preview).truncate());
            cancel
        })
        .inner;
    if cancel {
        app.fork.reply = None;
        app.focus_input = true;
    }
}

pub fn show(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    reply: &crate::fork::matrix::replies::ProjectedReply,
) -> egui::Response {
    let title = buffer_id
        .or(app.selected_buffer_id.as_deref())
        .and_then(|id| {
            let target = reply.target_event.as_deref()?;
            let parent = app.fork.matrix.parent_room(id).map(|(room, _)| room);
            [Some(id), parent].into_iter().flatten().find_map(|scope| {
                let line = quoted_line(app, scope, target, false)?;
                let identity = crate::fork::matrix::identity::sender(&app.fork.matrix, scope, line)?;
                Some(format!("Reply to {}", identity.label()))
            })
        })
        .unwrap_or_else(|| reply.title.clone());
    egui::Frame::group(ui.style())
        .show(ui, |ui| {
            let heading = egui::RichText::new(&title).small().strong();
            let layout = if app.emoji_rendering && super::text::possibly_emoji(&title) {
                let job = egui::WidgetText::from(heading.clone()).into_layout_job(
                    ui.style(),
                    egui::FontSelection::Default,
                    egui::Align::Min,
                );
                super::text::layout_name(ui, &job, ui.available_width(), true)
            } else {
                None
            };
            if let Some(layout) = layout {
                layout.show(ui, app, &title);
            } else {
                ui.label(heading);
            }
            for text in &reply.quotes {
                ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap());
            }
        })
        .response
}

/// Resolve a visible row for the quoted event in this timeline.
pub fn jump_target(
    app: &WeeChatApp,
    buffer_id: &str,
    card: &crate::fork::matrix::replies::ProjectedReply,
) -> Option<String> {
    let target = card.target_event.as_deref()?;
    Some(quoted_line(app, buffer_id, target, true)?.id.clone())
}

fn quoted_line<'a>(
    app: &'a WeeChatApp,
    buffer_id: &str,
    target: &str,
    visible_only: bool,
) -> Option<&'a crate::relay::models::Line> {
    use crate::fork::matrix::meta::ReplyKind;

    let buffer = app.buffer_by_id(buffer_id)?;
    let show_filtered =
        !app.fork.matrix.buffer(buffer_id)?.is_thread() && app.shows_filtered(buffer_id);
    buffer.messages.iter().find(|line| {
        if visible_only && !line.displayed && !show_filtered {
            return false;
        }
        app.fork.matrix.line(buffer_id, &line.id).is_some_and(|meta| {
            meta.event_id.as_deref() == Some(target)
                && !meta.reply.as_ref().is_some_and(|reply| {
                    matches!(reply.kind, ReplyKind::Header | ReplyKind::Quote)
                })
        })
    })
}

pub fn jump_clicked(ui: &egui::Ui, response: egui::Response) -> bool {
    let button = ui
        .interact(
            response.rect,
            response.id.with("reply-jump"),
            egui::Sense::click(),
        )
        .on_hover_text("Jump to the replied message")
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    button.clicked() || super::link_click::primary_hit(&button)
}
