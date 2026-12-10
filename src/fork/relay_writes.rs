use serde_json::Value;

use crate::ui::app::{BackendType, WeeChatApp};

/// Buffer addresses are only valid on the socket that supplied them.
pub struct RelayWrite {
    text: String,
    generation: Option<u64>,
}

impl RelayWrite {
    pub fn buffer_list_retry(generation: u64) -> Self {
        Self {
            text: r#"{"request":"GET /api/buffers","request_id":"_list_buffers"}"#.into(),
            generation: Some(generation),
        }
    }

    pub fn new(text: String, request: &str, body: Option<&Value>, displayed: u64) -> Self {
        let addresses_buffer = request
            .split_once(' ')
            .is_some_and(|(_, path)| path.starts_with("/api/buffers/"))
            || body.is_some_and(|body| body.get("buffer_id").is_some());
        Self {
            text,
            generation: addresses_buffer.then_some(displayed),
        }
    }

    pub fn for_socket(self, socket: u64) -> Option<String> {
        self.generation
            .is_none_or(|generation| generation == socket)
            .then_some(self.text)
    }
}

pub fn first_lines_request(buffer: &str, count: usize) -> String {
    format!("GET /api/buffers/{buffer}/lines?lines={count}&filtered=between")
}

pub fn observe_socket(app: &mut WeeChatApp, conn: &str, generation: u64) {
    app.fork.matrix.set_input_session(conn, generation);
    if let Some(connection) = app
        .connections
        .iter()
        .find(|connection| connection.prefix == conn)
    {
        connection.client.observe_relay_map(generation);
    }
}

pub fn refuse_stale_composer(app: &mut WeeChatApp) -> bool {
    let Some((conn, _)) = app
        .selected_buffer_id
        .as_deref()
        .and_then(|id| id.split_once('/'))
    else {
        return false;
    };
    let Some(connection) = app.connections.iter().find(|connection| {
        connection.prefix == conn && connection.backend_type == BackendType::WeeChat
    }) else {
        return false;
    };
    let displayed = app.fork.matrix.input_session(conn);
    if displayed.is_some()
        && displayed == connection.client.matrix_input_session()
        && app
            .selected_buffer_id
            .as_deref()
            .is_some_and(|id| app.buffer_by_id(id).is_some())
    {
        return false;
    }
    app.paste_error = Some("The relay connection changed. Your draft was kept.".into());
    true
}
