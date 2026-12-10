use std::{
    future::Future,
    pin::Pin,
    sync::{Mutex, MutexGuard, TryLockError},
    time::Duration,
};

use zbus::{Connection, Proxy};

use super::{legacy, manual::BUSY_MESSAGE as BUSY, PasswordLoad};

const APPLICATION: &str = "weechat-rs";
const FOLDER: &str = APPLICATION;
const INTERFACE: &str = "org.kde.KWallet";
const SERVICES: [(&str, &str); 2] = [
    ("org.kde.kwalletd6", "/modules/kwalletd6"),
    ("org.kde.kwalletd5", "/modules/kwalletd5"),
];
const CALL_DEADLINE: Duration = Duration::from_secs(2);
const OPEN_WAIT: Duration = Duration::from_millis(250);

type OpenWallet = Pin<Box<dyn Future<Output = zbus::Result<KWallet>> + Send>>;

struct WalletOwner {
    connection: Connection,
    service: &'static str,
    unique_name: zbus::names::OwnedUniqueName,
}

impl WalletOwner {
    fn is_current(&self) -> Result<bool, String> {
        provider_call("check wallet owner", async {
            let bus = zbus::fdo::DBusProxy::new(&self.connection).await?;
            match bus.get_name_owner(self.service.try_into()?).await {
                Ok(owner) => Ok(owner == self.unique_name),
                Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(false),
                Err(zbus::fdo::Error::ZBus(zbus::Error::InputOutput(_))) => Ok(false),
                Err(error) => Err(error.into()),
            }
        })
    }
}

static WALLET_OPERATION: std::sync::LazyLock<Mutex<WalletSession>> =
    std::sync::LazyLock::new(|| Mutex::new(WalletSession::default()));
fn try_lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, String> {
    mutex.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => BUSY.into(),
        TryLockError::Poisoned(_) => "A previous credential operation failed".into(),
    })
}

pub(super) fn is_kde_desktop(current_desktop: Option<&str>) -> bool {
    current_desktop.is_some_and(|desktop| {
        desktop
            .split(':')
            .any(|token| token.eq_ignore_ascii_case("KDE"))
    })
}

#[cfg(not(test))]
pub(super) use self::{desktop_is_kde as use_kwallet, load_native as load, save_native as save};

#[cfg(test)]
pub(super) use super::startup_test::{desktop_is_kde as use_kwallet, load_wallet as load, save_wallet as save};

pub(super) fn desktop_is_kde() -> bool {
    is_kde_desktop(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref())
}

fn provider_call<T>(
    operation: &str,
    call: impl Future<Output = zbus::Result<T>>,
) -> Result<T, String> {
    zbus::block_on(async {
        tokio::time::timeout(CALL_DEADLINE, call)
            .await
            .map_err(|_| format!("KWallet {operation} did not reply in time"))?
            .map_err(|error| error.to_string())
    })
}

fn wallet_write<T>(call: impl Future<Output = zbus::Result<T>>) -> Result<T, String> {
    zbus::block_on(call).map_err(|error| error.to_string())
}

#[derive(Default)]
pub(super) struct WalletSession {
    opening: Option<(WalletOwner, OpenWallet)>,
    refused_open: Option<(WalletOwner, String)>,
}

impl WalletSession {
    fn wallet(
        &mut self,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    ) -> Result<KWallet, String> {
        if let Some((owner, error)) = &self.refused_open {
            // A dismissed prompt must stay dismissed across profiles and retries.
            // An absent endpoint has no owner and never enters this cache.
            if owner.is_current()? {
                return Err(error.clone());
            }
            self.refused_open = None;
        }
        self.open_wallet(connect)
    }

