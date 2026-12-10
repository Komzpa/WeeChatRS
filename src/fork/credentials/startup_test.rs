use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::SinkExt;
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        handshake::server::{Request, Response},
        Message,
    },
};

use super::{
    kwallet::{
        load_from_session,
        tests::{connect, MockWallet, TestBus, UnlockPrompt},
        test_delete, test_save, WalletSession,
    },
    *,
};
use crate::ui::app::{AppSettings, BackendType};

mod late_wallet;
pub(super) use late_wallet::retry_clock;

thread_local! {
    static TEST_WALLET: std::cell::RefCell<Option<Arc<Providers>>> = const { std::cell::RefCell::new(None) };
}

fn providers() -> Option<Arc<Providers>> {
    TEST_WALLET.with(|providers| providers.borrow().clone())
}

pub(super) fn desktop_is_kde() -> bool {
    providers().map_or_else(kwallet::desktop_is_kde, |provider| {
        kwallet::is_kde_desktop(Some(provider.desktop))
    })
}

fn callable_provider() -> Option<Arc<Providers>> {
    let provider = providers();
    if let Some(provider) = &provider {
        assert!(!provider.reject_store_calls.load(Ordering::Relaxed), "untouched Save called the wallet");
    }
    provider
}

pub(super) fn load_wallet<'a>(keys: &[&'a str]) -> legacy::PasswordMatch<'a> {
    callable_provider().map_or_else(|| kwallet::load_native(keys), |provider| provider.load(keys))
}

pub(super) fn save_wallet(key: &str, password: &str) -> Result<(), String> {
    callable_provider().map_or_else(|| kwallet::save_native(key, password), |provider| provider.save(key, password))
}

pub(super) fn delete_wallet_keys(keys: &[String]) -> Option<Result<(), String>> {
    callable_provider().map(|provider| test_delete(&provider.wallet, connect(provider.address.clone()), keys))
}

pub(super) fn save_profile_in_wallet(edits: &save::Edits) -> Option<Result<(), String>> {
    callable_provider().map(|provider| {
        provider.lookups.fetch_add(edits.writes.len(), Ordering::Relaxed);
        provider.writes.fetch_add(1, Ordering::Relaxed);
        super::kwallet::test_save_profile(&provider.wallet, connect(provider.address.clone()), edits)
    })
}

pub(super) fn wallet_worker(work: impl FnOnce() + Send + 'static) -> impl FnOnce() + Send + 'static {
    let provider = providers();
    move || {
        TEST_WALLET.set(provider);
        work();
    }
}

pub(super) fn startup_loader() -> impl Fn(&ConnectionProfile) -> RelayLoad + Send + Sync + 'static {
    let provider = providers();
    move |profile| {
        TEST_WALLET.set(provider.clone());
        load_profile_password(profile)
    }
}

pub(super) struct Providers {
    pub desktop: &'static str,
    address: String,
    wallet: Mutex<WalletSession>,
    lookups: AtomicUsize,
    writes: AtomicUsize,
    secret_service_calls: AtomicUsize,
    secret_service_locked: bool,
    secret_service_read_error: Option<&'static str>,
    slow_write: bool,
    reject_store_calls: AtomicBool,
    expected_keys: Vec<String>,
}

impl Providers {
    pub(super) fn load<'a>(&self, keys: &[&'a str]) -> legacy::PasswordMatch<'a> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        if keys == ["ssh:demo@"] {
            return Err("fake Secret Service read failed".into());
        }
        assert_eq!(keys, self.expected_keys);
        load_from_session(
            &self.wallet,
            connect(self.address.clone()),
            keys,
            |_| {
                self.secret_service_calls.fetch_add(1, Ordering::Relaxed);
                assert!(!self.secret_service_locked, "Secret Service is locked");
                self.secret_service_read_error.map_or(Ok(None), |error| Err(error.into()))
            },
        )
    }

    pub(super) fn save(&self, key: &str, password: &str) -> Result<(), String> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        assert!(self.slow_write);
        std::thread::sleep(Duration::from_millis(150));
        test_save(&self.wallet, connect(self.address.clone()), key, password)
    }
}

#[derive(Default)]
struct MemoryStorage(HashMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

async fn relay_login(listener: &TcpListener, password: &str, disconnect: bool) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut relay = accept_hdr_async(socket, |req: &Request, mut resp: Response| {
        assert_eq!(req.uri().path(), "/api");
        assert_eq!(
            req.headers()["Authorization"],
            format!("Basic {}", STANDARD.encode(format!("plain:{password}")))
        );
        resp.headers_mut()
            .insert("Sec-WebSocket-Protocol", "api.weechat".parse().unwrap());
        Ok(resp)
    })
    .await
    .unwrap();
    if disconnect {
        relay.send(Message::Close(None)).await.unwrap();
    } else {
        assert!(
            tokio::time::timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err()
        );
    }
}

