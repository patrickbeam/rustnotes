pub mod builtins;
pub mod js_runtime;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::domain::Settings;
use crate::extensions::builtins::{builtin_commands, execute_builtin};
use crate::extensions::js_runtime::{execute_js_command, load_js_extensions, LoadedJsExtension};

pub use builtins::parse_extension_trigger;
pub use js_runtime::{JsCommandManifest, JsExtensionManifest};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandType {
    Insert,
    ReplaceLine,
    ReplaceAll,
    OpenUrl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DataScope {
    None,
    Line,
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionCommandInfo {
    pub name: String,
    pub description: String,
    pub extension_name: String,
    pub command_type: CommandType,
    pub is_js: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionExecution {
    pub command_type: CommandType,
    pub payload: String,
}

pub struct ExtensionRegistry {
    extensions_dir: Option<PathBuf>,
    js_extensions: Vec<LoadedJsExtension>,
    warnings: Vec<String>,
}

impl ExtensionRegistry {
    pub fn new(extensions_dir: Option<PathBuf>) -> Self {
        let mut reg = Self {
            extensions_dir,
            js_extensions: Vec::new(),
            warnings: Vec::new(),
        };
        reg.reload();
        reg
    }

    pub fn set_extensions_dir(&mut self, dir: Option<PathBuf>) {
        self.extensions_dir = dir;
        self.reload();
    }

    pub fn reload(&mut self) {
        self.js_extensions.clear();
        self.warnings.clear();
        if let Some(dir) = &self.extensions_dir {
            let (loaded, warnings) = load_js_extensions(dir);
            self.js_extensions = loaded;
            self.warnings = warnings;
        }
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn all_commands(&self) -> Vec<ExtensionCommandInfo> {
        let mut cmds = builtin_commands();
        for ext in &self.js_extensions {
            cmds.extend(ext.command_infos());
        }
        cmds
    }

    pub fn autocomplete(&self, query: &str) -> Vec<ExtensionCommandInfo> {
        let needle = query.trim().to_ascii_lowercase();
        let all = self.all_commands();
        if needle.is_empty() {
            return all;
        }

        let mut prefix_matches = Vec::new();
        let mut substring_matches = Vec::new();

        for cmd in all {
            let name_lower = cmd.name.to_ascii_lowercase();
            let desc_lower = cmd.description.to_ascii_lowercase();
            if name_lower.starts_with(&needle) {
                prefix_matches.push(cmd);
            } else if name_lower.contains(&needle) || desc_lower.contains(&needle) {
                substring_matches.push(cmd);
            }
        }

        prefix_matches.extend(substring_matches);
        prefix_matches
    }

    pub fn execute(
        &self,
        cmd_name: &str,
        params: &[String],
        current_line: &str,
        full_note: &str,
        settings: &Settings,
    ) -> Result<ExtensionExecution, String> {
        if !settings.enable_extensions {
            return Err("Extensions are disabled in settings".into());
        }

        if let Some(res) = execute_builtin(cmd_name, params, current_line, full_note) {
            return res;
        }

        for ext in &self.js_extensions {
            if let Some(cmd) = ext
                .manifest
                .commands
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(cmd_name))
            {
                return execute_js_command(ext, cmd, params, current_line, full_note, settings);
            }
        }

        Err(format!("Unknown extension command '::{cmd_name}'"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_autocompletes_and_executes_builtins() {
        let reg = ExtensionRegistry::new(None);
        assert!(reg.all_commands().len() >= 30);

        let matches = reg.autocomplete("base64");
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().any(|c| c.name == "base64_encode"));
        assert!(matches.iter().any(|c| c.name == "base64_decode"));

        let mut settings = Settings::default();
        let out = reg
            .execute("uuid", &[], "::uuid", "::uuid", &settings)
            .unwrap();
        assert_eq!(out.command_type, CommandType::Insert);
        assert!(uuid::Uuid::parse_str(&out.payload).is_ok());

        settings.enable_extensions = false;
        assert!(reg.execute("uuid", &[], "", "", &settings).is_err());
    }
}