    fn open_wallet(
        &mut self,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    ) -> Result<KWallet, String> {
        if self.opening.is_none() {
            let connection = provider_call("session bus", connect)?;
            let mut errors = Vec::new();
            for (service, path) in SERVICES {
                let endpoint = provider_call("networkWallet", async {
                    let proxy =
                        Proxy::new_owned(connection.clone(), service, path, INTERFACE).await?;
                    let reply = proxy.call_method("networkWallet", &()).await?;
                    let owner = reply
                        .header()
                        .sender()
                        .ok_or(zbus::Error::MissingField)?
                        .to_owned();
                    let wallet: String = reply.body().deserialize()?;
                    let proxy = Proxy::new_owned(connection.clone(), owner.clone(), path, INTERFACE).await?;
                    let owner = WalletOwner {
                        connection: connection.clone(),
                        service,
                        unique_name: owner.into(),
                    };
                    Ok((owner, proxy, wallet))
                });
                match endpoint {
                    Ok((owner, proxy, wallet)) => {
                        self.opening = Some((owner, Box::pin(async move {
                            let handle: i32 = proxy
                                .call("open", &(wallet.as_str(), 0_i64, APPLICATION))
                                .await?;
                            Ok(KWallet { proxy, handle })
                        })));
                        break;
                    }
                    Err(error) => errors.push(format!("{service}: {error}")),
                }
            }
            if self.opening.is_none() {
                return Err(format!("KWallet is unavailable ({})", errors.join("; ")));
            }
        }

        // "open" can display an unlock prompt. Keep polling the same D-Bus
        // request on subsequent operations, without holding the wallet lock or
        // the startup lookup permit while the user answers.
        let result = zbus::block_on(async {
            tokio::time::timeout(OPEN_WAIT, &mut self.opening.as_mut().unwrap().1).await
        });
        match result {
            Ok(result) => {
                let (owner, _) = self.opening.take().unwrap();
                let wallet = result.map_err(|error| error.to_string())?;
                if wallet.handle < 0 {
                    let error = format!("KWallet open returned {}", wallet.handle);
                    self.refused_open = Some((owner, error.clone()));
                    return Err(error);
                }
                Ok(wallet)
            }
            Err(_) => Err(BUSY.into()),
        }
    }
}

pub(super) fn retry_open() {
    if let Ok(mut session) = try_lock(&WALLET_OPERATION) {
        session.refused_open = None;
    }
}

pub(super) fn load_native<'a>(keys: &[&'a str]) -> legacy::PasswordMatch<'a> {
    let _turn = super::provider_turn()?;
    load_from_session(
        &WALLET_OPERATION,
        Connection::session(),
        keys,
        load_legacy_entry,
    )
}

pub(super) fn load_from_session<'a>(
    session: &Mutex<WalletSession>,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    keys: &[&'a str],
    legacy_load: impl FnMut(&str) -> PasswordLoad,
) -> legacy::PasswordMatch<'a> {
    let mut operation = try_lock(session)?;
    let wallet = operation.wallet(connect)?;
    load_from_wallet(&wallet, keys, legacy_load)
}

pub(super) fn save_native(key: &str, password: &str) -> Result<(), String> {
    let _turn = super::provider_turn()?;
    let mut operation = try_lock(&WALLET_OPERATION)?;
    let wallet = operation.wallet(Connection::session())?;
    wallet.save(key, password)
}

#[cfg(test)]
pub(super) fn test_save(
    session: &Mutex<WalletSession>,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    key: &str,
    password: &str,
) -> Result<(), String> {
    try_lock(session)?.wallet(connect)?.save(key, password)
}

#[cfg(test)]
pub(super) fn test_delete(
    session: &Mutex<WalletSession>,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    keys: &[String],
) -> Result<(), String> {
    let wallet = try_lock(session)?.wallet(connect)?;
    for key in keys {
        wallet.delete(key)?;
    }
    Ok(())
}

pub(super) fn delete(key: &str) -> Result<(), String> {
    delete_keys(&[key.to_owned()])
}

