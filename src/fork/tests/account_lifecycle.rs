use serde_json::{json, Value};

use crate::fork::{read_state, session::SavedReadMarker};
use crate::relay::backend::BackendEvent;

use super::{fixtures::*, ui::capture_relay};

pub(super) fn server(mxid: &str) -> Value {
    json!({
        "id": 1, "number": 1, "name": "matrix.home", "short_name": "home",
        "type": "formatted", "nicklist": false,
        "local_variables": {
            "plugin": "matrix", "name": "home", "type": "server",
            "server": "home", "nick": mxid
        }
    })
}

fn room_and_thread(mxid: &str) -> Vec<Value> {
    vec![
        live_matrix_room(7),
        matrix_thread(8),
        irc_channel(9),
        server(mxid),
    ]
}

#[test]
fn same_alias_login_cannot_recover_another_logins_room_or_thread_draft() {
    let (mut app, requests) = capture_relay(app());
    let first = "@first:example.org";
    let second = "@second:example.org";

    buffers(&mut app, "relay", room_and_thread(first));
    app.select_buffer("relay/7".into());
    app.input_text = "First login room draft".into();
    assert!(crate::fork::ui::side_panel::show_line(
        &mut app, "relay/8", "1"
    ));
    app.fork.thread.as_mut().unwrap().draft = "First login thread draft".into();

    // Replacing the server buffer under the same alias can happen before the
    // rooms themselves are relisted, so check the open composer immediately.
    event(
        &mut app,
        "relay",
        "buffer_localvar_changed",
        1,
        server(second),
    );
    assert!(
        app.input_text.is_empty(),
        "the new login sees the previous login's room draft"
    );
    assert!(crate::fork::ui::side_panel::show_line(
        &mut app, "relay/8", "1"
    ));
    assert!(app.fork.thread.as_ref().unwrap().draft.is_empty());
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());

    app.handle_event("relay", BackendEvent::Disconnected);
    app.handle_event("relay", BackendEvent::Connected);
    buffers(&mut app, "relay", room_and_thread(second));
    app.select_buffer("relay/7".into());
    assert!(app.input_text.is_empty());
    assert!(crate::fork::ui::side_panel::show_line(
        &mut app, "relay/8", "1"
    ));
    assert!(app.fork.thread.as_ref().unwrap().draft.is_empty());

    buffers(&mut app, "relay", room_and_thread(first));
    app.select_buffer("relay/7".into());
    assert_eq!(app.input_text, "First login room draft");
    assert!(crate::fork::ui::side_panel::show_line(
        &mut app, "relay/8", "1"
    ));
    assert_eq!(
        app.fork.thread.as_ref().unwrap().draft,
        "First login thread draft"
    );
}

#[test]
fn read_position_for_one_login_cannot_hide_another_logins_unread_row() {
    let mut app = app();
    buffers(&mut app, "relay", room_and_thread("@first:example.org"));
    let row = matrix_backlog_line(
        42,
        "Shared message",
        json!([
            "matrix_text",
            "matrix_id_$message:example.org",
            "matrix_sender_@alice:example.org",
            "notify_none",
            "no_highlight"
        ]),
    );
    snapshot(&mut app, "relay", 7, vec![row.clone()]);
    let buffer = app.buffer_by_id("relay/7").unwrap();
    let marker: SavedReadMarker = serde_json::from_value(json!({
        "line_id": "42", "timestamp_nanos": 1796889600000000000_i64, "event_id": "$message:example.org"
    })).unwrap();
    let name = read_state::marker_key(&app.fork.matrix, buffer).into_owned();
    app.fork.session.read_markers.insert(name, marker);
    assert_eq!(
        read_state::current_boundary(&app, app.buffer_by_id("relay/7").unwrap()),
        1
    );

    buffers(&mut app, "relay", room_and_thread("@second:example.org"));
    snapshot(&mut app, "relay", 7, vec![row]);
    assert_eq!(
        read_state::current_boundary(&app, app.buffer_by_id("relay/7").unwrap()),
        0
    );
}

#[test]
fn same_alias_change_detaches_previous_upload_and_profile_targets() {
    use crate::fork::ui::{attach::Target, profile_card};

    let (mut app, _) = capture_relay(app());
    buffers(&mut app, "relay", room_and_thread("@first:example.org"));
    app.select_buffer("relay/7".into());
    assert!(Target::capture(&app, "relay/7").is_ok());
    let chat = app.fork.matrix.chat_target("relay/7").unwrap();
    let media = app.fork.matrix.relay_target("relay/7").unwrap();
    let nick = crate::relay::models::Nick {
        name: "alice".into(),
        prefix: "@".into(),
        color_ansi: String::new(),
        away: false,
    };
    app.fork.profile_card = profile_card::from_nick(&app, Some("relay/7"), &nick, egui::Pos2::ZERO);
    assert!(app.fork.profile_card.is_some());

    event(
        &mut app,
        "relay",
        "buffer_localvar_changed",
        1,
        server("@second:example.org"),
    );
    assert!(chat.upgrade().is_none());
    assert!(media.upgrade().is_none());
    assert!(app.fork.profile_card.is_none());
    assert!(Target::capture(&app, "relay/7").is_ok());
}

