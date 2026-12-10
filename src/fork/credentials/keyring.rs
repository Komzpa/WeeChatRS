use super::PasswordLoad;

const SERVICE: &str = "weechat-rs";

#[cfg(test)]
thread_local! {
    pub(super) static READ_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// The caller holds the provider turn for the credential operation.
pub(super) fn load(key: &str) -> PasswordLoad {
    match keyring::Entry::new(SERVICE, key).and_then(|entry| entry.get_password()) {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn save(key: &str, value: &str) -> Result<(), String> {
    #[cfg(test)]
    assert!(!READ_ONLY.get(), "lookup tried to write a Secret Service entry");
    keyring::Entry::new(SERVICE, key)
        .and_then(|entry| entry.set_password(value))
        .map_err(|error| error.to_string())
}

pub(super) fn delete(key: &str) -> Result<(), String> {
    #[cfg(test)]
    assert!(!READ_ONLY.get(), "lookup tried to delete a Secret Service entry");
    match keyring::Entry::new(SERVICE, key).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}
