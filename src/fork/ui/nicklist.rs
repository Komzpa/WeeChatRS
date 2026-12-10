use crate::{relay::models::Nick, ui::app::WeeChatApp};

/// Adjust the nick label or draw a custom widget. The response supplies the
/// click target and anchor for the shared menu and label response hook.
pub fn label(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    nick: &Nick,
    job: &mut egui::text::LayoutJob,
) -> Option<egui::Response> {
    use crate::fork::matrix::identity;
    if let Some(id) = buffer_id.filter(|id| identity::roster(&app.fork.matrix, id).is_some()) {
        let size = egui::vec2(ui.available_width(), ui.text_style_height(&egui::TextStyle::Body));
        return Some(super::avatars::label_row(ui, size, |ui| {
            let identity = identity::nick(&app.fork.matrix, id, &nick.name);
            if let Some(identity) = &identity {
                let offset = job.text.len().saturating_sub(nick.name.len());
                super::sender_layout::compact(job, offset, identity);
            }
            let avatar = super::avatars::member_slot(
                app, ui, id, &nick.name, identity.as_ref().map(|identity| identity.user_id),
            );
            let enabled = super::text::buffer_emoji_enabled(app, Some(id));
            let label = super::text::layout_name(ui, job, ui.available_width(), enabled)
                .map(|layout| layout.show(ui, app, &job.text))
                .unwrap_or_else(|| {
                    ui.add(egui::Label::new(job.clone()).truncate().sense(egui::Sense::click()))
                });
            if let Some(avatar) = avatar {
                label.union(avatar)
            } else {
                label
            }
        }));
    }
    let enabled = super::text::buffer_emoji_enabled(app, buffer_id);
    super::text::layout_name(ui, job, ui.available_width(), enabled)
        .map(|layout| layout.show(ui, app, &job.text))
}

/// Observe the actual nick widget response, including the position for a popup.
pub fn label_response(
    app: &mut WeeChatApp,
    _ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    nick: &Nick,
    response: &egui::Response,
) {
    super::profile_card::open_nick(app, buffer_id, nick, response);
}

pub fn menu_items(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    nick: &Nick,
) -> bool {
    super::profile_card::nick_menu(app, ui, buffer_id, nick)
}
