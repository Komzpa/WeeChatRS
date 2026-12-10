use super::*;
use crate::fork::tests::{
    fixtures::{app, buffers, dispatch, irc_channel},
    ui::capture_relay,
};

fn client() -> (WeeChatClient, mpsc::UnboundedReceiver<ClientCommand>) {
    let (tx, _) = mpsc::unbounded_channel();
    let mut client = WeeChatClient::new(
        WeeChatConfig {
            host: "localhost".into(),
            port: 9001,
            password: String::new(),
            use_ssl: false,
            accept_invalid_certs: false,
            tunnel_port: None,
            auto_reconnect: true,
            totp: None,
        },
        tx,
        EguiContext::default(),
    );
    let (tx, requests) = mpsc::unbounded_channel();
    client.cmd_tx = tx;
    client.connected.store(true, Ordering::Relaxed);
    (client, requests)
}

fn frame(request: ClientCommand, socket: u64) -> Option<serde_json::Value> {
    let ClientCommand::Text(request) = request else {
        panic!("expected a JSON relay request");
    };
    request
        .for_socket(socket)
        .map(|text| serde_json::from_str(&text).unwrap())
}

#[tokio::test]
async fn irc_relay_composer_preserves_draft_until_the_new_socket_map_arrives() {
    let (mut app, _) = capture_relay(app());
    let (client, mut requests) = client();
    let session = client.input_session.clone();
    let first = session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(first));
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    app.selected_buffer_id = Some("relay/7".into());
    while requests.try_recv().is_ok() {}

    let second = session.open();
    app.input_text = "only for the displayed channel".into();
    app.send_current_message();
    assert_eq!(app.input_text, "only for the displayed channel");
    assert!(app.paste_error.is_some());
    assert!(requests.try_recv().is_err());
    assert!(app.buffer_by_id("relay/7").unwrap().messages.is_empty());

    app.handle_event("relay", BackendEvent::Connected);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(second));
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    app.selected_buffer_id = Some("relay/7".into());
    while requests.try_recv().is_ok() {}
    app.send_current_message();
    assert_eq!(app.input_text, "only for the displayed channel");
    let ClientCommand::MatrixInput(batch) = requests.try_recv().unwrap() else {
        panic!("the composer must queue a correlated relay input");
    };
    let mut sink = futures_util::sink::unfold(Vec::new(), |mut frames: Vec<Message>, frame| {
        frames.push(frame);
        std::future::ready(Ok(frames))
    });
    let request = batch.ack.as_ref().unwrap().id.clone();
    batch.write(second, &mut sink).await.unwrap();
    dispatch(&mut app, "relay", json!({"request_id": request, "code": 200}));
    crate::fork::ui::frame_tick(&mut app, &EguiContext::default());
    assert!(app.input_text.is_empty());

    app.input_text = "raced with reconnect".into();
    app.send_current_message();
    let ClientCommand::MatrixInput(batch) = requests.try_recv().unwrap() else {
        panic!("expected correlated input before reconnect");
    };
    let third = session.open();
    let mut written = Vec::new();
    {
        let mut sink = futures_util::sink::unfold(&mut written, |frames: &mut Vec<Message>, frame| {
            frames.push(frame);
            std::future::ready(Ok(frames))
        });
        batch.write(third, &mut sink).await.unwrap();
    }
    assert!(written.is_empty());
    crate::fork::ui::frame_tick(&mut app, &EguiContext::default());
    assert_eq!(app.input_text, "raced with reconnect");
    assert!(app.paste_error.as_deref().unwrap().contains("reconnected"));
}

#[test]
fn refused_irc_relay_send_leaves_no_echo_or_query_follow() {
    let (mut app, _) = capture_relay(app());
    let (client, requests) = client();
    let generation = client.input_session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(generation));
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    app.select_buffer("relay/7".into());

    // The connection still reports Connected after the command receiver closes.
    drop(requests);
    for draft in ["not sent", "/query Alice"] {
        app.input_text = draft.into();
        app.send_current_message();
        assert_eq!(app.input_text, draft);
        assert!(app.paste_error.is_some());
        assert!(app.buffer_by_id("relay/7").unwrap().messages.is_empty());
        assert!(app.fork.pending_query.is_none());
        assert!(app.pending_buffer_switch.is_none());
    }
}

