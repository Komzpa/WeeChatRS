mod fonts;
mod names;

pub(super) use fonts::update_matrix_chat_font;
pub(crate) use fonts::{matrix_chat_family, matrix_chat_font, with_matrix_chat_font};

pub(super) use names::{layout_name_wrapped, possibly_emoji};
pub use names::{layout_name, NameLayout};

use crate::relay::models::Buffer;
#[cfg(test)]
use crate::relay::models::Line;
use crate::ui::ansi::ANSISection;
use crate::ui::app::WeeChatApp;
use crate::ui::emoji::{self, is_emoji_char, TextSpan};
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

#[cfg(test)]
pub(crate) fn body_sections<'a>(
    app: &WeeChatApp,
    buffer_id: Option<&str>,
    line: &'a Line,
) -> Cow<'a, [ANSISection]> {
    message_sections(&line.parsed_message, buffer_emoji_enabled(app, buffer_id))
}

/// Keep an oversized continuation from moving the wrapping UI's left edge.
pub(crate) fn body_wrap_job(ui: &egui::Ui, mut job: egui::text::LayoutJob) -> egui::text::LayoutJob {
    let width = ui.available_width();
    let indent = width - ui.available_size_before_wrap().x;
    if ui.layout().main_dir() == egui::Direction::LeftToRight
        && ui.layout().main_wrap()
        && width.is_finite()
        && indent > 0.0
    {
        if let Some(first) = job.sections.first_mut() {
            // Match Label's horizontal wrapping layout so the good galley can be reused.
            first.leading_space = indent;
            job.wrap.max_width = width;
            job.first_row_min_height = ui.cursor().height();
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job.clone()));
            // epaint 0.37 can apply the first-line indent again on a later
            // unbreakable run. A negative row then expands the parent UI left.
            job.wrap.break_anywhere = galley
                .rows
                .iter()
                .skip(1)
                .any(|row| row.rect_without_leading_space().left() < -0.5);
        }
    }
    job
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BodySpan {
    Text(String),
    Emoji { text: String, url: String },
}

#[cfg(test)]
pub(crate) fn body_spans(
    app: &WeeChatApp,
    buffer_id: Option<&str>,
    text: &str,
) -> impl Iterator<Item = BodySpan> {
    let matrix = buffer_emoji_enabled(app, buffer_id);
    render_spans(text, matrix).into_iter().map(move |span| match span {
        TextSpan::Text(text) => BodySpan::Text(text),
        TextSpan::Emoji(text) => {
            let url = render_emoji_url(&text, matrix, || emoji::emoji_to_twemoji_url(&text));
            BodySpan::Emoji { text, url }
        }
    })
}

pub(crate) fn render_spans(text: &str, matrix: bool) -> Vec<TextSpan> {
    if matrix {
        split_emoji(text)
    } else {
        emoji::split_emoji(text)
    }
}

pub(crate) fn render_emoji_url(text: &str, matrix: bool, upstream: impl FnOnce() -> String) -> String {
    if matrix {
        twemoji_url(text)
    } else {
        upstream()
    }
}

pub(crate) fn buffer_emoji_enabled(app: &WeeChatApp, buffer_id: Option<&str>) -> bool {
    matrix_emoji_enabled(
        buffer_id.and_then(|id| app.buffer_by_id(id)),
        app.emoji_rendering,
    )
}

/// Convert an emoji character cluster to its Twemoji CDN PNG URL.
pub(crate) fn twemoji_url(emoji: &str) -> String {
    let joined = emoji.contains('\u{200D}');
    let mut scalars = emoji.chars().peekable();
    let mut codepoints = Vec::new();
    while let Some(c) = scalars.next() {
        if c == '\u{FE0F}' && !joined {
            continue;
        }
        codepoints.push(format!("{:x}", c as u32));
        // Text-default components of Twemoji 14 ZWJ assets take VS16,
        // except when a skin-tone modifier already qualifies the base.
        if joined
            && matches!(
                c as u32,
                0x2620
                    | 0x2640
                    | 0x2642
                    | 0x2695
                    | 0x2696
                    | 0x26a7
                    | 0x26f9
                    | 0x2708
                    | 0x2744
                    | 0x2764
                    | 0x1f32b
                    | 0x1f3cb
                    | 0x1f3cc
                    | 0x1f3f3
                    | 0x1f441
                    | 0x1f575
                    | 0x1f5e8
            )
            && !scalars
                .peek()
                .is_some_and(|c| *c == '\u{FE0F}' || ('\u{1f3fb}'..='\u{1f3ff}').contains(c))
        {
            codepoints.push("fe0f".to_owned());
        }
    }
    format!(
        "https://cdnjs.cloudflare.com/ajax/libs/twemoji/14.0.2/72x72/{}.png",
        codepoints.join("-")
    )
}

