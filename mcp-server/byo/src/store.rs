//! Framework-independent notes domain model and in-memory store.
//!
//! The store is intentionally non-persistent: it lives for the lifetime of
//! the process and is shared behind an `Arc` between the MCP handler and
//! (in the BYO / "bring your own" example) ordinary HTTP routes.

use std::sync::{
    RwLock,
    atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

/// A single note in the notes collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: Option<String>,
    pub tag: Option<String>,
    pub pinned: bool,
}

/// Domain errors surfaced as tool errors or JSON-RPC errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    BlankTitle,
    NotFound(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BlankTitle => f.write_str("note title must not be blank"),
            Self::NotFound(id) => write!(f, "note '{id}' was not found"),
        }
    }
}

impl std::error::Error for StoreError {}

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Thread-safe, in-memory collection of notes.
pub struct NoteStore {
    notes: RwLock<Vec<Note>>,
    next_id: AtomicU64,
}

impl NoteStore {
    /// Creates a store seeded with three deterministic notes.
    pub fn seeded() -> Self {
        let notes = vec![
            Note {
                id: "note-1".to_string(),
                title: "MCP 2026-07-28 release notes".to_string(),
                content: Some(
                    "Summarize discovery, completions, and response caching changes.".to_string(),
                ),
                tag: Some("mcp".to_string()),
                pinned: true,
            },
            Note {
                id: "note-2".to_string(),
                title: "DNS rebinding test plan".to_string(),
                content: Some(
                    "Cover wildcard binds and explicit allowed_hosts configuration.".to_string(),
                ),
                tag: Some("actix".to_string()),
                pinned: false,
            },
            Note {
                id: "note-3".to_string(),
                title: "Publish rust-mcp-actix 2.1.0".to_string(),
                content: None,
                tag: Some("release".to_string()),
                pinned: false,
            },
        ];
        Self {
            notes: RwLock::new(notes),
            next_id: AtomicU64::new(4),
        }
    }

    fn read_notes(&self) -> std::sync::RwLockReadGuard<'_, Vec<Note>> {
        self.notes.read().expect("note store lock poisoned")
    }

    fn write_notes(&self) -> std::sync::RwLockWriteGuard<'_, Vec<Note>> {
        self.notes.write().expect("note store lock poisoned")
    }

    /// Returns a snapshot of every note.
    pub fn list(&self) -> Vec<Note> {
        self.read_notes().clone()
    }

    /// Looks up a note by its ID.
    pub fn get(&self, id: &str) -> Option<Note> {
        self.read_notes().iter().find(|note| note.id == id).cloned()
    }

    /// Creates a new note. Titles are trimmed and must not be blank.
    pub fn create(
        &self,
        title: &str,
        content: Option<&str>,
        tag: Option<&str>,
    ) -> Result<Note, StoreError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(StoreError::BlankTitle);
        }

        let id = format!("note-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let note = Note {
            id,
            title: title.to_string(),
            content: clean(content),
            tag: clean(tag),
            pinned: false,
        };
        self.write_notes().push(note.clone());
        Ok(note)
    }

    /// Pins or unpins an existing note.
    pub fn update_pinned(&self, id: &str, pinned: bool) -> Result<Note, StoreError> {
        let mut notes = self.write_notes();
        let note = notes
            .iter_mut()
            .find(|note| note.id == id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        note.pinned = pinned;
        Ok(note.clone())
    }

    /// Filters notes by an optional case-insensitive substring and/or tag.
    pub fn search(&self, query: Option<&str>, tag: Option<&str>) -> Vec<Note> {
        let query = query
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(str::to_lowercase);
        let tag = tag.map(str::trim).filter(|tag| !tag.is_empty());

        self.list()
            .into_iter()
            .filter(|note| match tag {
                Some(tag) => note
                    .tag
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(tag)),
                None => true,
            })
            .filter(|note| match &query {
                Some(query) => {
                    note.title.to_lowercase().contains(query)
                        || note
                            .content
                            .as_deref()
                            .is_some_and(|content| content.to_lowercase().contains(query))
                }
                None => true,
            })
            .collect()
    }

    /// Sorted, de-duplicated tags currently used by notes.
    pub fn tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .list()
            .into_iter()
            .filter_map(|note| note.tag)
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// Note IDs in creation order (used for completion suggestions).
    pub fn ids(&self) -> Vec<String> {
        self.list().into_iter().map(|note| note.id).collect()
    }
}
