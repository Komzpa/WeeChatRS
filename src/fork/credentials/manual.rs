use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use super::{delete_keys, spawn_wallet_worker};
use crate::ui::app::{ConnectionProfile, WeeChatApp};

const RETRY: Duration = Duration::from_secs(1);
pub(super) const BUSY_MESSAGE: &str = "Credential store is busy";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Edit,
    Delete,
}
pub(crate) struct Pending {
    profile: ConnectionProfile,
    keys: Vec<String>,
    result: Option<mpsc::Receiver<Result<(), String>>>,
    retry_at: Instant,
}

pub(super) struct Session {
    profile: ConnectionProfile,
    relay: String,
    ssh: String,
}

pub(super) struct Prompt {
    profile: ConnectionProfile,
    generation: u64,
    pub(super) relay: String,
    pub(super) ssh: String,
    checked_relay: Option<String>,
}

impl Prompt {
    pub(super) fn matches(&self, prefix: &str) -> bool {
        self.profile.prefix() == prefix
    }
}

pub(super) fn same_relay_endpoint(a: &ConnectionProfile, b: &ConnectionProfile) -> bool {
    a.backend_type == b.backend_type
        && a.host == b.host
        && a.port == b.port
        && a.use_ssl == b.use_ssl
        && a.accept_invalid_certs == b.accept_invalid_certs
        && a.nick == b.nick
        && a.username == b.username
        && a.sasl_username == b.sasl_username
        && a.client_cert == b.client_cert
        && a.client_key == b.client_key
        && a.ssh_enabled == b.ssh_enabled
        && (!a.ssh_enabled || same_ssh_endpoint(a, b))
}

pub(super) fn same_ssh_endpoint(a: &ConnectionProfile, b: &ConnectionProfile) -> bool {
    a.ssh_host == b.ssh_host
        && a.ssh_port == b.ssh_port
        && a.ssh_user == b.ssh_user
        && a.ssh_auth == b.ssh_auth
        && a.ssh_key_file == b.ssh_key_file
}

pub(super) fn session(app: &WeeChatApp, profile: &ConnectionProfile) -> (String, String) {
    let Some(saved) = app.fork.credentials.sessions.get(&profile.prefix()) else {
        return (String::new(), String::new());
    };
    if !same_relay_endpoint(&saved.profile, profile) {
        return (String::new(), String::new());
    }
    let ssh = if same_ssh_endpoint(&saved.profile, profile) {
        saved.ssh.clone()
    } else {
        String::new()
    };
    (saved.relay.clone(), ssh)
}

fn remember(app: &mut WeeChatApp, profile: &ConnectionProfile, relay: String, ssh: String) {
    let prefix = profile.prefix();
    if relay.is_empty() && ssh.is_empty() {
        app.fork.credentials.sessions.remove(&prefix);
    } else {
        app.fork.credentials.sessions.insert(prefix, Session {
            profile: profile.clone(),
            relay,
            ssh,
        });
    }
}

pub(super) fn saved_profile(
    app: &mut WeeChatApp,
    old: Option<&ConnectionProfile>,
    new: &ConnectionProfile,
) {
    let (mut relay, mut ssh) = session(app, new);
    if let Some(old) = old {
        let prefix = old.prefix();
        // Find the old entry even when the profile was renamed. Rebind only
        // credentials whose endpoints are unchanged.
        let (old_relay, old_ssh) = session(app, old);
        (relay, ssh) = if same_relay_endpoint(old, new) {
            (old_relay, if same_ssh_endpoint(old, new) { old_ssh } else { String::new() })
        } else {
            (String::new(), String::new())
        };
        app.fork.credentials.resume_after_save(old, new);
        app.fork.credentials.sessions.remove(&prefix);
        if old.keyring_host_key() != new.keyring_host_key()
            || !same_relay_endpoint(old, new)
            || !same_ssh_endpoint(old, new)
            || (old.save_password && !new.save_password)
            || (old.ssh_save_password && !new.ssh_save_password)
        {
            app.fork.credentials.wallet_found.remove(&prefix);
        }
        if prefix != new.prefix() || !same_relay_endpoint(old, new) || !same_ssh_endpoint(old, new) {
            app.session_passwords.remove(&prefix);
            app.session_ssh_passwords.remove(&prefix);
        }
    }
    if !app.editing_password.is_empty() {
        relay.clone_from(&app.editing_password);
    }
    if !app.editing_ssh_password.is_empty() {
        ssh.clone_from(&app.editing_ssh_password);
    }
    remember(app, new, relay, ssh);
}

