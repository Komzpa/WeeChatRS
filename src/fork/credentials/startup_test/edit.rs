use super::*;

pub(super) fn edit(app: &mut WeeChatApp, ctx: &egui::Context, index: usize) {
    manual::begin(app, index, manual::Action::Edit, ctx);
    assert!(app.conn_show_add);
    app.open_connections(ctx);
}

async fn wait_for_login(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    listener: &TcpListener,
    password: &str,
) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while app.connections.is_empty() {
            poll(app, ctx);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        relay_login(listener, password, false).await;
    })
    .await
    .unwrap();
}

async fn wallet(entries: MockWallet) -> TestBus {
    std::thread::spawn(move || TestBus::start(entries, 0))
        .join()
        .unwrap()
}

fn ui_context() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(true);
    ctx
}

#[tokio::test]
async fn unchanged_key_after_legacy_autoconnect_has_no_wallet_calls_and_restarts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = relay_profile(&listener, true);
    let key = legacy::profile_keys(&profile)[1].clone();
    let bus = wallet(MockWallet::ready().with_entry(&key, "shared")).await;
    let provider = fake_provider(bus.address(), &profile);
    TEST_WALLET.set(Some(provider.clone()));
    let ctx = ui_context();
    let mut storage = app_storage(profile);
    let mut app = app_from_storage(&ctx, &storage);
    wait_for_login(&mut app, &ctx, &listener, "shared").await;

    let before = provider.lookups.load(Ordering::Relaxed);
    assert_eq!(before, 1);
    assert!(!app.profiles[0].save_password);
    edit(&mut app, &ctx, 0);
    assert!(app.editing_password.is_empty());
    assert!(app.editing_ssh_password.is_empty());
    assert!(app
        .fork
        .credentials
        .wallet_found
        .contains_key(&app.profiles[0].prefix()));
    draw_credentials(&mut app, &ctx, true, vec![]);
    let output = draw_credentials(&mut app, &ctx, true, vec![]);
    assert!(credential_text(&output, manual::WALLET_NOTE).is_some());
    app.editing_profile.auto_reconnect = !app.editing_profile.auto_reconnect;
    click_credentials(&mut app, &ctx, true, "Save");
    assert!(!app.conn_show_add);
    assert!(app.profiles[0].auto_reconnect);
    assert!(!app.profiles[0].save_password && !app.profiles[0].ssh_save_password);
    assert_eq!(provider.lookups.load(Ordering::Relaxed), before);
    assert_eq!(provider.writes.load(Ordering::Relaxed), 0);
    eframe::App::save(&mut app, &mut storage);
    TEST_WALLET.set(Some(fake_provider(bus.address(), &app.profiles[0])));
    drop(app);
    let mut app = app_from_storage(&ctx, &storage);
    wait_for_login(&mut app, &ctx, &listener, "shared").await;
    TEST_WALLET.set(None);
}

#[tokio::test]
async fn opting_out_preserves_shared_legacy_and_destination_keys() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = relay_profile(&listener, false);
    let profile = ConnectionProfile {
        label: "first".into(),
        save_password: true,
        ..other.clone()
    };
    let moved = ConnectionProfile {
        host: "other.invalid".into(),
        ..profile.clone()
    };
    let shared = legacy::profile_keys(&profile)[1].clone();
    let destination = legacy::profile_keys(&moved);
    let own = profile.keyring_host_key();
    let bus = wallet(
        MockWallet::ready()
            .with_entry(&shared, "shared")
            .with_entry(&own, "own")
            .with_entry(&destination[0], "destination-profile")
            .with_entry(&destination[1], "destination-endpoint"),
    )
    .await;
    let provider = fake_provider(bus.address(), &other);
    TEST_WALLET.set(Some(provider.clone()));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile));
    app.profiles.push(other);

    for (save_password, change_host) in [(false, false), (true, false), (false, true)] {
        edit(&mut app, &ctx, 0);
        if app.editing_profile.save_password != save_password {
            click_credentials(&mut app, &ctx, true, "Save password");
        }
        assert_eq!(app.editing_profile.save_password, save_password);
        assert!(app.editing_password.is_empty());
        if change_host {
            app.editing_profile.host = moved.host.clone();
        }
        click_credentials(&mut app, &ctx, true, "Save");
        assert!(!app.conn_show_add, "{:?}", app.profile_save_error);
    }

    // The two rows have the same button label. Dispatch B's Connect action.
    manual::handle_connect(&mut app, 1, manual::ConnectAction::Check, &ctx);
    wait_for_login(&mut app, &ctx, &listener, "shared").await;
    assert_eq!(app.profiles[0].host, moved.host);
    let entries = std::thread::spawn(move || {
        [
            bus.read(&own),
            bus.read(&shared),
            bus.read(&destination[0]),
            bus.read(&destination[1]),
        ]
    })
    .join()
    .unwrap();
    assert_eq!(
        entries,
        [
            Ok(None),
            Ok(Some("shared".into())),
            Ok(Some("destination-profile".into())),
            Ok(Some("destination-endpoint".into()))
        ]
    );
    TEST_WALLET.set(None);
}

