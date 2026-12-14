use std::ops::Range;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::slurm::{Job, MIN_INTERVAL, Node, Update, Usage};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Nodes,
    Jobs,
}

#[derive(Default)]
pub struct Total {
    pub usage: Usage,
    pub reported_nodes: usize,
}

impl Total {
    fn from_nodes(nodes: &[Node], metric: impl Fn(&Node) -> Usage) -> Self {
        let mut total = Self::default();
        for node in nodes {
            let usage = metric(node);
            if let Some((allocated, capacity)) = usage.allocated.zip(usage.capacity) {
                let allocated = total.usage.allocated.unwrap_or(0).saturating_add(allocated);
                let capacity = total.usage.capacity.unwrap_or(0).saturating_add(capacity);
                total.usage = Usage {
                    allocated: Some(allocated),
                    capacity: Some(capacity),
                };
                total.reported_nodes += 1;
            }
        }
        total
    }
}

#[derive(Default)]
pub struct ClusterTotals {
    pub cpu: Total,
    pub memory: Total,
    pub gpu: Total,
}

impl ClusterTotals {
    fn from_nodes(nodes: &[Node]) -> Self {
        Self {
            cpu: Total::from_nodes(nodes, |node| node.cpu),
            memory: Total::from_nodes(nodes, |node| node.memory),
            gpu: Total::from_nodes(nodes, |node| node.gpu),
        }
    }
}

pub trait Entry {
    fn key(&self) -> &str;
    fn matches(&self, needle: &str) -> bool;
}

impl Entry for Node {
    fn key(&self) -> &str {
        &self.name
    }

    fn matches(&self, needle: &str) -> bool {
        self.name.to_lowercase().contains(needle) || self.partitions.to_lowercase().contains(needle)
    }
}

impl Entry for Job {
    fn key(&self) -> &str {
        &self.id
    }

    fn matches(&self, needle: &str) -> bool {
        self.id.contains(needle) || self.name.to_lowercase().contains(needle)
    }
}

pub struct Pane<T> {
    rows: Vec<T>,
    filtered: Vec<usize>,
    cursor: usize,
    offset: usize,
    page_size: usize,
    pub filter: String,
    pub updated: Option<Instant>,
    pub error: Option<String>,
}

impl<T> Default for Pane<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            filtered: Vec::new(),
            cursor: 0,
            offset: 0,
            page_size: 1,
            filter: String::new(),
            updated: None,
            error: None,
        }
    }
}

