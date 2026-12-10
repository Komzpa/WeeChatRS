use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use crate::fork::{buffer_kind, matrix::meta::MatrixStore};
use crate::relay::models::{Buffer, Line};
use crate::ui::app::WeeChatApp;

#[derive(Default)]
pub struct Timeline {
    free: HashSet<String>,
}

impl Timeline {
    pub fn update_buffer(&mut self, id: &str, obj: &Map<String, Value>) {
        match obj.get("type").and_then(Value::as_str) {
            Some("free") => {
                self.free.insert(id.to_owned());
            }
            Some("formatted") => {
                self.free.remove(id);
            }
            _ => {}
        }
    }

    pub fn close(&mut self, id: &str) {
        self.free.remove(id);
    }

    pub fn retain_connection(&mut self, conn: &str, buffers: &[Buffer]) {
        self.free.retain(|id| {
            id.split_once('/').is_none_or(|(owner, _)| owner != conn)
                || buffers.iter().any(|buffer| &buffer.id == id)
        });
    }

    pub fn is_chat(&self, buffer: &Buffer, matrix: &MatrixStore) -> bool {
        !self.free.contains(&buffer.id)
            && (buffer_kind::channel_or_private(buffer) || buffer_kind::matrix_room(matrix, &buffer.id))
    }
}

// Allow for clock skew without letting a corrupt timestamp hold the read boundary.
pub fn plausible_date(date: DateTime<Utc>) -> bool {
    date <= Utc::now() + chrono::TimeDelta::days(1)
}

fn order_key(date: DateTime<Utc>) -> Option<DateTime<Utc>> {
    plausible_date(date).then_some(date)
}

impl Timeline {
    fn orders_live(&self, buffer: &Buffer, matrix: &MatrixStore) -> bool {
        self.is_chat(buffer, matrix) && buffer_kind::matrix_room(matrix, &buffer.id)
    }

    pub fn push(&self, matrix: &MatrixStore, buffer: &mut Buffer, line: Line) {
        let ordered = self.orders_live(buffer, matrix);
        let rows = std::sync::Arc::make_mut(&mut buffer.messages);
        let key = order_key(line.timestamp);
        if !ordered
            || rows
                .back()
                .is_none_or(|last| order_key(last.timestamp) <= key)
        {
            rows.push_back(line);
        } else {
            let index = rows.iter().rposition(|row| order_key(row.timestamp) <= key);
            rows.insert(index.map_or(0, |index| index + 1), line);
        }
    }

    pub fn reposition(&self, matrix: &MatrixStore, buffer: &mut Buffer, id: &str) {
        if !self.orders_live(buffer, matrix) {
            return;
        }
        let Some(old) = buffer.messages.iter().rposition(|row| row.id == id) else {
            return;
        };
        let key = order_key(buffer.messages[old].timestamp);
        let before = old.checked_sub(1).map(|index| &buffer.messages[index]);
        let after = buffer.messages.get(old + 1);
        if before.is_none_or(|row| order_key(row.timestamp) <= key)
            && after.is_none_or(|row| order_key(row.timestamp) >= key)
        {
            return;
        }
        let rows = std::sync::Arc::make_mut(&mut buffer.messages);
        let row = rows.remove(old).unwrap();
        let index = rows.iter().enumerate().rposition(|(index, other)| {
            let other_key = order_key(other.timestamp);
            other_key < key || (other_key == key && index < old)
        });
        rows.insert(index.map_or(0, |index| index + 1), row);
    }

    pub fn reconcile(&self, matrix: &mut MatrixStore, buffer: &mut Buffer, id: &str) {
        if self.orders_live(buffer, matrix) {
            self.reposition(matrix, buffer, id);
            if buffer.messages.len() > crate::ui::app::MAX_STORED_LINES {
                matrix.evict_line(buffer);
                std::sync::Arc::make_mut(&mut buffer.messages).pop_front();
            }
        }
    }

