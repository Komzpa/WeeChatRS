use crate::fork::buffer_kind::matrix_plugin;
use crate::relay::models::Buffer;
use crate::ui::app::WeeChatApp;
use crate::ui::fonts::chat_family;
use egui::{
    Context, FontData, FontDefinitions, FontFamily, FontInsert, FontPriority, Id, InsertFontFamily,
};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;
use ttf_parser::Face;

const MATRIX_CHAT: &str = "matrix_chat";
const SYSTEM_FALLBACK: &str = "matrix_system_fallback";
const SAMPLE: &str = "ˈt͡sɛːzaɐ̯李楠山田Привет";

#[derive(Clone)]
enum Discovery {
    Pending,
    Ready(Option<Arc<FontData>>),
}

fn discovery(ctx: &Context) -> Option<Discovery> {
    ctx.data(|data| data.get_temp(Id::unique(SYSTEM_FALLBACK)))
}

pub(crate) fn with_matrix_chat_font<'a>(
    ctx: &'a Context,
    upstream: fn(&str, u32) -> FontDefinitions,
) -> impl FnOnce(&str, u32) -> FontDefinitions + 'a {
    move |font_path, font_index| {
        let mut fonts = upstream(font_path, font_index);
        install_matrix_chat_font(ctx, &mut fonts);
        fonts
    }
}