pub(super) fn delete_keys(keys: &[String]) -> Result<(), String> {
    #[cfg(test)]
    if let Some(result) = super::startup_test::delete_wallet_keys(keys) {
        return result;
    }
    let _turn = super::provider_turn()?;
    let mut operation = try_lock(&WALLET_OPERATION)?;
    let wallet = operation.wallet(Connection::session())?;
    delete_from_wallet(&wallet, keys)
}

pub(super) fn save_profile(edits: super::save::Edits) -> Result<(), String> {
    super::run_wallet(move || {
        #[cfg(test)]
        if let Some(result) = super::startup_test::save_profile_in_wallet(&edits) {
            return result;
        }
        let _migration = super::ssh_migration::lock()?;
        let _turn = super::provider_turn()?;
        let wallet = try_lock(&WALLET_OPERATION)?.wallet(Connection::session())?;
        save_in_wallet(&wallet, &edits.writes, || delete_from_wallet(&wallet, &edits.deletes))
    })
}

fn save_in_wallet(
    wallet: &KWallet,
    writes: &[(String, String)],
    delete: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    super::save::transaction(
        writes,
        |key| wallet.load(key),
        |key, secret| wallet.save(key, secret),
        |key| wallet.delete(key),
        delete,
    )
}

#[cfg(test)]
pub(super) fn test_save_profile(
    session: &Mutex<WalletSession>,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    edits: &super::save::Edits,
) -> Result<(), String> {
    let wallet = try_lock(session)?.wallet(connect)?;
    save_in_wallet(&wallet, &edits.writes, || {
        super::ssh_migration::remove_with_rollback(
            &edits.deletes,
            |key| wallet.load(key),
            |key| wallet.delete(key),
            |key, secret| wallet.save(key, secret),
        )
    })
}

fn delete_from_wallet(wallet: &KWallet, keys: &[String]) -> Result<(), String> {
    delete_with_legacy(wallet, keys, load_legacy_entry, delete_legacy_entry, super::keyring::save)
}

fn delete_with_legacy(
    wallet: &KWallet,
    keys: &[String],
    load_legacy: impl Fn(&str) -> PasswordLoad,
    delete_legacy: impl Fn(&str) -> Result<(), String>,
    restore_legacy: impl Fn(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    // Preserve both copies independently, including different values under
    // the same key. Remove fallback copies before native copies.
    let entries: Vec<_> = [false, true].into_iter()
        .flat_map(|native| keys.iter().map(move |key| (key.as_str(), native)))
        .collect();
    super::ssh_migration::remove_with_rollback(
        &entries,
        |&(key, native)| {
            if native {
                wallet.load(key)
            } else {
                match load_legacy(key) {
                    Err(error) if absent_secret_service(&error) => Ok(None),
                    result => result,
                }
            }
        },
        |&(key, native)| {
            if native { wallet.delete(key) } else { delete_legacy(key) }
        },
        |&(key, native), secret| {
            if native { wallet.save(key, secret) } else { restore_legacy(key, secret) }
        },
    )
}

// These are direct calls because public storage dispatches to KWallet on KDE.
fn load_legacy_entry(key: &str) -> PasswordLoad {
    super::keyring::load(key)
}

fn delete_legacy_entry(key: &str) -> Result<(), String> {
    match super::keyring::delete(key) {
        Err(error) if absent_secret_service(&error) => Ok(()),
        result => result,
    }
}

// keyring exposes the Secret Service library error only as a boxed error.
fn absent_secret_service(error: &str) -> bool {
    error.contains("org.freedesktop.DBus.Error.ServiceUnknown")
        || error.contains("org.freedesktop.DBus.Error.NameHasNoOwner")
        || error.contains("no secret service provider or dbus session found")
}

fn load_from_wallet<'a>(
    wallet: &KWallet,
    keys: &[&'a str],
    mut legacy_load: impl FnMut(&str) -> PasswordLoad,
) -> legacy::PasswordMatch<'a> {
    if let Some(found) = legacy::read_keys(keys, |key| wallet.load(key))? {
        return Ok(Some(found));
    }
    legacy::read_keys(keys, |key| match legacy_load(key) {
        Err(error) if absent_secret_service(&error) => Ok(None),
        result => result,
    }).map_err(|error| {
        format!("KWallet has no entry and Secret Service could not be checked: {error}")
    })
}