pub(super) fn busy(error: &str) -> bool {
    error.contains(BUSY_MESSAGE)
}

pub(super) fn prompt_dismissed(error: &str) -> bool {
    error.to_ascii_lowercase().contains("ss error: prompt dismissed")
}

impl Pending {
    pub(super) fn matches(&self, prefix: &str) -> bool {
        self.profile.prefix() == prefix
    }

    fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(), String>> {
        if self.result.is_none() {
            let delay = self.retry_at.saturating_duration_since(Instant::now());
            if !delay.is_zero() {
                ctx.request_repaint_after(delay);
                return None;
            }
            let (tx, rx) = mpsc::sync_channel(1);
            let (keys, ctx) = (self.keys.clone(), ctx.clone());
            if let Err(error) = spawn_wallet_worker(move || {
                let _ = tx.send(super::ssh_migration::delete_credentials(keys));
                ctx.request_repaint();
            }) {
                return Some(Err(error));
            }
            self.result = Some(rx);
        }
        match self.result.as_ref().unwrap().try_recv() {
            Ok(Err(error)) if busy(&error) => {
                self.result = None;
                self.retry_at = Instant::now() + RETRY;
                ctx.request_repaint_after(RETRY);
                None
            }
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("Credential worker stopped".into())),
        }
    }
}

pub(crate) fn blocks_add(app: &WeeChatApp) -> bool {
    app.fork.credentials.manual.is_some() || app.fork.credentials.prompt.is_some()
}

pub(crate) fn actions_enabled(app: &WeeChatApp) -> bool {
    app.fork.credentials.actions_enabled(app.conn_show_add)
}

pub(crate) fn begin(app: &mut WeeChatApp, idx: usize, action: Action, ctx: &egui::Context) {
    if !actions_enabled(app) {
        return;
    }
    let Some(profile) = app.profiles.get(idx).cloned() else {
        return;
    };
    app.fork.credentials.manual_error = None;
    match action {
        Action::Edit => {
            app.fork.credentials.suspend_for_edit(&profile, ctx);
            app.editing_password.clear();
            app.editing_ssh_password.clear();
            app.profile_save_error = None;
            app.editing_profile = profile;
            app.editing_profile_idx = Some(idx);
            app.conn_show_add = true;
        }
        Action::Delete => {
            app.fork.credentials.cancel(&profile.prefix());
            #[cfg(target_os = "linux")]
            super::kwallet::retry_open();
            let keys = delete_keys(
                &profile,
                &app.profiles
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != idx)
                    .map(|(_, other)| other.clone())
                    .collect::<Vec<_>>(),
            ).collect();
            app.fork.credentials.manual = Some(Pending {
                profile,
                keys,
                result: None,
                retry_at: Instant::now(),
            });
        }
    }
    ctx.request_repaint();
}

pub(super) fn poll(app: &mut WeeChatApp, ctx: &egui::Context) {
    let Some(action) = &mut app.fork.credentials.manual else {
        return;
    };
    let Some(idx) = app.profiles.iter().position(|profile| profile == &action.profile) else {
        app.fork.credentials.manual = None;
        return;
    };
    let Some(result) = action.poll(ctx) else {
        return;
    };
    let prefix = app.fork.credentials.manual.take().unwrap().profile.prefix();
    match result {
        Ok(()) => {
            app.profiles.remove(idx);
            crate::fork::session::profile_deleted(app, &prefix);
            app.fork.credentials.sessions.remove(&prefix);
            app.fork.credentials.wallet_found.remove(&prefix);
            app.session_passwords.remove(&prefix);
            app.session_ssh_passwords.remove(&prefix);
        }
        Err(error) => {
            let error = format!("Could not remove saved passwords: {error}. The profile was kept.");
            app.fork.credentials.manual_error = Some((prefix, error));
        }
    }
}

pub(crate) const SSH_INPUT_HINT: &str = "Type a password or passphrase";
pub(crate) const WALLET_NOTE: &str =
    "A password saved for this connection is in the wallet and is used when connecting.";

const OLD_KEY_NOTE: &str =
    "The saved password stays with the old name or address. Type it again to save it for this connection.";