    pub fn reprinted(&self, matrix: &MatrixStore, buffer: &mut Buffer, pos: usize, line: &Line) {
        if self.orders_live(buffer, matrix) && buffer.messages[pos].timestamp != line.timestamp {
            std::sync::Arc::make_mut(&mut buffer.messages)[pos].timestamp = line.timestamp;
        }
        self.reposition(matrix, buffer, &line.id);
    }
}

pub fn normalize_snapshot(
    app: &WeeChatApp,
    id: &str,
    rows: &mut [&Value],
    parse_date: impl Fn(Option<&Value>) -> DateTime<Utc>,
) {
    if app
        .buffer_by_id(id)
        .is_some_and(|b| app.fork.timeline.orders_live(b, &app.fork.matrix))
    {
        // Keep same-timestamp fragments in relay order, and use the same order
        // to trim the rendered rows and their Matrix metadata.
        rows.sort_by_cached_key(|row| order_key(parse_date(row.get("date"))));
    }
}

pub fn visit_boundary(app: &WeeChatApp, buffer_id: Option<&str>) -> Option<usize> {
    let buffer = app.buffer_by_id(buffer_id?)?;
    if !app.fork.timeline.is_chat(buffer, &app.fork.matrix)
        || !app.weechat_localvars.contains_key(&buffer.id)
    {
        return None;
    }
    if let Some(boundary) = crate::fork::read_state::visit_boundary(app, buffer) {
        return Some(boundary);
    }
    Some(
        buffer
            .visit_start_marker_id
            .as_deref()
            .and_then(|anchor| buffer.messages.iter().position(|line| line.id == anchor))
            .map_or(buffer.messages.len(), |index| index + 1),
    )
}