async fn startup_with_native_endpoint(password: Option<&'static str>) {
    let unlock = Arc::new(UnlockPrompt::default());
    let gate = unlock.clone();
    let bus =
        std::thread::spawn(move || TestBus::start(MockWallet::with_prompt(gate, password), 0))
            .join()
            .unwrap();

    // The profile and lookup keys are exact. Only the dial target is redirected
    // to an ephemeral test relay, so this test cannot connect to port 9000.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let test_port = listener.local_addr().unwrap().port().to_string();
    assert_ne!(test_port, "9000");
    let profile = ConnectionProfile {
        label: "localhost".into(),
        host: "localhost".into(),
        port: "9000".into(),
        auto_connect: true,
        save_password: false,
        ssh_save_password: false,
        use_ssl: false,
        auto_reconnect: password.is_some(),
        ..Default::default()
    };
    let mut storage = MemoryStorage::default();
    eframe::set_value(
        &mut storage,
        eframe::APP_KEY,
        &AppSettings {
            connections: vec![profile],
            ..Default::default()
        },
    );

    let providers = Arc::new(Providers {
        desktop: "KDE",
        address: bus.address(),
        wallet: Mutex::default(),
        lookups: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
        secret_service_calls: AtomicUsize::new(0),
        secret_service_locked: password.is_some(),
        secret_service_read_error: None,
        slow_write: false,
        reject_store_calls: AtomicBool::new(false),
        expected_keys: ["localhost@localhost", "localhost:9000"].map(str::to_owned).to_vec(),
    });
    TEST_WALLET.set(Some(providers.clone()));

    let ctx = egui::Context::default();
    let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
    cc.storage = Some(&storage);
    let mut app = WeeChatApp::new(&cc);
    TEST_WALLET.set(None);
    assert!(!app.profiles[0].save_password);
    assert!(app.connections.is_empty(), "autoconnect must wait for the wallet");
    let mut connection_starts = 0;
    let mut launch =
        |app: &mut WeeChatApp, profile: &ConnectionProfile, secret: String, ctx: &egui::Context| {
            assert_eq!(profile.label, "localhost");
            assert_eq!(profile.host, "localhost");
            assert_eq!(profile.port, "9000");
            assert_eq!(secret, password.unwrap_or_default());
            connection_starts += 1;
            let mut local = profile.clone();
            local.host = "127.0.0.1".into();
            local.port = test_port.clone();
            app.do_connect(&local, secret, ctx);
        };

    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            poll_startup(&mut app, &ctx, &mut launch);
            assert!(app.connections.is_empty());
            if app.fork.credentials.pending["localhost"].error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(providers.lookups.load(Ordering::Relaxed), 1);
        assert_eq!(app.fork.credentials.wallet_turn.available_permits(), 1);
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        let lookups = if password.is_some() {
            while providers.lookups.load(Ordering::Relaxed) < 2
                || app.fork.credentials.wallet_turn.available_permits() == 0
            {
                poll_startup(&mut app, &ctx, &mut launch);
                assert!(app.connections.is_empty());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
            3
        } else {
            2
        };
        unlock.answer.add_permits(1);
        loop {
            poll_startup(&mut app, &ctx, &mut launch);
            if !app.connections.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(app.fork.credentials.pending.is_empty());
        assert_eq!(app.connections.len(), 1);
        let secret = password.unwrap_or_default();
        relay_login(&listener, secret, password.is_some()).await;
        if password.is_some() {
            relay_login(&listener, secret, false).await;
        }
        poll_startup(&mut app, &ctx, &mut launch);
        assert_eq!(providers.lookups.load(Ordering::Relaxed), lookups);
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
        let secret_service_calls = if password.is_some() { 0 } else { 2 };
        assert_eq!(
            providers.secret_service_calls.load(Ordering::Relaxed),
            secret_service_calls
        );
    })
    .await
    .expect("startup credentials and relay handshake should complete");
    assert_eq!(connection_starts, 1);
    assert!(!app.profiles[0].save_password);
    eframe::App::save(&mut app, &mut storage);
    let saved: AppSettings = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
    assert!(!saved.connections[0].save_password);
    assert!(!saved.connections[0].ssh_save_password);
    if let Some(password) = password {
        assert!(!eframe::Storage::get_string(&storage, eframe::APP_KEY).unwrap().contains(password));
    }
}

