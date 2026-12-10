use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use boa_engine::gc::{empty_trace, Finalize, Trace};
use boa_engine::{
    js_string, Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source,
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::domain::Settings;
use crate::extensions::{CommandType, DataScope, ExtensionCommandInfo, ExtensionExecution};

fn default_command_type() -> CommandType {
    CommandType::Insert
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsCommandManifest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type", alias = "commandType", default = "default_command_type")]
    pub command_type: CommandType,
    #[serde(default)]
    pub data_scope: Option<DataScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub data_scope: Option<DataScope>,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(rename = "requiredAPIKeys", default)]
    pub required_api_keys: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub commands: Vec<JsCommandManifest>,
}

#[derive(Clone, Debug)]
pub struct LoadedJsExtension {
    pub manifest: JsExtensionManifest,
    pub dir: PathBuf,
    pub source: String,
}

impl LoadedJsExtension {
    pub fn command_infos(&self) -> Vec<ExtensionCommandInfo> {
        self.manifest
            .commands
            .iter()
            .map(|cmd| ExtensionCommandInfo {
                name: cmd.name.clone(),
                description: cmd.description.clone(),
                extension_name: self.manifest.name.clone(),
                command_type: cmd.command_type,
                is_js: true,
            })
            .collect()
    }

    pub fn effective_data_scope(&self, cmd: &JsCommandManifest) -> DataScope {
        cmd.data_scope
            .or(self.manifest.data_scope)
            .unwrap_or(DataScope::None)
    }
}

pub fn load_js_extensions(extensions_dir: &Path) -> (Vec<LoadedJsExtension>, Vec<String>) {
    let mut loaded = Vec::new();
    let mut warnings = Vec::new();

    let entries = match fs::read_dir(extensions_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (loaded, warnings),
        Err(err) => {
            warnings.push(format!(
                "Failed to read extensions directory {}: {err}",
                extensions_dir.display()
            ));
            return (loaded, warnings);
        }
    };

    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let manifest_path = dir.join("extension.json");
        if !manifest_path.exists() {
            continue;
        }

        let raw_manifest = match fs::read_to_string(&manifest_path) {
            Ok(text) => text,
            Err(err) => {
                warnings.push(format!(
                    "Failed to read {}: {err}",
                    manifest_path.display()
                ));
                continue;
            }
        };

        let manifest: JsExtensionManifest = match serde_json::from_str(&raw_manifest) {
            Ok(parsed) => parsed,
            Err(err) => {
                warnings.push(format!(
                    "Invalid extension.json in {}: {err}",
                    manifest_path.display()
                ));
                continue;
            }
        };

        let file_list: Vec<String> = if manifest.files.is_empty() {
            ["index.js", "main.js"]
                .iter()
                .filter(|name| dir.join(name).exists())
                .map(|name| (*name).to_owned())
                .collect()
        } else {
            manifest.files.clone()
        };

        let mut combined_source = String::new();
        let mut failed_file = false;
        for rel in &file_list {
            let file_path = dir.join(rel);
            match fs::read_to_string(&file_path) {
                Ok(code) => {
                    combined_source.push_str(&code);
                    combined_source.push('\n');
                }
                Err(err) => {
                    warnings.push(format!(
                        "Failed to read JS file {} for extension '{}': {err}",
                        file_path.display(),
                        manifest.name
                    ));
                    failed_file = true;
                    break;
                }
            }
        }

        if failed_file {
            continue;
        }

        loaded.push(LoadedJsExtension {
            manifest,
            dir,
            source: combined_source,
        });
    }

    (loaded, warnings)
}

#[derive(Clone, Debug)]
struct HttpGate {
    allow_network: bool,
    allowed_endpoints: Vec<String>,
}

impl Finalize for HttpGate {}

unsafe impl Trace for HttpGate {
    empty_trace!();
}