pub(crate) fn edit_note(app: &WeeChatApp, ui: &mut egui::Ui) {
    let Some(old) = app.editing_profile_idx.and_then(|idx| app.profiles.get(idx)) else {
        return;
    };
    let hit = app.fork.credentials.wallet_found.get(&old.prefix());
    if matches!(hit, Some(super::WalletHit::OwnKey))
        && old.keyring_host_key() != app.editing_profile.keyring_host_key()
    {
        ui.label(if old.save_password && !app.editing_profile.save_password {
            "The saved password will be removed."
        } else {
            OLD_KEY_NOTE
        });
    } else if hit.is_some()
        && same_relay_endpoint(old, &app.editing_profile)
        && same_ssh_endpoint(old, &app.editing_profile)
    {
        ui.label(WALLET_NOTE);
    }
}

pub(super) fn open_prompt(
    app: &mut WeeChatApp,
    profile: ConnectionProfile,
    generation: u64,
    checked_relay: Option<String>,
    ctx: &egui::Context,
) {
    let (relay, ssh) = session(app, &profile);
    app.fork.credentials.prompt = Some(Prompt { profile, generation, relay, ssh, checked_relay });
    app.open_connections(ctx);
}

pub(crate) fn cancel_edit(app: &mut WeeChatApp) {
    app.fork.credentials.resume_after_cancel();
}

pub(crate) fn connections_should_close(app: &WeeChatApp, ui: &egui::Ui) -> bool {
    ui.input(|i| i.viewport().close_requested()
        || (app.fork.credentials.prompt.is_none() && i.key_pressed(egui::Key::Escape)))
}

pub(super) fn close_prompt(app: &mut WeeChatApp) {
    app.fork.credentials.prompt = None;
}

pub(crate) fn close_connections(app: &mut WeeChatApp) {
    close_prompt(app);
    if app.conn_show_add {
        cancel_edit(app);
        app.conn_show_add = false;
        app.editing_profile = ConnectionProfile::default();
        app.editing_password.clear();
        app.editing_ssh_password.clear();
        app.editing_profile_idx = None;
        app.profile_save_error = None;
        if let Ok(mut test) = app.ssh_test.lock() {
            *test = None;
        }
    }
}

pub(crate) fn show_prompt(app: &mut WeeChatApp, ctx: &egui::Context) {
    let Some(prompt) = app.fork.credentials.prompt.as_mut() else {
        return;
    };
    if !app.profiles.contains(&prompt.profile) {
        close_prompt(app);
        return;
    }

    let modal = egui::Modal::new(egui::Id::unique(("session-password", prompt.generation))).show(ctx, |ui| {
        ui.heading("Connect for this session");
        ui.label(&prompt.profile.label);
        if prompt.checked_relay.is_none() {
            let label = if prompt.profile.backend_type == crate::ui::app::BackendType::Injected {
                "API token"
            } else {
                "Password"
            };
            ui.add(egui::TextEdit::singleline(&mut prompt.relay).password(true).hint_text(label));
        }
        if let Some(label) = prompt.profile.ssh_secret_needed() {
            ui.add(egui::TextEdit::singleline(&mut prompt.ssh).password(true).hint_text(label));
        }
        let mut submit = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            submit = ui.button("OK").clicked();
            cancel = ui.button("Cancel").clicked();
        });
        (submit, cancel)
    });
    if modal.inner.0 {
        let prompt = app.fork.credentials.prompt.take().unwrap();
        let password = match prompt.checked_relay {
            Some(password) => password,
            None => prompt.relay.clone(),
        };
        remember(app, &prompt.profile, prompt.relay, prompt.ssh.clone());
        connect(app, &prompt.profile, password, prompt.ssh, ctx);
    } else if modal.inner.1 || modal.should_close() {
        close_prompt(app);
    }
}

pub(super) fn connect(
    app: &mut WeeChatApp,
    profile: &ConnectionProfile,
    relay: String,
    ssh: String,
    ctx: &egui::Context,
) {
    prepare_connection(app, profile, ssh);
    app.do_connect(profile, relay, ctx);
}

pub(super) fn prepare_connection(app: &mut WeeChatApp, profile: &ConnectionProfile, ssh: String) {
    // Bridge to do_connect and its TOTP continuation. An empty SSH entry is
    // a checked miss and keeps do_connect from repeating the provider call.
    let prefix = profile.prefix();
    app.session_passwords.remove(&prefix);
    app.session_ssh_passwords.insert(prefix, ssh);
}

#[derive(Clone, Copy)]
pub(crate) enum ConnectAction {
    Check,
    EnterPassword,
    WithoutPassword,
}

