use std::collections::HashMap;

use url::Url;

use crate::domain::{NoteId, NoteSpace};
use crate::storage::NoteStore;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlAction {
    Open,
    CreateNote { content: String },
    AppendToCurrent { content: String },
    OverwriteCurrent { content: String },
    PromoteAndOpen { note_id: String },
    TogglePin,
    Hotkey,
    Search { term: String, x_success: Option<String> },
    ReloadDb,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlActionOutcome {
    Opened,
    NoteChanged(NoteId),
    TogglePin,
    ToggleVisibility,
    Reloaded,
    SearchResults { json: String, x_success: Option<String> },
}

pub fn parse_antinote_url(raw: &str) -> Result<UrlAction, String> {
    let parsed = Url::parse(raw.trim()).map_err(|err| format!("Invalid URL '{raw}': {err}"))?;
    if !parsed.scheme().eq_ignore_ascii_case("antinote") {
        return Err(format!(
            "Unsupported URL scheme '{}', expected 'antinote'",
            parsed.scheme()
        ));
    }

    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let path_action = parsed
        .path_segments()
        .and_then(|mut segs| segs.find(|s| !s.is_empty()))
        .unwrap_or("")
        .to_ascii_lowercase();

    let action_name = if host == "x-callback-url" || host.is_empty() {
        path_action
    } else {
        host
    };

    let params: HashMap<String, String> = parsed
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();

    let get_content = || {
        params
            .get("content")
            .or_else(|| params.get("text"))
            .cloned()
            .unwrap_or_default()
    };

    let get_note_id = || {
        params
            .get("id")
            .or_else(|| params.get("note_id"))
            .or_else(|| params.get("noteid"))
            .cloned()
    };

    match action_name.as_str() {
        "" | "open" => {
            if let Some(note_id) = get_note_id().filter(|id| !id.trim().is_empty()) {
                Ok(UrlAction::PromoteAndOpen { note_id })
            } else {
                Ok(UrlAction::Open)
            }
        }
        "createnote" | "create-note" | "create_note" | "create" | "new" => {
            Ok(UrlAction::CreateNote {
                content: get_content(),
            })
        }
        "append" | "appendtocurrent" | "append-to-current" | "append_to_current" => {
            Ok(UrlAction::AppendToCurrent {
                content: get_content(),
            })
        }
        "overwrite" | "overwritecurrent" | "overwrite-current" | "overwrite_current" => {
            Ok(UrlAction::OverwriteCurrent {
                content: get_content(),
            })
        }
        "promoteandopen" | "promote-and-open" | "promote_and_open" | "promote" => {
            let note_id = get_note_id()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| "promoteAndOpen requires an 'id' query parameter".to_owned())?;
            Ok(UrlAction::PromoteAndOpen { note_id })
        }
        "togglepin" | "toggle-pin" | "toggle_pin" | "pin" => Ok(UrlAction::TogglePin),
        "hotkey" | "toggle" => Ok(UrlAction::Hotkey),
        "search" => {
            let term = params
                .get("term")
                .or_else(|| params.get("query"))
                .or_else(|| params.get("q"))
                .cloned()
                .unwrap_or_default();
            let x_success = params
                .get("x-success")
                .or_else(|| params.get("x_success"))
                .cloned()
                .filter(|s| !s.trim().is_empty());
            Ok(UrlAction::Search { term, x_success })
        }
        "reloaddb" | "reload-db" | "reload_db" | "reload" => Ok(UrlAction::ReloadDb),
        other => Err(format!("Unknown antinote:// action '{other}'")),
    }
}

