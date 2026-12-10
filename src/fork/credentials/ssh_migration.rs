use std::sync::Mutex;

use super::{manual::BUSY_MESSAGE, PasswordLoad};
use crate::ui::app::{ConnectionProfile, WeeChatApp};

static MIGRATION: Mutex<()> = Mutex::new(());

pub(super) fn lock() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    MIGRATION.try_lock().map_err(|_| BUSY_MESSAGE.to_owned())
}

pub(crate) fn deferred(profile: &ConnectionProfile) -> bool {
    profile.ssh_save_password && (!profile.ssh_user.is_empty() || profile.ssh_port.is_some())
}

pub(super) fn migrated_profile(profile: &ConnectionProfile) -> Option<ConnectionProfile> {
    if !deferred(profile) {
        return None;
    }
    let mut migrated = profile.clone();
    // Run upstream's address and auth conversion without its one-shot key move.
    migrated.ssh_save_password = false;
    migrated.migrate_ssh_server();
    migrated.ssh_save_password = true;
    Some(migrated)
}

pub(super) fn apply(app: &mut WeeChatApp, profile: ConnectionProfile) -> ConnectionProfile {
    if let Some(migrated) = migrated_profile(&profile) {
        if let Some(current) = app
            .profiles
            .iter_mut()
            .find(|candidate| **candidate == profile)
        {
            *current = migrated.clone();
        }
        return migrated;
    }
    profile
}

pub(super) fn move_secret(
    profile: &ConnectionProfile,
    load: impl Fn(&str) -> PasswordLoad,
    save: impl FnOnce(&str, &str) -> Result<(), String>,
    delete: impl FnOnce(&str) -> Result<(), String>,
) -> PasswordLoad {
    let old_key = profile.ssh_keyring_key();
    let Some(migrated) = migrated_profile(profile) else {
        return load(&old_key);
    };
    let new_key = migrated.ssh_keyring_key();
    if new_key == old_key {
        return load(&old_key);
    }
    // Serialize with profile deletion. A late worker can then only observe
    // the checked absence of both keys once deletion has succeeded.
    let _migration = lock()?;
    let Some(secret) = load(&old_key)? else {
        // A previous run may have moved the secret before saving settings.
        return load(&new_key);
    };
    save(&new_key, &secret)?;
    delete(&old_key)?;
    Ok(Some(secret))
}

pub(super) fn delete_credentials(keys: Vec<String>) -> Result<(), String> {
    let _migration = lock()?;
    #[cfg(target_os = "linux")]
    if super::kwallet::use_kwallet() {
        return super::run_wallet(move || super::kwallet::delete_keys(&keys));
    }
    delete_from_keyring(keys)
}

pub(super) fn delete_from_keyring(keys: Vec<String>) -> Result<(), String> {
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    use crate::ui::secure_storage::{delete_by_key, load_by_key_checked, save_by_key};
    remove_with_rollback(&keys, |key| load_by_key_checked(key), |key| delete_by_key(key), |key, secret| save_by_key(key, secret))
}