pub fn is_endpoint_allowed(target_url: &str, allowed_endpoints: &[String]) -> bool {
    let Ok(target) = Url::parse(target_url) else {
        return false;
    };
    if !matches!(target.scheme(), "http" | "https") {
        return false;
    }

    allowed_endpoints.iter().any(|allowed| {
        let Ok(base) = Url::parse(allowed) else {
            return false;
        };
        if target.scheme() != base.scheme()
            || target.host_str() != base.host_str()
            || target.port_or_known_default() != base.port_or_known_default()
        {
            return false;
        }
        let base_path = base.path().trim_end_matches('/');
        if base_path.is_empty() {
            true
        } else {
            let target_path = target.path();
            target_path == base_path || target_path.starts_with(&format!("{base_path}/"))
        }
    })
}

fn native_http_fetch(
    _this: &JsValue,
    args: &[JsValue],
    gate: &HttpGate,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    if !gate.allow_network {
        return Err(JsNativeError::error()
            .with_message("Extension network requests are disabled in Privacy settings")
            .into());
    }

    let url_str = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("fetch requires a URL argument"))?
        .to_string(ctx)?
        .to_std_string_escaped();

    if !is_endpoint_allowed(&url_str, &gate.allowed_endpoints) {
        return Err(JsNativeError::error()
            .with_message(format!(
                "URL '{url_str}' is not permitted by extension endpoints allowlist"
            ))
            .into());
    }

    let method = args
        .get(1)
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| v.to_string(ctx).map(|s| s.to_std_string_escaped()))
        .transpose()?
        .unwrap_or_else(|| "GET".into());

    let headers_json = args
        .get(2)
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| v.to_string(ctx).map(|s| s.to_std_string_escaped()))
        .transpose()?;

    let body = args
        .get(3)
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| v.to_string(ctx).map(|s| s.to_std_string_escaped()))
        .transpose()?;

    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build();
    let mut req = agent.request(&method, &url_str);
    if let Some(raw_headers) = headers_json {
        if let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&raw_headers) {
            for (k, v) in map {
                if let Some(val_str) = v.as_str() {
                    req = req.set(&k, val_str);
                }
            }
        }
    }

    let response = if let Some(body_str) = body {
        req.send_string(&body_str)
    } else {
        req.call()
    };

    let (ok, status, text) = match response {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.into_string().unwrap_or_default();
            ((200..300).contains(&status), status, text)
        }
        Err(ureq::Error::Status(status, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            (false, status, text)
        }
        Err(ureq::Error::Transport(err)) => {
            return Err(JsNativeError::error()
                .with_message(format!("Network transport error: {err}"))
                .into());
        }
    };

    let envelope = serde_json::json!({
        "ok": ok,
        "status": status,
        "text": text,
    })
    .to_string();

    Ok(JsValue::from(JsString::from(envelope)))
}

const ANTINOTE_JS_PREAMBLE: &str = r#"
class ReturnObject {
    constructor(opts = {}) {
        if (typeof opts === 'string') {
            this.status = 'success';
            this.message = '';
            this.payload = opts;
            this.type = null;
        } else {
            this.status = opts.status || 'success';
            this.message = opts.message || '';
            this.payload = opts.payload !== undefined ? String(opts.payload) : '';
            this.type = opts.type || null;
        }
    }
}

class Preference {
    constructor(opts = {}) {
        this.key = opts.key || '';
        this.label = opts.label || '';
        this.type = opts.type || 'string';
        this.defaultValue = opts.defaultValue !== undefined ? opts.defaultValue : '';
        this.options = opts.options || [];
    }
}

const __registeredExtensions = [];
const __registeredCommands = Object.create(null);

class Command {
    constructor(opts = {}) {
        this.name = opts.name || '';
        this.parameters = opts.parameters || [];
        this.type = opts.type || 'insert';
        this.help = opts.help || '';
        this.tutorials = opts.tutorials || [];
        this.extension = opts.extension || null;
        this.execute = typeof opts.execute === 'function'
            ? opts.execute
            : function() { return new ReturnObject({ status: 'error', message: 'Command execute() not implemented' }); };
    }
}

