use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

use crate::{
    fork::read_state::{self, BoundaryKey},
    relay::models::Buffer,
    ui::app::WeeChatApp,
};

use super::archive::Version;

// A graph owns at most one aggregate per listed successor. Replacing the graph
// drops all entries, and changing a source replaces its successor's entry.
#[derive(Default)]
pub(super) struct Cache(RefCell<HashMap<String, Entry>>);

struct Entry {
    sources: Vec<Source>,
    total: u32,
}

struct Source {
    version: Version,
    unread: u32,
    boundary: BoundaryKey,
}

pub fn inherited_unread<'a>(
    app: &WeeChatApp,
    current: &'a Buffer,
    predecessors: impl Iterator<Item = &'a Buffer>,
) -> u32 {
    let graph = app.fork.matrix.upgrades();
    let buffers: Vec<_> = std::iter::once(current)
        .chain(predecessors)
        .filter(|buffer| buffer.unread_count != 0)
        .collect();
    let mut cache = graph.unread.0.borrow_mut();
    if let Some(entry) = cache.get(&current.id) {
        if entry.sources.len() == buffers.len()
            && entry.sources.iter().zip(&buffers).all(|(source, buffer)| {
                source.unread == buffer.unread_count
                    && source.version.matches(app, &buffer.id)
                    && source.boundary.matches(app, buffer)
            })
        {
            return entry.total;
        }
    }
    let total = combined_unread(app, buffers.iter().copied());
    let sources: Option<Vec<_>> = buffers
        .into_iter()
        .map(|buffer| {
            Some(Source {
                version: Version::new(app, &buffer.id)?,
                unread: buffer.unread_count,
                boundary: BoundaryKey::new(app, buffer),
            })
        })
        .collect();
    if let Some(sources) = sources {
        cache.insert(current.id.clone(), Entry { sources, total });
    }
    total
}

#[cfg(test)]
thread_local! {
    static UNREAD_ROWS_CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_unread_rows_checked() -> usize {
    UNREAD_ROWS_CHECKED.take()
}

/// Relay counters include messages outside the retained page. Keep those
/// counts, subtracting only event IDs witnessed in both unread tails.
fn combined_unread<'a>(app: &WeeChatApp, buffers: impl Iterator<Item = &'a Buffer>) -> u32 {
    let mut seen = HashSet::new();
    let mut total = 0_u32;
    for buffer in buffers {
        let mut source_events = HashSet::new();
        let boundary = read_state::current_boundary(app, buffer);
        let duplicates = buffer
            .messages
            .iter()
            .skip(boundary)
            .rev()
            .filter_map(|line| {
                #[cfg(test)]
                UNREAD_ROWS_CHECKED.update(|rows| rows + 1);
                app.fork
                    .matrix
                    .line(&buffer.id, &line.id)?
                    .event_id
                    .as_deref()
            })
            .filter(|event| source_events.insert(*event))
            .take(buffer.unread_count as usize)
            .filter(|event| !seen.insert(*event))
            .count() as u32;
        total = total.saturating_add(buffer.unread_count - duplicates);
    }
    total
}
