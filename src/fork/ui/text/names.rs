use super::{is_emoji_cluster, twemoji_url};
use crate::ui::app::{fetch_image, ImageState, WeeChatApp};
use egui::cache::{ComputerMut, FrameCache};
use egui::text::{ByteIndex, LayoutJob};
use egui::{FontId, Response, Sense, TextFormat, TextureId, Ui, Vec2};
use std::sync::{Arc, OnceLock};
use unicode_segmentation::UnicodeSegmentation;

pub(in crate::fork::ui) fn possibly_emoji(text: &str) -> bool {
    text.chars().any(crate::ui::emoji::is_emoji_char) || text.contains('\u{20e3}')
}

struct NameSpan {
    fallback: Arc<LayoutJob>,
    size: Vec2,
    emoji: Option<(String, f32)>,
}

impl NameSpan {
    fn width(&self) -> f32 {
        self.emoji
            .as_ref()
            .map_or(self.size.x, |(_, side)| self.size.x.max(*side))
    }
}

/// Measured styled name whose size stays fixed as emoji images load.
pub struct NameLayout {
    spans: Vec<NameSpan>,
    row_breaks: Vec<usize>,
    width: f32,
    elided: bool,
}

type CachedName = Arc<OnceLock<Option<Arc<NameLayout>>>>;
type LayoutKey<'a> = (&'a LayoutJob, u32, bool, bool, u64);
type NameCache = FrameCache<CachedName, NameCacheSlots>;

#[derive(Default)]
struct NameCacheSlots;

impl ComputerMut<LayoutKey<'_>, CachedName> for NameCacheSlots {
    fn compute(&mut self, _: LayoutKey<'_>) -> CachedName {
        Arc::default()
    }
}

/// Lay out styled spans within a width in egui points, with grapheme-safe
/// elision. The layout reserves room for both emoji images and text fallback.
/// Returns `None` when emoji rendering is disabled or the job contains no
/// emoji. The caller can keep its ordinary egui label in that case.
pub fn layout_name(
    ui: &Ui,
    job: &LayoutJob,
    budget: f32,
    enabled: bool,
) -> Option<Arc<NameLayout>> {
    layout(ui, job, budget, enabled, false)
}

/// Same styled span layout with wrapping for the bounded chat author slot.
pub(in crate::fork::ui) fn layout_name_wrapped(
    ui: &Ui,
    job: &LayoutJob,
    budget: f32,
    emoji: bool,
) -> Option<Arc<NameLayout>> {
    layout(ui, job, budget, emoji, true)
}

fn layout(
    ui: &Ui,
    job: &LayoutJob,
    budget: f32,
    emoji: bool,
    wrap: bool,
) -> Option<Arc<NameLayout>> {
    if !wrap && (!emoji || !possibly_emoji(&job.text)) {
        return None;
    }
    // Font definitions are shared across passes and replaced on a font change.
    // Include their identity and pixel scale in cached measurements.
    let pixels_per_point = ui.pixels_per_point().to_bits();
    let family = &job.sections.first()?.format.font_id.family;
    let fonts = ui.fonts(|fonts| {
        let defs = fonts.definitions();
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        pixels_per_point.hash(&mut hash);
        for name in defs.families.get(family)? {
            Arc::as_ptr(defs.font_data.get(name)?).hash(&mut hash);
        }
        Some(hash.finish())
    })?;
    let slot = ui.ctx().memory_mut(|mem| {
        mem.caches
            .cache::<NameCache>()
            .get((job, budget.to_bits(), emoji, wrap, fonts))
            .clone()
    });
    slot.get_or_init(|| NameLayout::build(ui, job, budget, emoji, wrap).map(Arc::new))
        .clone()
}

