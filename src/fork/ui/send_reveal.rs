use egui::{scroll_area, Context, Id};

use crate::ui::app::{BackendType, WeeChatApp};

#[derive(Default)]
pub struct SendReveal {
    ctx: Option<Context>,
    #[cfg(test)]
    viewport: Option<(egui::Rect, f32)>,
}

impl SendReveal {
    #[cfg(test)]
    pub(in crate::fork) fn viewport(&self) -> Option<(egui::Rect, f32)> {
        self.viewport
    }
}

fn scroll_id_key(buffer: &str) -> Id {
    Id::unique(("fork-chat-scroll-id", buffer))
}

/// Put the selected chat back into egui's normal sticky-bottom mode as soon
/// as this window submits a message. Incoming lines follow the usual path.
pub fn sent(app: &mut WeeChatApp, buffer: &str, text: &str) {
    if text.trim().is_empty()
        || text.starts_with('/')
        || app.selected_buffer_id.as_deref() != Some(buffer)
    {
        return;
    }
    let Some((prefix, _)) = buffer.split_once('/') else {
        return;
    };
    let is_relay = app.connections.iter().any(|conn| {
        conn.prefix == prefix
            && conn.backend_type == BackendType::WeeChat
            && conn.client.is_connected()
    });
    let is_chat = crate::fork::buffer_kind::matrix_room(&app.fork.matrix, buffer)
        || app.buffer_by_id(buffer).is_some_and(|buffer| {
            buffer.plugin == "irc" && crate::fork::buffer_kind::channel_or_private(buffer)
        });
    if is_relay && is_chat {
        follow_room(app, buffer);
    }
}

pub fn follow_room(app: &mut WeeChatApp, buffer: &str) {
    if app.selected_buffer_id.as_deref() != Some(buffer) || !app.search_text.is_empty() {
        return;
    }
    let Some(ctx) = app.fork.send_reveal.ctx.clone() else {
        return;
    };
    let Some(id) = ctx.data(|data| data.get_temp::<Id>(scroll_id_key(buffer))) else {
        return;
    };
    crate::fork::matrix::history::follow_after_send(app, buffer);
    if !app
        .chat_positions
        .get(buffer)
        .is_some_and(|(_, at_bottom)| *at_bottom)
    {
        follow_scroll(&ctx, id);
    }
}

pub(super) fn follow_scroll(ctx: &Context, id: Id) {
    // Use the normal sticky-bottom calculation and clear old scroll momentum.
    // Read state still advances only when a focused frame paints the rows.
    scroll_area::State::default().store(ctx, id);
    ctx.request_discard("follow transcript after sending");
    ctx.request_repaint();
}

pub fn after_scroll(
    app: &mut WeeChatApp,
    ctx: &Context,
    buffer: Option<&str>,
    scroll: &scroll_area::ScrollAreaOutput<()>,
) {
    let Some(buffer) = buffer else { return };
    ctx.data_mut(|data| data.insert_temp(scroll_id_key(buffer), scroll.id));
    let reveal = &mut app.fork.send_reveal;
    reveal.ctx.get_or_insert_with(|| ctx.clone());
    #[cfg(test)]
    {
        reveal.viewport = Some((scroll.inner_rect, scroll.state.clamped_offset().y));
    }
}
