use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::ids::{NoteId, SlotIndex};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteSpace {
    Ephemeral,
    Slotted(SlotIndex),
}

impl NoteSpace {
    pub const fn is_ephemeral(self) -> bool {
        matches!(self, Self::Ephemeral)
    }

    pub const fn is_slotted(self) -> bool {
        matches!(self, Self::Slotted(_))
    }

    pub const fn slot(self) -> Option<SlotIndex> {
        match self {
            Self::Ephemeral => None,
            Self::Slotted(slot) => Some(slot),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeywordKind {
    List,
    Math,
    Sum,
    Average,
    Count,
    Code,
}

impl KeywordKind {
    pub const ALL: [KeywordKind; 6] = [
        Self::List,
        Self::Math,
        Self::Sum,
        Self::Average,
        Self::Count,
        Self::Code,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    pub space: NoteSpace,
    pub content: String,
    pub stack_order: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Note {
    pub fn is_empty(&self) -> bool {
        self.content.trim().is_empty()
    }

    pub fn first_line(&self) -> &str {
        self.content.lines().next().unwrap_or("")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoidNote {
    pub id: NoteId,
    pub content: String,
    pub original_stack_order: i64,
    pub deleted_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_space_helpers_match_variant() {
        assert!(NoteSpace::Ephemeral.is_ephemeral());
        assert!(!NoteSpace::Ephemeral.is_slotted());
        assert_eq!(NoteSpace::Ephemeral.slot(), None);

        let slot = SlotIndex::new(2).unwrap();
        let slotted = NoteSpace::Slotted(slot);
        assert!(slotted.is_slotted());
        assert!(!slotted.is_ephemeral());
        assert_eq!(slotted.slot(), Some(slot));
    }

    #[test]
    fn note_helpers_detect_empty_and_first_line() {
        let now = Utc::now();
        let empty = Note {
            id: NoteId::new(),
            space: NoteSpace::Ephemeral,
            content: "   \n\t ".into(),
            stack_order: 1,
            created_at: now,
            updated_at: now,
        };
        assert!(empty.is_empty());

        let populated = Note {
            id: NoteId::new(),
            space: NoteSpace::Ephemeral,
            content: "First line\nSecond line".into(),
            stack_order: 2,
            created_at: now,
            updated_at: now,
        };
        assert!(!populated.is_empty());
        assert_eq!(populated.first_line(), "First line");
    }
}