impl NameLayout {
    fn build(ui: &Ui, job: &LayoutJob, budget: f32, emoji_enabled: bool, wrap: bool) -> Option<Self> {
        if wrap && (!emoji_enabled || !job.text.graphemes(true).any(is_emoji_cluster)) {
            let mut job = job.clone();
            job.wrap.max_width = budget;
            job.break_on_newline = false;
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            return Some(Self {
                spans: vec![NameSpan { fallback: galley.job.clone(), size: galley.size(), emoji: None }],
                row_breaks: Vec::new(),
                width: galley.size().x,
                elided: false,
            });
        }
        let mut runs: Vec<(&str, &TextFormat, bool)> = Vec::new();
        let mut sections = job.sections.iter().peekable();
        let mut has_emoji = false;
        for (offset, cluster) in job.text.grapheme_indices(true) {
            while sections
                .peek()
                .is_some_and(|s| s.byte_range.end <= ByteIndex(offset))
            {
                sections.next();
            }
            // The first scalar supplies the style of a cluster split by ANSI.
            let format = &sections.peek()?.format;
            let emoji = emoji_enabled && is_emoji_cluster(cluster);
            has_emoji |= emoji;
            if let Some((run, previous, false)) = runs.last_mut() {
                if !emoji && *previous == format {
                    *run = &job.text[offset - run.len()..offset + cluster.len()];
                    continue;
                }
            }
            runs.push((cluster, format, emoji));
        }
        if !has_emoji {
            return None;
        }

        let make_span = |text: &str, format: &TextFormat, emoji: bool| {
            let mut fallback = LayoutJob {
                break_on_newline: false,
                ..Default::default()
            };
            let display = if emoji {
                emoji_fallback(ui, text, &format.font_id)
            } else {
                text.into()
            };
            fallback.append(&display, 0.0, format.clone());
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(fallback));
            NameSpan {
                fallback: galley.job.clone(),
                size: galley.size(),
                emoji: emoji.then(|| (twemoji_url(text), format.font_id.size + 2.0)),
            }
        };

        let mut spans: Vec<NameSpan> = runs
            .iter()
            .map(|&(text, format, emoji)| make_span(text, format, emoji))
            .collect();
        let width: f32 = spans.iter().map(NameSpan::width).sum();
        if width <= budget {
            return Some(Self {
                spans,
                row_breaks: Vec::new(),
                width,
                elided: false,
            });
        }

        if wrap {
            let mut wrapped = Vec::new();
            let mut row_breaks = Vec::new();
            let mut row_width: f32 = 0.0;
            let mut width: f32 = 0.0;
            for ((mut run, format, emoji), span) in runs.into_iter().zip(spans) {
                if row_width + span.width() <= budget {
                    row_width += span.width();
                    wrapped.push(span);
                    continue;
                }
                if emoji {
                    if row_width > 0.0 {
                        row_breaks.push(wrapped.len());
                        width = width.max(row_width);
                    }
                    row_width = span.width();
                    wrapped.push(span);
                    continue;
                }
                while !run.is_empty() {
                    let ends: Vec<_> = run.grapheme_indices(true)
                        .map(|(offset, cluster)| offset + cluster.len())
                        .collect();
                    let fit = ends.partition_point(|&end| {
                        row_width + make_span(&run[..end], format, false).width() <= budget
                    });
                    if fit > 0 || row_width == 0.0 {
                        let end = ends[fit.max(1) - 1];
                        let span = make_span(&run[..end], format, false);
                        row_width += span.width();
                        wrapped.push(span);
                        run = &run[end..];
                    }
                    if !run.is_empty() {
                        row_breaks.push(wrapped.len());
                        width = width.max(row_width);
                        row_width = 0.0;
                    }
                }
            }
            return Some(Self {
                spans: wrapped, row_breaks, width: width.max(row_width), elided: false,
            });
        }

