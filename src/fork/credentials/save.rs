use super::{legacy, manual, ssh_migration, PasswordLoad};
use crate::ui::app::{ConnectionProfile, WeeChatApp};

pub(crate) fn profile(
    app: &mut WeeChatApp,
    old: Option<&ConnectionProfile>,
    new: &ConnectionProfile,
) -> Result<bool, String> {
    let edits = store_edits(
        old, new, &app.editing_password, &app.editing_ssh_password,
    );
    if !edits.writes.is_empty() || !edits.deletes.is_empty() {
        store(edits)?;
    }
    manual::saved_profile(app, old, new);
    // The fork handled storage and session state. Retain the upstream path.
    Ok(true)
}

fn store_edits(
    old: Option<&ConnectionProfile>,
    new: &ConnectionProfile,
    relay: &str,
    ssh: &str,
) -> Edits {
    let write_relay = new.save_password && !relay.is_empty();
    let write_ssh = new.ssh_save_password && !ssh.is_empty();

    let mut writes = Vec::new();
    if write_relay {
        writes.push((new.keyring_host_key(), relay.to_owned()));
    }
    if write_ssh {
        writes.push((new.ssh_keyring_key(), ssh.to_owned()));
    }

    let mut deletes = Vec::new();
    if let Some(old) = old {
        if old.save_password && !new.save_password {
            deletes.push(old.keyring_host_key());
        }
        if old.ssh_save_password && !new.ssh_save_password {
            deletes.extend(legacy::ssh_keys(old));
        }
    }

    Edits { writes, deletes }
}

pub(super) struct Edits {
    pub(super) writes: Vec<(String, String)>,
    pub(super) deletes: Vec<String>,
}

fn store(edits: Edits) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if super::kwallet::use_kwallet() {
        return super::kwallet::save_profile(edits);
    }

    super::run_wallet(move || store_with_keyring(edits, super::keyring::load, super::keyring::save, super::keyring::delete))
}

fn store_with_keyring(
    edits: Edits,
    load: impl Fn(&str) -> PasswordLoad,
    save: impl Fn(&str, &str) -> Result<(), String>,
    delete: impl Fn(&str) -> Result<(), String>,
) -> Result<(), String> {
    let _migration = ssh_migration::lock()?;
    let _turn = super::provider_turn()?;
    transaction(
        &edits.writes,
        &load,
        &save,
        &delete,
        || ssh_migration::remove_with_rollback(
            &edits.deletes,
            |key| load(key),
            |key| delete(key),
            |key, value| save(key, value),
        ),
    )
}

// The snapshot and rollback use the same provider as the write. A failure
// may have changed the failing entry too, so include it in rollback.
pub(super) fn transaction(
    writes: &[(String, String)],
    load: impl Fn(&str) -> PasswordLoad,
    save: impl Fn(&str, &str) -> Result<(), String>,
    delete: impl Fn(&str) -> Result<(), String>,
    opt_out: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let before = writes
        .iter()
        .map(|(key, _)| load(key))
        .collect::<Result<Vec<_>, _>>()?;
    let mut attempted = 0;
    let result = (|| {
        for (key, secret) in writes {
            attempted += 1;
            save(key, secret).map_err(|e| format!("The keychain didn't take the password: {e}"))?;
        }
        opt_out().map_err(|e| format!("Could not remove saved passwords: {e}"))
    })();
    if let Err(error) = result {
        let mut failures = Vec::new();
        for ((key, _), prior) in writes.iter().zip(before).take(attempted).rev() {
            let result = match prior {
                Some(secret) => save(key, &secret),
                None => delete(key),
            };
            if let Err(restore) = result {
                failures.push(restore);
            }
        }
        if !failures.is_empty() {
            return Err(format!(
                "{error}. Could not restore every saved credential: {}",
                failures.join("; ")
            ));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    #[test]
    fn background_lookup_cannot_take_the_turn_before_save_rollback() {
        let relay = "relay@host";
        let ssh = "ssh:relay@jump";
        let entries = RefCell::new(HashMap::from([(relay.to_owned(), "old".to_owned())]));
        let other_turn = RefCell::new(None);
        let edits = Edits {
            writes: vec![(relay.into(), "new".into()), (ssh.into(), "new-ssh".into())],
            deletes: Vec::new(),
        };
        let outcome = store_with_keyring(
            edits,
            |key| Ok(entries.borrow().get(key).cloned()),
            |key, value| {
                if key == ssh {
                    return Err("SSH provider refused the password".into());
                }
                if value == "old" && other_turn.borrow().is_some() {
                    return Err(manual::BUSY_MESSAGE.into());
                }
                entries.borrow_mut().insert(key.to_owned(), value.to_owned());
                if value == "new" {
                    *other_turn.borrow_mut() = std::thread::spawn(super::super::provider_turn)
                        .join().unwrap().ok();
                }
                Ok(())
            },
            |key| {
                entries.borrow_mut().remove(key);
                Ok(())
            },
        );
        assert_eq!(outcome, Err("The keychain didn't take the password: SSH provider refused the password".into()));
        assert!(other_turn.borrow().is_none());
        assert_eq!(entries.borrow().get(relay).map(String::as_str), Some("old"));
    }
}
