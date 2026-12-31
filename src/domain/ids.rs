use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NoteId(pub String);

impl NoteId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn for_slot(slot: SlotIndex) -> Self {
        Self(format!("slot-{}", slot.get()))
    }

    pub fn slot_from_canonical(&self) -> Option<SlotIndex> {
        let rest = self.0.strip_prefix("slot-")?;
        let idx: u8 = rest.parse().ok()?;
        SlotIndex::new(idx)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for NoteId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for NoteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for NoteId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for NoteId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for NoteId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct SlotIndex(u8);

impl SlotIndex {
    pub const COUNT: usize = 9;

    pub const ALL: [SlotIndex; 9] = [
        Self(0),
        Self(1),
        Self(2),
        Self(3),
        Self(4),
        Self(5),
        Self(6),
        Self(7),
        Self(8),
    ];

    const PLANET_NAMES: [&'static str; 9] = [
        "Mercury", "Venus", "Earth", "Mars", "Jupiter", "Saturn", "Uranus", "Neptune", "Pluto",
    ];

    const DEFAULT_TITLES: [&'static str; 9] = [
        "Zeus", "Athena", "Apollo", "Artemis", "Hermes", "Poseidon", "Hera", "Demeter", "Hades",
    ];

    pub const fn new(index: u8) -> Option<Self> {
        if index <= 8 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn from_shortcut(shortcut: u8) -> Option<Self> {
        if shortcut >= 1 && shortcut <= 9 {
            Some(Self(shortcut - 1))
        } else {
            None
        }
    }

    pub const fn get(self) -> u8 {
        self.0
    }

    pub const fn planet_name(self) -> &'static str {
        Self::PLANET_NAMES[self.0 as usize]
    }

    pub const fn default_title(self) -> &'static str {
        Self::DEFAULT_TITLES[self.0 as usize]
    }

    pub const fn shortcut_number(self) -> u8 {
        self.0 + 1
    }
}

impl From<SlotIndex> for u8 {
    fn from(slot: SlotIndex) -> Self {
        slot.0
    }
}

impl TryFrom<u8> for SlotIndex {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or_else(|| format!("slot index {value} out of range 0..=8"))
    }
}

impl fmt::Display for SlotIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.shortcut_number(), self.planet_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_id_generates_unique_v4_uuids() {
        let a = NoteId::new();
        let b = NoteId::new();
        assert_ne!(a, b);
        assert!(Uuid::parse_str(a.as_str()).is_ok());
        assert!(Uuid::parse_str(b.as_str()).is_ok());
    }

    #[test]
    fn slot_index_bounds_and_metadata() {
        assert_eq!(SlotIndex::ALL.len(), 9);
        assert_eq!(SlotIndex::new(9), None);
        assert_eq!(SlotIndex::new(255), None);
        assert_eq!(SlotIndex::from_shortcut(0), None);
        assert_eq!(SlotIndex::from_shortcut(10), None);

        let expected_planets = [
            "Mercury", "Venus", "Earth", "Mars", "Jupiter", "Saturn", "Uranus", "Neptune", "Pluto",
        ];
        let expected_titles = [
            "Zeus", "Athena", "Apollo", "Artemis", "Hermes", "Poseidon", "Hera", "Demeter", "Hades",
        ];

        for (i, slot) in SlotIndex::ALL.iter().enumerate() {
            assert_eq!(slot.get(), i as u8);
            assert_eq!(SlotIndex::new(i as u8), Some(*slot));
            assert_eq!(SlotIndex::from_shortcut((i + 1) as u8), Some(*slot));
            assert_eq!(slot.shortcut_number(), (i + 1) as u8);
            assert_eq!(slot.planet_name(), expected_planets[i]);
            assert_eq!(slot.default_title(), expected_titles[i]);
        }
    }

    #[test]
    fn slot_index_serde_rejects_out_of_range() {
        let ok: SlotIndex = serde_json::from_str("4").unwrap();
        assert_eq!(ok.get(), 4);
        assert_eq!(serde_json::to_string(&ok).unwrap(), "4");

        let err: Result<SlotIndex, _> = serde_json::from_str("9");
        assert!(err.is_err());
    }
}