pub(crate) fn record_connect(
    index: usize,
    deferred: &mut Option<(usize, ConnectAction)>,
) -> bool {
    *deferred = Some((index, ConnectAction::Check));
    true
}

pub(super) fn handle_connect(
    app: &mut WeeChatApp,
    idx: usize,
    action: ConnectAction,
    ctx: &egui::Context,
) {
    if !actions_enabled(app) {
        return;
    }
    let Some(profile) = app.profiles.get(idx).cloned() else {
        return;
    };
    let prefix = profile.prefix();
    match action {
        ConnectAction::Check => {
            #[cfg(target_os = "linux")]
            super::kwallet::retry_open();
            app.fork.credentials.manual_error = None;
            app.fork.credentials.begin_manual(&profile, ctx);
            ctx.request_repaint();
        }
        ConnectAction::EnterPassword => {
            let Some(failure) = app.fork.credentials.failures.remove(&prefix) else {
                return;
            };
            app.fork.credentials.cancel(&prefix);
            open_prompt(app, profile, failure.generation, failure.checked_relay, ctx);
        }
        ConnectAction::WithoutPassword => {
            let (_, ssh) = session(app, &profile);
            connect(app, &profile, String::new(), ssh, ctx);
        }
    }
}

pub(crate) fn queue(
    app: &mut WeeChatApp,
    connect: Option<(usize, ConnectAction)>,
    edit: Option<usize>,
    delete: Option<usize>,
    ctx: &egui::Context,
) -> (Option<usize>, Option<usize>) {
    if let Some(idx) = delete {
        begin(app, idx, Action::Delete, ctx);
    } else if let Some(idx) = edit {
        begin(app, idx, Action::Edit, ctx);
    } else if let Some((idx, action)) = connect {
        handle_connect(app, idx, action, ctx);
    }
    // Every action above is deferred. Keep the upstream synchronous branches in place.
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_relay_password_follows_only_the_same_active_ssh_route() {
        let profile = ConnectionProfile {
            label: "relay".into(),
            ssh_enabled: true,
            ssh_host: "jump-a.invalid".into(),
            ssh_port: Some(2222),
            ssh_user: "alice".into(),
            ..Default::default()
        };
        let mut app = crate::fork::tests::fixtures::app();
        remember(&mut app, &profile, "relay A".into(), "ssh A".into());
        assert_eq!(session(&app, &profile), ("relay A".into(), "ssh A".into()));
        for changed in [
            ConnectionProfile { ssh_host: "jump-b.invalid".into(), ..profile.clone() },
            ConnectionProfile { ssh_port: Some(2223), ..profile.clone() },
            ConnectionProfile { ssh_user: "bob".into(), ..profile.clone() },
        ] {
            assert_eq!(session(&app, &changed), (String::new(), String::new()));
        }
    }

    #[test]
    fn deleting_a_profile_discards_only_its_room_state() {
        use crate::fork::{session::SavedReadMarker, tests::fixtures::*};
        let ctx = egui::Context::default();
        let mut app = app();
        let profile = ConnectionProfile { label: "relay".into(), ..Default::default() };
        app.profiles.push(profile.clone());
        let room = "relay/matrix.home.#room:example.org";
        let other = "other/matrix.home.#room:example.org";
        let marker: SavedReadMarker = serde_json::from_value(serde_json::json!({
            "line_id": "1", "timestamp_nanos": 42
        })).unwrap();
        app.fork.session.read_markers.insert(room.into(), marker.clone());
        app.fork.session.read_markers.insert(other.into(), marker);
        app.fork.session.last_chat_buffer_name = Some(room.into());
        begin(&mut app, 0, Action::Delete, &ctx);
        let (provider, reply) = mpsc::sync_channel(1);
        provider.send(Ok(())).unwrap();
        app.fork.credentials.manual.as_mut().unwrap().result = Some(reply);
        poll(&mut app, &ctx);
        assert!(app.profiles.is_empty());
        assert!(app.fork.session.last_chat_buffer_name.is_none());
        assert!(!app.fork.session.read_markers.contains_key(room));
        assert!(app.fork.session.read_markers.contains_key(other));
        buffers(&mut app, "relay", vec![matrix_room(7)]);
        app.select_buffer("relay/7".into());
        assert!(app.fork.session.last_chat_buffer_name.is_none());
    }

    #[test]
    fn failed_password_cleanup_keeps_the_profile_until_delete_is_retried() {
        let ctx = egui::Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let profile = ConnectionProfile {
            ssh_host: "jump.example".into(),
            ssh_user: "operator".into(),
            ssh_save_password: true,
            ..Default::default()
        };
        let ssh_key = profile.ssh_keyring_key();
        let relay_key = profile.keyring_host_key();
        let entries = std::cell::RefCell::new(std::collections::HashMap::from([
            (relay_key.clone(), "relay-secret".to_owned()),
            (ssh_key.clone(), "ssh-secret".to_owned()),
        ]));
        app.profiles.push(profile.clone());
        remember(&mut app, &profile, "relay session".into(), "SSH session".into());
        app.session_passwords.insert(profile.prefix(), "synthetic".into());

        for fail in [true, false] {
            begin(&mut app, 0, Action::Delete, &ctx);
            let pending = app.fork.credentials.manual.as_mut().unwrap();
            let keys = pending.keys.clone();
            assert!(keys.iter().any(|key| key == "ssh:@operator@jump.example"));
            let result = super::super::ssh_migration::remove_with_rollback(
                &keys,
                |key| Ok(entries.borrow().get(key).cloned()),
                |key| {
                    if fail && key == &ssh_key {
                        return Err("provider refused deletion".into());
                    }
                    entries.borrow_mut().remove(key);
                    Ok(())
                },
                |key, secret| {
                    entries.borrow_mut().insert(key.clone(), secret.to_owned());
                    Ok(())
                },
            );
            let (provider, reply) = mpsc::sync_channel(1);
            provider.send(result).unwrap();
            pending.result = Some(reply);
            poll(&mut app, &ctx);
            if fail {
                assert!(app.profiles[0] == profile);
                assert_eq!(entries.borrow().get(&relay_key).map(String::as_str), Some("relay-secret"));
                assert_eq!(entries.borrow().get(&ssh_key).map(String::as_str), Some("ssh-secret"));
                assert!(app.session_passwords.contains_key(&profile.prefix()));
                assert!(app.fork.credentials.sessions.contains_key(&profile.prefix()));
                let error = &app.fork.credentials.manual_error.as_ref().unwrap().1;
                assert!(error.contains("provider refused deletion"));
            }
        }
        assert!(entries.borrow().is_empty());
        assert!(app.profiles.is_empty());
        assert!(!app.session_passwords.contains_key(&profile.prefix()));
        assert!(!app.fork.credentials.sessions.contains_key(&profile.prefix()));
    }

    #[test]
    fn deletion_waits_for_the_real_outcome() {
        let ctx = egui::Context::default();
        let mut app = crate::fork::tests::fixtures::app();
        app.profiles.push(ConnectionProfile::default());
        begin(&mut app, 0, Action::Delete, &ctx);
        let (provider, reply) = mpsc::sync_channel(1);
        app.fork.credentials.manual.as_mut().unwrap().result =
            Some(reply);

        poll(&mut app, &ctx);
        assert_eq!(app.profiles.len(), 1);
        assert!(app.fork.credentials.manual_error.is_none());
        assert!(app.fork.credentials.manual.is_some());

        provider.send(Ok(())).unwrap();
        poll(&mut app, &ctx);
        assert!(app.profiles.is_empty());
        assert!(app.fork.credentials.manual_error.is_none());
    }

    #[tokio::test]
    async fn profile_deletion_retries_when_the_wallet_is_busy() {
        let ctx = egui::Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let profile = ConnectionProfile::default();
        app.profiles.push(profile.clone());
        app.fork.credentials.start(&profile, &ctx, |_| Ok(Some(super::super::RelayPassword { value: "stale".into(), own_key: true })));
        let stale = app.fork.credentials.rx.recv().await.unwrap();
        begin(&mut app, 0, Action::Delete, &ctx);
        app.fork.credentials.tx.send(stale).unwrap();

        let (provider, reply) = mpsc::sync_channel(1);
        app.fork.credentials.manual.as_mut().unwrap().result = Some(reply);
        super::super::poll(&mut app, &ctx);
        assert!(app.fork.credentials.pending.is_empty());
        assert!(app.connections.is_empty());
        assert_eq!(app.profiles.len(), 1);

        provider.send(Err(BUSY_MESSAGE.into())).unwrap();
        poll(&mut app, &ctx);
        let pending = app.fork.credentials.manual.as_ref().expect("deletion should retry");
        assert!(pending.result.is_none());
        assert!(pending.retry_at > Instant::now());

        app.fork.credentials.cancel(&profile.prefix());
        assert!(app.fork.credentials.manual.is_some());
    }
}