#[tokio::test]
async fn failed_ssh_write_keeps_relay_credential_and_edit_open() {
    let profile = ConnectionProfile {
        label: "save-test".into(),
        save_password: true,
        ssh_save_password: true,
        ssh_host: "jump.invalid".into(),
        ..Default::default()
    };
    let relay = profile.keyring_host_key();
    let ssh = profile.ssh_keyring_key();
    let bus = wallet(
        MockWallet::ready()
            .with_entry(&relay, "old-relay")
            .with_entry(&ssh, "old-ssh")
            .refusing_password("refused"),
    )
    .await;
    TEST_WALLET.set(Some(fake_provider(bus.address(), &profile)));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile));

    for (keep_relay, relay_input) in [(false, ""), (true, "new-relay")] {
        edit(&mut app, &ctx, 0);
        app.editing_profile.save_password = keep_relay;
        app.editing_password = relay_input.into();
        app.editing_ssh_password = "refused".into();
        click_credentials(&mut app, &ctx, true, "Save");
        assert!(app.conn_show_add);
        assert!(app.profiles[0].save_password);
        assert!(app
            .profile_save_error
            .as_deref()
            .unwrap()
            .contains("writePassword returned 23"));
        click_credentials(&mut app, &ctx, true, "Cancel");
    }
    let entries = std::thread::spawn(move || [bus.read(&relay), bus.read(&ssh)])
        .join()
        .unwrap();
    assert_eq!(
        entries,
        [Ok(Some("old-relay".into())), Ok(Some("old-ssh".into()))]
    );
    TEST_WALLET.set(None);
}

#[tokio::test]
async fn another_profiles_store_notice_cannot_write_into_the_open_edit_form() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = relay_profile(&listener, true);
    TEST_WALLET.set(Some(fake_provider(
        "unix:path=/dev/null/no-wallet".into(),
        &profile,
    )));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
    wait_for_failure(&mut app, &ctx).await;
    app.profiles.push(ConnectionProfile {
        label: "other".into(),
        ..Default::default()
    });
    edit(&mut app, &ctx, 1);
    app.editing_password = "relay draft".into();
    app.editing_ssh_password = "SSH draft".into();
    click_credentials(&mut app, &ctx, false, "Enter password for this session…");
    assert!(app.fork.credentials.prompt.is_none());
    assert_eq!(app.editing_profile_idx, Some(1));
    assert_eq!(app.editing_password, "relay draft");
    assert_eq!(app.editing_ssh_password, "SSH draft");
    assert!(app
        .fork
        .credentials
        .failures
        .contains_key(&profile.prefix()));
    TEST_WALLET.set(None);
}