fn install_matrix_chat_font(ctx: &Context, fonts: &mut FontDefinitions) {
    let mut matrix = fonts.families[&chat_family()].clone();
    if let Some(Discovery::Ready(Some(face))) = discovery(ctx) {
        fonts.font_data.insert(SYSTEM_FALLBACK.to_owned(), face);
        matrix.push(SYSTEM_FALLBACK.to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(MATRIX_CHAT.into()), matrix);
}

type Candidates = BTreeMap<String, Vec<u32>>;

pub(crate) fn matrix_chat_family(buffer: Option<&Buffer>) -> FontFamily {
    if buffer.is_some_and(matrix_plugin) {
        FontFamily::Name(MATRIX_CHAT.into())
    } else {
        chat_family()
    }
}

pub(crate) fn matrix_chat_font(buffer: Option<&Buffer>, mut upstream: egui::FontId) -> egui::FontId {
    if buffer.is_some_and(matrix_plugin) {
        upstream.family = matrix_chat_family(buffer);
    }
    upstream
}

pub(crate) fn update_matrix_chat_font(app: &WeeChatApp, ctx: &Context) {
    let buffer = app
        .selected_buffer_id
        .as_deref()
        .and_then(|id| app.buffer_by_id(id));
    poll_matrix_font(buffer, ctx, || {
        // Reuse the normal font picker's catalogue. Multiple faces in a
        // collection share one file read during coverage discovery.
        let mut candidates = Candidates::new();
        for family in &app.available_fonts {
            for face in &family.faces {
                candidates
                    .entry(face.path.clone())
                    .or_default()
                    .push(face.index);
            }
        }
        candidates
    })
}

fn poll_matrix_font(
    buffer: Option<&Buffer>,
    ctx: &Context,
    candidates: impl FnOnce() -> Candidates,
) {
    if !buffer.is_some_and(matrix_plugin) {
        return;
    }
    let family = matrix_chat_family(buffer);
    match discovery(ctx) {
        None => {
            let base = ctx.fonts(|fonts| {
                let defs = fonts.definitions();
                defs.families[&chat_family()]
                    .iter()
                    .filter(|name| name.as_str() != "user_font")
                    .map(|name| defs.font_data[name].clone())
                    .collect::<Vec<_>>()
            });
            let candidates = candidates();
            let ctx = ctx.clone();
            ctx.data_mut(|data| data.insert_temp(Id::unique(SYSTEM_FALLBACK), Discovery::Pending));
            std::thread::spawn(move || {
                let missing = missing_glyphs(&base);
                let face = find_system_face(&missing, candidates).map(Arc::new);
                ctx.data_mut(|data| {
                    data.insert_temp(Id::unique(SYSTEM_FALLBACK), Discovery::Ready(face))
                });
                ctx.request_repaint();
            });
        }
        Some(Discovery::Ready(Some(face)))
            if !ctx.fonts(|fonts| fonts.definitions().font_data.contains_key(SYSTEM_FALLBACK)) =>
        {
            // When text has already been laid out, egui installs the new face
            // on the next pass. Repaint even if no input arrives meanwhile.
            ctx.add_font(FontInsert::new(
                SYSTEM_FALLBACK,
                (*face).clone(),
                vec![InsertFontFamily {
                    family: family.clone(),
                    priority: FontPriority::Lowest,
                }],
            ));
            ctx.request_repaint();
        }
        Some(_) => {}
    }
}

fn missing_glyphs(base: &[Arc<FontData>]) -> Vec<char> {
    let faces: Vec<_> = base
        .iter()
        .filter_map(|font| Face::parse(font.bytes(), font.index).ok())
        .collect();
    SAMPLE
        .chars()
        .filter(|&ch| !faces.iter().any(|face| face.glyph_index(ch).is_some()))
        .collect()
}

fn find_system_face(missing: &[char], candidates: Candidates) -> Option<FontData> {
    if missing.is_empty() {
        return None;
    }
    let mut best = None;
    for (path, variants) in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let selected = variants
            .into_iter()
            .filter_map(|index| {
                let face = Face::parse(&bytes, index).ok()?;
                let coverage = missing
                    .iter()
                    .filter(|&&ch| face.glyph_index(ch).is_some())
                    .count();
                let score = (
                    coverage,
                    face.style() == ttf_parser::Style::Normal,
                    face.width() == ttf_parser::Width::Normal,
                    Reverse(face.weight().to_number().abs_diff(400)),
                );
                (coverage != 0).then_some((score, index))
            })
            .max_by_key(|(score, _)| *score);
        if let Some((score, index)) = selected {
            if best.as_ref().is_none_or(|(previous, _)| score > *previous) {
                let mut font = FontData::from_owned(bytes);
                font.index = index;
                best = Some((score, font));
            }
        }
    }
    best.map(|(_, font)| font)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::fonts::apply;

    #[test]
    fn system_fallback_covers_ipa_display_names() {
        let context = Context::default();
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(context.clone()));
        app.process_response("relay", serde_json::from_value(serde_json::json!({
            "request_id": "_list_buffers", "code": 200, "body": [
                {"id": 1, "number": 1, "name": "irc.example.#room", "type": "formatted",
                 "local_variables": {"plugin": "irc", "type": "channel", "server": "example", "channel": "#room"}},
                {"id": 2, "number": 2, "name": "matrix.home.room", "type": "formatted",
                 "local_variables": {"plugin": "matrix", "type": "channel", "server": "home", "room_id": "!room:example.org"}}
            ]
        })).unwrap());
        let user = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/fonts/FiraCode-Regular.ttf"
        );
        apply(&context, user, 0);
        app.selected_buffer_id = Some("relay/1".into());
        let family = FontFamily::Name(MATRIX_CHAT.into());
        let mut drawn = context.run_ui(egui::RawInput::default(), |ui| {
            crate::fork::ui::frame_tick(&mut app, &context);
            assert_eq!(
                matrix_chat_family(app.buffer_by_id("relay/1")),
                chat_family()
            );
            assert!(discovery(&context).is_none());
            assert!(!ui
                .fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::new(16.0, family.clone()), 'ɐ')));
            let matrix = app.buffer_by_id("relay/2");
            poll_matrix_font(matrix, &context, || {
                let fixture = concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/src/fork/ui/text/fixtures/ipa-test.ttf"
                );
                Candidates::from([(fixture.to_owned(), vec![0])])
            });
            assert_eq!(matrix_chat_family(matrix), family);
        });
        drawn.textures_delta.clear();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while matches!(discovery(&context), Some(Discovery::Pending)) {
            assert!(
                std::time::Instant::now() < deadline,
                "fallback discovery did not finish"
            );
            std::thread::yield_now();
        }
        assert!(matches!(
            discovery(&context),
            Some(Discovery::Ready(Some(_)))
        ));
        app.selected_buffer_id = Some("relay/2".into());
        for _ in 0..2 {
            let mut output = context.run_ui(egui::RawInput::default(), |_| {
                crate::fork::ui::frame_tick(&mut app, &context);
            });
            output.textures_delta.clear();
        }

        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.fonts_mut(|fonts| {
                let defs = fonts.definitions();
                assert_eq!(defs.families[&family].first().unwrap(), "user_font");
                assert_eq!(defs.families[&family].last().unwrap(), SYSTEM_FALLBACK);
                assert!(!defs.families[&chat_family()]
                    .iter()
                    .any(|name| name == SYSTEM_FALLBACK));
                assert!(fonts.has_glyph(&egui::FontId::new(16.0, family.clone()), 'ɐ'));
                assert!(!fonts.has_glyph(&egui::FontId::new(16.0, chat_family()), 'ɐ'));
            });
        });
        output.textures_delta.clear();

        // Changing the chat font keeps the already-discovered Matrix face.
        apply(&context, "", 0);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            assert!(ui
                .fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::new(16.0, family.clone()), 'ɐ')));
        });
        output.textures_delta.clear();
    }
}
