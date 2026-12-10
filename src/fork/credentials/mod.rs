pub(crate) mod fileshare;
#[cfg(target_os = "linux")]
pub(crate) mod kwallet;
mod keyring;
mod legacy;
pub(crate) mod manual;
pub(crate) mod save;
pub(crate) mod ssh_migration;
pub(crate) use legacy::delete_keys;

use std::{collections::HashMap, sync::{Arc, OnceLock}, time::Duration};

use tokio::{
    sync::{mpsc, oneshot, watch, Semaphore},
    task::JoinHandle,
};

use crate::ui::{
    app::{ConnectionProfile, WeeChatApp},
    secure_storage,
};

pub(crate) fn provider_turn() -> Result<tokio::sync::OwnedSemaphorePermit, String> {
    static PROVIDER: std::sync::LazyLock<Arc<Semaphore>> =
        std::sync::LazyLock::new(|| Arc::new(Semaphore::new(1)));
    PROVIDER.clone().try_acquire_owned().map_err(|_| manual::BUSY_MESSAGE.to_owned())
}

pub(crate) fn local_provider_turn() -> Result<Option<tokio::sync::OwnedSemaphorePermit>, String> {
    if cfg!(target_os = "linux") {
        Ok(None)
    } else {
        provider_turn().map(Some)
    }
}

type PasswordLoad = Result<Option<String>, String>;
const PENDING_PROVIDER: &str = "Credential store is busy: waiting for the provider";

#[cfg(all(test, target_os = "linux"))]
mod startup_test;

#[cfg(not(all(test, target_os = "linux")))]
fn startup_loader() -> impl Fn(&ConnectionProfile) -> RelayLoad + Send + Sync + 'static {
    load_profile_password
}

#[cfg(all(test, target_os = "linux"))]
use startup_test::startup_loader;

struct Lookup {
    generation: u64,
    purpose: Purpose,
    task: JoinHandle<()>,
    paused: watch::Sender<bool>,
    deferred: Option<CredentialEvent>,
    dismissed: Arc<OnceLock<String>>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Autoconnect,
    ManualConnect,
    MigrateSsh,
}

impl Purpose {
    fn connects(self) -> bool {
        self != Self::MigrateSsh
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct CredentialEvent {
    generation: u64,
    profile: ConnectionProfile,
    result: Result<StartupSecrets, String>,
}

struct StartupSecrets {
    relay: Option<RelayPassword>,
    saved_ssh: Option<String>,
}

type RelayLoad = Result<Option<RelayPassword>, String>;

struct RelayPassword {
    value: String,
    own_key: bool,
}

enum WalletHit {
    OwnKey,
    Other,
}

struct LookupFailure {
    reason: String,
    detail: Option<String>,
    connect: bool,
    generation: u64,
    checked_relay: Option<String>,
}

pub(crate) struct StartupCredentials {
    pending: HashMap<String, Lookup>,
    editing_lookup: Option<(String, egui::Context)>,
    generation: u64,
    failures: HashMap<String, LookupFailure>,
    tx: mpsc::UnboundedSender<CredentialEvent>,
    rx: mpsc::UnboundedReceiver<CredentialEvent>,
    wallet_turn: Arc<Semaphore>,
    manual: Option<manual::Pending>,
    manual_error: Option<(String, String)>,
    fileshare: fileshare::State,
    sessions: HashMap<String, manual::Session>,
    wallet_found: HashMap<String, WalletHit>,
    prompt: Option<manual::Prompt>,
}

impl Default for StartupCredentials {
    fn default() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            pending: HashMap::new(),
            editing_lookup: None,
            generation: 0,
            failures: HashMap::new(),
            tx,
            rx,
            wallet_turn: Arc::new(Semaphore::new(1)),
            manual: None,
            manual_error: None,
            fileshare: fileshare::State::default(),
            sessions: HashMap::new(),
            wallet_found: Default::default(),
            prompt: None,
        }
    }
}

pub(crate) fn modal_open(app: &WeeChatApp) -> bool {
    app.fork.credentials.prompt.is_some()
}

