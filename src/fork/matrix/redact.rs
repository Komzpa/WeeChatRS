use std::sync::Weak;

use egui::{Context, Ui};
use tokio::sync::oneshot::error::TryRecvError;

use crate::{fork::ui::row::MenuTarget, ui::app::WeeChatApp};

use super::{
    keys::EventKey,
    meta::{valid_event_id, ReplyKind},
    upload::{InputReceipt, RelayBatch},
};

struct Target {
    event: EventKey,
    buffer_id: String,
    line_id: String,
    label: String,
    session: u64,
    guard: Weak<()>,
}

#[derive(Default)]
pub struct State {
    dialog: Option<Target>,
    sending: Option<InputReceipt>,
    error: Option<String>,
}

fn command(event_id: &str) -> Option<String> {
    (valid_event_id(event_id) && !event_id.contains(['"', '\'', '\\']))
        .then(|| format!("/redact {event_id}"))
}

fn eligible(app: &WeeChatApp, buffer_id: &str, line_id: &str, event: &EventKey) -> bool {
    let matrix = &app.fork.matrix;
    let Some(line) = matrix.line(buffer_id, line_id) else {
        return false;
    };
    if line.redacted
        || line
            .reply
            .as_ref()
            .is_some_and(|reply| matches!(reply.kind, ReplyKind::Header | ReplyKind::Quote))
        || matrix.event_key(buffer_id, line_id).as_ref() != Some(event)
    {
        return false;
    }
    match (
        line.sender.as_deref(),
        matrix.own_mxid(&event.conn, &event.account),
    ) {
        (Some(sender), Some(own)) => sender == own,
        _ => line.self_msg,
    }
}

fn capture(app: &WeeChatApp, row: &MenuTarget) -> Option<Target> {
    let event = row.event.as_ref()?;
    command(&event.event_id)?;
    if !eligible(app, &row.buffer_id, &row.line_id, event) {
        return None;
    }
    let buffer = app.buffer_by_id(&row.buffer_id)?;
    let (client, _) = app.client_for_buffer(&row.buffer_id)?;
    Some(Target {
        event: event.clone(),
        buffer_id: row.buffer_id.clone(),
        line_id: row.line_id.clone(),
        label: buffer.full_name.clone(),
        session: client.matrix_input_session()?,
        guard: app.fork.matrix.relay_target(&row.buffer_id)?,
    })
}

pub fn menu_item(app: &mut WeeChatApp, ui: &mut Ui) -> bool {
    let target = app.fork.row_menu.as_ref().and_then(|row| capture(app, row));
    show_item(app, ui, target, true)
}

pub fn pane_menu(app: &mut WeeChatApp, response: &egui::Response, row: &MenuTarget) {
    let Some(target) = capture(app, row) else { return };
    response.container_context_menu(|ui| {
        if show_item(app, ui, Some(target), false) {
            ui.close();
        }
    });
}

fn show_item(app: &mut WeeChatApp, ui: &mut Ui, target: Option<Target>, separator: bool) -> bool {
    let Some(target) = target else { return false };
    if separator {
        ui.separator();
    }
    if ui
        .add_enabled(
            app.fork.redaction.sending.is_none(),
            egui::Button::new("Delete message…"),
        )
        .clicked()
    {
        app.fork.redaction.dialog = Some(target);
        true
    } else {
        false
    }
}

fn confirm(app: &mut WeeChatApp) -> Result<(), String> {
    let Some(target) = app.fork.redaction.dialog.take() else {
        return Ok(());
    };
    let invalid = "The Matrix message or its connection changed.";
    if target.guard.strong_count() == 0
        || !eligible(app, &target.buffer_id, &target.line_id, &target.event)
    {
        return Err(invalid.into());
    }
    let (client, raw_id) = app.client_for_buffer(&target.buffer_id).ok_or(invalid)?;
    if client.matrix_input_session() != Some(target.session) {
        return Err(invalid.into());
    }
    let buffer_id = raw_id.parse::<i64>().map_err(|_| invalid)?;
    let command =
        command(&target.event.event_id).ok_or("The message has no exact Matrix event ID.")?;
    let (batch, rx) = RelayBatch::input(target.session, buffer_id, target.guard, command);
    if !client.queue_matrix_input(batch) {
        return Err("The relay disconnected before the delete request was queued.".into());
    }
    app.fork.redaction.sending = Some(rx);
    Ok(())
}