struct KWallet {
    proxy: Proxy<'static>,
    handle: i32,
}

impl KWallet {
    fn has_entry(&self, key: &str) -> Result<bool, String> {
        provider_call(
            "hasEntry",
            self.proxy
                .call("hasEntry", &(self.handle, FOLDER, key, APPLICATION)),
        )
    }

    fn load(&self, key: &str) -> PasswordLoad {
        if !self.has_entry(key)? {
            return Ok(None);
        }
        provider_call(
            "readPassword",
            self.proxy
                .call("readPassword", &(self.handle, FOLDER, key, APPLICATION)),
        )
        .map(Some)
    }

    fn save(&self, key: &str, password: &str) -> Result<(), String> {
        let folder = (self.handle, FOLDER, APPLICATION);
        let has_folder: bool = provider_call("hasFolder", self.proxy.call("hasFolder", &folder))?;
        if !has_folder {
            let created: bool = wallet_write(self.proxy.call("createFolder", &folder))?;
            if !created {
                return Err("KWallet could not create the weechat-rs folder".into());
            }
        }
        let code: i32 = wallet_write(self.proxy.call(
            "writePassword",
            &(self.handle, FOLDER, key, password, APPLICATION),
        ))?;
        if code != 0 {
            return Err(format!("KWallet writePassword returned {code}"));
        }
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        if !self.has_entry(key)? {
            return Ok(());
        }
        let code: i32 = wallet_write(
            self.proxy.call("removeEntry", &(self.handle, FOLDER, key, APPLICATION)),
        )?;
        if code != 0 {
            return Err(format!("KWallet removeEntry returned {code}"));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Write},
        process::{Child, Command, Stdio},
        sync::{
            atomic::{AtomicU32, Ordering},
            Arc,
        },
    };
    use tempfile::NamedTempFile;
    use zbus::{
        blocking::{connection::Builder, Connection as BlockingConnection},
        interface,
    };

    pub(in crate::fork::credentials) struct TestBus {
        daemon: Child,
        _config: NamedTempFile,
        address: String,
        service: Option<BlockingConnection>,
    }

    impl TestBus {
        pub(in crate::fork::credentials) fn start(wallet: MockWallet, version: usize) -> Self {
            let mut bus = Self::start_empty();
            bus.serve(wallet, version);
            bus
        }