class Extension {
    constructor(opts = {}) {
        this.name = opts.name || '';
        this.version = opts.version || '1.0.0';
        this.endpoints = opts.endpoints || [];
        this.requiredAPIKeys = opts.requiredAPIKeys || [];
        this.preferences = opts.preferences || [];
        this.commands = [];
        __registeredExtensions.push(this);
    }

    register_command(cmd) {
        this.commands.push(cmd);
        if (cmd && cmd.name) {
            __registeredCommands[cmd.name] = cmd;
        }
    }

    registerCommand(cmd) {
        this.register_command(cmd);
    }
}

function fetch(url, opts = {}) {
    const method = (opts && opts.method) ? String(opts.method) : 'GET';
    const headersJson = (opts && opts.headers) ? JSON.stringify(opts.headers) : null;
    const body = (opts && opts.body !== undefined && opts.body !== null) ? String(opts.body) : null;
    const raw = __antinote_http_fetch(String(url), method, headersJson, body);
    const parsed = JSON.parse(raw);
    return {
        ok: parsed.ok,
        status: parsed.status,
        text() { return parsed.text; },
        json() { return JSON.parse(parsed.text); }
    };
}
"#;

pub fn execute_js_command(
    ext: &LoadedJsExtension,
    cmd_manifest: &JsCommandManifest,
    params: &[String],
    current_line: &str,
    full_note: &str,
    settings: &Settings,
) -> Result<ExtensionExecution, String> {
    let mut ctx = Context::default();
    ctx.runtime_limits_mut().set_loop_iteration_limit(200_000);
    ctx.runtime_limits_mut().set_recursion_limit(128);

    let gate = HttpGate {
        allow_network: settings.privacy_allow_extension_network,
        allowed_endpoints: ext.manifest.endpoints.clone(),
    };

    let fetch_fn = NativeFunction::from_copy_closure_with_captures(native_http_fetch, gate);
    ctx.register_global_builtin_callable(js_string!("__antinote_http_fetch"), 4, fetch_fn)
        .map_err(|err| format!("Failed to register JS host fetch: {err}"))?;

    ctx.eval(Source::from_bytes(ANTINOTE_JS_PREAMBLE.as_bytes()))
        .map_err(|err| format!("Failed to initialize AntiNote JS preamble: {err}"))?;

    let scope = ext.effective_data_scope(cmd_manifest);
    let scoped_note_content = match scope {
        DataScope::None => "",
        DataScope::Line => current_line,
        DataScope::Full => full_note,
    };
    let scoped_line = match scope {
        DataScope::None => "",
        DataScope::Line | DataScope::Full => current_line,
    };

    let inject_globals = format!(
        "var noteContent = {};\nvar currentLine = {};\n",
        serde_json::to_string(scoped_note_content).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(scoped_line).unwrap_or_else(|_| "\"\"".into()),
    );
    ctx.eval(Source::from_bytes(inject_globals.as_bytes()))
        .map_err(|err| format!("Failed to inject JS globals: {err}"))?;

    ctx.eval(Source::from_bytes(ext.source.as_bytes()))
        .map_err(|err| format!("Error loading JS extension '{}': {err}", ext.manifest.name))?;

    let payload_json = serde_json::json!({
        "parameters": params,
        "fullText": scoped_note_content,
        "noteContent": scoped_note_content,
        "line": scoped_line,
        "preferences": {},
    })
    .to_string();

    let cmd_name_json = serde_json::to_string(&cmd_manifest.name)
        .map_err(|err| format!("Failed to serialize command name: {err}"))?;

    let invoke_script = format!(
        r#"(function() {{
            const payload = {payload_json};
            const name = {cmd_name_json};
            let result;
            if (__registeredCommands[name] && typeof __registeredCommands[name].execute === 'function') {{
                result = __registeredCommands[name].execute(payload);
            }} else if (typeof globalThis[name] === 'function') {{
                result = globalThis[name](payload);
            }} else {{
                throw new Error('Command "' + name + '" was not registered by extension');
            }}
            if (result && typeof result === 'object') {{
                return JSON.stringify({{
                    status: result.status || 'success',
                    message: result.message || '',
                    payload: result.payload !== undefined ? String(result.payload) : '',
                    type: result.type || null
                }});
            }}
            return JSON.stringify({{
                status: 'success',
                message: '',
                payload: result !== undefined && result !== null ? String(result) : '',
                type: null
            }});
        }})()"#
    );

    let eval_value = ctx
        .eval(Source::from_bytes(invoke_script.as_bytes()))
        .map_err(|err| format!("JS command '{}' failed: {err}", cmd_manifest.name))?;

    let result_str = eval_value
        .to_string(&mut ctx)
        .map_err(|err| format!("Failed to read JS command result: {err}"))?
        .to_std_string_escaped();

    #[derive(Deserialize)]
    struct JsEnvelope {
        status: String,
        message: String,
        payload: String,
        #[serde(rename = "type")]
        kind: Option<String>,
    }

    let env: JsEnvelope = serde_json::from_str(&result_str)
        .map_err(|err| format!("Invalid JS command return envelope: {err}"))?;

    if env.status.eq_ignore_ascii_case("error") {
        let msg = if env.message.is_empty() {
            "JS extension returned an error".to_owned()
        } else {
            env.message
        };
        return Err(msg);
    }

    let command_type = match env.kind.as_deref() {
        Some("insert") => CommandType::Insert,
        Some("replaceLine") | Some("replace_line") => CommandType::ReplaceLine,
        Some("replaceAll") | Some("replace_all") => CommandType::ReplaceAll,
        Some("openUrl") | Some("open_url") => CommandType::OpenUrl,
        _ => cmd_manifest.command_type,
    };

    Ok(ExtensionExecution {
        command_type,
        payload: env.payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_allowlist_validates_host_scheme_and_path() {
        let allowed = vec!["https://api.example.com/v1".to_owned()];
        assert!(is_endpoint_allowed("https://api.example.com/v1/items", &allowed));
        assert!(is_endpoint_allowed("https://api.example.com/v1", &allowed));
        assert!(!is_endpoint_allowed("https://api.example.com/v2/items", &allowed));
        assert!(!is_endpoint_allowed("http://api.example.com/v1/items", &allowed));
        assert!(!is_endpoint_allowed("https://evil.example.com/v1/items", &allowed));
    }

    #[test]
    fn boa_js_extension_runs_with_antinote_classes_and_data_scope() {
        let dir = std::env::temp_dir().join(format!("rustnotes-jsext-{}", uuid::Uuid::new_v4()));
        let ext_dir = dir.join("shout-ext");
        fs::create_dir_all(&ext_dir).unwrap();

        let manifest = r#"{
            "name": "Shout Extension",
            "version": "1.0.0",
            "author": "Tester",
            "description": "Tests AntiNote JS extension runtime",
            "category": "Text",
            "dataScope": "full",
            "endpoints": ["https://api.example.com"],
            "requiredAPIKeys": [],
            "files": ["index.js"],
            "commands": [
                {
                    "name": "shout",
                    "description": "Shout note content or parameter",
                    "type": "insert"
                },
                {
                    "name": "scoped_none",
                    "description": "Has dataScope none",
                    "type": "insert",
                    "dataScope": "none"
                },
                {
                    "name": "try_fetch",
                    "description": "Attempts network fetch",
                    "type": "insert"
                }
            ]
        }"#;

        let js_source = r#"
            const ext = new Extension({ name: "Shout Extension", version: "1.0.0" });

            const shoutCmd = new Command({
                name: "shout",
                type: "insert",
                extension: ext,
                execute: function(payload) {
                    const text = payload.parameters.length > 0 ? payload.parameters[0] : noteContent;
                    return new ReturnObject({ status: "success", payload: text.toUpperCase() + "!" });
                }
            });
            ext.register_command(shoutCmd);

            ext.register_command(new Command({
                name: "scoped_none",
                type: "insert",
                execute: function(payload) {
                    return new ReturnObject({ status: "success", payload: "len=" + noteContent.length + ":" + payload.fullText.length });
                }
            }));

            ext.register_command(new Command({
                name: "try_fetch",
                type: "insert",
                execute: function(payload) {
                    const url = payload.parameters[0] || "https://api.example.com/data";
                    const resp = fetch(url);
                    return new ReturnObject({ status: "success", payload: resp.text() });
                }
            }));
        "#;

        fs::write(ext_dir.join("extension.json"), manifest).unwrap();
        fs::write(ext_dir.join("index.js"), js_source).unwrap();

        let (loaded, warnings) = load_js_extensions(&dir);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(loaded.len(), 1);

        let ext = &loaded[0];
        let mut settings = Settings::default();

        let out = execute_js_command(
            ext,
            &ext.manifest.commands[0],
            &[],
            "line one",
            "hello boa",
            &settings,
        )
        .unwrap();
        assert_eq!(out.command_type, CommandType::Insert);
        assert_eq!(out.payload, "HELLO BOA!");

        let out_param = execute_js_command(
            ext,
            &ext.manifest.commands[0],
            &["custom arg".into()],
            "line one",
            "hello boa",
            &settings,
        )
        .unwrap();
        assert_eq!(out_param.payload, "CUSTOM ARG!");

        let out_none = execute_js_command(
            ext,
            &ext.manifest.commands[1],
            &[],
            "secret line",
            "secret note",
            &settings,
        )
        .unwrap();
        assert_eq!(out_none.payload, "len=0:0");

        let blocked_privacy = execute_js_command(
            ext,
            &ext.manifest.commands[2],
            &["https://api.example.com/data".into()],
            "",
            "",
            &settings,
        );
        assert!(blocked_privacy.is_err());
        assert!(blocked_privacy.unwrap_err().contains("Privacy"));

        settings.privacy_allow_extension_network = true;
        let blocked_host = execute_js_command(
            ext,
            &ext.manifest.commands[2],
            &["https://unlisted.example.org/secret".into()],
            "",
            "",
            &settings,
        );
        assert!(blocked_host.is_err());
        assert!(blocked_host.unwrap_err().contains("allowlist"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn js_extension_infinite_loop_hits_runtime_limit() {
        let dir = std::env::temp_dir().join(format!("rustnotes-js-loop-{}", uuid::Uuid::new_v4()));
        let ext_dir = dir.join("spin");
        fs::create_dir_all(&ext_dir).unwrap();

        fs::write(
            ext_dir.join("extension.json"),
            r#"{
                "name": "spin",
                "version": "1.0.0",
                "dataScope": "none",
                "commands": [
                    { "name": "hang", "description": "Loop forever", "type": "insert" }
                ]
            }"#,
        )
        .unwrap();

        fs::write(
            ext_dir.join("index.js"),
            r#"
            (function() {
                const ext = new Extension({ name: "spin", version: "1.0.0" });
                const cmd = new Command({ name: "hang", type: "insert" });
                cmd.execute = function() {
                    while (true) {}
                };
                ext.register_command(cmd);
            })();
            "#,
        )
        .unwrap();

        let (exts, warnings) = load_js_extensions(&dir);
        assert!(warnings.is_empty());
        let err = execute_js_command(
            &exts[0],
            &exts[0].manifest.commands[0],
            &[],
            "",
            "",
            &Settings::default(),
        )
        .unwrap_err();
        assert!(
            err.to_lowercase().contains("limit") || err.to_lowercase().contains("loop"),
            "unexpected error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