fn load_profile_password(profile: &ConnectionProfile) -> RelayLoad {
    let keys = legacy::profile_keys(profile);
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    #[cfg(target_os = "linux")]
    let found = if kwallet::use_kwallet() {
        kwallet::load(&keys)
    } else {
        legacy::read_keys(&keys, secure_storage::load_by_key_checked)
    };
    #[cfg(not(target_os = "linux"))]
    let found = legacy::read_keys(&keys, secure_storage::load_by_key_checked);

    found.map(|found| found.map(|(key, value)| RelayPassword { value, own_key: key == keys[0] }))
}

fn unavailable_reason(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("locked") || error.contains("prompt dismissed") || error.contains("open returned -") {
        "Secure storage is unavailable: the wallet is locked."
    } else if error.contains("serviceunknown")
        || error.contains("namehasnoowner")
        || error.contains("no secret service provider")
        || error.contains("no wallet service")
        || error.contains("no such file or directory")
    {
        "Secure storage is unavailable: no wallet service is running."
    } else {
        "Secure storage is unavailable: the wallet did not answer."
    }
}

fn credential_retry_delay(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(4))
}

pub(crate) fn save_for_desktop(key: &str, password: &str) -> Option<Result<(), String>> {
    #[cfg(target_os = "linux")]
    if kwallet::use_kwallet() {
        let (key, password) = (key.to_owned(), password.to_owned());
        return Some(run_wallet(move || kwallet::save(&key, &password)));
    }
    let _ = (key, password);
    None
}

pub(crate) fn delete_for_desktop(key: &str) -> Option<Result<(), String>> {
    #[cfg(target_os = "linux")]
    if kwallet::use_kwallet() {
        let key = key.to_owned();
        return Some(run_wallet(move || kwallet::delete(&key)));
    }
    let _ = key;
    None
}

pub(crate) fn load_for_desktop(key: &str) -> Option<PasswordLoad> {
    #[cfg(target_os = "linux")]
    if kwallet::use_kwallet() {
        let key = key.to_owned();
        return Some(run_wallet(move || kwallet::load(&[&key]).map(|found| found.map(|(_, value)| value))));
    }
    let _ = key;
    None
}

fn spawn_wallet_worker(operation: impl FnOnce() + Send + 'static) -> Result<(), String> {
    #[cfg(all(test, target_os = "linux"))]
    let operation = startup_test::wallet_worker(operation);
    std::thread::Builder::new()
        .name("credential-lookup".into())
        .spawn(operation)
        .map(|_| ())
        .map_err(|error| format!("Starting credential worker: {error}"))
}

// The platform keyring waits for the actual result. Do the same when its
// Linux seam chooses KWallet. Callers with a retry policy own their deadline.
fn run_wallet<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    spawn_wallet_worker(move || {
        let _ = tx.send(operation());
    })?;
    rx.recv().map_err(|_| "Credential worker stopped".to_owned())?
}

// OS credential calls can outlive their caller while an unlock dialog is open.
// Tokio must never have to join one during app shutdown.
fn lookup_worker<T: Send + 'static>(
    load: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<oneshot::Receiver<Result<T, String>>, String> {
    let (tx, rx) = oneshot::channel();
    spawn_wallet_worker(move || {
        let _ = tx.send(load());
    })?;
    Ok(rx)
}

impl StartupCredentials {
    pub(crate) fn begin(&mut self, profile: &ConnectionProfile, ctx: &egui::Context) -> bool {
        self.start(profile, ctx, startup_loader());
        true
    }

    fn start(
        &mut self,
        profile: &ConnectionProfile,
        ctx: &egui::Context,
        load: impl Fn(&ConnectionProfile) -> RelayLoad + Send + Sync + 'static,
    ) {
        self.start_job(profile, ctx, Purpose::Autoconnect, move |candidate| {
            let relay = load(candidate)?;
            let saved_ssh = read_saved_ssh(candidate)?;
            Ok(StartupSecrets { relay, saved_ssh })
        });
    }

