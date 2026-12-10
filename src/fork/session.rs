use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{fork::ui::SelectionOrigin, relay::models::Buffer, ui::app::WeeChatApp};

mod recovery;
pub(crate) use recovery::{read_settings, SettingsRecovery};
#[cfg(test)]
pub(crate) use recovery::set_test_settings_dir;

pub(crate) fn deserialize_legacy_markers<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, SavedReadMarker>, D::Error> {
    // Read each syntactically valid value before interpreting its schema, so a
    // bad timestamp or other field cannot leave the map decoder in mid-entry.
    let entries = HashMap::<String, &ron::value::RawValue>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .filter_map(|(name, raw)| match ron::from_str::<SavedReadMarker>(raw.get_ron()) {
            Ok(marker) => Some((name, marker)),
            Err(_) => {
                log::warn!("Skipping a malformed legacy read marker");
                None
            }
        })
        .collect())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForkSettings {
    /// Read positions keyed by the stable, connection-prefixed buffer name.
    pub read_markers: HashMap<String, SavedReadMarker>,
    pub last_chat_buffer_name: Option<String>,
    pub legacy_imported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedReadMarker {
    pub line_id: String,
    pub timestamp_nanos: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_day: Option<i64>,
}

pub const MAX_READ_MARKERS: usize = 4096;
const KEEP_DAYS: i64 = 180;

pub fn today() -> i64 {
    chrono::Utc::now().timestamp().div_euclid(86_400)
}

impl ForkSettings {
    pub fn prune_markers(&mut self) {
        let now = today();
        self.read_markers.retain(|_, marker| {
            let day = marker.seen_day.get_or_insert(now);
            *day = (*day).min(now);
            *day >= now - KEEP_DAYS
        });
        if self.read_markers.len() > MAX_READ_MARKERS {
            let mut entries: Vec<_> = self.read_markers.drain().collect();
            entries.sort_unstable_by(|(a_name, a), (b_name, b)| {
                b.seen_day.cmp(&a.seen_day).then_with(|| a_name.cmp(b_name))
            });
            self.read_markers.extend(entries.into_iter().take(MAX_READ_MARKERS));
        }
    }

    pub fn saved(&mut self) -> Self {
        self.prune_markers();
        self.clone()
    }

    pub fn import_legacy(
        mut self,
        read_markers: HashMap<String, SavedReadMarker>,
        last_chat_buffer_name: Option<String>,
    ) -> Self {
        if !self.legacy_imported {
            for (buffer, marker) in read_markers {
                self.read_markers.entry(buffer).or_insert(marker);
            }
            if self.last_chat_buffer_name.is_none() {
                self.last_chat_buffer_name = last_chat_buffer_name;
            }
            self.legacy_imported = true;
        }
        self.prune_markers();
        self
    }
}

/// A persisted settings object owns its values even if older top-level fields
/// also exist in the same eframe storage entry.
pub fn deserialize_present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ForkSettings, D::Error> {
    let mut settings = ForkSettings::deserialize(deserializer)?;
    settings.legacy_imported = true;
    Ok(settings)
}

pub struct SelectionRestore {
    pub(super) pending: Option<String>,
    pub(super) reveal_sidebar: bool,
    deleted: HashSet<String>,
}

impl Default for SelectionRestore {
    fn default() -> Self {
        Self {
            pending: None,
            reveal_sidebar: true,
            deleted: HashSet::new(),
        }
    }
}

impl SelectionRestore {
    pub(super) fn new(pending: Option<String>) -> Self {
        Self { pending, ..Self::default() }
    }

    pub fn connected_by_profile(&mut self, prefix: &str) {
        self.deleted.remove(prefix);
    }

    pub fn may_persist(&self, id: &str) -> bool {
        id.split_once('/').is_none_or(|(prefix, _)| !self.deleted.contains(prefix))
    }
}

pub fn profile_deleted(app: &mut WeeChatApp, prefix: &str) {
    let belongs = |name: &str| name.split_once('/').is_some_and(|(owner, _)| owner == prefix);
    app.fork.session.read_markers.retain(|name, _| !belongs(name));
    if app.fork.session.last_chat_buffer_name.as_deref().is_some_and(belongs) {
        app.fork.session.last_chat_buffer_name = None;
    }
    if app.fork.selection_restore.pending.as_deref().is_some_and(belongs) {
        app.fork.selection_restore.pending = None;
    }
    app.fork.selection_restore.deleted.insert(prefix.to_owned());
}

fn is_restorable_chat(app: &WeeChatApp, buffer: &Buffer) -> bool {
    !buffer.hidden
        && crate::fork::ui::sidebar::visible(app, buffer)
        && app.fork.timeline.is_chat(buffer, &app.fork.matrix)
        && !app
            .fork
            .matrix
            .buffer(&buffer.id)
            .is_some_and(|meta| meta.is_thread())
}

pub fn selected(app: &mut WeeChatApp, id: &str, origin: SelectionOrigin) {
    let restore = &mut app.fork.selection_restore;
    if origin == SelectionOrigin::User {
        restore.pending = None;
        restore.reveal_sidebar = false;
    } else if restore.reveal_sidebar && restore.pending.is_none() {
        crate::fork::ui::sidebar::unfold_selection(app, id);
    }
    if app.fork.selection_restore.pending.is_some() || !app.fork.selection_restore.may_persist(id) {
        return;
    }
    if let Some(buffer) = app.buffer_by_id(id).filter(|buffer| is_restorable_chat(app, buffer)) {
        app.fork.session.last_chat_buffer_name = Some(buffer.full_name.clone());
    }
}

pub(crate) fn cancel_restore(app: &mut WeeChatApp) {
    app.fork.selection_restore.pending = None;
}

pub(crate) fn cancel_restore_on_queued_input(app: &mut WeeChatApp, ctx: &egui::Context) {
    if app.fork.selection_restore.pending.is_none() {
        return;
    }
    let editor = crate::fork::ui::composer::input_id(app, crate::ui::input::input_id());
    if ctx.memory(|memory| memory.has_focus(editor))
        && ctx.input(|input| input.focused && input.events.iter().any(|event| match event {
            egui::Event::Text(text) | egui::Event::Paste(text) => !text.is_empty(),
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => !text.is_empty(),
            _ => false,
        }))
    {
        cancel_restore(app);
    }
}

/// Only the owning connection's accepted whole list ends the startup window.
pub(crate) fn whole_list_applied(app: &mut WeeChatApp, conn: &str) {
    if app.fork.selection_restore.pending.as_deref()
        .and_then(|name| name.split_once('/'))
        .is_some_and(|(owner, _)| owner == conn)
    {
        cancel_restore(app);
    }
}

pub(crate) fn whole_list_changed(app: &mut WeeChatApp, conn: &str) {
    buffers_changed(app, conn);
    whole_list_applied(app, conn);
}

/// Called after applying a list or an individual buffer announcement. Keep an
/// interim chat open until the remembered connection supplies its exact room.
pub fn buffers_changed(app: &mut WeeChatApp, conn: &str) {
    crate::fork::matrix::upgrades::follow_selected(app);
    if !app.input_text.is_empty() {
        cancel_restore(app);
    }
    let Some(preferred) = app.fork.selection_restore.pending.as_deref() else {
        return;
    };
    let candidates = || {
        app.buffers.iter().filter(|buffer| {
            buffer
                .id
                .split_once('/')
                .is_some_and(|(owner, _)| owner == conn)
                && is_restorable_chat(app, buffer)
        })
    };
    let target = candidates()
        .find(|buffer| buffer.full_name == preferred)
        .or_else(|| {
            // A remembered name can belong to an archived room or to a thread.
            // Wait for the scoped destination to appear before completing restore.
            app.buffers
                .iter()
                .filter(|buffer| buffer.full_name == preferred)
                .find_map(|buffer| {
                    let room = app.fork.matrix.parent_room(&buffer.id)
                        .map_or(buffer.id.as_str(), |(parent, _)| parent);
                    let target = crate::fork::matrix::upgrades::navigation_target(app, room).unwrap_or(room);
                    app.buffer_by_id(target).filter(|buffer| is_restorable_chat(app, buffer))
                })
        });
    if let Some(target) = target {
        let id = target.id.clone();
        app.fork.selection_restore.pending = None;
        app.fork.selection_restore.reveal_sidebar = true;
        if app.selected_buffer_id.as_ref() == Some(&id) {
            selected(app, &id, SelectionOrigin::Program);
        } else {
            app.select_buffer_automatically(id);
        }
        return;
    }
    if app
        .selected_buffer_id
        .as_deref()
        .and_then(|id| app.buffer_by_id(id))
        .is_some_and(|buffer| is_restorable_chat(app, buffer))
    {
        return;
    }
    if let Some(fallback) = candidates().next() {
        app.select_buffer_automatically(fallback.id.clone());
    }
}