async fn wait_for_failure(app: &mut WeeChatApp, ctx: &egui::Context) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while app.fork.credentials.failures.is_empty() {
            poll(app, ctx);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn session_secrets_do_not_cross_a_saved_endpoint_change() {
    let original = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let next = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = relay_profile(&original, true);
    TEST_WALLET.set(Some(fake_provider(
        "unix:path=/dev/null/no-wallet".into(),
        &profile,
    )));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile));
    wait_for_failure(&mut app, &ctx).await;
    click_credentials(&mut app, &ctx, false, "Enter password for this session…");
    let prompt = app.fork.credentials.prompt.as_mut().unwrap();
    prompt.relay = "for endpoint A".into();
    prompt.ssh = "for SSH A".into();
    click_credentials(&mut app, &ctx, true, "OK");
    relay_login(&original, "for endpoint A", false).await;
    app.connections.clear();

    edit(&mut app, &ctx, 0);
    app.editing_profile.ssh_host = "different-ssh.invalid".into();
    click_credentials(&mut app, &ctx, true, "Save");
    TEST_WALLET.set(Some(fake_provider(
        "unix:path=/dev/null/no-wallet".into(),
        &app.profiles[0],
    )));
    click_credentials(&mut app, &ctx, true, "Connect");
    wait_for_failure(&mut app, &ctx).await;
    click_credentials(&mut app, &ctx, true, "Enter password for this session…");
    let prompt = app.fork.credentials.prompt.as_ref().unwrap();
    assert_eq!(prompt.relay, "for endpoint A");
    assert!(
        prompt.ssh.is_empty(),
        "SSH identity changed during the rename"
    );
    click_credentials(&mut app, &ctx, true, "Cancel");

    edit(&mut app, &ctx, 0);
    app.editing_profile.port = next.local_addr().unwrap().port().to_string();
    click_credentials(&mut app, &ctx, true, "Save");
    TEST_WALLET.set(Some(fake_provider(
        "unix:path=/dev/null/no-wallet".into(),
        &app.profiles[0],
    )));
    click_credentials(&mut app, &ctx, true, "Connect");
    wait_for_failure(&mut app, &ctx).await;
    click_credentials(&mut app, &ctx, true, "Enter password for this session…");
    let prompt = app.fork.credentials.prompt.as_ref().unwrap();
    assert!(prompt.relay.is_empty());
    assert!(prompt.ssh.is_empty());
    click_credentials(&mut app, &ctx, true, "OK");
    relay_login(&next, "", false).await;
    TEST_WALLET.set(None);
}
#[tokio::test]
async fn save_writes_the_raw_password_and_connect_uses_it_verbatim() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = ConnectionProfile { port: "1".into(), ..relay_profile(&listener, false) };
    let key = profile.keyring_host_key();
    let bus = wallet(MockWallet::ready()).await;
    TEST_WALLET.set(Some(fake_provider(bus.address(), &profile)));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile));
    let password = concat!("weechat-rs:relay:", "v1:password with spaces");

    edit(&mut app, &ctx, 0);
    app.editing_profile.port = listener.local_addr().unwrap().port().to_string();
    app.editing_profile.save_password = true;
    app.editing_password = password.into();
    click_credentials(&mut app, &ctx, true, "Save");
    assert!(!app.conn_show_add, "{:?}", app.profile_save_error);
    assert_eq!(std::thread::scope(|scope| scope.spawn(|| bus.read(&key)).join().unwrap()), Ok(Some(password.into())));

    app.fork.credentials.sessions.clear();
    TEST_WALLET.set(Some(fake_provider(bus.address(), &app.profiles[0])));
    manual::handle_connect(&mut app, 0, manual::ConnectAction::Check, &ctx);
    wait_for_login(&mut app, &ctx, &listener, password).await;
    TEST_WALLET.set(None);
}

const OLD_KEY_NOTE: &str =
    "The saved password stays with the old name or address. Type it again to save it for this connection.";