    fn begin_manual(&mut self, profile: &ConnectionProfile, ctx: &egui::Context) {
        let load = startup_loader();
        self.start_job(profile, ctx, Purpose::ManualConnect, move |candidate| {
            let relay = load(candidate)?;
            let saved_ssh = read_saved_ssh(candidate)?;
            Ok(StartupSecrets { relay, saved_ssh })
        });
    }

    fn start_job(
        &mut self,
        profile: &ConnectionProfile,
        ctx: &egui::Context,
        purpose: Purpose,
        load: impl Fn(&ConnectionProfile) -> Result<StartupSecrets, String> + Send + Sync + 'static,
    ) {
        let prefix = profile.prefix();
        self.cancel(&prefix);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let profile = profile.clone();
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        let wallet_turn = self.wallet_turn.clone();
        let load = Arc::new(load);
        #[cfg(all(test, target_os = "linux"))]
        let retry_clock = startup_test::retry_clock();
        let (paused, mut pause) = watch::channel(false);
        let dismissed = Arc::new(OnceLock::new());
        let dismissed_by_worker = dismissed.clone();
        let task = tokio::spawn(async move {
            let mut attempt = 0_u32;
            let mut last_error = None;
            let mut operation = None;
            loop {
                if pause.wait_for(|paused| !paused).await.is_err() {
                    break;
                }
                let permit = wallet_turn
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("wallet semaphore is never closed");
                if *pause.borrow() {
                    continue;
                }
                let pending = match operation.take() {
                    Some(pending) => Ok(pending),
                    None => {
                        let candidate = profile.clone();
                        let load = load.clone();
                        lookup_worker(move || load(&candidate))
                    }
                };
                let result = match pending {
                    Ok(mut pending) => match tokio::time::timeout(Duration::from_secs(12), &mut pending).await {
                        Ok(Ok(result)) => result,
                        Ok(Err(_)) => Err("Credential worker stopped".into()),
                        Err(_) => {
                            operation = Some(pending);
                            Err(PENDING_PROVIDER.into())
                        }
                    },
                    Err(error) => Err(error),
                };
                drop(permit);
                let error = result.as_ref().err();
                if let Some(error) = error.filter(|error| manual::prompt_dismissed(error)) {
                    let _ = dismissed_by_worker.set(error.clone());
                }
                let retry = dismissed_by_worker.get().is_none()
                    && error.is_some_and(|error| purpose.connects() || manual::busy(error));
                // The timer belongs to the worker. Identical failures need neither
                // a new UI event nor a frame just to launch the next attempt.
                if !purpose.connects() || error.is_none() || error != last_error.as_ref() {
                    last_error = error.cloned();
                    if tx
                        .send(CredentialEvent {
                            generation,
                            profile: profile.clone(),
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                    repaint.request_repaint();
                }
                if !retry {
                    break;
                }
                let delay = credential_retry_delay(attempt);
                attempt = attempt.saturating_add(1);
                #[cfg(all(test, target_os = "linux"))]
                if let Some(clock) = &retry_clock {
                    clock.wait(delay).await;
                    continue;
                }
                tokio::time::sleep(delay).await;
            }
        });
        self.pending.insert(
            prefix,
            Lookup {
                generation,
                purpose,
                task,
                paused,
                deferred: None,
                dismissed,
                error: None,
            },
        );
    }

    fn suspend_for_edit(&mut self, profile: &ConnectionProfile, ctx: &egui::Context) {
        let prefix = profile.prefix();
        if let Some(lookup) = self.pending.get(&prefix) {
            lookup.paused.send_replace(true);
            self.editing_lookup = Some((prefix, ctx.clone()));
        }
    }

    fn resume_after_cancel(&mut self) {
        let Some((prefix, ctx)) = self.editing_lookup.take() else {
            return;
        };
        if let Some(lookup) = self.pending.get_mut(&prefix) {
            if let Some(event) = lookup.deferred.take() {
                let _ = self.tx.send(event);
            }
            lookup.paused.send_replace(false);
            ctx.request_repaint();
        }
    }

    fn resume_after_save(&mut self, old: &ConnectionProfile, new: &ConnectionProfile) {
        let prefix = old.prefix();
        let may_resume = new.auto_connect || !self.pending.get(&prefix)
            .is_some_and(|lookup| lookup.purpose == Purpose::Autoconnect);
        if old == new && may_resume {
            self.resume_after_cancel();
            return;
        }
        let suspended = self.editing_lookup.take().and_then(|(key, ctx)| {
            self.pending.get(&key).map(|lookup| {
                (lookup.purpose, ctx, lookup.generation, lookup.dismissed.get().cloned())
            })
        });
        let failure = self.failures.remove(&prefix);
        self.cancel(&prefix);
        if !may_resume || !manual::same_relay_endpoint(old, new) {
            return;
        }
        match suspended {
            Some((purpose, _, generation, Some(error))) => {
                self.record_failure(new.prefix(), error, purpose.connects(), generation);
            }
            Some((Purpose::Autoconnect, ctx, _, None)) => { self.begin(new, &ctx); }
            Some((Purpose::ManualConnect, ctx, _, None)) => self.begin_manual(new, &ctx),
            Some((Purpose::MigrateSsh, ctx, _, None)) if ssh_migration::deferred(new) => self.migrate(new, &ctx),
            _ => {
                if let Some(failure) = failure {
                    self.failures.insert(new.prefix(), failure);
                }
            }
        }
    }

    fn migrate(&mut self, profile: &ConnectionProfile, ctx: &egui::Context) {
        self.start_job(profile, ctx, Purpose::MigrateSsh, |candidate| {
            Ok(StartupSecrets {
                relay: None,
                saved_ssh: read_saved_ssh(candidate)?,
            })
        });
    }

    pub(crate) fn cancel(&mut self, prefix: &str) {
        self.pending.remove(prefix);
        self.failures.remove(prefix);
        if self.prompt.as_ref().is_some_and(|prompt| prompt.matches(prefix)) {
            self.prompt = None;
        }
    }

    fn apply(
        &mut self,
        profiles: &[ConnectionProfile],
        event: CredentialEvent,
    ) -> Option<(ConnectionProfile, StartupSecrets)> {
        let prefix = event.profile.prefix();
        let lookup = self.pending.get_mut(&prefix)?;
        if lookup.generation != event.generation {
            return None;
        }
        if !profiles.contains(&event.profile) {
            self.cancel(&prefix);
            return None;
        }
        if *lookup.paused.borrow() {
            lookup.deferred = Some(event);
            return None;
        }
        let connects = lookup.purpose.connects();
        if connects {
            let hit = event.result.as_ref().ok().and_then(|secrets| {
                match &secrets.relay {
                    Some(relay) if relay.own_key => Some(WalletHit::OwnKey),
                    Some(_) => Some(WalletHit::Other),
                    None if secrets.saved_ssh.is_some() => Some(WalletHit::Other),
                    None => None,
                }
            });
            match hit {
                Some(hit) => { self.wallet_found.insert(prefix.clone(), hit); }
                None => { self.wallet_found.remove(&prefix); }
            }
        }
        match event.result {
            Err(error) if connects && error == PENDING_PROVIDER => {
                // The provider hides whether it is waiting on an unlock or
                // stuck elsewhere. Keep the attempt, with a way to continue.
                self.failures.insert(prefix, LookupFailure {
                    reason: "Waiting for secure storage…".into(),
                    detail: None,
                    connect: true,
                    generation: event.generation,
                    checked_relay: None,
                });
                None
            }
            Err(error) if manual::busy(&error) => {
                if let Some(failure) = self.failures.get_mut(&prefix) {
                    failure.detail = Some(error);
                } else {
                    lookup.error = Some(error);
                }
                None
            }
            Err(error) => {
                if !connects || manual::prompt_dismissed(&error) {
                    self.cancel(&prefix);
                }
                self.record_failure(prefix, error, connects, event.generation);
                None
            }
            Ok(secret) => {
                self.cancel(&prefix);
                Some((event.profile, secret))
            }
        }
    }

    fn record_failure(&mut self, prefix: String, error: String, connect: bool, generation: u64) {
        log::warn!("Credential lookup for {prefix}: {error}");
        self.failures.insert(prefix, LookupFailure {
            reason: unavailable_reason(&error).into(),
            detail: Some(error),
            connect,
            generation,
            checked_relay: None,
        });
    }

    fn actions_enabled(&self, edit_open: bool) -> bool {
        !edit_open && self.prompt.is_none() && self.manual.is_none()
    }

    pub(crate) fn show_status(
        &self,
        ui: &mut egui::Ui,
        profile: &ConnectionProfile,
        idx: usize,
        edit_open: bool,
        action: &mut Option<(usize, manual::ConnectAction)>,
    ) {
        let enabled = self.actions_enabled(edit_open);
        let prefix = profile.prefix();
        if self.manual.as_ref().is_some_and(|job| job.matches(&prefix)) {
            ui.label(format!("{}…", manual::BUSY_MESSAGE));
        }
        if let Some((_, error)) = self.manual_error.as_ref().filter(|(key, _)| *key == prefix) {
            ui.label(error);
        }
        if let Some(failure) = self.failures.get(&prefix) {
            let response = ui.label(&failure.reason);
            if let Some(detail) = &failure.detail {
                response.on_hover_text(detail);
            }
            if failure.connect {
                if ui.add_enabled(enabled, egui::Button::new("Enter password for this session…")).clicked() {
                    *action = Some((idx, manual::ConnectAction::EnterPassword));
                }
                if failure.checked_relay.is_none()
                    && ui.add_enabled(enabled, egui::Button::new("Connect without a password")).clicked() {
                    *action = Some((idx, manual::ConnectAction::WithoutPassword));
                }
            }
        }
        if let Some(lookup) = self.pending.get(&prefix).filter(|_| !self.failures.contains_key(&prefix)) {
            let message = ui.label("Waiting for secure storage…");
            if let Some(error) = &lookup.error {
                message.on_hover_text(error);
            }
        }
    }

    pub(crate) fn show_cancel(&self, ui: &mut egui::Ui, prefix: &str, action: &mut Option<String>) {
        let can_cancel = self.pending.contains_key(prefix);
        if can_cancel && ui.small_button("Cancel").clicked() {
            *action = Some(prefix.to_owned());
        }
    }
}

pub(crate) fn begin_ssh_migrations(app: &mut WeeChatApp, ctx: &egui::Context) {
    for profile in app
        .profiles
        .iter()
        .filter(|profile| !profile.auto_connect && ssh_migration::deferred(profile))
    {
        app.fork.credentials.migrate(profile, ctx);
    }
}

pub(crate) fn poll(app: &mut WeeChatApp, ctx: &egui::Context) {
    poll_startup(app, ctx, WeeChatApp::do_connect);
    manual::poll(app, ctx);
    fileshare::poll(app, ctx);
}

fn poll_startup(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    mut connect: impl FnMut(&mut WeeChatApp, &ConnectionProfile, String, &egui::Context),
) {
    while let Ok(event) = app.fork.credentials.rx.try_recv() {
        let generation = event.generation;
        let purpose = app.fork.credentials.pending
            .get(&event.profile.prefix())
            .map(|lookup| lookup.purpose);
        if let Some((profile, secrets)) = app.fork.credentials.apply(&app.profiles, event) {
            let profile = ssh_migration::apply(app, profile);
            if !purpose.is_some_and(Purpose::connects) {
                continue;
            }
            let password = secrets.relay.map(|relay| relay.value).unwrap_or_default();
            let (_, session_ssh) = manual::session(app, &profile);
            let ssh = secrets.saved_ssh.filter(|secret| !secret.is_empty()).unwrap_or(session_ssh);
            if purpose == Some(Purpose::ManualConnect) && ssh.is_empty() && profile.ssh_secret_needed().is_some() {
                if manual::actions_enabled(app) {
                    manual::open_prompt(app, profile, generation, Some(password), ctx);
                } else {
                    app.fork.credentials.failures.insert(profile.prefix(), LookupFailure {
                        reason: "An SSH password is needed to connect.".into(),
                        detail: None,
                        connect: true,
                        generation,
                        checked_relay: Some(password),
                    });
                }
                continue;
            }
            // The production connector goes through the upstream do_connect call.
            manual::prepare_connection(app, &profile, ssh);
            connect(app, &profile, password, ctx);
        }
    }
}

fn read_saved_ssh(profile: &ConnectionProfile) -> Result<Option<String>, String> {
    if profile.ssh_secret_needed().is_some() || ssh_migration::deferred(profile) {
        ssh_migration::move_secret(
            profile,
            secure_storage::load_by_key_checked,
            secure_storage::save_by_key,
            secure_storage::delete_by_key,
        )
    } else {
        Ok(None)
    }
}

pub(crate) fn test_ssh(
    profile: &ConnectionProfile,
    mut spec: crate::ui::ssh_tunnel::TunnelSpec,
) -> Result<String, String> {
    if spec.secret.is_none() && profile.ssh_secret_needed().is_some() {
        spec.secret = secure_storage::load_by_key_checked(&profile.ssh_keyring_key())?;
    }
    crate::ui::ssh_tunnel::test(&spec)
}

/// Let the Connections password prompt own Escape even when embedded in the chat viewport.
pub(crate) fn modal_claims_escape(app: &mut WeeChatApp, ctx: &egui::Context) -> bool {
    if app.show_connections
        && app.fork.credentials.prompt.is_some()
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        manual::close_prompt(app);
        return true;
    }
    false
}

pub(crate) fn show_idle_status(app: &mut WeeChatApp, ui: &mut egui::Ui) -> bool {
    if app.fork.credentials.pending.is_empty() && app.fork.credentials.failures.is_empty() {
        return false;
    }
    let mut action = None;
    ui.vertical_centered(|ui| {
        for (idx, profile) in app.profiles.iter().enumerate() {
            let prefix = profile.prefix();
            if app.fork.credentials.failures.contains_key(&prefix)
                || app.fork.credentials.pending.contains_key(&prefix)
            {
                ui.label(&profile.label);
                app.fork.credentials.show_status(ui, profile, idx, app.conn_show_add, &mut action);
            }
        }
    });
    if let Some((idx, action)) = action {
        manual::handle_connect(app, idx, action, ui.ctx());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_timed_out_provider_still_excludes_another_caller() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (started, ready) = std::sync::mpsc::channel::<()>();
        let (finished, done) = std::sync::mpsc::channel::<()>();
        let reply = lookup_worker(move || {
            let turn = provider_turn()?;
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(4)).unwrap();
            drop(turn);
            finished.send(()).unwrap();
            Ok(())
        }).unwrap();
        let result = tokio::time::timeout(Duration::from_millis(100), reply).await;
        ready.try_recv().unwrap();
        assert!(result.is_err());
        assert!(provider_turn().is_err());
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(provider_turn().is_ok());
    }