#[test]
fn buffer_requests_keep_the_gui_generation_across_reconnect() {
    let (client, mut requests) = client();
    let first = client.input_session.open();
    client.observe_relay_map(first);
    client.send_message("7", "queued before reconnect");

    let second = client.input_session.open();
    client.send_message("7", "queued before GUI observed reconnect");
    client.mark_read("7");
    client.fetch_tagged_lines("7", 40, "page");
    client.complete("7", "/jo", 3, "completion");
    client.fetch_nicks("7");
    client.refresh_buffer("7");
    client.send_typing("7", crate::relay::backend::TypingState::Active);
    client.poll_hotlist();

    for _ in 0..8 {
        assert_eq!(frame(requests.try_recv().unwrap(), second), None);
    }
    assert_eq!(
        frame(requests.try_recv().unwrap(), second),
        Some(json!({"request": "GET /api/hotlist", "request_id": "_hotlist_poll"}))
    );
    assert!(requests.try_recv().is_err());
}


#[test]
fn irc_relay_composer_preserves_an_oversized_draft() {
    let (mut app, requests) = capture_relay(app());
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    let oversized = "\"".repeat(4 * 1024 * 1024);
    app.input_text.clone_from(&oversized);
    app.send_current_message();
    assert_eq!(app.input_text.len(), oversized.len());
    assert!(app.paste_error.as_deref().unwrap().contains("8 MiB"));
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn weechat_relay_receives_verbatim_alias_commands_for_matrix_and_irc() {
    use crate::fork::tests::fixtures::live_matrix_room;

    let ctx = EguiContext::default();
    let (mut app, _) = capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    let (client, mut requests) = client();
    let generation = client.input_session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(generation));
    buffers(&mut app, "relay", vec![live_matrix_room(5), irc_channel(7)]);
    app.aliases.insert("notice-me".into(), "/notice local-client-alias".into());
    for id in [5, 7] {
        app.select_buffer(format!("relay/{id}"));
        while requests.try_recv().is_ok() {}
        app.input_text = "/NoTiCe-Me  message".into();
        app.send_current_message();

        let ClientCommand::MatrixInput(batch) = requests.try_recv().unwrap() else {
            panic!("expected the original relay command");
        };
        assert_eq!(batch.buffer_id, id);
        assert_eq!(batch.commands, ["/NoTiCe-Me  message"]);
        let request = batch.ack.unwrap().id.clone();
        batch.sent.send(Ok(())).unwrap();
        dispatch(&mut app, "relay", json!({"request_id": request, "code": 200}));
        ctx.run_ui(Default::default(), |_| crate::fork::ui::frame_tick(&mut app, &ctx))
            .drop_without_applying_deltas();
        assert!(app.input_text.is_empty());
    }
}