        pub(in crate::fork::credentials) fn start_empty() -> Self {
            static NEXT_BUS: AtomicU32 = AtomicU32::new(0);
            let id = NEXT_BUS.fetch_add(1, Ordering::Relaxed);
            let mut config = NamedTempFile::new().unwrap();
            // A private Unix bus with no service activation or system configuration.
            write!(
                config,
                r#"<busconfig>
                <type>session</type>
                <listen>unix:abstract=weechat-rs-{}-{id}</listen>
                <auth>EXTERNAL</auth>
                <policy context="default">
                    <allow send_destination="*"/>
                    <allow receive_sender="*"/>
                    <allow own="*"/>
                </policy>
            </busconfig>"#,
                std::process::id()
            )
            .unwrap();

            let daemon = Command::new("dbus-daemon")
                .arg("--config-file")
                .arg(config.path())
                .args(["--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("start isolated D-Bus daemon");
            let mut bus = Self {
                daemon,
                _config: config,
                address: String::new(),
                service: None,
            };
            BufReader::new(bus.daemon.stdout.take().unwrap())
                .read_line(&mut bus.address)
                .unwrap();
            bus
        }

        pub(in crate::fork::credentials) fn serve(&mut self, wallet: MockWallet, version: usize) {
            if let Some(previous) = self.service.take() {
                previous.close().unwrap();
            }
            let (service, path) = SERVICES[version];
            self.service = Some(
                Builder::address(self.address.trim())
                    .unwrap()
                    .name(service)
                    .unwrap()
                    .serve_at(path, wallet)
                    .unwrap()
                    .build()
                    .unwrap(),
            );
        }

        fn client(&self) -> Result<KWallet, String> {
            WalletSession::default().wallet(connect(self.address()))
        }

        pub(in crate::fork::credentials) fn read(&self, key: &str) -> PasswordLoad {
            self.client()?.load(key)
        }

        pub(in crate::fork::credentials) fn address(&self) -> String {
            self.address.trim().to_owned()
        }
    }

    pub(in crate::fork::credentials) async fn connect(address: String) -> zbus::Result<Connection> {
        zbus::connection::Builder::address(address.as_str())?
            .build()
            .await
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    pub(in crate::fork::credentials) struct MockWallet {
        entries: Mutex<HashMap<String, String>>,
        folders: Mutex<bool>,
        open_result: i32,
        write_result: i32,
        refused_password: Option<&'static str>,
        remove_result: i32,
        open_gate: Option<Arc<UnlockPrompt>>,
        silent_key: Option<&'static str>,
        read_only: bool,
    }

    pub(in crate::fork::credentials) struct UnlockPrompt {
        pub requests: AtomicU32,
        pub answer: tokio::sync::Semaphore,
    }

    impl Default for UnlockPrompt {
        fn default() -> Self {
            Self {
                requests: AtomicU32::new(0),
                answer: tokio::sync::Semaphore::new(0),
            }
        }
    }

    impl MockWallet {
        pub(in crate::fork::credentials) fn ready() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                folders: Mutex::new(false),
                open_result: 7,
                write_result: 0,
                refused_password: None,
                remove_result: 0,
                open_gate: None,
                silent_key: None,
                read_only: false,
            }
        }

        pub(in crate::fork::credentials) fn with_prompt(
            gate: Arc<UnlockPrompt>,
            password: Option<&str>,
        ) -> Self {
            let entries = password
                .into_iter()
                .map(|secret| ("localhost:9000".into(), secret.into()))
                .collect();
            Self {
                entries: Mutex::new(entries),
                open_gate: Some(gate),
                ..Self::ready()
            }
        }

        pub(in crate::fork::credentials) fn refusing_password(mut self, password: &'static str) -> Self {
            self.refused_password = Some(password);
            self
        }

        pub(in crate::fork::credentials) fn with_entry(mut self, key: &str, secret: &str) -> Self {
            self.entries.get_mut().unwrap().insert(key.into(), secret.into());
            self
        }
    }

    #[interface(name = "org.kde.KWallet")]
    impl MockWallet {
        #[zbus(name = "networkWallet")]
        fn network_wallet(&self) -> &str {
            "kdewallet"
        }

        #[zbus(name = "open")]
        async fn open(&self, wallet: &str, _window_id: i64, application: &str) -> i32 {
            assert_eq!(wallet, "kdewallet");
            assert_eq!(application, APPLICATION);
            if let Some(gate) = &self.open_gate {
                gate.requests.fetch_add(1, Ordering::Relaxed);
                gate.answer.acquire().await.unwrap().forget();
            }
            self.open_result
        }

        #[zbus(name = "hasFolder")]
        fn has_folder(&self, _handle: i32, folder: &str, application: &str) -> bool {
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            *self.folders.lock().expect("folders lock")
        }

        #[zbus(name = "createFolder")]
        fn create_folder(&self, _handle: i32, folder: &str, application: &str) -> bool {
            assert!(!self.read_only, "lookup tried to create a KWallet folder");
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            *self.folders.lock().expect("folders lock") = true;
            true
        }

        #[zbus(name = "hasEntry")]
        async fn has_entry(
            &self,
            _handle: i32,
            folder: &str,
            key: &str,
            application: &str,
        ) -> bool {
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            if self.silent_key == Some(key) {
                std::future::pending::<()>().await;
            }
            self.entries.lock().expect("entries lock").contains_key(key)
        }

