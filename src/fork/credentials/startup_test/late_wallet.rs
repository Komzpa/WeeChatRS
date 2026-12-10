use super::*;
use std::cell::RefCell;

thread_local! {
    static CLOCK: RefCell<Option<Arc<RetryClock>>> = const { RefCell::new(None) };
}

pub(in crate::fork::credentials) fn retry_clock() -> Option<Arc<RetryClock>> {
    CLOCK.with(|clock| clock.borrow().clone())
}

pub(in crate::fork::credentials) struct RetryClock {
    waiting: mpsc::UnboundedSender<Duration>,
    now: tokio::sync::watch::Sender<Duration>,
}

impl RetryClock {
    pub(in crate::fork::credentials) async fn wait(&self, delay: Duration) {
        let mut now = self.now.subscribe();
        let deadline = *now.borrow() + delay;
        self.waiting.send(delay).unwrap();
        now.wait_for(|now| *now >= deadline).await.unwrap();
    }

    fn advance_to(&self, seconds: u64) {
        let time = Duration::from_secs(seconds);
        assert!(time >= *self.now.borrow());
        self.now.send_replace(time);
    }
}

struct Boot {
    bus: TestBus,
    listener: TcpListener,
    provider: Arc<Providers>,
    profile: ConnectionProfile,
    ctx: egui::Context,
    app: WeeChatApp,
    clock: Arc<RetryClock>,
    deadlines: mpsc::UnboundedReceiver<Duration>,
}

impl Boot {
    async fn new(auto_connect: bool) -> Self {
        let bus = std::thread::spawn(TestBus::start_empty).join().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = relay_profile(&listener, auto_connect);
        let provider = fake_provider(bus.address(), &profile);
        TEST_WALLET.set(Some(provider.clone()));
        let (waiting, deadlines) = mpsc::unbounded_channel();
        let clock = Arc::new(RetryClock {
            waiting,
            now: tokio::sync::watch::Sender::new(Duration::ZERO),
        });
        CLOCK.set(Some(clock.clone()));
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut app = app_from_storage(&ctx, &app_storage(profile.clone()));
        if !auto_connect {
            app.open_connections(&ctx);
            click_credentials(&mut app, &ctx, true, "Connect");
        }
        Self {
            bus,
            listener,
            provider,
            profile,
            ctx,
            app,
            clock,
            deadlines,
        }
    }

    async fn deadline(&mut self, seconds: u64) {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), self.deadlines.recv())
                .await
                .expect("lookup must schedule another attempt"),
            Some(Duration::from_secs(seconds))
        );
        poll(&mut self.app, &self.ctx);
        assert!(self.app.connections.is_empty());
    }

    fn assert_actions(&mut self) {
        let connections = !self.profile.auto_connect;
        draw_credentials(&mut self.app, &self.ctx, connections, vec![]);
        let out = draw_credentials(&mut self.app, &self.ctx, connections, vec![]);
        let reason = &self.app.fork.credentials.failures[&self.profile.prefix()].reason;
        assert_eq!(reason, "Secure storage is unavailable: no wallet service is running.");
        for label in [
            reason.as_str(),
            "Enter password for this session…",
            "Connect without a password",
        ] {
            assert!(credential_text(&out, label).is_some(), "missing {label}");
        }
    }

    fn wallet_appears(&mut self, password: Option<&str>) {
        let gate = Arc::new(UnlockPrompt::default());
        gate.answer.add_permits(1);
        let mut wallet = MockWallet::with_prompt(gate, None);
        if let Some(password) = password {
            wallet = wallet.with_entry(&legacy::profile_keys(&self.profile)[1], password);
        }
        std::thread::scope(|scope| {
            scope.spawn(|| self.bus.serve(wallet, 0)).join().unwrap();
        });
    }

    async fn assert_login(&mut self, password: &str) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while self.app.connections.is_empty() {
                poll(&mut self.app, &self.ctx);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            relay_login(&self.listener, password, false).await;
        })
        .await
        .expect("late wallet must produce exactly one relay login");
        assert_eq!(self.app.connections.len(), 1);
        assert!(self.app.fork.credentials.failures.is_empty());
        assert!(self.app.fork.credentials.pending.is_empty());
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        CLOCK.set(None);
        TEST_WALLET.set(None);
    }
}

