use super::PasswordLoad;
use crate::ui::app::{BackendType, ConnectionProfile};

pub(super) fn profile_keys(profile: &ConnectionProfile) -> Vec<String> {
    let mut keys = vec![profile.keyring_host_key()];
    if profile.backend_type == BackendType::WeeChat {
        keys.push(endpoint_key(profile));
    }
    keys
}

pub(super) type PasswordMatch<'a> = Result<Option<(&'a str, String)>, String>;

pub(super) fn read_keys<'a>(
    keys: &[&'a str],
    mut store: impl FnMut(&str) -> PasswordLoad,
) -> PasswordMatch<'a> {
    let mut errors = Vec::new();
    for &key in keys {
        match store(key) {
            Ok(Some(password)) => return Ok(Some((key, password))),
            Ok(None) => {}
            Err(error) if super::manual::prompt_dismissed(&error) => return Err(error),
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(None)
    } else {
        Err(errors.join("; "))
    }
}

fn endpoint_key(profile: &ConnectionProfile) -> String {
    format!("{}:{}", profile.host, profile.port)
}

pub(crate) fn delete_keys(
    profile: &ConnectionProfile,
    remaining: &[ConnectionProfile],
) -> impl Iterator<Item = String> {
    let endpoint = (profile.backend_type == BackendType::WeeChat
        && !remaining
            .iter()
            .any(|other| other.host == profile.host && other.port == profile.port))
    .then(|| endpoint_key(profile));
    std::iter::once(profile.keyring_host_key())
        .chain(ssh_keys(profile))
        .chain(endpoint)
}

pub(super) fn ssh_keys(profile: &ConnectionProfile) -> impl Iterator<Item = String> {
    let old = profile.ssh_keyring_key();
    let migrated = super::ssh_migration::migrated_profile(profile)
        .map(|migrated| migrated.ssh_keyring_key())
        .filter(|key| key != &old);
    std::iter::once(old).chain(migrated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(profile: &ConnectionProfile, store: impl FnMut(&str) -> PasswordLoad) -> PasswordLoad {
        let keys = profile_keys(profile);
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        read_keys(&keys, store).map(|found| found.map(|(_, password)| password))
    }

    fn profile() -> ConnectionProfile {
        ConnectionProfile {
            label: "Home".into(),
            host: "localhost".into(),
            port: "9010".into(),
            ..Default::default()
        }
    }

    #[test]
    fn shared_endpoint_key_has_no_save_or_migration_delete_route() {
        let legacy = include_str!("legacy.rs").split("#[cfg(test)]").next().unwrap();
        // The key is assembled only for lookup and for deleting the last
        // endpoint profile. Save deals exclusively in profile-specific keys.
        assert_eq!(legacy.matches("endpoint_key(").count(), 3);
        assert!(legacy.contains(".then(|| endpoint_key(profile))"));
        let save = include_str!("save.rs");
        let migration = include_str!("ssh_migration.rs").split("#[cfg(test)]").next().unwrap();
        for pattern in ["endpoint_key(", "profile_keys("] {
            assert!(!save.contains(pattern), "unexpected shared-key Save route: {pattern}");
            assert!(!migration.contains(pattern), "unexpected shared-key migration route: {pattern}");
        }
        assert!(!save.contains("delete_keys("));
    }

    #[test]
    fn canonical_key_wins_without_reading_the_legacy_key() {
        assert_eq!(
            load(&profile(), |key| {
                assert_eq!(key, "Home@localhost");
                Ok(Some("new".into()))
            }),
            Ok(Some("new".into()))
        );
    }

    #[test]
    fn missing_both_credentials_is_a_passwordless_terminal_result() {
        let mut keys = Vec::new();
        let result = load(&profile(), |key| {
            keys.push(key.to_owned());
            Ok(None)
        });
        assert_eq!(result, Ok(None));
        assert_eq!(keys, ["Home@localhost", "localhost:9010"]);
    }

    #[test]
    fn temporary_storage_failure_does_not_mask_available_legacy_credential() {
        let store = |key: &str| match key {
            "Home@localhost" => Err("Secret Service is starting".into()),
            "localhost:9010" => Ok(Some("legacy-password".into())),
            key => panic!("Unexpected key {key}"),
        };
        assert_eq!(load(&profile(), store), Ok(Some("legacy-password".into())));
    }

    #[test]
    fn missing_legacy_key_cannot_hide_a_canonical_key_error() {
        let result = load(&profile(), |key| match key {
            "Home@localhost" => Err("locked".into()),
            "localhost:9010" => Ok(None),
            key => panic!("Unexpected key {key}"),
        });
        assert_eq!(result, Err("locked".into()));
    }

    #[test]
    fn deleting_the_last_profile_for_an_endpoint_removes_its_legacy_key() {
        let removed = profile();
        let shared = ConnectionProfile {
            label: "Other".into(),
            ..removed.clone()
        };
        let different = ConnectionProfile {
            port: "9011".into(),
            ..shared.clone()
        };
        let keys: Vec<_> = delete_keys(&removed, &[different]).collect();
        assert_eq!(
            keys,
            [
                removed.keyring_host_key(),
                removed.ssh_keyring_key(),
                "localhost:9010".into()
            ]
        );
        let keys: Vec<_> = delete_keys(&removed, &[shared]).collect();
        assert_eq!(
            keys,
            [removed.keyring_host_key(), removed.ssh_keyring_key()]
        );

        let irc = ConnectionProfile {
            backend_type: BackendType::Soju,
            ..removed
        };
        assert_eq!(delete_keys(&irc, &[]).count(), 2);
    }

    #[test]
    fn direct_irc_and_injected_look_up_only_the_profile_key() {
        for backend_type in [BackendType::Soju, BackendType::Injected] {
            let profile = ConnectionProfile {
                backend_type,
                ..profile()
            };
            assert_eq!(
                load(&profile, |key| {
                    assert_eq!(key, "Home@localhost");
                    Ok(None)
                }),
                Ok(None)
            );
        }
    }
}