#[tokio::test]
async fn only_an_own_key_hit_warns_when_the_form_key_changes() {
    for own_key in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = relay_profile(&listener, true);
        let keys = legacy::profile_keys(&profile);
        let key = if own_key { &keys[0] } else { &keys[1] };
        let bus = wallet(MockWallet::ready().with_entry(key, "saved")).await;
        TEST_WALLET.set(Some(fake_provider(bus.address(), &profile)));
        let ctx = ui_context();
        let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
        wait_for_login(&mut app, &ctx, &listener, "saved").await;

        edit(&mut app, &ctx, 0);
        draw_credentials(&mut app, &ctx, true, vec![]);
        for (label, host, port, changed_key) in [
            ("", "", "", false),
            ("renamed", "", "", true),
            ("", "other.invalid", "", true),
            ("", "", "1", false),
        ] {
            app.editing_profile = profile.clone();
            if !label.is_empty() { app.editing_profile.label = label.into(); }
            if !host.is_empty() { app.editing_profile.host = host.into(); }
            if !port.is_empty() { app.editing_profile.port = port.into(); }
            let output = draw_credentials(&mut app, &ctx, true, vec![]);
            assert_eq!(credential_text(&output, OLD_KEY_NOTE).is_some(), own_key && changed_key,
                "own key {own_key}, label {label:?}, host {host:?}, port {port:?}");
        }
    }
    TEST_WALLET.set(None);
}

#[tokio::test]
async fn rename_note_matches_save_password_opt_out() {
    const REMOVAL_NOTE: &str = "The saved password will be removed.";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = ConnectionProfile {
        save_password: true,
        ..relay_profile(&listener, true)
    };
    let key = profile.keyring_host_key();
    let bus = wallet(MockWallet::ready().with_entry(&key, "saved")).await;
    TEST_WALLET.set(Some(fake_provider(bus.address(), &profile)));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(profile));
    wait_for_login(&mut app, &ctx, &listener, "saved").await;

    edit(&mut app, &ctx, 0);
    app.editing_profile.label = "renamed".into();
    draw_credentials(&mut app, &ctx, true, vec![]);
    let output = draw_credentials(&mut app, &ctx, true, vec![]);
    assert!(credential_text(&output, OLD_KEY_NOTE).is_some());
    assert!(credential_text(&output, REMOVAL_NOTE).is_none());

    click_credentials(&mut app, &ctx, true, "Save password");
    assert!(!app.editing_profile.save_password);
    let output = draw_credentials(&mut app, &ctx, true, vec![]);
    assert!(credential_text(&output, REMOVAL_NOTE).is_some());
    assert!(credential_text(&output, OLD_KEY_NOTE).is_none());

    click_credentials(&mut app, &ctx, true, "Save");
    assert!(!app.conn_show_add, "{:?}", app.profile_save_error);
    assert_eq!(app.profiles[0].label, "renamed");
    assert_eq!(
        std::thread::spawn(move || bus.read(&key)).join().unwrap(),
        Ok(None)
    );
    TEST_WALLET.set(None);
}

async fn next_lookup(app: &mut WeeChatApp) -> CredentialEvent {
    tokio::time::timeout(Duration::from_secs(4), app.fork.credentials.rx.recv())
        .await
        .expect("lookup must reply")
        .unwrap()
}

#[tokio::test]
async fn edit_cancel_replays_the_pending_attempt_at_its_new_index() {
    let ctx = ui_context();
    let profile = ConnectionProfile {
        label: "waiting".into(),
        ..Default::default()
    };
    let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
    app.profiles.insert(0, ConnectionProfile {
        label: "earlier".into(),
        ..Default::default()
    });
    app.fork.credentials.start(&profile, &ctx, |_| Ok(Some(RelayPassword { value: "late".into(), own_key: true })));
    let reply = next_lookup(&mut app).await;
    edit(&mut app, &ctx, 1);
    app.fork.credentials.tx.send(reply).unwrap();
    poll_startup(&mut app, &ctx, |_, _, _, _| panic!("connected during Edit"));
    click_credentials(&mut app, &ctx, true, "Cancel");
    app.profiles.remove(0);
    let mut connected = 0;
    poll_startup(&mut app, &ctx, |_, target, secret, _| {
        assert_eq!(target.label, profile.label);
        assert_eq!(secret, "late");
        connected += 1;
    });
    assert_eq!(connected, 1);
}

