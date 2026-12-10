use crate::ui::app::WeeChatApp;

use super::composer::Intercept;

/// Render a replacement for the load-older control, even on short timelines.
/// Handled reserves the slot; Pass leaves upstream's button/spinner policy.
pub fn status(app: &mut WeeChatApp, ui: &mut egui::Ui, buffer_id: &str) -> Intercept {
    use crate::fork::matrix::{history, upgrades};

    let handled = history::status(app, ui, buffer_id);
    let sources: Vec<_> = upgrades::predecessors(app, buffer_id).map(str::to_owned).collect();
    for source in sources {
        ui.push_id(&source, |ui| history::archived_status(app, ui, &source));
    }
    if handled {
        Intercept::Handled
    } else {
        Intercept::Pass
    }
}

fn is_space_list(app: &WeeChatApp, id: &str) -> bool {
    // render_space_children identifies the list with its title.
    app.buffer_by_id(id)
        .filter(|buffer| buffer.plugin == "matrix")
        .and_then(|buffer| {
            buffer.topic
                .strip_prefix("Space rooms: showing ")?
                .strip_suffix(". Type to filter; press Enter on a number or unique name to open/join.")?
                .split_once(" of ")
        })
        .is_some_and(|(shown, _)| shown.parse::<usize>().is_ok())
}

pub fn stick_to_bottom(app: &WeeChatApp, id: Option<&str>, upstream: bool) -> bool {
    upstream && !id.is_some_and(|id| is_space_list(app, id))
}

pub fn fetch_space_lines(
    app: &WeeChatApp,
    id: &str,
    client: &dyn crate::relay::backend::BackendClient,
    raw_id: &str,
) -> bool {
    if !is_space_list(app, id) {
        return false;
    }
    // Start at the oldest retained line and use the transcript limit because
    // the cached title can describe a list the relay has already rebuilt.
    client.fetch_first_lines(raw_id, crate::ui::app::MAX_STORED_LINES);
    true
}

pub fn keep_selection_start(app: &mut WeeChatApp, id: &str) {
    if is_space_list(app, id)
        || (app.fork.history.revealed(id)
            && !app.chat_positions.get(id).is_some_and(|(_, at_bottom)| !at_bottom))
    {
        app.chat_view_start = None;
    }
}

pub fn selection_lines(app: &WeeChatApp, id: &str, upstream: usize) -> usize {
    if app.fork.history.revealed(id) {
        crate::ui::app::MAX_STORED_LINES
    } else {
        upstream
    }
}

pub fn trim_at_bottom(app: &WeeChatApp, id: Option<&str>, at_bottom: bool) -> bool {
    at_bottom && !id.is_some_and(|id| {
        app.fork.history.revealed(id) || is_space_list(app, id)
    })
}