#[tokio::test]
async fn written_matrix_send_survives_disconnect_and_resolves_on_exact_own_echo() {
    use crate::fork::tests::fixtures::{event, line, live_matrix_room, matrix_thread};
    let context = EguiContext::default();
    let (mut app, _) = capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(context.clone()),
    ));
    let (client, mut requests) = client();
    let session = client.input_session.clone();
    let first = session.open();
    app.connections[0].client = Box::new(client);
    let server = json!({"id": 1.0, "number": 1, "name": "matrix.home", "short_name": "home",
        "local_variables": {"plugin": "matrix", "name": "home", "type": "server",
            "nick": "@mine:example.org", "server": "home"}});
    let fixture = || vec![server.clone(), live_matrix_room(5), matrix_thread(6)];
    app.handle_event("relay", BackendEvent::_WeeChatSocket(first));
    buffers(&mut app, "relay", fixture());
    app.select_buffer("relay/5".into());
    while requests.try_recv().is_ok() {}
    app.input_text = "one message".into();
    app.send_current_message();
    let ClientCommand::MatrixInput(batch) = requests.try_recv().unwrap() else { panic!("expected input") };
    let mut sink = futures_util::sink::unfold((), |(), _: Message| std::future::ready(Ok(())));
    batch.write(first, &mut sink).await.unwrap();

    app.handle_event("relay", BackendEvent::Connected);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(session.open()));
    buffers(&mut app, "relay", fixture());
    app.select_buffer("relay/5".into());
    let tick = |app: &mut crate::ui::app::WeeChatApp| {
        context.run_ui(Default::default(), |_| crate::fork::ui::frame_tick(app, &context)).drop_without_applying_deltas();
    };
    tick(&mut app);
    assert_eq!(app.input_text, "one message");
    assert!(app.paste_error.as_deref().unwrap().contains("possibly sent"));
    while requests.try_recv().is_ok() {}
    tick(&mut app);
    assert!(requests.try_recv().is_err(), "no automatic retry");

    for (buffer, sender, id) in [(6, "@mine:example.org", 20), (5, "@other:example.org", 21), (5, "@mine:example.org", 22)] {
        let mut row = line(id, "one message", json!(["matrix_text", format!("matrix_id_$echo{id}"), format!("matrix_sender_{sender}"), "self_msg", "notify_none", "no_highlight"]));
        row["date"] = json!(chrono::Utc::now().to_rfc3339());
        row["date_printed"] = row["date"].clone();
        row["notify_level"] = json!(-1);
        event(&mut app, "relay", "buffer_line_added", buffer, row);
        tick(&mut app);
        assert_eq!(app.input_text, if id == 22 { "" } else { "one message" });
    }
}

#[tokio::test]
async fn late_success_confirms_an_unconfirmed_room_draft() {
    use crate::fork::tests::fixtures::live_matrix_room;
    let context = EguiContext::default();
    let (mut app, _) = capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(context.clone()),
    ));
    let (client, mut requests) = client();
    let generation = client.input_session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(generation));
    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    while requests.try_recv().is_ok() {}
    app.input_text = "late reply from relay".into();
    app.send_current_message();
    let ClientCommand::MatrixInput(batch) = requests.try_recv().unwrap() else {
        panic!("expected input");
    };
    let request_id = batch.ack.as_ref().unwrap().id.clone();
    let mut sink = futures_util::sink::unfold((), |(), _: Message| std::future::ready(Ok(())));
    batch.write(generation, &mut sink).await.unwrap();
    app.fork.room_send.as_mut().unwrap().1.expire_confirmation();
    let tick = |app: &mut crate::ui::app::WeeChatApp| {
        context.run_ui(Default::default(), |_| crate::fork::ui::frame_tick(app, &context))
            .drop_without_applying_deltas();
    };
    tick(&mut app);
    assert_eq!(app.input_text, "late reply from relay");
    assert!(app.paste_error.as_deref().unwrap().contains("possibly sent"));
    assert!(requests.try_recv().is_err());
    dispatch(&mut app, "relay", json!({"request_id": request_id, "code": 200}));
    tick(&mut app);
    assert!(app.input_text.is_empty());
    assert!(app.paste_error.is_none());
}

