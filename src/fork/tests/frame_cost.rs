use egui::{Color32, Context};
use serde_json::json;

use crate::fork::ui::row;

use super::fixtures::{app, buffers, event, live_matrix_room, matrix_backlog_line, snapshot};

#[test]
fn attention_does_not_scan_other_buffers_for_each_row() {
    let mut app = app();
    let server = |mxid: &str| {
        json!({
            "id": 1, "number": 1, "name": "matrix.home", "short_name": "home",
            "type": "formatted", "nicklist": false,
            "local_variables": {"plugin": "matrix", "type": "server",
                "name": "home", "server": "home", "nick": mxid}
        })
    };
    let mut listed = vec![server("@owner:example.org"), live_matrix_room(7)];
    for id in 8..306 {
        let mut room = live_matrix_room(id);
        room["name"] = json!(format!("matrix.home.room{id}"));
        room["local_variables"]["room_id"] = json!(format!("!room{id}:example.org"));
        listed.push(room);
    }
    buffers(&mut app, "relay", listed);
    let tags = json!([
        "matrix_text",
        "matrix_id_$event:example.org",
        "matrix_sender_@alice:example.org",
        "notify_none",
        "no_highlight"
    ]);
    snapshot(
        &mut app,
        "relay",
        7,
        (0..4096)
            .map(|id| matrix_backlog_line(id, "@owner:example.org", tags.clone()))
            .collect(),
    );
    let ctx = Context::default();
    for _ in 0..100 {
        ctx.run_ui(Default::default(), |ui| {
            for line in app.buffer_by_id("relay/7").unwrap().messages.iter() {
                row::attention_begin(
                    &app,
                    ui,
                    Some("relay/7"),
                    line,
                    Color32::BLUE,
                    Color32::TRANSPARENT,
                );
            }
        })
        .drop_without_applying_deltas();
    }
    assert_eq!(
        app.fork.matrix.owner_lookups.get(),
        0,
        "account lookups across 100 frames"
    );

    event(
        &mut app,
        "relay",
        "buffer_localvar_changed",
        1,
        server("@other:example.org"),
    );
    assert_eq!(
        app.fork
            .matrix
            .buffer("relay/7")
            .unwrap()
            .account_mxid
            .as_deref(),
        Some("@other:example.org")
    );
}