pub(super) fn remove_with_rollback<K>(
    keys: &[K],
    load: impl Fn(&K) -> PasswordLoad,
    delete: impl Fn(&K) -> Result<(), String>,
    restore: impl Fn(&K, &str) -> Result<(), String>,
) -> Result<(), String> {
    // Snapshot all entries before making any changes. Include the failing
    // entry in rollback in case the provider changed it before replying.
    let mut entries = keys.iter().map(|key| {
        load(key).map(|secret| (key, secret))
    }).collect::<Result<Vec<_>, _>>()?;
    for index in 0..entries.len() {
        let (key, secret) = &entries[index];
        if secret.is_none() {
            continue;
        }
        if let Err(error) = delete(key) {
            let mut failures = Vec::new();
            for (key, secret) in entries.drain(..=index).rev() {
                if let Some(secret) = secret {
                    if let Err(restore_error) = restore(key, &secret) {
                        failures.push(restore_error);
                    }
                }
            }
            return if failures.is_empty() {
                Err(error)
            } else {
                Err(format!("{error}. Could not restore every saved credential: {}", failures.join("; ")))
            };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicU8, Ordering},
            Arc,
        },
        time::Duration,
    };

    use super::*;
    use crate::fork::credentials::{poll_startup, Purpose, StartupSecrets};

    #[tokio::test]
    async fn legacy_ssh_migration_retries_unlock_and_copy_before_replacing_the_profile() {
        let ctx = egui::Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let mut profile = ConnectionProfile {
            label: "demo".into(),
            ssh_host: "jump.example".into(),
            ssh_user: "operator".into(),
            ssh_port: Some(2222),
            ssh_save_password: true,
            ..Default::default()
        };
        profile.migrate_ssh_server();
        let old_key = profile.ssh_keyring_key();
        let new_key = "ssh:demo@operator@jump.example:2222";
        assert_eq!(profile.ssh_user, "operator");
        assert_eq!(profile.ssh_port, Some(2222));
        app.profiles.push(profile.clone());

        let stage = Arc::new(AtomicU8::new(0));
        let entries = Arc::new(Mutex::new(HashMap::from([(
            old_key.clone(),
            "synthetic-ssh-password".to_owned(),
        )])));
        let worker_stage = stage.clone();
        let worker_entries = entries.clone();
        app.fork
            .credentials
            .start_job(&profile, &ctx, Purpose::MigrateSsh, move |candidate| {
                let secret = move_secret(
                    candidate,
                    |key| {
                        if worker_stage.load(Ordering::SeqCst) == 0 {
                            return Err(BUSY_MESSAGE.into());
                        }
                        Ok(worker_entries.lock().unwrap().get(key).cloned())
                    },
                    |key, secret| {
                        if worker_stage.load(Ordering::SeqCst) == 1 {
                            return Err(BUSY_MESSAGE.into());
                        }
                        worker_entries
                            .lock()
                            .unwrap()
                            .insert(key.into(), secret.into());
                        Ok(())
                    },
                    |key| {
                        worker_entries.lock().unwrap().remove(key);
                        Ok(())
                    },
                )?;
                Ok(StartupSecrets {
                    relay: None,
                    saved_ssh: secret,
                })
            });

        for (expected, next_stage) in [(BUSY_MESSAGE, 1), (BUSY_MESSAGE, 2)] {
            let event =
                tokio::time::timeout(Duration::from_secs(4), app.fork.credentials.rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                event.result.as_ref().err().map(String::as_str),
                Some(expected)
            );
            app.fork.credentials.tx.send(event).unwrap();
            poll_startup(&mut app, &ctx, |_, _, _, _| {
                panic!("migration started a connection")
            });
            assert!(app.profiles[0] == profile);
            let entries = entries.lock().unwrap();
            assert!(entries.contains_key(&old_key));
            assert!(!entries.contains_key(new_key));
            stage.store(next_stage, Ordering::SeqCst);
        }

        let ready = tokio::time::timeout(Duration::from_secs(4), app.fork.credentials.rx.recv())
            .await
            .unwrap()
            .unwrap();
        app.fork.credentials.tx.send(ready).unwrap();
        poll_startup(&mut app, &ctx, |_, _, _, _| {
            panic!("migration started a connection")
        });
        assert_eq!(app.profiles[0].ssh_keyring_key(), new_key);
        assert!(app.profiles[0].ssh_user.is_empty());
        assert_eq!(app.profiles[0].ssh_port, None);
        let entries = entries.lock().unwrap();
        assert!(!entries.contains_key(&old_key));
        assert_eq!(entries[new_key], "synthetic-ssh-password");

        // Restart from the old settings after a successful move but before save.
        let recovered = move_secret(
            &profile,
            |key| Ok(entries.get(key).cloned()),
            |_, _| panic!("already migrated"),
            |_| panic!("source already gone"),
        );
        assert_eq!(recovered, Ok(Some("synthetic-ssh-password".into())));
    }
}