#[tokio::test]
async fn startup_waits_for_native_endpoint_password_and_reconnect_reuses_it() {
    startup_with_native_endpoint(Some("synthetic-native-password")).await;
}

#[tokio::test]
async fn startup_uses_one_passwordless_login_when_both_stores_confirm_missing() {
    startup_with_native_endpoint(None).await;
}

#[test]
fn saving_a_password_waits_for_the_slow_wallet_write() {
    let gate = Arc::new(UnlockPrompt::default());
    gate.answer.add_permits(2);
    let bus = TestBus::start(MockWallet::with_prompt(gate, None), 0);
    TEST_WALLET.set(Some(Arc::new(Providers {
        desktop: "KDE",
        address: bus.address(),
        wallet: Mutex::default(),
        lookups: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
        secret_service_calls: AtomicUsize::new(0),
        secret_service_locked: true,
        secret_service_read_error: None,
        slow_write: true,
        reject_store_calls: AtomicBool::new(false),
        expected_keys: ["test-profile"].map(str::to_owned).to_vec(),
    })));

    let result = secure_storage::save_by_key("test-profile", "synthetic-password");
    let stored = result
        .as_ref()
        .ok()
        .map(|_| secure_storage::load_by_key_checked("test-profile"));
    TEST_WALLET.set(None);
    assert_eq!(result, Ok(()));
    assert_eq!(stored, Some(Ok(Some("synthetic-password".into()))));
}

#[tokio::test]
async fn direct_irc_and_injected_autoconnect_pass_the_checked_secret_to_the_backend() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    for (backend_type, password) in [
        (BackendType::Soju, "synthetic-password"),
        (BackendType::Injected, "synthetic-token"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gate = Arc::new(UnlockPrompt::default());
        let wallet = MockWallet::with_prompt(gate.clone(), None)
            .with_entry("demo@127.0.0.1", password);
        let bus = std::thread::spawn(move || TestBus::start(wallet, 0))
            .join().unwrap();
        let profile = ConnectionProfile {
            label: "demo".into(),
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port().to_string(),
            backend_type: backend_type.clone(),
            auto_connect: true,
            auto_reconnect: false,
            use_ssl: false,
            save_password: true,
            ..Default::default()
        };
        let mut storage = MemoryStorage::default();
        eframe::set_value(&mut storage, eframe::APP_KEY, &AppSettings {
            connections: vec![profile.clone()], ..Default::default()
        });
        let ctx = egui::Context::default();
        let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
        cc.storage = Some(&storage);
        TEST_WALLET.set(Some(Arc::new(Providers {
            desktop: "KDE",
            address: bus.address(),
            wallet: Mutex::default(),
            lookups: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            secret_service_calls: AtomicUsize::new(0),
            secret_service_locked: true,
            secret_service_read_error: None,
            slow_write: false,
            reject_store_calls: AtomicBool::new(false),
            expected_keys: ["demo@127.0.0.1"].map(str::to_owned).to_vec(),
        })));
        let mut app = WeeChatApp::new(&cc);

        tokio::time::timeout(Duration::from_secs(6), async {
            let first = app.fork.credentials.rx.recv().await.unwrap();
            assert!(first.result.as_ref().is_err_and(|error| manual::busy(error)));
            app.fork.credentials.tx.send(first).unwrap();
            poll(&mut app, &ctx);
            assert!(app.connections.is_empty());
            assert!(tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await.is_err());

            gate.answer.add_permits(1);
            let checked = app.fork.credentials.rx.recv().await.unwrap();
            app.fork.credentials.tx.send(checked).unwrap();
            poll(&mut app, &ctx);
            assert!(app.fork.credentials.pending.is_empty());
            assert!(app.connections[0].backend_type == backend_type);
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            if backend_type == BackendType::Soju {
                assert_eq!(line, "CAP LS 302\r\n");
                line.clear();
                socket.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("PASS :{password}\r\n"));
            } else {
                assert_eq!(line, "GET /api/v1/me HTTP/1.1\r\n");
                let mut authorization = false;
                loop {
                    line.clear();
                    if socket.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    authorization |= line.trim_end() == format!("authorization: Bearer {password}");
                }
                assert!(authorization, "Injected must send the checked API token");
            }
        }).await.unwrap();
        TEST_WALLET.set(None);
    }
}

fn relay_profile(listener: &TcpListener, auto_connect: bool) -> ConnectionProfile {
    ConnectionProfile {
        label: "demo".into(),
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port().to_string(),
        auto_connect,
        auto_reconnect: false,
        use_ssl: false,
        ..Default::default()
    }
}