pub fn tick(app: &mut WeeChatApp, ctx: &Context) {
    if let Some(rx) = &mut app.fork.redaction.sending {
        match rx.try_recv() {
            Ok(result) => {
                app.fork.redaction.sending = None;
                app.fork.redaction.error = result.err().map(|error| error.to_string());
            }
            Err(TryRecvError::Closed) => {
                app.fork.redaction.sending = None;
                app.fork.redaction.error =
                    Some("The relay disconnected while sending the delete request.".into());
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(500))
            }
        }
    }
    if let Some(target) = &app.fork.redaction.dialog {
        let response =
            egui::Modal::new(egui::Id::unique("confirm-matrix-delete")).show(ctx, |ui| {
                ui.heading("Delete this Matrix message?");
                ui.label(format!(
                    "WeeChat will ask Matrix to delete the message in {}.",
                    target.label
                ));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        ui.close();
                    }
                    ui.button("Delete").clicked()
                })
                .inner
            });
        if response.inner {
            if let Err(reason) = confirm(app) {
                app.fork.redaction.error = Some(reason);
            }
        } else if response.should_close() {
            app.fork.redaction.dialog = None;
        }
    }
    if let Some(reason) = app.fork.redaction.error.clone() {
        egui::Window::new("Delete message failed")
            .id(egui::Id::unique("matrix-delete-error"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(reason);
                if ui.button("Dismiss").clicked() {
                    app.fork.redaction.error = None;
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::fork::{
        matrix::media::image_mxc,
        tests::fixtures,
        ui::{attach::tests::Harness, row},
    };

    fn capture_row(app: &mut WeeChatApp, buffer_id: &str) -> Option<Target> {
        let line = app.buffer_by_id(buffer_id).unwrap().messages[0].clone();
        row::capture_menu(app, Some(buffer_id), &line);
        app.fork.row_menu.as_ref().and_then(|row| capture(app, row))
    }

    fn snapshot_media(app: &mut WeeChatApp, buffer: i64, sender: &str) {
        let mut tags = fixtures::media_tags("mxc://example.org/image")
            .as_array()
            .unwrap()
            .clone();
        tags.extend([
            json!(format!("matrix_sender_{sender}")),
            json!("notify_none"),
            json!("no_highlight"),
        ]);
        let mut line = fixtures::line(1, "attached photo", json!(tags));
        line["notify_level"] = json!(-1);
        fixtures::snapshot(app, "relay", buffer, vec![line]);
    }

    #[test]
    fn delete_message_uses_only_an_exact_matrix_event_id() {
        assert_eq!(
            command("$event:example.org").as_deref(),
            Some("/redact $event:example.org")
        );
        for invalid in [
            "latest",
            "1",
            "$",
            "$event:example.org reason",
            "$broken\"id:example.org",
        ] {
            assert_eq!(command(invalid), None);
        }
        let mut harness = Harness::new();
        for (buffer, sender) in [
            (9, "@me:example.org"),
            (7, "@other:example.org"),
            (10, "@me:example.org"),
        ] {
            snapshot_media(&mut harness.app, buffer, sender);
        }
        assert!(capture_row(&mut harness.app, "relay/7").is_none());
        assert!(capture_row(&mut harness.app, "relay/10").is_none());
        harness.app.fork.redaction.dialog = capture_row(&mut harness.app, "relay/9");
        assert!(harness.app.fork.redaction.dialog.is_some());
        assert!(harness.batches.lock().unwrap().is_empty());
        harness.app.selected_buffer_id = Some("relay/7".into());
        confirm(&mut harness.app).unwrap();
        confirm(&mut harness.app).unwrap();
        let batches = harness.batches.lock().unwrap();
        let [batch] = batches.as_slice() else {
            panic!("expected one delete request after confirmation")
        };
        assert_eq!(batch.session, 5);
        assert_eq!(batch.buffer_id, 9);
        assert_eq!(batch.commands, ["/redact $image:example.org"]);
    }

    #[test]
    fn delete_waits_for_relay_redaction_and_preserves_plugin_errors() {
        let mut harness = Harness::new();
        snapshot_media(&mut harness.app, 7, "@me:example.org");
        harness.app.fork.redaction.dialog = capture_row(&mut harness.app, "relay/7");
        assert!(harness.app.fork.redaction.dialog.is_some());
        confirm(&mut harness.app).unwrap();

        let meta = |app: &WeeChatApp| {
            app.fork
                .matrix
                .line("relay/7", "1")
                .and_then(image_mxc)
                .is_some()
        };
        assert!(meta(&harness.app));
        let error = "Failed to redact $image:example.org: Forbidden";
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            fixtures::line(2, error, json!([])),
        );
        assert!(meta(&harness.app));
        let mut tags = fixtures::media_tags("mxc://example.org/image")
            .as_array()
            .unwrap()
            .clone();
        tags.extend([json!("matrix_redacted"), json!("self_msg")]);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_data_changed",
            7,
            json!({"id": 1.0, "message": "<Message redacted>", "tags": tags}),
        );
        assert!(!meta(&harness.app));
        assert!(capture_row(&mut harness.app, "relay/7").is_none());
        let lines = &harness.app.buffer_by_id("relay/7").unwrap().messages;
        assert_eq!(lines[0].plain_message, "<Message redacted>");
        assert_eq!(lines[1].plain_message, error);
    }

    #[test]
    fn delete_cannot_retarget_a_replaced_row() {
        let mut harness = Harness::new();
        snapshot_media(&mut harness.app, 7, "@me:example.org");
        harness.app.fork.redaction.dialog = capture_row(&mut harness.app, "relay/7");
        assert!(harness.app.fork.redaction.dialog.is_some());
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_data_changed",
            7,
            json!({"id": 1, "message": "a different message", "tags": ["matrix_id_$other", "self_msg"]}),
        );
        assert!(confirm(&mut harness.app).is_err());
        assert!(harness.batches.lock().unwrap().is_empty());
    }
}
