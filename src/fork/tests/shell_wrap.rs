use super::*;

#[test]
fn matrix_direct_chat_wraps_long_tokens_even_with_wide_spacing() {
    let mut chat = direct_chat();
    chat.app.show_link_previews = true;
    let url = format!("https://example.org/{}", "pathcomponent".repeat(27));
    let linked = format!("\x1b[35mAttached build from staging: \x1b[0m{url} sent");
    let text = format!(
        "Build artifact:  {} uploaded",
        "verylongartifactname".repeat(28)
    );
    let artlike = format!(
        "Build artifact:   {} uploaded",
        "verylongartifactname".repeat(28)
    );
    for (message, token) in [(&linked, &url), (&text, &text), (&artlike, &artlike)] {
        fixtures::snapshot(
            &mut chat.app,
            "relay",
            5,
            vec![
                matrix_line(1, "$before", "Before link"),
                matrix_line(2, "$link", message),
                matrix_line(3, "$after", "After link"),
            ],
        );
        let output = chat.settled();
        let left = body(&output, "Before link").0.pos.x;
        let (link, clip) = body(
            &output,
            if token == &url {
                token
            } else {
                "verylongartifactname"
            },
        );
        let viewport = chat.app.fork.send_reveal.viewport().unwrap().0;
        let column = Rect::from_min_max(
            egui::pos2(left, clip.top()),
            egui::pos2(viewport.right() - 16.0, clip.bottom()),
        );
        assert_wrapped(link, column, left, 4);
        if token == &url {
            let (chip, _) = body(&output, "preview");
            assert!(chip.visual_bounding_rect().right() <= column.right());
        }
        assert_eq!(body(&output, "After link").0.pos.x, left);
    }
}

fn direct_chat() -> Chat {
    let mut chat = Chat::new();
    let mut dm = fixtures::live_matrix_room(5);
    dm["local_variables"]["type"] = json!("private");
    dm["local_variables"]["alias"] = json!("");
    fixtures::buffers(&mut chat.app, "relay", vec![dm]);
    chat.app.select_buffer("relay/5".into());
    chat
}

#[test]
fn matrix_dm_wraps_tokens_beside_incidental_drawing_symbols() {
    let mut chat = direct_chat();
    let token = "very-long-token".repeat(40);
    let messages = [
        format!("Status █ {token}"),
        format!("Status ─█ {token}"),
        format!("Status ─ █ ─ {token}"),
        format!("Status {}", "⣿".repeat(260)),
    ];
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![
            matrix_line(1, "$single", &messages[0]),
            matrix_line(2, "$pair", &messages[1]),
            matrix_line(3, "$separated", &messages[2]),
            matrix_line(4, "$braille", &messages[3]),
        ],
    );
    let out = chat.settled();
    for message in messages {
        let (label, clip) = body(&out, &message);
        assert_wrapped(label, clip, label.pos.x, 2);
    }
}

#[test]
fn matrix_dm_wide_ascii_rules_keep_their_horizontal_layout() {
    let mut chat = direct_chat();
    let dash = format!("   +{}+   left", "-".repeat(260));
    let equals = format!("   R1 {} R2", "=".repeat(260));
    let drawing = format!("   ┌{}┐", "─".repeat(260));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![
            matrix_line(1, "$dash", &dash),
            matrix_line(2, "$equals", &equals),
            matrix_line(3, "$drawing", &drawing),
        ],
    );
    let out = chat.settled();
    for message in [dash, equals, drawing] {
        let (label, clip) = body(&out, &message);
        assert_eq!(label.galley.text(), message);
        assert_eq!(label.galley.rows.len(), 1);
        assert!(label.galley.size().x > clip.width());
    }
}

#[test]
fn matrix_dm_keeps_labeled_box_and_block_drawing_on_one_row() {
    let mut chat = direct_chat();
    let rule = format!("┌{}┤OUT", "─".repeat(260));
    let blocks = format!("{}LOAD", "█".repeat(260));
    let labeled_row = format!("│ {}", "output".repeat(44));
    let embedded_run = format!("Diagram ─█│ {}", "payload".repeat(44));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![
            matrix_line(1, "$rule", &rule),
            matrix_line(2, "$blocks", &blocks),
            matrix_line(3, "$labeled-row", &labeled_row),
            matrix_line(4, "$embedded-run", &embedded_run),
        ],
    );
    let out = chat.settled();
    for (label, message) in [
        ("OUT", rule),
        ("LOAD", blocks),
        ("outputoutput", labeled_row),
        ("payloadpayload", embedded_run),
    ] {
        let (painted, clip) = body(&out, label);
        assert_eq!(painted.galley.text(), message);
        assert_eq!(painted.galley.rows.len(), 1, "the row labeled {label} wrapped");
        assert!(painted.galley.size().x > clip.width());
    }
}

