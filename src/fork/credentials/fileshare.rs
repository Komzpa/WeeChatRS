use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

use super::{manual::busy, spawn_wallet_worker, PasswordLoad};
use crate::{
    fork::ui::deferred::Destination,
    ui::{app::WeeChatApp, fileshare::FileShareService, secure_storage},
};

type Passwords = (String, String);

struct Lookup {
    url: String,
    rx: mpsc::Receiver<Result<Passwords, String>>,
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<Lookup>,
    retry_at: Option<Instant>,
    cached: HashMap<String, Passwords>,
    upload: Option<Upload>,
}

fn load_passwords(url: &str, mut load: impl FnMut(&str) -> PasswordLoad) -> Result<Passwords, String> {
    let mut checked = |kind| match load(&WeeChatApp::jirafeau_keychain_key(kind, url)) {
        Ok(value) => Ok(value.unwrap_or_default()),
        Err(error) if busy(&error) => Err(error),
        Err(error) => {
            log::warn!("reading Jirafeau {kind} password: {error}");
            Ok(String::new())
        }
    };
    Ok((checked("upload")?, checked("download")?))
}

fn apply(app: &mut WeeChatApp, (upload, download): Passwords) {
    if let Some(previous) = app.jirafeau_pw_loaded_for.replace(app.jirafeau_url.clone()) {
        app.fork.credentials.fileshare.cached.insert(previous, (
            std::mem::take(&mut app.jirafeau_upload_pw),
            std::mem::take(&mut app.jirafeau_download_pw),
        ));
    }
    app.jirafeau_upload_pw = upload;
    app.jirafeau_download_pw = download;
}