    #[tokio::test]
    async fn pending_unlock_returns_on_retry_without_starting_a_second_worker() {
        let ctx = egui::Context::default();
        let profile = ConnectionProfile::default();
        let mut state = StartupCredentials::default();
        let (unlock, locked) = std::sync::mpsc::channel();
        let locked = std::sync::Mutex::new(Some(locked));
        state.start(&profile, &ctx, move |_| {
            let Some(reply) = locked.lock().unwrap().take() else {
                return Err("duplicate unlock".into());
            };
            reply.recv_timeout(Duration::from_secs(18)).unwrap();
            Ok(Some(RelayPassword { value: "unlocked-password".into(), own_key: true }))
        });
        let waiting = tokio::time::timeout(Duration::from_secs(14), state.rx.recv())
            .await.unwrap().unwrap();
        let reason = waiting.result.as_ref().err().unwrap();
        unlock.send(()).unwrap();
        assert!(manual::busy(reason), "{reason}");
        assert!(state.apply(std::slice::from_ref(&profile), waiting).is_none());
        let notice = &state.failures[&profile.prefix()];
        assert_eq!(notice.reason, "Waiting for secure storage…");
        assert!(notice.connect);
        let ready = tokio::time::timeout(Duration::from_secs(3), state.rx.recv())
            .await.unwrap().unwrap();
        let (_, secrets) = state.apply(&[profile], ready).unwrap();
        assert_eq!(secrets.relay.as_ref().map(|relay| relay.value.as_str()), Some("unlocked-password"));
    }