        #[zbus(name = "readPassword")]
        fn read_password(
            &self,
            _handle: i32,
            folder: &str,
            key: &str,
            application: &str,
        ) -> String {
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            self.entries
                .lock()
                .expect("entries lock")
                .get(key)
                .cloned()
                .unwrap_or_default()
        }

        #[zbus(name = "writePassword")]
        fn write_password(
            &self,
            _handle: i32,
            folder: &str,
            key: &str,
            password: &str,
            application: &str,
        ) -> i32 {
            assert!(!self.read_only, "lookup tried to write a KWallet entry");
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            if self.refused_password == Some(password) {
                return 23;
            }
            if self.write_result == 0 {
                self.entries
                    .lock()
                    .expect("entries lock")
                    .insert(key.to_owned(), password.to_owned());
            }
            self.write_result
        }

        #[zbus(name = "removeEntry")]
        fn remove_entry(&self, _handle: i32, folder: &str, key: &str, application: &str) -> i32 {
            assert!(!self.read_only, "lookup tried to delete a KWallet entry");
            assert_eq!(folder, FOLDER);
            assert_eq!(application, APPLICATION);
            if self.remove_result == 0 {
                self.entries.lock().expect("entries lock").remove(key);
            }
            self.remove_result
        }
    }

    #[test]
    fn kde_desktop_detection_uses_xdg_tokens() {
        for desktop in ["KDE", "ubuntu:KDE:wayland", "kde:GNOME"] {
            assert!(is_kde_desktop(Some(desktop)));
        }
        for desktop in [None, Some("GNOME:wayland"), Some("notkde")] {
            assert!(!is_kde_desktop(desktop));
        }
    }

    #[test]
    fn mocked_kwallet_save_load_delete_and_missing() {
        let bus = TestBus::start(MockWallet::ready(), 0);
        let wallet = bus.client().unwrap();
        assert_eq!(wallet.load("profile:9000"), Ok(None));
        wallet.save("profile:9000", "saved-password").unwrap();
        assert_eq!(
            wallet.load("profile:9000"),
            Ok(Some("saved-password".into()))
        );
        wallet.delete("profile:9000").unwrap();
        assert_eq!(wallet.load("profile:9000"), Ok(None));
        wallet.delete("profile:9000").unwrap();
    }

    #[test]
    fn mocked_kwallet_uses_the_kde5_service_and_path_when_kde6_is_absent() {
        let bus = TestBus::start(MockWallet::ready(), 1);
        assert_eq!(bus.client().unwrap().load("profile:9000"), Ok(None));
    }

    #[test]
    fn mocked_kwallet_surfaces_open_and_return_code_errors() {
        let unavailable = MockWallet {
            open_result: -1,
            ..MockWallet::ready()
        };
        let bus = TestBus::start(unavailable, 0);
        assert_eq!(
            bus.client().err().as_deref(),
            Some("KWallet open returned -1")
        );

        let write_failure = MockWallet {
            write_result: 23,
            ..MockWallet::ready()
        };
        let bus = TestBus::start(write_failure, 0);
        assert_eq!(
            bus.client().unwrap().save("key", "password"),
            Err("KWallet writePassword returned 23".into())
        );

        let remove_failure = MockWallet {
            remove_result: 29,
            entries: Mutex::new(HashMap::from([("key".into(), "password".into())])),
            ..MockWallet::ready()
        };
        let bus = TestBus::start(remove_failure, 0);
        assert_eq!(
            bus.client().unwrap().delete("key"),
            Err("KWallet removeEntry returned 29".into())
        );
    }

