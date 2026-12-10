use serde_json::json;

use super::fixtures::{app, buffers, dispatch, irc_channel, live_matrix_room};

#[test]
fn oversized_relay_hotlist_saturates_and_ordinary_irc_counts_stay_in_range() {
    let mut app = app();
    buffers(
        &mut app,
        "relay",
        vec![irc_channel(1), live_matrix_room(7), irc_channel(8)],
    );
    app.select_buffer("relay/1".into());
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_hotlist", "code": 200, "body": [
            {"buffer_id": 7, "priority": 3, "count": [0, i64::MAX, 1, 0]},
            {"buffer_id": 8, "priority": 3, "count": [0, 5, 2, 1]},
        ]}),
    );
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, u32::MAX);
    assert_eq!(app.buffer_by_id("relay/8").unwrap().unread_count, 8);
}