    #[tokio::test]
    async fn ssh_migration_provider_error_stops_after_one_attempt() {
        let profile = ConnectionProfile { save_password: true, ..Default::default() };
        let ctx = egui::Context::default();
        let mut state = StartupCredentials::default();
        state.start_job(&profile, &ctx, Purpose::MigrateSsh, |_| {
            Err("No Secret Service provider".into())
        });
        let first = state.rx.recv().await.unwrap();
        assert!(state.apply(std::slice::from_ref(&profile), first).is_none());
        assert!(!state.pending.contains_key(&profile.prefix()));
        assert!(tokio::time::timeout(Duration::from_millis(1100), state.rx.recv()).await.is_err());
    }

    #[test]
    fn credential_retry_delay_is_bounded_exponential_backoff() {
        let delays = (0..=7)
            .map(|attempt| credential_retry_delay(attempt).as_secs())
            .collect::<Vec<_>>();
        assert_eq!(delays, [1, 2, 4, 8, 16, 16, 16, 16]);
    }

    #[test]
    fn cancelling_a_silent_lookup_releases_the_turn_and_allows_shutdown() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (finished, closed) = std::sync::mpsc::channel();
        let session = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let profile = ConnectionProfile { save_password: true, ..Default::default() };
                let mut state = StartupCredentials::default();
                let (started, ready) = oneshot::channel();
                let provider = std::sync::Mutex::new(Some((started, held)));
                state.start(&profile, &egui::Context::default(), move |_| {
                    let (started, held) = provider.lock().unwrap().take().unwrap();
                    started.send(()).unwrap();
                    let _ = held.recv_timeout(Duration::from_secs(5));
                    Ok(Some(RelayPassword { value: "too late".into(), own_key: true }))
                });
                tokio::time::timeout(Duration::from_secs(1), ready)
                    .await
                    .unwrap()
                    .unwrap();
                state.cancel(&profile.prefix());
                let _turn =
                    tokio::time::timeout(Duration::from_secs(1), state.wallet_turn.acquire())
                        .await
                        .unwrap()
                        .unwrap();
                assert!(state.pending.is_empty());
                assert!(state.rx.try_recv().is_err());
            });
            drop(runtime);
            finished.send(()).unwrap();
        });
        let outcome = closed.recv_timeout(Duration::from_secs(3));
        let _ = release.send(());
        session.join().unwrap();
        outcome.expect("a credential provider cannot hold runtime shutdown");
    }

    #[tokio::test]
    async fn cancelled_or_replaced_profile_cannot_apply_stale_startup_result() {
        let profile = ConnectionProfile {
            auto_connect: true,
            save_password: false,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut state = StartupCredentials::default();
        let event = |generation, result: PasswordLoad| CredentialEvent {
            generation,
            profile: profile.clone(),
            result: result.map(|relay| StartupSecrets {
                relay: relay.map(|value| RelayPassword { value, own_key: true }),
                saved_ssh: None,
            }),
        };
        state.start(&profile, &ctx, |_| Ok(None));
        let old_generation = state.generation;
        state.cancel(&profile.prefix());
        assert!(state
            .apply(
                std::slice::from_ref(&profile),
                event(old_generation, Ok(Some("old".into())))
            )
            .is_none());
        state.start(&profile, &ctx, |_| Ok(None));
        let generation = state.generation;
        assert!(state
            .apply(
                std::slice::from_ref(&profile),
                event(old_generation, Ok(Some("old".into())))
            )
            .is_none());
        assert!(state
            .apply(
                std::slice::from_ref(&profile),
                event(generation, Err(manual::BUSY_MESSAGE.into()))
            )
            .is_none());
        assert!(state.pending.contains_key(&profile.prefix()));

        let changed = ConnectionProfile {
            host: "changed".into(),
            ..profile.clone()
        };
        assert!(state
            .apply(&[changed], event(generation, Ok(Some("old".into()))))
            .is_none());
        assert!(state.pending.is_empty());
    }

    #[tokio::test]
    async fn startup_worker_checks_a_saved_password_off_the_calling_thread() {
        let profile = ConnectionProfile {
            auto_connect: true,
            save_password: true,
            ..Default::default()
        };
        let mut state = StartupCredentials::default();
        let calling_thread = std::thread::current().id();
        fn fake_wallet(_: &ConnectionProfile) -> RelayLoad {
            Ok(Some(RelayPassword { value: format!("{:?}", std::thread::current().id()), own_key: true }))
        }
        state.start(&profile, &egui::Context::default(), fake_wallet);
        let event = tokio::time::timeout(Duration::from_secs(5), state.rx.recv())
            .await
            .unwrap()
            .unwrap();
        let (_, secrets) = state.apply(&[profile], event).unwrap();
        let password = secrets.relay.unwrap().value;
        assert_ne!(password, format!("{calling_thread:?}"));
        assert!(password.starts_with("ThreadId("));
    }

    #[test]
    fn no_encoded_relay_values_under_fork_source() {
        fn check(dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    check(&path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    let needle = concat!("relay:", "v1").as_bytes();
                    assert!(!bytes.windows(needle.len()).any(|part| part == needle), "{}", path.display());
                }
            }
        }
        check(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fork"));
    }

    #[tokio::test]
    async fn pending_lookup_does_not_change_irc_relay_buffers() {
        let ctx = egui::Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let profile = ConnectionProfile {
            label: "other-relay".into(),
            auto_connect: true,
            save_password: true,
            ..Default::default()
        };
        app.profiles.push(profile.clone());
        app.fork
            .credentials
            .start(&profile, &ctx, |_| Err("No Secret Service provider".into()));
        app.process_response(
            "irc-relay",
            serde_json::from_value(serde_json::json!({
                "request_id": "_list_buffers",
                "body": [{
                    "id": 42, "number": 1, "name": "irc.libera.#rust", "short_name": "#rust",
                    "local_variables": {"plugin": "irc", "type": "channel", "server": "libera"}
                }]
            }))
            .unwrap(),
        );
        use crate::fork::tests::fixtures::{event, line, snapshot};
        use serde_json::json;
        snapshot(&mut app, "irc-relay", 42, vec![line(
            1, "IRC backlog", json!(["irc_privmsg", "nick_alice"])
        )]);
        event(&mut app, "irc-relay", "buffer_line_added", 42, line(
            2, "IRC live message", json!(["irc_privmsg", "nick_alice"])
        ));
        let event = tokio::time::timeout(Duration::from_secs(5), app.fork.credentials.rx.recv())
            .await
            .unwrap()
            .unwrap();
        app.fork.credentials.tx.send(event).unwrap();
        poll(&mut app, &ctx);

        assert!(app.connections.is_empty());
        assert!(app.fork.credentials.pending.contains_key(&profile.prefix()));
        assert!(app.fork.credentials.failures.contains_key(&profile.prefix()));
        assert_eq!(app.buffers.len(), 1);
        let buffer = &app.buffers[0];
        assert_eq!(buffer.id, "irc-relay/42");
        assert_eq!(buffer.full_name, "irc-relay/irc.libera.#rust");
        assert_eq!(buffer.plugin, "irc");
        assert_eq!(buffer.kind, "channel");
        assert_eq!(buffer.server, "libera");
        assert_eq!(
            buffer.messages.iter().map(|line| line.plain_message.as_str()).collect::<Vec<_>>(),
            ["IRC backlog", "IRC live message"],
        );
    }

}