    #[test]
    fn credential_lookup_never_mutates_either_store() {
        let bus = TestBus::start(
            MockWallet {
                read_only: true,
                silent_key: Some("no-reply"),
                ..MockWallet::ready()
            }
            .with_entry("native@relay.invalid", "own")
            .with_entry("relay.invalid:9001", "shared"),
            0,
        );
        let empty_bus = TestBus::start(
            MockWallet {
                folders: Mutex::new(true),
                read_only: true,
                ..MockWallet::ready()
            },
            0,
        );
        let address = bus.address();
        let empty_address = empty_bus.address();
        let (done, result) = std::sync::mpsc::channel();
        // An unexpected write can panic in the D-Bus server before it replies.
        let worker = std::thread::spawn(move || {
            super::super::keyring::READ_ONLY.set(true);
            let session = Mutex::new(WalletSession::default());
            let lookup = |address: &str, keys: &[&'static str], fallback: fn(&str) -> PasswordLoad| {
                load_from_session(&session, connect(address.to_owned()), keys, fallback)
            };
            let locked: fn(&str) -> PasswordLoad = |_| panic!("a native hit must skip Secret Service");
            assert_eq!(
                lookup(&address, &["native@relay.invalid", "relay.invalid:9001"], locked),
                Ok(Some(("native@relay.invalid", "own".into())))
            );
            assert_eq!(
                lookup(&address, &["other@relay.invalid", "relay.invalid:9001"], locked),
                Ok(Some(("relay.invalid:9001", "shared".into())))
            );
            assert_eq!(
                lookup(&address, &["no-reply"], locked),
                Err("KWallet hasEntry did not reply in time".into())
            );

            let keys = ["demo@relay.invalid", "relay.invalid:9015"];
            const RAW: &str = concat!("weechat-rs:relay:", "v1:ordinary password");
            assert_eq!(
                lookup(&empty_address, &keys, |key| Ok((key == "demo@relay.invalid").then(|| RAW.into()))),
                Ok(Some((keys[0], RAW.into())))
            );
            assert_eq!(
                lookup(&empty_address, &keys, |key| Ok((key == "relay.invalid:9015").then(|| "fallback".into()))),
                Ok(Some((keys[1], "fallback".into())))
            );
            assert_eq!(lookup(&empty_address, &keys, |_| Ok(None)), Ok(None));
            assert_eq!(
                lookup(&empty_address, &keys, |_| Err("locked".into())),
                Err("KWallet has no entry and Secret Service could not be checked: locked; locked".into())
            );
            done.send(()).unwrap();
        });
        result
            .recv_timeout(Duration::from_secs(10))
            .expect("read-only lookup did not complete");
        worker.join().unwrap();
    }

    #[test]
    fn absent_secret_service_after_wallet_miss_allows_passwordless_use() {
        let bus = TestBus::start(MockWallet::ready(), 0);
        let wallet = bus.client().unwrap();
        assert_eq!(
            load_from_wallet(
                &wallet,
                &["missing"],
                |_| Err("Platform secure storage failure: zbus error: org.freedesktop.DBus.Error.ServiceUnknown: no provider".into()),
            ),
            Ok(None),
        );
    }

    #[test]
    fn native_match_skips_locked_secret_service() {
        let bus = TestBus::start(MockWallet::ready(), 0);
        let wallet = bus.client().unwrap();
        wallet.save("key", "native").unwrap();
        let result = load_from_wallet(
            &wallet,
            &["key"],
            |_| panic!("Should not ask Secret Service"),
        );
        assert_eq!(result, Ok(Some(("key", "native".into()))));
    }

    #[test]
    fn native_endpoint_precedes_both_secret_service_keys() {
        let bus = TestBus::start(MockWallet::ready(), 0);
        let wallet = bus.client().unwrap();
        wallet.save("localhost:9000", "native").unwrap();
        let keys = ["localhost@localhost", "localhost:9000"];
        let load = || {
            load_from_wallet(
                &wallet,
                &keys,
                |key| panic!("Secret Service is locked and must not be called for {key}"),
            )
        };
        assert_eq!(load(), Ok(Some((keys[1], "native".into()))));
        wallet.save("localhost@localhost", "canonical").unwrap();
        assert_eq!(load(), Ok(Some((keys[0], "canonical".into()))));
    }