pub fn execute_url_action(
    action: &UrlAction,
    store: &mut NoteStore,
) -> Result<UrlActionOutcome, String> {
    match action {
        UrlAction::Open => Ok(UrlActionOutcome::Opened),
        UrlAction::CreateNote { content } => {
            let note = store
                .create_ephemeral(content)
                .map_err(|err| format!("Failed to create note: {err}"))?;
            Ok(UrlActionOutcome::NoteChanged(note.id))
        }
        UrlAction::AppendToCurrent { content } => {
            let ephemeral = store
                .list_ephemeral()
                .map_err(|err| format!("Failed to load ephemeral notes: {err}"))?;
            if let Some(current) = ephemeral.first() {
                let updated = if current.content.is_empty() {
                    content.clone()
                } else if content.is_empty() {
                    current.content.clone()
                } else {
                    format!("{}\n{}", current.content, content)
                };
                store
                    .update_note_content(&current.id, &updated)
                    .map_err(|err| format!("Failed to append to current note: {err}"))?;
                Ok(UrlActionOutcome::NoteChanged(current.id.clone()))
            } else {
                let note = store
                    .create_ephemeral(content)
                    .map_err(|err| format!("Failed to create note: {err}"))?;
                Ok(UrlActionOutcome::NoteChanged(note.id))
            }
        }
        UrlAction::OverwriteCurrent { content } => {
            let ephemeral = store
                .list_ephemeral()
                .map_err(|err| format!("Failed to load ephemeral notes: {err}"))?;
            if let Some(current) = ephemeral.first() {
                store
                    .update_note_content(&current.id, content)
                    .map_err(|err| format!("Failed to overwrite current note: {err}"))?;
                Ok(UrlActionOutcome::NoteChanged(current.id.clone()))
            } else {
                let note = store
                    .create_ephemeral(content)
                    .map_err(|err| format!("Failed to create note: {err}"))?;
                Ok(UrlActionOutcome::NoteChanged(note.id))
            }
        }
        UrlAction::PromoteAndOpen { note_id } => {
            let id = NoteId::from(note_id.as_str());
            let note = store
                .get_note(&id)
                .map_err(|err| format!("Failed to look up note: {err}"))?
                .ok_or_else(|| format!("Note '{note_id}' not found"))?;
            if note.space.is_ephemeral() {
                store
                    .promote_to_front(&id)
                    .map_err(|err| format!("Failed to promote note: {err}"))?;
            }
            Ok(UrlActionOutcome::NoteChanged(id))
        }
        UrlAction::TogglePin => Ok(UrlActionOutcome::TogglePin),
        UrlAction::Hotkey => Ok(UrlActionOutcome::ToggleVisibility),
        UrlAction::ReloadDb => Ok(UrlActionOutcome::Reloaded),
        UrlAction::Search { term, x_success } => {
            let mut matches = store
                .search_notes(term, false)
                .map_err(|err| format!("Failed to search ephemeral notes: {err}"))?;
            let slotted = store
                .search_notes(term, true)
                .map_err(|err| format!("Failed to search slotted notes: {err}"))?;
            matches.extend(slotted);

            let items: Vec<serde_json::Value> = matches
                .iter()
                .map(|note| {
                    let space = match note.space {
                        NoteSpace::Ephemeral => "ephemeral".to_owned(),
                        NoteSpace::Slotted(slot) => format!("slot:{}", slot.shortcut_number()),
                    };
                    serde_json::json!({
                        "id": note.id.as_str(),
                        "space": space,
                        "title": note.first_line(),
                        "content": note.content,
                        "updatedAt": note.updated_at.to_rfc3339(),
                    })
                })
                .collect();

            let json = serde_json::to_string(&items)
                .map_err(|err| format!("Failed to serialize search results: {err}"))?;
            Ok(UrlActionOutcome::SearchResults {
                json,
                x_success: x_success.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_all_antinote_url_actions() {
        assert_eq!(parse_antinote_url("antinote://open").unwrap(), UrlAction::Open);
        assert_eq!(
            parse_antinote_url("antinote://createNote?content=Hello%20World").unwrap(),
            UrlAction::CreateNote {
                content: "Hello World".into()
            }
        );
        assert_eq!(
            parse_antinote_url("antinote://x-callback-url/append?content=Extra%20line").unwrap(),
            UrlAction::AppendToCurrent {
                content: "Extra line".into()
            }
        );
        assert_eq!(
            parse_antinote_url("antinote://overwrite?content=Fresh").unwrap(),
            UrlAction::OverwriteCurrent {
                content: "Fresh".into()
            }
        );
        assert_eq!(
            parse_antinote_url("antinote://promoteAndOpen?id=abc-123").unwrap(),
            UrlAction::PromoteAndOpen {
                note_id: "abc-123".into()
            }
        );
        assert_eq!(parse_antinote_url("antinote://togglePin").unwrap(), UrlAction::TogglePin);
        assert_eq!(parse_antinote_url("antinote://hotkey").unwrap(), UrlAction::Hotkey);
        assert_eq!(parse_antinote_url("antinote://reloadDb").unwrap(), UrlAction::ReloadDb);
        assert_eq!(
            parse_antinote_url("antinote://search?term=coffee&x-success=shortcuts://callback").unwrap(),
            UrlAction::Search {
                term: "coffee".into(),
                x_success: Some("shortcuts://callback".into())
            }
        );
        assert!(parse_antinote_url("https://example.com").is_err());
    }

    #[test]
    fn url_action_roundtrip_mutates_and_queries_store() {
        let mut store = NoteStore::open_in_memory().unwrap();

        let create_action = parse_antinote_url("antinote://createNote?content=Buy%20coffee").unwrap();
        let created_id = match execute_url_action(&create_action, &mut store).unwrap() {
            UrlActionOutcome::NoteChanged(id) => id,
            other => panic!("unexpected outcome: {other:?}"),
        };

        let append_action = parse_antinote_url("antinote://append?content=Buy%20tea").unwrap();
        execute_url_action(&append_action, &mut store).unwrap();
        assert_eq!(
            store.get_note(&created_id).unwrap().unwrap().content,
            "Buy coffee\nBuy tea"
        );

        let second = store.create_ephemeral("Second note").unwrap();
        assert_eq!(store.list_ephemeral().unwrap()[0].id, second.id);

        let promote = UrlAction::PromoteAndOpen {
            note_id: created_id.0.clone(),
        };
        execute_url_action(&promote, &mut store).unwrap();
        assert_eq!(store.list_ephemeral().unwrap()[0].id, created_id);

        let search_action = parse_antinote_url("antinote://search?term=coffee").unwrap();
        match execute_url_action(&search_action, &mut store).unwrap() {
            UrlActionOutcome::SearchResults { json, .. } => {
                let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
                assert_eq!(parsed.as_array().unwrap().len(), 1);
                assert_eq!(parsed[0]["id"], created_id.as_str());
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        let overwrite = parse_antinote_url("antinote://overwrite?content=Replaced").unwrap();
        execute_url_action(&overwrite, &mut store).unwrap();
        assert_eq!(
            store.get_note(&created_id).unwrap().unwrap().content,
            "Replaced"
        );
    }
}