#[tokio::test]
async fn late_wallet_legacy_hit_connects_at_the_next_retry() {
    for auto_connect in [true, false] {
        let mut boot = Boot::new(auto_connect).await;
        let (arrives_at, mut now) = (20, 0);
        for delay in [1, 2, 4, 8, 16] {
            boot.deadline(delay).await;
            if now == 0 {
                boot.assert_actions();
            }
            if now < arrives_at && arrives_at < now + delay {
                boot.clock.advance_to(arrives_at);
                boot.wallet_appears(Some("legacy-login"));
                assert!(tokio::time::timeout(Duration::ZERO, boot.listener.accept())
                    .await
                    .is_err());
                assert!(boot.app.connections.is_empty());
            }
            now += delay;
            boot.clock.advance_to(now);
        }
        assert_eq!(now, 31);
        boot.assert_login("legacy-login").await;
        assert_eq!(boot.provider.lookups.load(Ordering::Relaxed), 6);
    }
}

#[tokio::test]
async fn late_wallet_confirmed_miss_connects_passwordless() {
    let mut boot = Boot::new(true).await;
    boot.deadline(1).await;
    boot.wallet_appears(None);
    boot.clock.advance_to(1);
    boot.assert_login("").await;
    assert_eq!(boot.provider.lookups.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn late_wallet_cannot_override_passwordless_click() {
    let mut boot = Boot::new(true).await;
    boot.deadline(1).await;
    click_credentials(
        &mut boot.app,
        &boot.ctx,
        false,
        "Connect without a password",
    );
    boot.wallet_appears(Some("ignored-late-secret"));
    boot.clock.advance_to(1);
    boot.assert_login("").await;
    assert_eq!(boot.provider.lookups.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn queued_wallet_hit_cannot_override_session_password_prompt() {
    let mut boot = Boot::new(true).await;
    boot.deadline(1).await;
    boot.wallet_appears(Some("ignored-late-secret"));
    boot.clock.advance_to(1);
    let credentials = &mut boot.app.fork.credentials;
    let event = tokio::time::timeout(Duration::from_secs(3), credentials.rx.recv())
        .await
        .expect("lookup should finish")
        .unwrap();
    assert!(event.result.is_ok());
    credentials.tx.send(event).unwrap();

    click_credentials(
        &mut boot.app,
        &boot.ctx,
        false,
        "Enter password for this session…",
    );
    poll(&mut boot.app, &boot.ctx);
    assert!(boot.app.connections.is_empty());
    boot.app.fork.credentials.prompt.as_mut().unwrap().relay = "typed-instead".into();
    click_credentials(&mut boot.app, &boot.ctx, true, "OK");
    boot.assert_login("typed-instead").await;
}

#[tokio::test]
async fn late_wallet_absent_for_ten_minutes_retries_quietly() {
    let mut boot = Boot::new(true).await;
    let repaint_delays = Arc::new(Mutex::new(Vec::new()));
    // Observe requests before egui coalesces them, including identical delays.
    boot.ctx.set_repaint_observer({
        let delays = repaint_delays.clone();
        move |request| delays.lock().unwrap().push(request.delay)
    });
    let (mut now, mut attempt) = (0, 0);
    loop {
        let delay = [1, 2, 4, 8, 16][attempt.min(4)];
        boot.deadline(delay).await;
        if now + delay > 600 {
            break;
        }
        now += delay;
        attempt += 1;
        boot.clock.advance_to(now);
    }
    boot.clock.advance_to(600);
    assert_eq!(boot.provider.lookups.load(Ordering::Relaxed), 41);
    assert_eq!(*repaint_delays.lock().unwrap(), [Duration::ZERO]);
    assert!(tokio::time::timeout(Duration::ZERO, boot.listener.accept())
        .await
        .is_err());
    boot.assert_actions();
}

#[tokio::test]
async fn connecting_cancelling_and_disconnecting_b_keeps_a_autoconnect_pending() {
    let mut boot = Boot::new(true).await;
    boot.deadline(1).await;
    let prefix_a = boot.profile.prefix();
    let generation = boot.app.fork.credentials.pending[&prefix_a].generation;
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile_b = ConnectionProfile {
        label: "B".into(),
        ..relay_profile(&listener_b, false)
    };
    let key = profile_b.keyring_host_key();
    let bus_b = std::thread::spawn(move || TestBus::start(MockWallet::ready().with_entry(&key, "only B"), 0))
        .join().unwrap();
    TEST_WALLET.set(Some(fake_provider(bus_b.address(), &profile_b)));
    boot.app.profiles.push(profile_b.clone());

    manual::handle_connect(&mut boot.app, 1, manual::ConnectAction::Check, &boot.ctx);
    boot.app.fork.credentials.cancel(&profile_b.prefix());
    assert!(!boot.app.fork.credentials.pending.contains_key(&profile_b.prefix()));
    manual::handle_connect(&mut boot.app, 1, manual::ConnectAction::Check, &boot.ctx);
    tokio::time::timeout(Duration::from_secs(4), async {
        while boot.app.connections.is_empty() {
            poll(&mut boot.app, &boot.ctx);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        relay_login(&listener_b, "only B", false).await;
    }).await.unwrap();
    boot.app.open_connections(&boot.ctx);
    click_credentials(&mut boot.app, &boot.ctx, true, "Disconnect");
    assert!(!boot.app.connections[0].connecting_pending);
    assert_eq!(boot.app.fork.credentials.pending[&prefix_a].generation, generation);

    boot.wallet_appears(Some("only A"));
    boot.clock.advance_to(1);
    tokio::time::timeout(Duration::from_secs(4), async {
        while boot.app.connections.iter().all(|conn| conn.prefix != prefix_a) {
            poll(&mut boot.app, &boot.ctx);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        relay_login(&boot.listener, "only A", false).await;
    }).await.unwrap();
}

#[tokio::test]
async fn untouched_save_never_calls_the_wallet_and_respects_the_suspended_intent() {
    for (change, auto_connect, resumes) in [
        ("unchanged", true, true),
        ("rename", true, true),
        ("host", true, false),
        ("port", true, false),
        ("user", true, false),
        ("ssh route", true, false),
        ("auto off", true, false),
        ("rename", false, true),
        ("auto on", false, true),
    ] {
        let mut boot = Boot::new(auto_connect).await;
        boot.deadline(1).await;
        if change == "rename" && auto_connect {
            boot.app.process_response("irc-relay", serde_json::from_value(serde_json::json!({
                "request_id": "_list_buffers",
                "body": [{
                    "id": 42, "number": 1, "name": "irc.libera.#rust", "short_name": "#rust",
                    "local_variables": {"plugin": "irc", "type": "channel", "server": "libera", "channel": "#rust"}
                }]
            })).unwrap());
            use crate::fork::tests::fixtures::{line, snapshot};
            snapshot(&mut boot.app, "irc-relay", 42, vec![line(
                1, "IRC backlog", serde_json::json!(["irc_privmsg", "nick_alice"])
            )]);
        }
        super::edit::edit(&mut boot.app, &boot.ctx, 0);
        let form = &mut boot.app.editing_profile;
        match change {
            "unchanged" => {}
            "rename" => form.label = "new label".into(),
            "host" => form.host = "other.invalid".into(),
            "port" => form.port = "1".into(),
            "user" => form.username = "user".into(),
            "ssh route" => {
                form.ssh_enabled = true;
                form.ssh_host = "jump.invalid".into();
            }
            "auto off" | "auto on" => form.auto_connect = !auto_connect,
            _ => unreachable!(),
        }
        let saved = form.clone();
        let provider = fake_provider(boot.bus.address(), &saved);
        provider.reject_store_calls.store(true, Ordering::Relaxed);
        TEST_WALLET.set(Some(provider.clone()));
        click_credentials(&mut boot.app, &boot.ctx, true, "Save");
        provider.reject_store_calls.store(false, Ordering::Relaxed);
        assert!(!boot.app.conn_show_add, "{change}: {:?}", boot.app.profile_save_error);
        assert!(boot.app.profiles[0] == saved, "{change}: did not save the form");
        assert_eq!(provider.lookups.load(Ordering::Relaxed), 0, "{change}");
        assert_eq!(provider.writes.load(Ordering::Relaxed), 0, "{change}");
        let pending = boot.app.fork.credentials.pending.get(&saved.prefix());
        assert_eq!(pending.is_some(), resumes, "{change}");
        if let Some(pending) = pending {
            assert!(pending.purpose == if auto_connect { Purpose::Autoconnect } else { Purpose::ManualConnect });
            assert!(!*pending.paused.borrow(), "{change}");
        }

        if change == "rename" || change == "auto off" {
            boot.wallet_appears(Some("legacy-login"));
            boot.clock.advance_to(1);
            if resumes {
                boot.assert_login("legacy-login").await;
                assert_eq!(boot.app.connections[0].prefix, saved.prefix());
                if auto_connect {
                    let irc = boot.app.buffers.iter().find(|buffer| buffer.id == "irc-relay/42").unwrap();
                    assert_eq!(irc.full_name, "irc-relay/irc.libera.#rust");
                    assert_eq!(irc.messages[0].plain_message, "IRC backlog");
                }
            }
            assert!(tokio::time::timeout(Duration::from_millis(50), boot.listener.accept())
                .await.is_err(), "{change}: unexpected login");
        }
    }
}