#[test]
fn malformed_buffer_lists_recover_on_the_third_reply_without_crossing_sockets() {
    let (mut app, _) = capture_relay(app());
    let (client, mut requests) = client();
    let session = client.input_session.clone();
    let first = session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(first));

    let malformed = |app: &mut crate::ui::app::WeeChatApp, generation| {
        let mut response: WeeChatResponse = serde_json::from_value(json!({
            "request_id": "_list_buffers", "code": 200,
            "body": [irc_channel(7), {"name": "invalid entry"}],
        })).unwrap();
        response.socket_generation = Some(generation);
        app.process_response("relay", response);
    };

    malformed(&mut app, first);
    assert!(app.buffers.is_empty());
    let early = std::time::Instant::now();
    crate::fork::ui::frame_tick(&mut app, &EguiContext::default());
    assert!(requests.try_recv().is_err());

    let second = session.open();
    crate::fork::matrix::relay::retry_buffer_lists(
        &mut app, &EguiContext::default(), early + Duration::from_secs(1),
    );
    assert!(requests.try_recv().is_err());

    app.handle_event("relay", BackendEvent::_WeeChatSocket(second));
    for delay in [1, 2] {
        let now = std::time::Instant::now();
        malformed(&mut app, second);
        assert!(app.buffers.is_empty());
        let ctx = EguiContext::default();
        crate::fork::matrix::relay::retry_buffer_lists(
            &mut app, &ctx, now + Duration::from_millis(delay * 1000 - 1),
        );
        assert!(requests.try_recv().is_err());
        crate::fork::matrix::relay::retry_buffer_lists(
            &mut app, &ctx, std::time::Instant::now() + Duration::from_secs(delay),
        );
        let request = requests.try_recv().expect("refetch the rejected list");
        assert_eq!(frame(request, second), Some(json!({
            "request": "GET /api/buffers", "request_id": "_list_buffers",
        })));
    }
    malformed(&mut app, second);
    assert_eq!(app.buffers.len(), 1);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().plugin, "irc");
    assert!(app.connections[0].connection_log.iter().any(|line| line.contains("upstream parser")));
    assert!(app.connections[0].connection_log.iter().all(|line| !line.contains("invalid entry")));

    malformed(&mut app, second);
    assert!(app.connections[0].connection_log.back().unwrap().contains("retry in 1 s"));
}

#[test]
fn large_matrix_space_fetch_keeps_every_child_with_a_stale_title() {
    use crate::fork::tests::{fixtures::*, shell_layout::space_view};
    use crate::ui::app::{WeeChatApp, INITIAL_LINES, MAX_STORED_LINES};

    let ctx = EguiContext::default();
    let (mut app, _) = capture_relay(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    let (client, mut requests) = client();
    let socket = client.input_session.open();
    app.connections[0].client = Box::new(client);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(socket));
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.available_fonts.clear();

    let count = 700;
    let title = |children| format!(
        "Space rooms: showing {children} of {children}. Type to filter; press Enter on a number or unique name to open/join."
    );
    let mut space = live_matrix_room(7);
    space["short_name"] = json!("!space:example.org");
    space["local_variables"]["room_id"] = json!("!space:example.org");
    space["local_variables"]["alias"] = json!("");
    space["nicklist"] = json!(false);
    space["title"] = json!(title(5));
    let mut irc = irc_channel(9);
    irc["title"] = space["title"].clone();
    buffers(&mut app, "relay", vec![irc, space.clone()]);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().topic, title(5));
    app.select_buffer("relay/7".into());

    let selection = |requests: &mut mpsc::UnboundedReceiver<ClientCommand>, id| {
        let tag = format!("_buffer_lines:{id}");
        std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|command| frame(command, socket))
            .find(|request| request["request_id"] == tag)
            .expect("selection must request lines on the mapped socket")
    };
    let request = selection(&mut requests, 7);
    space["title"] = json!(title(count));
    event(&mut app, "relay", "buffer_title_changed", 7, space);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().topic, title(count));

    let path = request["request"].as_str().unwrap();
    let (_, query) = path.split_once("?lines=").unwrap();
    let limit: i64 = query.split('&').next().unwrap().parse().unwrap();
    let range = if limit < 0 {
        (count + limit + 1).max(1)..=count
    } else {
        1..=limit.min(count)
    };
    let rows = range
        .map(|i| {
            let mut row = line(
                i,
                &format!("{i:>3}  [open room] Child {i}  !child{i}:example.org"),
                json!([]),
            );
            row["prefix"] = json!("");
            row["notify_level"] = json!(0);
            row
        })
        .collect();
    snapshot(&mut app, "relay", 7, rows);
    space_view(&ctx, &mut app, count);
    assert_eq!(
        path,
        format!("GET /api/buffers/7/lines?lines={MAX_STORED_LINES}&filtered=between")
    );

    app.select_buffer("relay/9".into());
    let request = selection(&mut requests, 9);
    assert_eq!(
        request["request"],
        format!("GET /api/buffers/9/lines?lines=-{INITIAL_LINES}&filtered=between")
    );
}