#[test]
fn matrix_account_change_parks_unconfirmed_send_and_closes_old_topic() {
    use crate::fork::matrix::send::UNCONFIRMED;

    let context = egui::Context::default();
    let (mut app, batches, _) = super::ui::capture_matrix_batches(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(context.clone()),
    ));
    let a = "@first:example.org";
    let b = "@second:example.org";
    buffers(&mut app, "relay", room_and_thread(a));
    app.select_buffer("relay/7".into());
    app.input_text = "First login only".into();
    app.send_current_message();
    let batch = batches.lock().unwrap().pop().unwrap();
    let request = batch.ack.as_ref().unwrap().id.clone();
    batch.sent.send(Ok(())).unwrap();
    app.fork.room_send.as_mut().unwrap().1.expire_confirmation();
    app.update_check = false;
    let tick = |app: &mut crate::ui::app::WeeChatApp| {
        let mut frame = eframe::Frame::_new_kittest();
        context.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame);
        }).drop_without_applying_deltas();
    };
    tick(&mut app);
    assert_eq!(app.paste_error.as_deref(), Some(UNCONFIRMED));
    app.open_topic_editor("relay/7");
    assert!(app.topic_editor.is_some());

    event(&mut app, "relay", "buffer_localvar_changed", 1, server(b));
    tick(&mut app);
    assert!(app.topic_editor.is_none(), "previous login's topic dialog remained");
    assert!(app.fork.room_send.is_none());
    assert_ne!(app.paste_error.as_deref(), Some(UNCONFIRMED));
    assert!(app.input_text.is_empty());
    tick(&mut app);
    app.input_text = "Second login only".into();
    app.send_current_message();
    let second = batches.lock().unwrap().pop().unwrap();
    assert!(second.commands[0].contains("Second login only"));
    assert!(!second.commands[0].contains("First login only"));

    dispatch(&mut app, "relay", json!({"request_id": request, "code": 200}));
    tick(&mut app);
    assert_eq!(app.input_text, "Second login only");
    assert_ne!(app.paste_error.as_deref(), Some(UNCONFIRMED));
    assert!(!app.command_history.iter().any(|line| line == "First login only"));

    event(&mut app, "relay", "buffer_localvar_changed", 1, server(a));
    tick(&mut app);
    assert!(app.input_text.is_empty(), "the original login's late acknowledgement should clear its draft");
    assert!(batches.lock().unwrap().is_empty(), "account changes must never resend");
}

#[test]
fn buffer_info_reads_only_the_login_that_now_owns_the_relay_id() {
    let mut app = app();
    app.sync_read_weechat = true;
    let id = "relay/7";
    let first = server("@first:example.org");
    let mut second = server("@second:example.org");
    second["id"] = json!(2.0);
    second["number"] = json!(2);
    second["name"] = json!("matrix.work");
    second["short_name"] = json!("work");
    second["local_variables"]["name"] = json!("work");
    second["local_variables"]["server"] = json!("work");
    buffers(&mut app, "relay", vec![first, second, live_matrix_room(7)]);
    let row = |event: &str| {
        matrix_backlog_line(
            1,
            "Retained message",
            json!([
                "matrix_text",
                format!("matrix_id_${event}:example.org"),
                "matrix_sender_@alice:example.org",
                "notify_none",
                "no_highlight"
            ]),
        )
    };
    snapshot(&mut app, "relay", 7, vec![row("first")]);
    let first_key =
        read_state::marker_key(&app.fork.matrix, app.buffer_by_id(id).unwrap()).into_owned();

    let mut info = live_matrix_room(7);
    info["local_variables"]["server"] = json!("work");
    info["local_variables"]["room_id"] = json!("!other:example.org");
    info["last_read_line_id"] = json!(1.0);
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_buffer_info:7", "code": 200, "body": info}),
    );
    assert!(!app.fork.session.read_markers.contains_key(&first_key));
    assert!(app.buffer_by_id(id).unwrap().messages.is_empty());

    snapshot(&mut app, "relay", 7, vec![row("second")]);
    let key = read_state::marker_key(&app.fork.matrix, app.buffer_by_id(id).unwrap()).into_owned();
    assert!(key.ends_with("\0@second:example.org"));
    assert_eq!(
        app.fork.session.read_markers[&key].event_id.as_deref(),
        Some("$second:example.org")
    );
    assert!(!app.fork.session.read_markers.contains_key(&first_key));
}