fn app_storage(profile: ConnectionProfile) -> MemoryStorage {
    let mut storage = MemoryStorage::default();
    eframe::set_value(&mut storage, eframe::APP_KEY, &AppSettings {
        connections: vec![profile], ..Default::default()
    });
    storage
}

fn app_from_storage(ctx: &egui::Context, storage: &MemoryStorage) -> WeeChatApp {
    let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
    cc.storage = Some(storage);
    WeeChatApp::new(&cc)
}

fn fake_provider(address: String, profile: &ConnectionProfile) -> Arc<Providers> {
    Arc::new(Providers {
        desktop: "KDE",
        address,
        wallet: Mutex::default(),
        lookups: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
        secret_service_calls: AtomicUsize::new(0),
        secret_service_locked: false,
        secret_service_read_error: None,
        slow_write: false,
        reject_store_calls: AtomicBool::new(false),
        expected_keys: legacy::profile_keys(profile),
    })
}

fn draw_credentials(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    connections: bool,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
        events,
        ..Default::default()
    }, |ui| {
        if connections {
            app.show_connections_window(ui.ctx(), egui::Color32::LIGHT_BLUE, true);
        } else {
            show_idle_status(app, ui);
        }
    });
    out.textures_delta.clear();
    out
}

fn credential_text(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                Some(shape.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
            _ => None,
        }
    }
    out.shapes.iter().find_map(|shape| find(&shape.shape, text))
}