#[tokio::test]
async fn ssh_opt_out_deletes_the_split_and_already_migrated_entries() {
    let profile = ConnectionProfile {
        label: "migrated".into(),
        ssh_enabled: true,
        ssh_host: "jump.invalid".into(),
        ssh_port: Some(2207),
        ssh_user: "operator".into(),
        ssh_auth: Some(crate::ui::ssh_tunnel::SshAuth::Password),
        ssh_save_password: true,
        ..Default::default()
    };
    let old = profile.ssh_keyring_key();
    let migrated = ssh_migration::migrated_profile(&profile).unwrap().ssh_keyring_key();
    let bus = wallet(
        MockWallet::ready()
            .with_entry(&old, "old-secret")
            .with_entry(&migrated, "moved-secret"),
    ).await;
    let ctx = ui_context();
    let mut app = crate::fork::tests::fixtures::app();
    app.profiles.push(profile.clone());
    TEST_WALLET.set(Some(fake_provider(bus.address(), &profile)));
    edit(&mut app, &ctx, 0);
    app.editing_profile.ssh_save_password = false;
    click_credentials(&mut app, &ctx, true, "Save");
    assert!(!app.conn_show_add, "{:?}", app.profile_save_error);
    assert!(!app.profiles[0].ssh_save_password);
    assert_eq!(
        std::thread::spawn(move || [bus.read(&old), bus.read(&migrated)]).join().unwrap(),
        [Ok(None), Ok(None)]
    );
    TEST_WALLET.set(None);
}

fn escape() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn native_close(app: &mut WeeChatApp, ctx: &egui::Context) {
    let mut input = egui::RawInput::default();
    input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    let mut output = ctx.run_ui(input, |ui| {
        app.show_connections_window(ui.ctx(), egui::Color32::LIGHT_BLUE, true);
    });
    output.textures_delta.clear();
}

#[tokio::test]
async fn closing_connections_cancels_edit_and_replays_lookup() {
    for native in [false, true] {
        let ctx = ui_context();
        let profile = ConnectionProfile {
            label: "waiting".into(),
            ..Default::default()
        };
        let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
        app.fork.credentials.start(&profile, &ctx, |_| Ok(Some(RelayPassword { value: "late".into(), own_key: true })));
        let reply = next_lookup(&mut app).await;
        edit(&mut app, &ctx, 0);
        app.editing_password = "throw away".into();
        app.fork.credentials.tx.send(reply).unwrap();
        poll_startup(&mut app, &ctx, |_, _, _, _| panic!("connected during Edit"));
        draw_credentials(&mut app, &ctx, true, vec![]);
        if native {
            native_close(&mut app, &ctx);
        } else {
            draw_credentials(&mut app, &ctx, true, vec![escape()]);
        }
        assert!(!app.show_connections);
        assert!(!app.conn_show_add);
        assert!(app.editing_profile_idx.is_none());
        assert!(app.editing_password.is_empty());
        assert!(manual::actions_enabled(&app));
        let mut connected = 0;
        poll_startup(&mut app, &ctx, |_, target, secret, _| {
            assert_eq!(target.label, profile.label);
            assert_eq!(secret, "late");
            connected += 1;
        });
        assert_eq!(connected, 1);
    }
}