    #[test]
    fn a_stalled_method_times_out_and_another_entry_can_be_read() {
        let bus = TestBus::start(
            MockWallet {
                silent_key: Some("no-reply"),
                ..MockWallet::ready()
            },
            0,
        );
        let wallet = bus.client().unwrap();
        let (reply, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = reply.send((wallet.load("no-reply"), wallet));
        });
        let (result, wallet) = result
            .recv_timeout(Duration::from_secs(4))
            .expect("a stalled method must release the caller");
        assert_eq!(result, Err("KWallet hasEntry did not reply in time".into()));
        wallet.save("usable", "password").unwrap();
        assert_eq!(wallet.load("usable"), Ok(Some("password".into())));
    }

    #[test]
    fn cancelled_unlock_is_shared_until_an_explicit_retry() {
        let unlock = Arc::new(UnlockPrompt::default());
        unlock.answer.add_permits(3);
        let bus = TestBus::start(
            MockWallet { open_result: -1, ..MockWallet::with_prompt(unlock.clone(), None) },
            0,
        );
        let mut state = WalletSession::default();
        for _ in 0..2 {
            assert_eq!(state.wallet(connect(bus.address())).err().as_deref(),
                Some("KWallet open returned -1"));
        }
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
        state.refused_open = None;
        assert!(state.wallet(connect(bus.address())).is_err());
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn cancelled_unlock_does_not_follow_a_replacement_wallet_service() {
        let unlock = Arc::new(UnlockPrompt::default());
        unlock.answer.add_permits(1);
        let mut bus = TestBus::start(
            MockWallet { open_result: -1, ..MockWallet::with_prompt(unlock.clone(), None) },
            0,
        );
        let mut state = WalletSession::default();
        assert!(state.wallet(connect(bus.address())).is_err());
        assert!(state.wallet(connect(bus.address())).is_err());
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
        bus.serve(MockWallet::ready().with_entry("legacy", "replacement"), 0);
        let wallet = state.wallet(connect(bus.address())).unwrap();
        assert_eq!(wallet.load("legacy"), Ok(Some("replacement".into())));
    }

    #[test]
    fn a_pending_unlock_reuses_the_same_open_request() {
        let unlock = Arc::new(UnlockPrompt::default());
        let bus = TestBus::start(MockWallet::with_prompt(unlock.clone(), None), 0);
        let mut session = WalletSession::default();
        for _ in 0..2 {
            assert_eq!(
                session.wallet(connect(bus.address())).err().as_deref(),
                Some(BUSY)
            );
        }
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
        unlock.answer.add_permits(1);
        assert!(session.wallet(connect(bus.address())).is_ok());
        assert_eq!(unlock.requests.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn save_restores_both_provider_copies_when_native_opt_out_fails() {
        use std::cell::RefCell;
        let bus = TestBus::start(
            MockWallet { remove_result: 29, ..MockWallet::ready() }
                .with_entry("relay", "old-relay")
                .with_entry("ssh", "old-native-ssh"),
            0,
        );
        let wallet = bus.client().unwrap();
        let legacy = RefCell::new(Some("old-legacy-ssh".to_owned()));
        let error = save_in_wallet(&wallet, &[("relay".into(), "new-relay".into())], || {
            delete_with_legacy(
                &wallet,
                &["ssh".to_owned()],
                |_| Ok(legacy.borrow().clone()),
                |_| { legacy.borrow_mut().take(); Ok(()) },
                |_, value| { *legacy.borrow_mut() = Some(value.to_owned()); Ok(()) },
            )
        }).unwrap_err();
        assert!(error.contains("KWallet removeEntry returned 29"), "{error}");
        assert_eq!(wallet.load("relay"), Ok(Some("old-relay".into())));
        assert_eq!(wallet.load("ssh"), Ok(Some("old-native-ssh".into())));
        assert_eq!(legacy.into_inner().as_deref(), Some("old-legacy-ssh"));
    }
}
