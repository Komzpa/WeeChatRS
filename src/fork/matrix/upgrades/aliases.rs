use std::{cell::RefCell, collections::HashMap};

use crate::ui::app::WeeChatApp;

#[derive(Default)]
pub(in crate::fork::matrix) struct AliasCache(RefCell<Option<Index>>);

struct Index {
    rooms: HashMap<String, Entry>,
    groups: Vec<Group>,
}

struct Entry {
    group: usize,
    hidden: bool,
    upgraded: bool,
}

#[derive(Default)]
struct Group {
    listed: usize,
    unhidden: usize,
    // Drafts can change predecessor visibility without changing the buffer list.
    predecessors: Vec<String>,
}

#[cfg(test)]
thread_local! {
    static ALIAS_ROWS_CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_alias_rows_checked() -> usize {
    ALIAS_ROWS_CHECKED.take()
}

impl AliasCache {
    pub(in crate::fork::matrix) fn invalidate(&mut self) {
        self.0.get_mut().take();
    }

    fn collides(&self, app: &WeeChatApp, id: &str) -> bool {
        let mut cache = self.0.borrow_mut();
        let index = cache.get_or_insert_with(|| Index::build(app));
        let Some(own) = index.rooms.get(id) else {
            return false;
        };
        let group = &index.groups[own.group];
        let count = if app.show_hidden_buffers {
            group.listed
        } else {
            group.unhidden
        };
        let own_visible = !own.upgraded && (app.show_hidden_buffers || !own.hidden);
        count > usize::from(own_visible)
            || group.predecessors.iter().any(|other| {
                other != id
                    && (app.show_hidden_buffers || !index.rooms[other].hidden)
                    && super::navigation_target(app, other).is_none()
            })
    }
}

impl Index {
    fn build(app: &WeeChatApp) -> Self {
        let mut keys = HashMap::new();
        let mut groups = Vec::new();
        let mut rooms = HashMap::new();
        for buffer in &app.buffers {
            #[cfg(test)]
            ALIAS_ROWS_CHECKED.update(|rows| rows + 1);
            let Some(room) = app.fork.matrix.room_identity(&buffer.id) else {
                continue;
            };
            let label = canonical(app, &buffer.id).map_or(buffer.name.as_str(), |(local, _)| local);
            let group = *keys
                .entry((room.conn, room.account, label))
                .or_insert_with(|| {
                    groups.push(Group::default());
                    groups.len() - 1
                });
            let upgraded = app.fork.matrix.upgrade_target(&buffer.id).is_some();
            if upgraded {
                groups[group].predecessors.push(buffer.id.clone());
            } else {
                groups[group].listed += 1;
                groups[group].unhidden += usize::from(!buffer.hidden);
            }
            rooms.insert(
                buffer.id.clone(),
                Entry {
                    group,
                    hidden: buffer.hidden,
                    upgraded,
                },
            );
        }
        Self { rooms, groups }
    }
}

fn canonical<'a>(app: &'a WeeChatApp, id: &str) -> Option<(&'a str, &'a str)> {
    let meta = app.fork.matrix.buffer(id)?;
    if meta.is_thread() || meta.room_id.is_none() || meta.server_buffer || meta.server.is_none() {
        return None;
    }
    let alias = meta.alias.as_deref()?;
    let (local, _) = alias.split_once(':')?;
    Some((local, alias))
}

pub fn alias_label<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a str> {
    let (local, alias) = canonical(app, id)?;
    Some(if app.fork.matrix.aliases.collides(app, id) {
        alias
    } else {
        local
    })
}