fn ensure_loaded(app: &mut WeeChatApp, ctx: Option<&egui::Context>) -> bool {
    if app.jirafeau_pw_loaded_for.as_ref() == Some(&app.jirafeau_url) {
        return true;
    }
    let state = &mut app.fork.credentials.fileshare;
    if let Some(lookup) = &state.pending {
        let reply = match lookup.rx.try_recv() {
            Ok(reply) => reply,
            Err(mpsc::TryRecvError::Empty) => {
                if let Some(ctx) = ctx {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                return false;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                log::warn!("Jirafeau credential worker stopped");
                Ok(Passwords::default())
            }
        };
        let lookup = state.pending.take().unwrap();
        match reply {
            Ok(passwords) => {
                state.cached.insert(lookup.url, passwords);
            }
            Err(_) => state.retry_at = Some(Instant::now() + Duration::from_secs(1)),
        }
    }

    if let Some(passwords) = state.cached.remove(&app.jirafeau_url) {
        apply(app, passwords);
        return true;
    }
    if let Some(delay) = state.retry_at.and_then(|at| at.checked_duration_since(Instant::now())) {
        if let Some(ctx) = ctx {
            ctx.request_repaint_after(delay);
        }
        return false;
    }

    let (tx, rx) = mpsc::sync_channel(1);
    let url = app.jirafeau_url.clone();
    let worker_url = url.clone();
    let repaint = ctx.cloned();
    if let Err(error) = spawn_wallet_worker(move || {
        let reply = load_passwords(&worker_url, secure_storage::load_by_key_checked);
        let _ = tx.send(reply);
        if let Some(ctx) = repaint {
            ctx.request_repaint();
        }
    }) {
        log::warn!("reading Jirafeau passwords: {error}");
        apply(app, Passwords::default());
        return true;
    }
    state.pending = Some(Lookup { url, rx });
    false
}

pub(crate) fn show_status(app: &mut WeeChatApp, ui: &mut egui::Ui, url_focused: bool) -> bool {
    if url_focused {
        return app.jirafeau_pw_loaded_for.as_ref() == Some(&app.jirafeau_url);
    }
    let ready = ensure_loaded(app, Some(ui.ctx()));
    if !ready {
        ui.label("Waiting for secure storage…");
        ui.end_row();
    }
    ready
}

struct Upload {
    destination: Destination,
    url: String,
    path: Option<PathBuf>,
}

pub(crate) fn ready_to_upload(app: &mut WeeChatApp, id: &str, path: &Option<PathBuf>) -> bool {
    if ensure_loaded(app, None) {
        return true;
    }
    if app.fork.credentials.fileshare.upload.is_none() {
        app.fork.credentials.fileshare.upload = Some(Upload {
            destination: Destination::capture(app, id.to_owned()),
            url: app.jirafeau_url.clone(),
            path: path.clone(),
        });
        app.file_share_error = Some("Waiting for secure storage before uploading…".into());
    }
    false
}

pub(super) fn poll(app: &mut WeeChatApp, ctx: &egui::Context) {
    let Some(upload) = &app.fork.credentials.fileshare.upload else { return; };
    if upload.url != app.jirafeau_url
        || app.file_share_service != FileShareService::Jirafeau
        || !upload.destination.current(app)
    {
        app.fork.credentials.fileshare.upload = None;
        app.file_share_error = Some("The upload destination or service changed.".into());
        return;
    }
    if app.file_share_progress.is_some() || !ensure_loaded(app, Some(ctx)) {
        return;
    }
    let upload = app.fork.credentials.fileshare.upload.take().unwrap();
    app.start_upload(upload.destination.id().to_owned(), upload.path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fork::credentials::manual::BUSY_MESSAGE;

    #[test]
    fn unavailable_jirafeau_credentials_use_upstream_defaults_for_this_session() {
        let ctx = egui::Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx));
        app.jirafeau_url = "https://share.example".into();
        let passwords = load_passwords(&app.jirafeau_url, |_| Err("No Secret Service provider".into())).unwrap();
        apply(&mut app, passwords);
        assert!(app.jirafeau_upload_pw.is_empty());
        assert!(app.jirafeau_download_pw.is_empty());
        assert_eq!(app.jirafeau_pw_loaded_for.as_ref(), Some(&app.jirafeau_url));
        assert!(ensure_loaded(&mut app, None));
    }

    #[tokio::test]
    async fn the_first_irc_upload_resumes_when_its_credential_reply_arrives() {
        use crate::fork::tests::fixtures;
        let ctx = egui::Context::default();
        let mut app = fixtures::app();
        fixtures::buffers(&mut app, "relay", vec![fixtures::irc_channel(10)]);
        let path = std::path::PathBuf::from("missing-synthetic-test-file");
        let (tx, rx) = mpsc::sync_channel(1);
        app.fork.credentials.fileshare.pending = Some(Lookup {
            url: app.jirafeau_url.clone(),
            rx,
        });

        app.start_upload("relay/10".into(), Some(path));
        assert!(app.file_share_progress.is_none());
        tx.send(Ok(Passwords::default())).unwrap();
        super::super::poll(&mut app, &ctx);
        assert!(app.file_share_progress.is_some(), "IRC must reach the upstream upload path");
        // No yield after dispatch, so the actual upload task cannot run.
    }

    #[test]
    fn busy_download_preserves_the_lookup_and_a_late_reply_populates_the_fields() {
        let mut app = crate::fork::tests::fixtures::app();
        app.jirafeau_url = "https://share.example".into();
        let url = app.jirafeau_url.clone();
        assert_eq!(load_passwords(&url, |key| {
            if key.contains(":upload:") { Ok(Some("upload".into())) } else { Err(BUSY_MESSAGE.into()) }
        }), Err(BUSY_MESSAGE.into()));

        let (tx, rx) = mpsc::sync_channel(1);
        app.fork.credentials.fileshare.pending = Some(Lookup { url, rx });
        assert!(!ready_to_upload(&mut app, "relay/10", &None));
        assert!(app.jirafeau_pw_loaded_for.is_none());
        tx.send(Ok((String::new(), "protected".into()))).unwrap();
        assert!(ready_to_upload(&mut app, "relay/10", &None));
        assert!(app.jirafeau_upload_pw.is_empty());
        assert_eq!(app.jirafeau_download_pw, "protected");
        assert!(app.fork.credentials.fileshare.pending.is_none());
    }

    #[tokio::test]
    async fn irc_file_share_stays_bound_through_credentials_and_upload_dispatch() {
        use crate::fork::{
            tests::{fixtures, ui::capture_relay},
            ui::finish_frame,
        };

        for close_before_reply in [true, false] {
            let (mut app, requests) = capture_relay(fixtures::app());
            let ctx = egui::Context::default();
            app.file_share_service = FileShareService::Jirafeau;
            fixtures::buffers(&mut app, "relay", vec![fixtures::irc_channel(10)]);
            let (tx, rx) = mpsc::sync_channel(1);
            app.fork.credentials.fileshare.pending = Some(Lookup {
                url: app.jirafeau_url.clone(),
                rx,
            });

            let close_and_reopen = |app: &mut WeeChatApp| {
                fixtures::event(app, "relay", "buffer_closed", 10, serde_json::Value::Null);
                fixtures::buffers(app, "relay", vec![fixtures::irc_channel(10)]);
                assert!(app.buffer_by_id("relay/10").is_some());
            };

            app.start_upload("relay/10".into(), Some("synthetic-upload".into()));
            assert!(app.file_share_progress.is_none());
            if close_before_reply {
                close_and_reopen(&mut app);
            }
            tx.send(Ok(Passwords::default())).unwrap();
            finish_frame(&mut app, &ctx);
            if close_before_reply {
                assert_eq!(
                    app.file_share_error.as_deref(),
                    Some("The upload destination or service changed.")
                );
            } else {
                assert!(app.file_share_progress.is_some(), "live IRC upload did not resume");
                close_and_reopen(&mut app);
            }
            assert!(app.file_share_progress.is_none(), "upload outlived its buffer");
            assert!(!app.file_share_uploading);
            assert!(!requests.lock().unwrap().iter().any(
                |request| matches!(request, crate::fork::tests::ui::Request::Send(..))
            ));
            // The current-thread runtime has not yielded to the upload task.
        }
    }
}