#[test]
fn session_prompt_drafts_disappear_on_escape_native_close_and_profile_removal() {
    for event in 0..3 {
        let ctx = ui_context();
        let profile = ConnectionProfile::default();
        let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
        manual::open_prompt(&mut app, profile.clone(), 7, None, &ctx);
        app.fork.credentials.prompt.as_mut().unwrap().relay = "discard this".into();
        draw_credentials(&mut app, &ctx, true, vec![]);
        let output = draw_credentials(&mut app, &ctx, true, vec![]);
        match event {
            0 => { draw_credentials(&mut app, &ctx, true, vec![escape()]); }
            1 => native_close(&mut app, &ctx),
            _ => {
                let pos = credential_text(&output, "OK").unwrap().center();
                draw_credentials(&mut app, &ctx, true, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE,
                }]);
                app.profiles.clear();
                draw_credentials(&mut app, &ctx, true, vec![egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
        assert!(app.fork.credentials.prompt.is_none());
        assert_eq!(app.show_connections, event != 1);
        assert!(app.connections.is_empty());
        assert!(app.fork.credentials.sessions.is_empty());
    }
}

#[test]
fn embedded_password_modal_gets_escape_before_the_active_room_reply() {
    use crate::fork::{matrix::replies::ReplyTarget, tests::fixtures::*, ui::row};
    use serde_json::json;

    let ctx = ui_context();
    let profile = ConnectionProfile::default();
    let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
    app.update_check = false;
    app.emoji_rendering = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.available_fonts.clear();
    buffers(&mut app, "relay", vec![live_matrix_room(7), irc_channel(9)]);
    snapshot(&mut app, "relay", 9, vec![json!({
        "id": 11.0, "date": 1_712_003_000.0, "prefix": "alice", "message": "IRC control",
        "tags": ["irc_privmsg", "notify_message"], "notify_level": 1
    })]);
    let room = "relay/7";
    snapshot(&mut app, "relay", 7, vec![matrix_backlog_line(
        1,
        "Reply target",
        json!([
            "matrix_text", "matrix_id_$target:example.org", "matrix_sender_@alice:example.org",
            "nick_alice", "notify_none", "no_highlight",
        ]),
    )]);
    app.select_buffer(room.into());
    let target = app.buffer_by_id(room).unwrap().messages[0].clone();
    row::capture_menu(&mut app, Some(room), &target);
    app.fork.reply = ReplyTarget::from_row(&app, app.fork.row_menu.as_ref().unwrap());
    row::close_menu(&mut app);
    assert!(app.fork.reply.is_some());
    app.input_text = "reply draft".into();

    let mut window = eframe::Frame::_new_kittest();
    let frame = |app: &mut WeeChatApp, window: &mut eframe::Frame, events| {
        let mut output = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1480.0, 900.0))),
            events,
            ..Default::default()
        }, |ui| eframe::App::ui(app, ui, window));
        output.textures_delta.clear();
    };
    manual::open_prompt(&mut app, profile, 7, None, &ctx);
    frame(&mut app, &mut window, vec![]);
    frame(&mut app, &mut window, vec![]);
    assert!(app.fork.credentials.prompt.is_some());
    frame(&mut app, &mut window, vec![escape()]);
    assert!(app.fork.credentials.prompt.is_none());
    assert!(app.show_connections);
    assert!(app.fork.reply.is_some());
    assert_eq!(app.input_text, "reply draft");
    assert!(app.connections.is_empty());
    let irc = app.buffer_by_id("relay/9").unwrap();
    assert_eq!(irc.messages.len(), 1);
    assert_eq!(irc.messages[0].plain_message, "IRC control");
}

#[tokio::test]
async fn saving_a_rename_does_not_retry_an_unlock_dismissed_during_edit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let original = relay_profile(&listener, false);
    let mut renamed = original.clone();
    renamed.label = "renamed after dismissal".into();
    let bus = wallet(MockWallet::ready()).await;
    let provider = fake_provider(bus.address(), &renamed);
    TEST_WALLET.set(Some(provider.clone()));
    let ctx = ui_context();
    let mut app = app_from_storage(&ctx, &app_storage(original.clone()));
    app.fork.credentials.start_job(&original, &ctx, Purpose::ManualConnect, |_| Err("SS error: prompt dismissed".into()));
    let reply = next_lookup(&mut app).await;
    edit(&mut app, &ctx, 0);
    // This is the reply that could arrive between paint and Save.
    app.fork.credentials.tx.send(reply).unwrap();
    app.editing_profile.label.clone_from(&renamed.label);
    click_credentials(&mut app, &ctx, true, "Save");
    assert!(!app.conn_show_add, "{:?}", app.profile_save_error);
    poll_startup(&mut app, &ctx, |_, _, _, _| panic!("dismissed lookup connected"));
    assert!(app.fork.credentials.pending.is_empty());
    let notice = &app.fork.credentials.failures[&renamed.prefix()];
    assert_eq!(notice.detail.as_deref(), Some("SS error: prompt dismissed"));
    assert_eq!(provider.lookups.load(Ordering::Relaxed), 0);
    TEST_WALLET.set(None);
}