fn is_emoji_cluster(grapheme: &str) -> bool {
    if grapheme.contains('\u{FE0E}') {
        return false;
    }

    grapheme.chars().any(is_emoji_char)
        || (grapheme.starts_with(['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '#', '*'])
            && grapheme.ends_with('\u{20E3}'))
}

/// Keep adjacent ANSI runs from dividing a visible grapheme. Links keep their
/// own sections and interactions.
pub(crate) fn message_sections<'a>(
    sections: &'a [ANSISection],
    enabled: bool,
) -> Cow<'a, [ANSISection]> {
    if !enabled {
        return Cow::Borrowed(sections);
    }
    let mut corrected = None;
    let mut start = 0;
    for run in sections.chunk_by(|a, b| a.url.is_none() && b.url.is_none()) {
        if run.len() > 1 {
            let visible: String = run.iter().map(|s| s.text.as_str()).collect();
            let mut boundaries = run
                .iter()
                .scan(0, |end, section| {
                    *end += section.text.len();
                    Some(*end)
                })
                .peekable();
            let mut section = 0;
            for (offset, grapheme) in visible.grapheme_indices(true) {
                while boundaries.peek().is_some_and(|&end| end <= offset) {
                    boundaries.next();
                    section += 1;
                }
                if let Some(split) = boundaries
                    .peek()
                    .copied()
                    .filter(|&end| end < offset + grapheme.len())
                {
                    let output = corrected.get_or_insert_with(|| sections.to_vec());
                    output[start + section]
                        .text
                        .push_str(&visible[split..offset + grapheme.len()]);
                    let mut remaining = offset + grapheme.len() - split;
                    for part in &mut output[start + section + 1..start + run.len()] {
                        let overlap = remaining.min(part.text.len());
                        part.text.drain(..overlap);
                        remaining -= overlap;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
            }
        }
        start += run.len();
    }
    match corrected {
        Some(mut sections) => {
            sections.retain(|s| !s.text.is_empty());
            Cow::Owned(sections)
        }
        None => Cow::Borrowed(sections),
    }
}

/// Split a string into alternating plain-text and complete emoji grapheme spans.
pub(crate) fn split_emoji(text: &str) -> Vec<TextSpan> {
    let mut spans: Vec<TextSpan> = Vec::new();
    let mut current_text = String::new();

    for grapheme in text.graphemes(true) {
        if is_emoji_cluster(grapheme) {
            if !current_text.is_empty() {
                spans.push(TextSpan::Text(std::mem::take(&mut current_text)));
            }
            spans.push(TextSpan::Emoji(grapheme.to_owned()));
        } else {
            current_text.push_str(grapheme);
        }
    }

    if !current_text.is_empty() {
        spans.push(TextSpan::Text(current_text));
    }

    spans
}

#[cfg(test)]
mod tests {
    use super::{split_emoji, twemoji_url as emoji_to_twemoji_url, BodySpan, TextSpan};

    fn spans(text: &str) -> Vec<(bool, String)> {
        split_emoji(text).into_iter().map(span_content).collect()
    }

    fn span_content(span: TextSpan) -> (bool, String) {
        match span {
            TextSpan::Text(text) => (false, text),
            TextSpan::Emoji(text) => (true, text),
        }
    }

    const SCOTLAND: &str = "🏴\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";

    #[test]
    fn keeps_complete_unicode_emoji_clusters() {
        assert_eq!(
            vec![
                (false, "ok ".to_owned()),
                (true, "👨‍👩‍👧‍👦".to_owned()),
                (false, " ".to_owned()),
                (true, "👍🏽".to_owned()),
                (false, " ".to_owned()),
                (true, "🇬🇪".to_owned()),
                (true, "🇺🇦".to_owned()),
                (false, " ".to_owned()),
                (true, "1️⃣".to_owned()),
                (false, " ".to_owned()),
                (true, SCOTLAND.to_owned()),
                (false, " done".to_owned()),
            ],
            spans(&format!("ok 👨‍👩‍👧‍👦 👍🏽 🇬🇪🇺🇦 1️⃣ {SCOTLAND} done")),
        );
    }

    #[test]
    fn preserves_explicit_text_presentation() {
        assert_eq!(
            vec![(false, "text ☕︎ stays text".to_owned())],
            spans("text ☕︎ stays text"),
        );
    }

    #[test]
    fn message_graphemes_keep_the_first_scalar_style() {
        let app_input = "\u{1b}[32m🇬\u{1b}[31m🇪 e\u{1b}[33m\u{301} https://example.org";
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut app = crate::ui::app::WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx));
        let mut response =
            |value| app.process_response("relay", serde_json::from_value(value).unwrap());
        response(json!({"request_id": "_list_buffers", "code": 200, "body": [
            {"id": 1, "number": 1, "name": "matrix.home.room.thread.root", "type": "formatted",
             "local_variables": {"plugin": "matrix", "server": "home", "room_id": "!room:example.org", "thread_root": "$root"}},
            {"id": 2, "number": 2, "name": "irc.example.#room", "type": "formatted",
             "local_variables": {"plugin": "irc", "server": "example", "type": "channel", "channel": "#room"}}
        ]}));
        for (id, notify_level, tags) in [
            (
                1,
                -1,
                json!([
                    "matrix_text",
                    "matrix_id_$test",
                    "matrix_sender_@alice:example.org",
                    "notify_none",
                    "no_highlight"
                ]),
            ),
            (
                2,
                1,
                json!(["irc_privmsg", "nick_Alice", "notify_message", "log1"]),
            ),
        ] {
            response(
                json!({"request_id": format!("_buffer_lines:{id}"), "code": 200, "body": [{
                    "id": 1, "y": -1, "date": "2026-01-01T10:00:00Z", "prefix": "Alice",
                    "message": app_input, "displayed": true, "highlight": false,
                    "notify_level": notify_level, "tags": tags
                }]}),
            );
        }
        app.emoji_rendering = true;
        let line = &app.buffer_by_id("relay/1").unwrap().messages[0];
        let sections = super::body_sections(&app, Some("relay/1"), line);
        assert_eq!(sections[0].text, "🇬🇪");
        assert_eq!(sections[0].style, line.parsed_message[0].style);
        assert_eq!(sections[1].text, " e\u{301}");
        assert_eq!(sections[1].style, line.parsed_message[1].style);
        assert_eq!(
            sections.last().unwrap().url.as_deref(),
            Some("https://example.org")
        );
        let matrix: Vec<_> = super::body_spans(&app, Some("relay/1"), &sections[0].text).collect();
        assert_eq!(
            matrix,
            [BodySpan::Emoji {
                text: "🇬🇪".into(),
                url: emoji_to_twemoji_url("🇬🇪"),
            }]
        );
        let irc = &app.buffer_by_id("relay/2").unwrap().messages[0];
        assert!(matches!(
            super::body_sections(&app, Some("relay/2"), irc),
            std::borrow::Cow::Borrowed(_)
        ));
        let irc_spans: Vec<_> = super::body_spans(&app, Some("relay/2"), "🇬🇪1️⃣").collect();
        let upstream: Vec<_> = crate::ui::emoji::split_emoji("🇬🇪1️⃣")
            .into_iter()
            .map(|span| match span {
                TextSpan::Text(text) => BodySpan::Text(text),
                TextSpan::Emoji(text) => BodySpan::Emoji {
                    url: crate::ui::emoji::emoji_to_twemoji_url(&text),
                    text,
                },
            })
            .collect();
        assert_eq!(irc_spans, upstream);
        assert_ne!(irc_spans.len(), matrix.len());
    }

    #[test]
    fn twemoji_url_uses_the_complete_cluster() {
        assert!(emoji_to_twemoji_url(SCOTLAND)
            .ends_with("/1f3f4-e0067-e0062-e0073-e0063-e0074-e007f.png"));
        assert!(emoji_to_twemoji_url("🇬🇪").ends_with("/1f1ec-1f1ea.png"));
        assert!(emoji_to_twemoji_url("1️⃣").ends_with("/31-20e3.png"));
        assert!(emoji_to_twemoji_url("👨‍👩‍👧‍👦").ends_with("/1f468-200d-1f469-200d-1f467-200d-1f466.png"));
        assert!(emoji_to_twemoji_url("🏳️‍⚧️").ends_with("/1f3f3-fe0f-200d-26a7-fe0f.png"));
        assert_eq!(emoji_to_twemoji_url("🏳️‍⚧"), emoji_to_twemoji_url("🏳️‍⚧️"));
        assert_eq!(emoji_to_twemoji_url("🏳‍🌈"), emoji_to_twemoji_url("🏳️‍🌈"));
        assert!(emoji_to_twemoji_url("🐻‍❄").ends_with("/1f43b-200d-2744-fe0f.png"));
        assert!(emoji_to_twemoji_url("🏋🏽‍♀").ends_with("/1f3cb-1f3fd-200d-2640-fe0f.png"));
    }
}

/// The relay forwards the backend plugin name in the buffer metadata.
pub(crate) fn matrix_emoji_enabled(buffer: Option<&Buffer>, emoji_rendering: bool) -> bool {
    emoji_rendering && buffer.is_some_and(crate::fork::buffer_kind::matrix_plugin)
}
