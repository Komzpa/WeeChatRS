use egui::{layers::ShapeIdx, Color32, Rect, Shape, Ui};

use crate::fork::matrix::{identity, meta::{BufferMeta, LineMeta, MatrixStore, ReplyKind}};
use crate::relay::models::Line;

const BAR_WIDTH: f32 = 3.0;
pub(super) const GUTTER: i8 = 5;

pub struct RowAttention {
    background: ShapeIdx,
    accent: Color32,
    highlighted: bool,
}

fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

pub(super) struct Scope {
    own: Option<std::sync::Arc<str>>,
    alias: Option<String>,
    has_roster: bool,
}

impl Scope {
    pub(super) fn new(store: &MatrixStore, buffer_id: &str, buffer: &BufferMeta) -> Self {
        let own = buffer.account_mxid.clone();
        let roster = own.as_ref().and_then(|_| identity::roster(store, buffer_id));
        let alias = own.as_deref().and_then(|own| roster?.own_display_alias(own).map(str::to_owned));
        Self { own, alias, has_roster: roster.is_some() }
    }
}

pub(super) fn begin(
    ui: &Ui,
    line: &Line,
    meta: Option<&LineMeta>,
    scope: &Scope,
    accent: Color32,
) -> (Color32, Option<RowAttention>) {
    let own_id = scope.own.as_deref();
    let own_message = meta.is_some_and(|meta| {
        meta.self_msg || own_id.is_some_and(|own| meta.sender.as_deref() == Some(own))
    });
    let highlighted = !own_message && (line.highlight || own_alias(line, meta, scope));
    (
        Color32::TRANSPARENT,
        Some(RowAttention {
            background: ui.painter().add(Shape::Noop),
            accent,
            highlighted,
        }),
    )
}

pub(super) fn finish(ui: &Ui, rect: Rect, attention: Option<RowAttention>) {
    let Some(attention) = attention else { return };
    if attention.highlighted {
        ui.painter().set(
            attention.background,
            Shape::rect_filled(rect, 3, tint(attention.accent, 18)),
        );
        let bar = Rect::from_min_max(
            rect.min,
            egui::pos2((rect.left() + BAR_WIDTH).min(rect.right()), rect.bottom()),
        );
        ui.painter()
            .rect_filled(bar, 2, tint(attention.accent, 210));
    } else if ui.input(|input| input.pointer.has_pointer()) && ui.rect_contains_pointer(rect) {
        ui.painter().set(
            attention.background,
            Shape::rect_filled(rect, 3, tint(ui.visuals().text_color(), 6)),
        );
    }
}

fn own_alias(line: &Line, meta: Option<&LineMeta>, scope: &Scope) -> bool {
    let (Some(own_id), Some(meta)) = (scope.own.as_deref(), meta) else {
        return false;
    };
    if !scope.has_roster || meta.sender.is_none()
        || meta.redacted
        || meta
            .reply
            .as_ref()
            .is_some_and(|reply| matches!(reply.kind, ReplyKind::Header | ReplyKind::Quote))
    {
        return false;
    }
    has_alias(&line.plain_message, own_id)
        || scope.alias.as_deref()
            .is_some_and(|alias| has_alias(&line.plain_message_lower, alias))
}

fn has_alias(text: &str, alias: &str) -> bool {
    let identifier = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '@' | ':' | '/');
    text.match_indices(alias).any(|(start, matched)| {
        let tail = &text[start + matched.len()..];
        !text[..start].chars().next_back().is_some_and(identifier)
            && !tail.chars().next().is_some_and(identifier)
            && !tail
                .strip_prefix('.')
                .is_some_and(|rest| rest.chars().next().is_some_and(char::is_alphanumeric))
    })
}