        let ellipsis = make_span("…", runs.first()?.1, false);
        let available = (budget - ellipsis.width()).max(0.0);
        let mut width = 0.0;
        let mut keep = 0;
        for (i, span) in spans.iter().enumerate() {
            if width + span.width() > available {
                let (run, format, emoji) = runs[i];
                if !emoji && available > width {
                    let ends: Vec<_> = run
                        .grapheme_indices(true)
                        .map(|(offset, cluster)| offset + cluster.len())
                        .collect();
                    let count = ends.partition_point(|&end| {
                        width + make_span(&run[..end], format, false).width() <= available
                    });
                    if count > 0 {
                        let shortened = make_span(&run[..ends[count - 1]], format, false);
                        width += shortened.width();
                        spans[i] = shortened;
                        keep += 1;
                    }
                }
                break;
            }
            width += span.width();
            keep += 1;
        }
        spans.truncate(keep);
        // Preserve a hover target even under a budget narrower than one glyph.
        width += ellipsis.width();
        spans.push(ellipsis);
        Some(Self {
            spans,
            row_breaks: Vec::new(),
            width,
            elided: true,
        })
    }

    /// Width reserved by the measured spans.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Paint the name with the app's shared image cache. The single response
    /// supports click handling and reveals the full text on hover when elided.
    pub fn show(&self, ui: &mut Ui, app: &mut WeeChatApp, text: &str) -> Response {
        if let [span] = self.spans.as_slice() {
            if span.emoji.is_none() && !self.elided {
                let galley = ui.fonts_mut(|fonts| fonts.layout_job((*span.fallback).clone()));
                return ui.add(egui::Label::new(galley));
            }
        }
        let ctx = ui.ctx().clone();
        let sizing = ui.is_sizing_pass();
        self.paint(ui, text, |url| (!sizing).then(|| name_texture(app, &ctx, url)).flatten())
    }

    fn paint(
        &self,
        ui: &mut Ui,
        text: &str,
        mut texture: impl FnMut(&str) -> Option<TextureId>,
    ) -> Response {
        let height = self.spans.iter().fold(
            ui.text_style_height(&egui::TextStyle::Body),
            |height, span| {
                height
                    .max(span.size.y)
                    .max(span.emoji.as_ref().map_or(0.0, |(_, side)| *side))
            },
        );
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(self.width, height * (self.row_breaks.len() + 1) as f32), Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
        let mut x = rect.left();
        if ui.is_rect_visible(rect) {
            let mut row = 0;
            for (index, span) in self.spans.iter().enumerate() {
                if self.row_breaks.get(row) == Some(&index) {
                    row += 1;
                    x = rect.left();
                }
                let width = span.width();
                let center = egui::pos2(x + width * 0.5, rect.top() + height * (row as f32 + 0.5));
                if let Some((id, side)) = span
                    .emoji
                    .as_ref()
                    .and_then(|(url, side)| texture(url).map(|id| (id, *side)))
                {
                    ui.painter().image(
                        id,
                        egui::Rect::from_center_size(center, Vec2::splat(side)),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    // Keep the span plan, but resolve the galley through egui's
                    // own cache so it always references the current glyph atlas.
                    let galley = ui.fonts_mut(|fonts| fonts.layout_job((*span.fallback).clone()));
                    ui.painter().galley(
                        center - span.size * 0.5,
                        galley,
                        ui.visuals().text_color(),
                    );
                }
                x += width;
            }
        }
        if self.elided {
            response.on_hover_text(text)
        } else {
            response
        }
    }
}

fn emoji_fallback<'a>(ui: &Ui, text: &'a str, font: &FontId) -> std::borrow::Cow<'a, str> {
    let significant = |ch: &char| !matches!(*ch as u32, 0x200d | 0xfe0f | 0xe0020..=0xe007f);
    if ui.fonts_mut(|fonts| {
        text.chars()
            .filter(significant)
            .all(|ch| fonts.has_glyph(font, ch))
    }) {
        return text.into();
    }
    if text.chars().all(|ch| ('🇦'..='🇿').contains(&ch)) {
        let region: String = text
            .chars()
            .map(|ch| (b'A' + (ch as u32 - '🇦' as u32) as u8) as char)
            .collect();
        return format!("[{region}]").into();
    }
    if let Some((name, _)) = crate::ui::emoji::EMOJI
        .iter()
        .find(|(_, glyph)| *glyph == text)
    {
        return format!(":{name}:").into();
    }
    let unicode: Vec<_> = text
        .chars()
        .filter(significant)
        .map(|ch| format!("U+{:X}", ch as u32))
        .collect();
    format!("[{}]", unicode.join(" ")).into()
}

