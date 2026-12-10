use std::sync::Arc;

/// The app's connection prefix. Relay buffer and line IDs are transient within it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConnId(pub String);

impl From<&str> for ConnId {
    fn from(prefix: &str) -> Self {
        Self(prefix.to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoomKey {
    pub conn: ConnId,
    pub account: String,
    pub own_mxid: Option<Arc<str>>,
    pub room_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThreadKey {
    pub conn: ConnId,
    pub account: String,
    pub own_mxid: Option<Arc<str>>,
    pub room_id: String,
    pub thread_root: String,
}

impl ThreadKey {
    pub fn room_key(&self) -> RoomKey {
        RoomKey {
            conn: self.conn.clone(),
            account: self.account.clone(),
            own_mxid: self.own_mxid.clone(),
            room_id: self.room_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EventKey {
    pub conn: ConnId,
    pub account: String,
    pub own_mxid: Option<Arc<str>>,
    pub event_id: String,
}