#[test]
fn irc_relay_keeps_the_horizontal_layout_of_a_wide_spaced_row() {
    let mut chat = Chat::new();
    fixtures::buffers(&mut chat.app, "relay", vec![fixtures::irc_channel(5)]);
    chat.app.select_buffer("relay/5".into());
    let message = format!("Report:   {}", "artifactname".repeat(40));
    let drawing = format!("Status █ {}", "very-long-token".repeat(40));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![
            fixtures::line(1, &message, json!(["irc_privmsg", "notify_message", "log1"])),
            fixtures::line(2, &drawing, json!(["irc_privmsg", "notify_message", "log1"])),
        ],
    );
    let out = chat.settled();
    for message in [message, drawing] {
        let (painted, clip) = body(&out, &message);
        assert_eq!(painted.galley.text(), message);
        assert_eq!(painted.galley.rows.len(), 1);
        assert!(painted.galley.size().x > clip.width());
    }
}

#[test]
fn wrapped_dm_selection_and_row_menu_copy_the_original_text() {
    use egui::{Event, Modifiers, OutputCommand, PointerButton};

    let mut chat = direct_chat();
    let message = format!("Report:   {} done", "artifact-7".repeat(32));
    let styled = message.replace("Report:", "\x1b[35mReport:\x1b[0m");
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![matrix_line(1, "$copy", &styled)],
    );
    let out = chat.settled();
    let (label, clip) = body(&out, "artifact-7");
    assert!(label.galley.rows.len() >= 2);
    let row_rect = |row: &egui::epaint::text::PlacedRow| row.rect().translate(label.pos.to_vec2());
    let first = row_rect(label.galley.rows.first().unwrap());
    let last = row_rect(label.galley.rows.last().unwrap());
    let start = first.left_center() + egui::vec2(0.25, 0.0);
    let end = last.right_center() - egui::vec2(0.25, 0.0);
    assert!(clip.contains(start) && clip.contains(end));
    let button = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };

    chat.draw_events(vec![Event::PointerMoved(start)]);
    chat.draw_events(vec![button(start, PointerButton::Primary, true)]);
    chat.draw_events(vec![Event::PointerMoved(end)]);
    let selection = chat.draw_events(vec![button(end, PointerButton::Primary, false)]);
    assert!(
        selection
            .platform_output
            .commands
            .contains(&OutputCommand::TextSelectionSettled(message.clone())),
        "selection output: {:?}",
        selection.platform_output.commands
    );
    let copied = chat.draw_events(vec![Event::Copy]);
    assert!(copied
        .platform_output
        .commands
        .contains(&OutputCommand::CopyText(message.clone())));

    chat.draw_events(vec![Event::PointerMoved(start)]);
    for pressed in [true, false] {
        chat.draw_events(vec![button(start, PointerButton::Secondary, pressed)]);
    }
    let menu = chat.draw();
    let copy = body(&menu, "Copy message").0.visual_bounding_rect().center();
    chat.draw_events(vec![Event::PointerMoved(copy)]);
    chat.draw_events(vec![button(copy, PointerButton::Primary, true)]);
    let copied = chat.draw_events(vec![button(copy, PointerButton::Primary, false)]);
    assert!(copied
        .platform_output
        .commands
        .contains(&OutputCommand::CopyText(message)));
}

#[test]
fn matrix_dm_wraps_indented_emoji_without_clipping_the_run() {
    let mut chat = direct_chat();
    let message = format!("   {}", "😃".repeat(240));
    assert!(crate::ui::ansi::looks_like_art(&message));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![matrix_line(1, "$emoji", &message)],
    );
    let out = chat.settled();
    let (label, clip) = body(&out, "😃");
    assert_eq!(label.galley.text(), message);
    assert_wrapped(label, clip, label.pos.x, 2);
}