impl<T: Entry> Pane<T> {
    fn replace(&mut self, result: Result<Vec<T>, String>) {
        match result {
            Ok(rows) => {
                let selected = self.selected().map(|row| row.key().to_owned());
                self.rows = rows;
                self.updated = Some(Instant::now());
                self.error = None;
                self.rebuild_filter(selected.as_deref());
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn filtered_len(&self) -> usize {
        self.filtered.len()
    }

    pub fn selected(&self) -> Option<&T> {
        self.filtered
            .get(self.cursor)
            .map(|&index| &self.rows[index])
    }

    pub fn visible_row(&self, index: usize) -> &T {
        &self.rows[self.filtered[index]]
    }

    pub fn viewport(&mut self, height: u16) -> (Range<usize>, Option<usize>) {
        self.page_size = usize::from(height).max(1);
        self.offset = self
            .offset
            .min(self.cursor)
            .max((self.cursor + 1).saturating_sub(self.page_size))
            .min(self.filtered.len().saturating_sub(self.page_size));

        let visible = self.offset..(self.offset + self.page_size).min(self.filtered.len());
        let selected = visible
            .contains(&self.cursor)
            .then(|| self.cursor - self.offset);
        (visible, selected)
    }

    fn navigate(&mut self, key: KeyCode) {
        let last = self.filtered.len().saturating_sub(1);
        self.cursor = match key {
            KeyCode::Up => self.cursor.saturating_sub(1),
            KeyCode::Down => (self.cursor + 1).min(last),
            KeyCode::PageUp => self.cursor.saturating_sub(self.page_size),
            KeyCode::PageDown => (self.cursor + self.page_size).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => self.cursor,
        };
    }

    fn set_filter(&mut self, filter: String) {
        let selected = self.selected().map(|row| row.key().to_owned());
        self.filter = filter;
        self.rebuild_filter(selected.as_deref());
    }

    fn rebuild_filter(&mut self, selected: Option<&str>) {
        let needle = self.filter.to_lowercase();
        self.filtered = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| (needle.is_empty() || row.matches(&needle)).then_some(index))
            .collect();
        let restored = selected.and_then(|key| {
            self.filtered
                .iter()
                .position(|&index| self.rows[index].key() == key)
        });
        self.cursor =
            restored.unwrap_or_else(|| self.cursor.min(self.filtered.len().saturating_sub(1)));
    }
}

pub struct App {
    pub user: String,
    pub interval: u32,
    pub view: View,
    pub nodes: Pane<Node>,
    pub jobs: Pane<Job>,
    pub totals: ClusterTotals,
    pub search: Option<String>,
    pub detail_scroll: Option<u16>,
}

impl App {
    pub fn new(user: String, interval: u32) -> Self {
        Self {
            user,
            interval,
            view: View::Nodes,
            nodes: Pane::default(),
            jobs: Pane::default(),
            totals: ClusterTotals::default(),
            search: None,
            detail_scroll: None,
        }
    }

    pub fn apply(&mut self, update: Update) {
        let detail_key = self
            .detail_scroll
            .and_then(|_| self.selected_key().map(str::to_owned));
        match update {
            Update::Nodes(result) => {
                if let Ok(nodes) = &result {
                    self.totals = ClusterTotals::from_nodes(nodes);
                }
                self.nodes.replace(result);
            }
            Update::Jobs(result) => self.jobs.replace(result),
        }
        if self.detail_scroll.is_some() && detail_key.as_deref() != self.selected_key() {
            self.detail_scroll = None;
        }
    }

    fn selected_key(&self) -> Option<&str> {
        match self.view {
            View::Nodes => self.nodes.selected().map(Entry::key),
            View::Jobs => self.jobs.selected().map(Entry::key),
        }
    }

    pub fn filter(&self) -> &str {
        match self.view {
            View::Nodes => &self.nodes.filter,
            View::Jobs => &self.jobs.filter,
        }
    }

    fn set_filter(&mut self, value: String) {
        match self.view {
            View::Nodes => self.nodes.set_filter(value),
            View::Jobs => self.jobs.set_filter(value),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.search.is_some() {
            self.edit_filter(key);
            return true;
        }
        if key.code == KeyCode::Char('q') {
            return false;
        }
        if let Some(scroll) = self.detail_scroll {
            self.detail_scroll = match key.code {
                KeyCode::Esc | KeyCode::Enter => None,
                KeyCode::Up => Some(scroll.saturating_sub(1)),
                KeyCode::Down => Some(scroll.saturating_add(1)),
                _ => Some(scroll),
            };
            return true;
        }

        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.view = match self.view {
                    View::Nodes => View::Jobs,
                    View::Jobs => View::Nodes,
                };
            }
            KeyCode::Char('/') => self.search = Some(self.filter().to_owned()),
            KeyCode::Enter if self.selected_key().is_some() => self.detail_scroll = Some(0),
            KeyCode::Char('+') => self.interval = self.interval.saturating_add(5),
            KeyCode::Char('-') => self.interval = self.interval.saturating_sub(5).max(MIN_INTERVAL),
            key => match self.view {
                View::Nodes => self.nodes.navigate(key),
                View::Jobs => self.jobs.navigate(key),
            },
        }
        true
    }

    fn edit_filter(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                if let Some(original) = self.search.take() {
                    self.set_filter(original);
                }
            }
            KeyCode::Enter => self.search = None,
            KeyCode::Backspace => {
                let mut value = self.filter().to_owned();
                value.pop();
                self.set_filter(value);
            }
            KeyCode::Char(character)
                if !character.is_control()
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let mut value = self.filter().to_owned();
                value.push(character);
                self.set_filter(value);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slurm::DEFAULT_INTERVAL;

    fn node(name: &str, allocated: u64, capacity: u64) -> Node {
        Node {
            name: name.into(),
            state: "IDLE".into(),
            partitions: "normal".into(),
            cpu: Usage {
                allocated: Some(allocated),
                capacity: Some(capacity),
            },
            memory: Usage::default(),
            gpu: Usage::default(),
        }
    }

    #[test]
    fn totals_use_capacity_weights_and_track_missing_data() {
        let totals = ClusterTotals::from_nodes(&[node("one", 2, 4), node("two", 2, 12)]);
        assert_eq!(totals.cpu.usage.ratio(), Some(0.25));
        assert_eq!(totals.cpu.reported_nodes, 2);
        assert_eq!(totals.memory.reported_nodes, 0);
        assert_eq!(totals.memory.usage.ratio(), None);
    }

    #[test]
    fn refresh_preserves_selection_and_keeps_last_good_data_on_failure() {
        let mut app = App::new("test-user".into(), DEFAULT_INTERVAL);
        app.apply(Update::Nodes(Ok(vec![
            node("one", 2, 4),
            node("two", 0, 4),
        ])));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let timestamp = app.nodes.updated;
        app.apply(Update::Nodes(Err("timeout".into())));
        assert_eq!(app.nodes.updated, timestamp);
        assert_eq!(app.nodes.selected().unwrap().name, "two");
        assert_eq!(app.totals.cpu.usage.allocated, Some(2));
        assert_eq!(app.nodes.error.as_deref(), Some("timeout"));

        app.apply(Update::Nodes(Ok(vec![
            node("two", 3, 4),
            node("one", 1, 4),
        ])));
        assert_eq!(app.nodes.selected().unwrap().name, "two");
        assert_eq!(app.totals.cpu.usage.allocated, Some(4));
        assert!(app.nodes.error.is_none());
    }
}