pub fn past_visit_marker(boundary: Option<usize>, index: usize, upstream: bool) -> bool {
    boundary.map_or(upstream, |first_unread| index >= first_unread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fork::tests::fixtures::*;
    use serde_json::json;

    fn row(id: i64, seconds: u8, matrix: bool) -> Value {
        let tags = if matrix {
            json!([
                "matrix_text",
                format!("matrix_id_${seconds}:example.org"),
                "notify_none",
                "no_highlight"
            ])
        } else {
            json!(["irc_privmsg", "notify_message", "nick_alice", "log1"])
        };
        let mut row = line(id, &id.to_string(), tags);
        row["date"] = json!(format!("2026-12-10T08:00:{seconds:02}Z"));
        if matrix {
            row["notify_level"] = json!(-1);
        }
        row
    }

    fn ids(app: &WeeChatApp, buffer: &str) -> Vec<String> {
        app.buffer_by_id(buffer)
            .unwrap()
            .messages
            .iter()
            .map(|line| line.id.clone())
            .collect()
    }

    #[test]
    fn relay_snapshots_are_stably_normalized_oldest_first() {
        let mut app = app();
        let mut free = matrix_room(3);
        free["type"] = json!("free");
        buffers(
            &mut app,
            "relay",
            vec![matrix_room(1), irc_channel(2), free],
        );
        let mut newest = row(0, 30, true);
        newest["id"] = json!(0.0);
        let rows = vec![
            newest,
            row(6, 20, true),
            row(2, 20, true),
            row(10, 10, true),
        ];
        snapshot(&mut app, "relay", 1, rows.clone());
        assert_eq!(ids(&app, "relay/1"), ["10", "6", "2", "0"]);
        snapshot(&mut app, "relay", 3, rows);
        assert_eq!(ids(&app, "relay/3"), ["0", "6", "2", "10"]);

        snapshot(
            &mut app,
            "relay",
            2,
            vec![row(11, 10, false), row(12, 10, false), row(13, 30, false)],
        );
        assert_eq!(ids(&app, "relay/2"), ["11", "12", "13"]);
        assert!(app.fork.matrix.line("relay/2", "11").is_none());
    }

    #[test]
    fn live_matrix_rows_reposition_before_eviction_and_irc_keeps_relay_order() {
        use crate::ui::app::MAX_STORED_LINES;

        let mut app = app();
        buffers(&mut app, "relay", vec![matrix_room(1), irc_channel(2)]);
        let limit = MAX_STORED_LINES as i64;
        snapshot(
            &mut app,
            "relay",
            1,
            (1..=limit).map(|id| row(id, 20, true)).collect(),
        );
        event(
            &mut app,
            "relay",
            "buffer_line_added",
            1,
            row(limit + 1, 10, true),
        );
        let ordered = ids(&app, "relay/1");
        assert_eq!(ordered.len(), MAX_STORED_LINES);
        assert_eq!(ordered[0], "1");
        assert_eq!(ordered.last().unwrap(), &limit.to_string());

        event(
            &mut app,
            "relay",
            "buffer_line_data_changed",
            1,
            row(limit, 15, true),
        );
        assert_eq!(ids(&app, "relay/1")[0], limit.to_string());
        event(
            &mut app,
            "relay",
            "buffer_line_added",
            1,
            row(limit + 2, 20, true),
        );
        let ordered = ids(&app, "relay/1");
        assert_eq!(ordered[0], "1");
        assert_eq!(ordered.last().unwrap(), &(limit + 2).to_string());

        // Upstream creates local echoes only for IRC. Install a pending row
        // directly to exercise the relay reconciliation seam for Matrix.
        let pending = app
            .pending_echoes
            .add("relay/1", "echo", std::time::Instant::now());
        let buffer = app.buffer_by_id_mut("relay/1").unwrap();
        std::sync::Arc::make_mut(&mut buffer.messages).push_back(Line::new(
            pending,
            Utc::now(),
            "alice".into(),
            "echo".into(),
            true,
            false,
        ));
        let mut echo = row(limit + 3, 16, true);
        echo["message"] = json!("echo");
        echo["tags"].as_array_mut().unwrap().push(json!("self_msg"));
        event(&mut app, "relay", "buffer_line_added", 1, echo);
        let ordered = ids(&app, "relay/1");
        assert_eq!(ordered[0], "1");
        assert!(!ordered.contains(&(limit + 3).to_string()));
        assert_eq!(ordered.last().unwrap(), &(limit + 2).to_string());
        assert_eq!(ordered.len(), MAX_STORED_LINES);

        snapshot(
            &mut app,
            "relay",
            2,
            vec![row(1, 20, false), row(2, 10, false)],
        );
        event(&mut app, "relay", "buffer_line_added", 2, row(3, 5, false));
        assert_eq!(ids(&app, "relay/2"), ["1", "2", "3"]);
    }

    #[test]
    fn future_matrix_timestamp_cannot_hold_the_newest_slot() {
        let mut app = app();
        buffers(&mut app, "relay", vec![matrix_room(1)]);
        let mut future = row(1, 0, true);
        future["date"] = json!("2099-01-01T00:00:00Z");
        snapshot(&mut app, "relay", 1, vec![row(2, 20, true), future.clone()]);
        assert_eq!(ids(&app, "relay/1"), ["1", "2"]);
        future["id"] = json!(3);
        event(&mut app, "relay", "buffer_line_added", 1, future);
        assert_eq!(ids(&app, "relay/1"), ["1", "3", "2"]);
    }

    #[test]
    fn visit_divider_uses_timeline_position_not_numeric_line_id_order() {
        let mut app = app();
        let mut room = matrix_room(1);
        room["last_read_line_id"] = json!(2);
        buffers(&mut app, "relay", vec![room]);
        snapshot(
            &mut app,
            "relay",
            1,
            vec![row(0, 30, true), row(2, 20, true), row(10, 10, true)],
        );
        let buffer = app.buffer_by_id("relay/1").unwrap();
        let boundary = visit_boundary(&app, Some(&buffer.id));
        let unread: Vec<_> = buffer
            .messages
            .iter()
            .enumerate()
            .filter(|(i, line)| past_visit_marker(boundary, *i, line.id == "10"))
            .map(|(_, line)| line.id.as_str())
            .collect();
        assert_eq!(unread, ["0"]);
    }
}