fn click_credentials(app: &mut WeeChatApp, ctx: &egui::Context, connections: bool, label: &str) {
    draw_credentials(app, ctx, connections, vec![]); // Size the embedded window before locating its widgets.
    let output = draw_credentials(app, ctx, connections, vec![]);
    let pos = credential_text(&output, label).unwrap_or_else(|| panic!("missing {label}")).center();
    for pressed in [true, false] {
        draw_credentials(app, ctx, connections, vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
}

#[tokio::test]
async fn unavailable_store_offers_both_explicit_session_actions() {
    for (auto_connect, password) in [(true, ""), (false, "typed-for-this-session")] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = relay_profile(&listener, auto_connect);
        let provider = fake_provider("unix:path=/dev/null/weechat-rs-test-wallet".into(), &profile);
        TEST_WALLET.set(Some(provider.clone()));
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut storage = app_storage(profile.clone());
        let mut app = app_from_storage(&ctx, &storage);
        assert!(app.connections.is_empty(), "startup must not bypass the store");
        if !auto_connect {
            app.open_connections(&ctx);
            click_credentials(&mut app, &ctx, true, "Connect");
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while !app.fork.credentials.failures.contains_key(&profile.prefix()) {
                poll(&mut app, &ctx);
                assert!(app.connections.is_empty());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.expect("credential failure should be shown");
        assert_eq!(provider.lookups.load(Ordering::Relaxed), 1);
        assert!(app.conn_connect_idx.is_none());

        let connections = !auto_connect;
        let output = draw_credentials(&mut app, &ctx, connections, vec![]);
        let reason = &app.fork.credentials.failures[&profile.prefix()].reason;
        assert!(reason.starts_with("Secure storage is unavailable"));
        for label in [reason.as_str(), "Enter password for this session…", "Connect without a password"] {
            assert!(credential_text(&output, label).is_some(), "missing {label}");
        }
        if password.is_empty() {
            click_credentials(&mut app, &ctx, connections, "Connect without a password");
        } else {
            click_credentials(&mut app, &ctx, connections, "Enter password for this session…");
            app.fork.credentials.prompt.as_mut().unwrap().relay = password.into();
            click_credentials(&mut app, &ctx, true, "OK");
        }
        tokio::time::timeout(Duration::from_secs(2), relay_login(&listener, password, false))
            .await.unwrap();
        assert_eq!(provider.lookups.load(Ordering::Relaxed), 1);
        assert_eq!(provider.writes.load(Ordering::Relaxed), 0);
        eframe::App::save(&mut app, &mut storage);
        let saved: AppSettings = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert!(!saved.connections[0].save_password);
        if !password.is_empty() {
            assert!(!eframe::Storage::get_string(&storage, eframe::APP_KEY).unwrap().contains(password));
        }
        TEST_WALLET.set(None);
    }
}

#[tokio::test]
async fn manual_connect_checks_the_store_even_with_an_old_session_password() {
    for password in [Some("saved-password"), None] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = relay_profile(&listener, false);
        let unlock = Arc::new(UnlockPrompt::default());
        unlock.answer.add_permits(1);
        let mut wallet = MockWallet::with_prompt(unlock, None);
        if let Some(password) = password {
            wallet = wallet.with_entry(&legacy::profile_keys(&profile)[1], password);
        }
        let bus = std::thread::spawn(move || TestBus::start(wallet, 0)).join().unwrap();
        let provider = fake_provider(bus.address(), &profile);
        TEST_WALLET.set(Some(provider.clone()));
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
        app.session_passwords.insert(profile.prefix(), "stale".into());
        app.open_connections(&ctx);
        click_credentials(&mut app, &ctx, true, "Connect");

        tokio::time::timeout(Duration::from_secs(4), async {
            while app.connections.is_empty() {
                poll(&mut app, &ctx);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            relay_login(&listener, password.unwrap_or_default(), false).await;
        }).await.expect("manual Connect should use the checked result");
        assert!(!app.profiles[0].save_password);
        assert_eq!(provider.lookups.load(Ordering::Relaxed), 1);
        TEST_WALLET.set(None);
    }
}

#[tokio::test]
async fn locked_secret_service_keeps_the_connection_waiting() {
    let ctx = egui::Context::default();
    let mut state = StartupCredentials::default();
    let profile = ConnectionProfile::default();
    let lookups = AtomicUsize::new(0);
    state.start(&profile, &ctx, move |_| {
        if lookups.fetch_add(1, Ordering::Relaxed) == 0 {
            Err("Couldn't access platform secure storage: SS Error: object locked".into())
        } else {
            Ok(Some(RelayPassword { value: "after-unlock".into(), own_key: true }))
        }
    });
    let first = state.rx.recv().await.unwrap();
    assert!(state.apply(std::slice::from_ref(&profile), first).is_none());
    assert!(state.pending.contains_key(&profile.prefix()));
    let second = tokio::time::timeout(Duration::from_secs(3), state.rx.recv()).await.unwrap().unwrap();
    let (_, secret) = state.apply(std::slice::from_ref(&profile), second).unwrap();
    assert_eq!(secret.relay.map(|relay| relay.value).as_deref(), Some("after-unlock"));
}

mod edit;

#[tokio::test]
async fn dismissing_secret_service_prompts_once_and_connect_can_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = relay_profile(&listener, false);
    let bus = std::thread::spawn(|| TestBus::start(MockWallet::ready(), 0)).join().unwrap();
    let mut provider = fake_provider(bus.address(), &profile);
    Arc::get_mut(&mut provider).unwrap().secret_service_read_error =
        Some("Platform secure storage failure: SS error: prompt dismissed");
    TEST_WALLET.set(Some(provider.clone()));
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(true);
    let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
    app.open_connections(&ctx);

    for attempts in 1..=2 {
        click_credentials(&mut app, &ctx, true, "Connect");
        tokio::time::timeout(Duration::from_secs(3), async {
            while !app.fork.credentials.failures.contains_key(&profile.prefix()) {
                poll(&mut app, &ctx);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        assert_eq!(provider.secret_service_calls.load(Ordering::Relaxed), attempts);
        assert!(!app.fork.credentials.pending.contains_key(&profile.prefix()));
        let output = draw_credentials(&mut app, &ctx, true, vec![]);
        for action in ["Enter password for this session…", "Connect without a password"] {
            assert!(credential_text(&output, action).is_some());
        }
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(provider.secret_service_calls.load(Ordering::Relaxed), 2);
    assert!(app.connections.is_empty());
    TEST_WALLET.set(None);
}

#[test]
fn credential_notice_shows_a_short_reason_and_keeps_provider_error_in_tooltip() {
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let profile = ConnectionProfile::default();
    let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
    let prefix = profile.prefix();
    for (detail, reason) in [
        ("D-Bus call failed\norg.freedesktop.DBus.Error.ServiceUnknown\nNo owner", "no wallet service is running."),
        ("Platform storage error\nSS Error: object locked", "the wallet is locked."),
        ("D-Bus call failed\nProvider did not reply in time", "the wallet did not answer."),
    ] {
        app.fork.credentials.record_failure(prefix.clone(), detail.into(), true, 1);
        let ordinary = draw_credentials(&mut app, &ctx, false, vec![egui::Event::PointerGone]);
        let label = format!("Secure storage is unavailable: {reason}");
        let pos = credential_text(&ordinary, &label).unwrap().center();
        assert!(credential_text(&ordinary, detail).is_none());
        draw_credentials(&mut app, &ctx, false, vec![egui::Event::PointerMoved(pos)]);
        let tooltip = draw_credentials(&mut app, &ctx, false, vec![]);
        assert!(credential_text(&tooltip, detail).is_some(), "{detail}");
    }
}