fn name_texture(app: &mut WeeChatApp, ctx: &egui::Context, url: &str) -> Option<TextureId> {
    use std::collections::hash_map::Entry;
    match app.image_cache.entry(url.to_owned()) {
        Entry::Occupied(entry) => match entry.get() {
            ImageState::Loaded(texture) => Some(texture.id()),
            _ => None,
        },
        Entry::Vacant(entry) => {
            entry.insert(ImageState::Loading);
            let tx = app.image_tx.clone();
            let ctx = ctx.clone();
            let url = url.to_owned();
            tokio::spawn(async move {
                let result = fetch_image(&url).await;
                let _ = tx.send((url, result));
                ctx.request_repaint();
            });
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::ConnectionProfile;
    use crate::ui::theme::AppTheme;
    use egui::{
        Color32, Context, Event, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect,
    };
    use serde_json::{json, Value};

    fn relay_app(ctx: &Context, plugin: &str, rows: &[(&str, &str)]) -> WeeChatApp {
        let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        app.update_check = false;
        app.available_fonts.clear();
        app.show_timestamps = false;
        app.emoji_rendering = true;
        let mut response =
            |value: Value| app.process_response("relay", serde_json::from_value(value).unwrap());
        response(json!({
            "request_id": "_list_buffers",
            "body": [{"id": 1, "number": 1, "name": format!("{plugin}.test.room"),
                      "type": "formatted", "local_variables":
                      {"plugin": plugin, "type": "channel", "server": "test", "room_id": "!room:example.org"}}]
        }));
        let messages: Vec<_> = rows.iter().enumerate().map(|(i, (prefix, body))| {
            let (notify, tags) = if plugin == "matrix" {
                (-1, vec!["matrix_text", "matrix_id_$test", "matrix_sender_@alice:example.org",
                          "nick_Alice", "notify_none", "no_highlight"])
            } else {
                (1, vec!["irc_privmsg", "nick_Alice", "notify_message", "log1"])
            };
            json!({"id": i, "y": -1, "prefix": prefix, "message": body, "displayed": true, "highlight": false,
                   "date": "2026-01-01T10:00:00.000000Z", "notify_level": notify, "tags": tags})
        }).collect();
        response(json!({"request_id": "_buffer_lines:1", "code": 200, "body": messages}));
        app.profiles.push(ConnectionProfile::default());
        app.selected_buffer_id = Some("relay/1".into());
        app
    }

    fn positioned_text(output: &egui::FullOutput, text: &str) -> Option<(Pos2, Vec2)> {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(shape) if shape.galley.job.text == text => Some((
                shape.pos + shape.galley.rect.min.to_vec2(),
                shape.galley.size(),
            )),
            _ => None,
        })
    }

    fn test_pass(ctx: &Context, raw: RawInput, draw: impl FnMut(&mut Ui)) -> egui::FullOutput {
        let mut output = ctx.run_ui(raw, draw);
        output.textures_delta.clear();
        output
    }

    // A single bundled font makes the missing flag glyph deterministic.
    fn single_face(ctx: &Context) {
        let mut defs = egui::FontDefinitions::default();
        defs.families
            .insert(egui::FontFamily::Monospace, vec!["Hack".into()]);
        ctx.set_fonts(defs);
    }

    fn app_pass(ctx: &Context, app: &mut WeeChatApp, events: Vec<Event>) -> egui::FullOutput {
        let mut frame = eframe::Frame::_new_kittest();
        test_pass(
            ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1100.0, 700.0))),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        )
    }

    #[test]
    fn prefix_spans_keep_logical_order_and_grow_as_one_column() {
        let ctx = Context::default();
        let mut app = relay_app(
            &ctx,
            "matrix",
            &[("A🇬\u{1b}[31m🇪سلامe\u{1b}[32m\u{301}Z", "hello")],
        );
        single_face(&ctx);
        let mut job = LayoutJob::default();
        for section in &app.buffer_by_id("relay/1").unwrap().messages[0].parsed_prefix {
            job.append(
                &section.text,
                0.0,
                section
                    .style
                    .to_format(FontId::monospace(16.0), &AppTheme::default()),
            );
        }
        let url = twemoji_url("🇬🇪");
        app.image_cache.insert(url.clone(), ImageState::Loading);
        let mut previous = None;
        let mut cold_rect = None;
        test_pass(&ctx, RawInput::default(), |ui| {
            let layout = layout_name(ui, &job, 500.0, true).unwrap();
            let spans: Vec<_> = layout
                .spans
                .iter()
                .map(|span| span.fallback.text.as_str())
                .collect();
            assert_eq!(spans, ["A", "[GE]", "سلامe\u{301}", "Z"]);
            assert_eq!(layout.spans[1].emoji.as_ref().unwrap().0, url);
            assert_eq!(
                layout.spans[1].fallback.sections[0].format,
                job.sections[0].format
            );
            let response = layout.show(ui, &mut app, &job.text);
            assert!(response.sense.senses_click());
            assert!((response.rect.width() - layout.width()).abs() < 0.01);
            cold_rect = Some(response.rect);
            previous = Some(layout);
        });
        let texture = ctx.load_texture(
            "fixture",
            egui::ColorImage::filled([1, 1], Color32::WHITE),
            egui::TextureOptions::LINEAR,
        );
        let texture_id = texture.id();
        app.image_cache.insert(url, ImageState::Loaded(texture));
        let warm = test_pass(&ctx, RawInput::default(), |ui| {
            let layout = layout_name(ui, &job, 500.0, true).unwrap();
            assert!(Arc::ptr_eq(previous.as_ref().unwrap(), &layout));
            assert_eq!(Some(layout.show(ui, &mut app, &job.text).rect), cold_rect);
        });
        assert!(warm
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Mesh(mesh) if mesh.texture_id == texture_id)));
    }

    #[test]
    fn elided_name_reveals_full_text_and_failed_texture_has_readable_fallback() {
        let ctx = Context::default();
        ctx.set_theme(egui::Theme::Light);
        ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0);
        let name = "🇬🇪 Federated Display Name";
        let job = LayoutJob::simple(
            name.into(),
            FontId::monospace(16.0),
            Color32::PLACEHOLDER,
            f32::INFINITY,
        );
        let mut app = relay_app(&ctx, "matrix", &[(name, "hello")]);
        single_face(&ctx);
        let url = twemoji_url("🇬🇪");
        app.image_cache.insert(url.clone(), ImageState::Failed);
        let mut pointer = Pos2::ZERO;
        let mut fg = Color32::PLACEHOLDER;
        let mut draw = |ui: &mut Ui| {
            fg = ui.visuals().text_color();
            let layout = layout_name(ui, &job, 72.0, true).unwrap();
            assert!(layout.elided);
            let tiny = layout_name(ui, &job, 0.0, true).unwrap();
            assert_eq!(tiny.spans[0].fallback.text, "…");
            assert!(tiny.width() > 0.0);
            pointer = layout.show(ui, &mut app, name).rect.center();
        };
        let output = test_pass(&ctx, RawInput::default(), &mut draw);
        assert!(positioned_text(&output, "…").is_some());
        let fallback = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(shape) if shape.galley.job.text == "[GE]" => Some(shape),
                _ => None,
            })
            .unwrap();
        assert!(fallback.galley.num_vertices > 0);
        assert_eq!(fallback.fallback_color, fg);
        assert_ne!(fg, Color32::WHITE);
        let raw = |time| RawInput {
            time: Some(time),
            events: vec![Event::PointerMoved(pointer)],
            ..Default::default()
        };
        for time in [0.1, 0.2, 0.3] {
            let output = test_pass(&ctx, raw(time), |ui| {
                layout_name(ui, &job, 72.0, true)
                    .unwrap()
                    .show(ui, &mut app, name);
            });
            if positioned_text(&output, name).is_some() {
                assert!(matches!(
                    app.image_cache.get(&url),
                    Some(ImageState::Failed)
                ));
                return;
            }
        }
        panic!("hovering the elided label did not paint the full-name tooltip");
    }

    #[test]
    fn relay_rows_share_the_same_author_column_with_grouping_on_and_off() {
        let ctx = Context::default();
        let mut app = relay_app(
            &ctx,
            "matrix",
            &[
                ("A🇬🇪", "first body"),
                ("A🇬🇪", "grouped body"),
                ("Long Federated Sender 🇬🇪", "wide body"),
                ("Long Federated Sender 🇬🇪", "grouped wide body"),
                ("Plain", "plain body"),
            ],
        );
        app.image_cache
            .insert(twemoji_url("🇬🇪"), ImageState::Failed);
        for (grouped, cap) in [(true, 0), (false, 0), (true, 9), (false, 9)] {
            app.group_messages = grouped;
            app.prefix_align_max = cap;
            app.prefix_col_widths.clear();
            // Let upstream's per-buffer column maximum encounter the later names.
            app_pass(&ctx, &mut app, vec![]);
            let output = app_pass(&ctx, &mut app, vec![]);
            let x: Vec<_> = [
                "first body",
                "grouped body",
                "wide body",
                "grouped wide body",
                "plain body",
            ]
            .into_iter()
            .map(|text| {
                positioned_text(&output, text)
                    .unwrap_or_else(|| panic!("missing {text:?} with grouping={grouped}, cap={cap}"))
                    .0
                    .x
            })
            .collect();
            assert!(
                x.iter().all(|left| (x[0] - left).abs() < 0.01),
                "grouping={grouped}, cap={cap}, body x={x:?}"
            );
            assert!(positioned_text(&output, "…").is_none());
            assert_eq!(
                output
                    .shapes
                    .iter()
                    .filter(|s| {
                        matches!(&s.shape, egui::Shape::Text(shape) if shape.galley.job.text == "A"
                            && shape.galley.job.sections[0].format.font_id.size == app.font_size)
                    })
                    .count(),
                if grouped { 1 } else { 2 }
            );
        }
    }

    fn copy_author(plugin: &str, prefix: &str, emoji_enabled: bool) -> String {
        let ctx = Context::default();
        let mut app = relay_app(&ctx, plugin, &[(prefix, "fixture body")]);
        app.emoji_rendering = emoji_enabled;
        app_pass(&ctx, &mut app, vec![]);
        let output = app_pass(&ctx, &mut app, vec![]);
        let (pos, size) = positioned_text(&output, prefix).unwrap();
        let from = pos + egui::vec2(0.5, size.y * 0.5);
        let to = pos + egui::vec2(size.x - 0.5, size.y * 0.5);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        for events in [
            vec![Event::PointerMoved(from)],
            vec![button(from, true)],
            vec![Event::PointerMoved(to)],
            vec![button(to, false)],
        ] {
            app_pass(&ctx, &mut app, events);
        }
        app_pass(&ctx, &mut app, vec![Event::Copy])
            .platform_output
            .commands
            .into_iter()
            .find_map(|command| match command {
                OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn irc_relay_and_plain_matrix_authors_keep_upstream_selection() {
        let upstream = copy_author("irc", "Alice☕", false);
        assert_eq!(upstream, "Alice☕");
        assert_eq!(copy_author("irc", "Alice☕", true), upstream);
        assert_eq!(copy_author("matrix", "Alice", true), "Alice");
    }

    #[test]
    fn irc_relay_nick_keeps_upstream_label() {
        let ctx = Context::default();
        let mut app = relay_app(&ctx, "irc", &[]);
        app.process_response(
            "relay",
            serde_json::from_value(json!({
                "request_id": "_nicks:1", "code": 200, "body": {
                    "id": 0, "parent_group_id": -1, "visible": false, "nicks": [],
                    "groups": [{"id": 11, "parent_group_id": 0, "visible": true, "groups": [],
                        "nicks": [{"id": 12, "parent_group_id": 11, "name": "irc🇬🇪",
                            "prefix": "@", "color": "", "visible": true}]}]
                }
            }))
            .unwrap(),
        );
        let nick = app.buffer_by_id("relay/1").unwrap().nicks[0].clone();
        let url = twemoji_url("🇬🇪");
        app.image_cache.insert(url.clone(), ImageState::Failed);
        let job = LayoutJob::simple(
            format!("{} {}", nick.prefix, nick.name),
            FontId::monospace(16.0),
            Color32::WHITE,
            f32::INFINITY,
        );
        let upstream = test_pass(&ctx, RawInput::default(), |ui| {
            ui.add(
                egui::Label::new(job.clone())
                    .truncate()
                    .sense(Sense::click()),
            );
        });
        let fork = test_pass(&ctx, RawInput::default(), |ui| {
            let mut job = job.clone();
            let label =
                crate::fork::ui::nicklist::label(&mut app, ui, Some("relay/1"), &nick, &mut job);
            assert!(label.is_none());
            ui.add(egui::Label::new(job).truncate().sense(Sense::click()));
        });
        assert_eq!(upstream.shapes, fork.shapes);
        assert_eq!(app.image_cache.len(), 1);
        assert!(matches!(
            app.image_cache.get(&url),
            Some(ImageState::Failed)
        ));
    }
}
