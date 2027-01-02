//! Desktop-only model export. Always resolve paths and proxy credentials locally.
mod files;
mod custom_models;
pub mod free_tokens;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr}, path::{Path, PathBuf}};
use wb_switch_core::modules::{config, edition::Edition, proxy};

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Opencode,
    Claude,
    Codebuddy,
    #[serde(rename = "codebuddy-cli")]
    CodebuddyCli,
    Workbuddy,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ModelCapabilities {
    context_length: Option<u64>,
    max_output_tokens: Option<u64>,
    supports_tool_call: Option<bool>,
    supports_images: Option<bool>,
    supports_reasoning: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportRequest {
    agent: Agent,
    edition: Edition,
    listen: String,
    model: String,
    key_index: Option<usize>,
    revision: String,
    #[serde(default)]
    replace_existing: bool,
    #[serde(default)]
    capabilities: Option<ModelCapabilities>,
}

#[derive(Serialize)]
pub struct ImportResult {
    path: PathBuf,
    backup: Option<PathBuf>,
}

fn target(agent: Agent, edition: Edition) -> Result<PathBuf, &'static str> {
    let home = config::home_dir();
    if !home.is_absolute() {
        return Err("unsafePath");
    }
    match agent {
        Agent::Claude => Ok(home.join(".wb-switch/agents").join(format!("claude-{}.json", edition.key()))),
        Agent::Codebuddy => Ok(home.join(".codebuddy/models.json")),
        Agent::CodebuddyCli => model_config_path(&home, home.join(".codebuddy"), &["CODEBUDDY_CONFIG_DIR"], true),
        Agent::Workbuddy => model_config_path(&home, edition.data_dir(), &["WORKBUDDY_CONFIG_DIR", "CODEBUDDY_CONFIG_DIR"], false),
        Agent::Opencode => {
            let mut root = home.join(".config");
            if std::env::var_os("WB_SWITCH_HOME_OVERRIDE").is_none() {
                if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
                    root = PathBuf::from(xdg);
                }
            }
            if !root.is_absolute() {
                return Err("unsafePath");
            }
            Ok(root.join("opencode/opencode.json"))
        }
    }
}

fn model_config_path(home: &Path, default: PathBuf, variables: &[&str], expand_home: bool) -> Result<PathBuf, &'static str> {
    let configured = if std::env::var_os("WB_SWITCH_HOME_OVERRIDE").is_some() {
        None
    } else {
        variables.iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()))
    };
    let root = match configured {
        Some(value) => resolve_config_directory(home, PathBuf::from(value.trim()), expand_home)?,
        None => default,
    };
    Ok(root.join("models.json"))
}

fn resolve_config_directory(home: &Path, directory: PathBuf, expand_home: bool) -> Result<PathBuf, &'static str> {
    if expand_home {
        if let Ok(rest) = directory.strip_prefix("~") {
            return Ok(home.join(rest));
        }
    }
    // A relative override depends on the other client's launch directory.
    if !directory.is_absolute() {
        return Err("configDirectory");
    }
    Ok(directory)
}

fn local_origin(listen: &str) -> Result<String, &'static str> {
    let mut addr: SocketAddr = listen.parse().map_err(|_| "address")?;
    if addr.port() == 0 {
        return Err("address");
    }
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { IpAddr::V6(Ipv6Addr::LOCALHOST) });
    }
    if !addr.ip().is_loopback() {
        return Err("address");
    }
    Ok(format!("http://{addr}"))
}

fn selected_key<'a>(request: &ImportRequest, endpoint: &'a proxy::Endpoint) -> Result<&'a str, &'static str> {
    let key = match request.key_index {
        Some(index) => {
            let entry = endpoint.api_keys.get(index).ok_or("changed")?;
            // The listener gives precedence to the main key and then the first matching key.
            if entry.key.trim() == endpoint.api_key.trim() || endpoint.api_keys[..index].iter().any(|k| k.key.trim() == entry.key.trim()) {
                return Err("duplicateKey");
            }
            if !endpoint.extra_key_allows(entry, &request.model) {
                return Err("restricted");
            }
            entry.key.trim()
        }
        None if !endpoint.api_key.trim().is_empty() => endpoint.api_key.trim(),
        None if endpoint.api_keys.iter().all(|k| k.key.trim().is_empty()) => "wb-local",
        None => return Err("changed"),
    };
    // OpenCode expands {env:...} and {file:...} in configuration strings.
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_graphic()) || key.contains('{') {
        return Err("invalidKey");
    }
    Ok(key)
}

fn merge_opencode(root: &mut Value, request: &ImportRequest, origin: &str, key: &str) -> Result<(), &'static str> {
    // Use independent providers for scoped keys so one import cannot change another key's scope.
    let mut id = format!("wb-switch-{}", request.edition.key());
    if let Some(index) = request.key_index {
        id.push_str(&format!("-key-{}", index + 1));
    }
    let npm = "@ai-sdk/openai-compatible";
    let name = format!("WorkBuddy ({})", id.trim_start_matches("wb-switch-"));
    let providers = root.as_object_mut().ok_or("invalidConfig")?.entry("provider")
        .or_insert_with(|| json!({})).as_object_mut().ok_or("invalidConfig")?;
    let provider = providers.entry(id).or_insert_with(|| json!({
        "npm": npm, "name": name, "models": {}, "options": {}
    }));
    if provider["npm"] != npm || provider["name"] != name {
        return Err("conflict");
    }
    let options = provider.get_mut("options").and_then(Value::as_object_mut).ok_or("invalidConfig")?;
    options.insert("baseURL".into(), json!(format!("{origin}/v1")));
    options.insert("apiKey".into(), json!(key));
    let model = provider.get_mut("models").and_then(Value::as_object_mut).ok_or("invalidConfig")?
        .entry(request.model.clone()).or_insert_with(|| json!({"name": request.model}));
    if !model.is_object() || model.get("id").is_some_and(|id| id.as_str() != Some(request.model.as_str())) {
        return Err("conflict");
    }
    Ok(())
}

fn merge_claude(root: &mut Value, model: &str, origin: &str, key: &str) -> Result<(), &'static str> {
    let env = root.as_object_mut().ok_or("invalidConfig")?.entry("env")
        .or_insert_with(|| json!({})).as_object_mut().ok_or("invalidConfig")?;
    env.insert("ANTHROPIC_BASE_URL".into(), json!(origin));
    env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(key));
    env.insert("ANTHROPIC_MODEL".into(), json!(model));
    root["model"] = json!(model);
    Ok(())
}

fn write_profile(path: PathBuf, request: &ImportRequest, ep: &proxy::Endpoint) -> Result<ImportResult, &'static str> {
    if !ep.enabled || ep.listen != request.listen || ep.import_revision(request.edition) != request.revision {
        return Err("changed");
    }
    let model = &request.model;
    if !ep.model_routing.accepts_import_id(model)
        || model.contains(['{', '}', '\\']) || model.chars().any(char::is_control)
        || matches!(model.as_str(), "__proto__" | "constructor" | "prototype") {
        return Err("invalidModel");
    }
    let origin = local_origin(&ep.listen)?;
    let key = selected_key(request, ep)?;
    let backup = match request.agent {
        Agent::Opencode => files::update(&path, |root| merge_opencode(root, request, &origin, key)),
        Agent::Claude => files::update(&path, |root| merge_claude(root, model, &origin, key)),
        Agent::Codebuddy | Agent::CodebuddyCli | Agent::Workbuddy => files::update_models(&path, |root| {
            custom_models::merge(root, request, &origin, key)
        }),
    }?;
    Ok(ImportResult { path, backup })
}

#[tauri::command]
pub async fn import_agent_model(window: tauri::WebviewWindow, request: ImportRequest) -> Result<ImportResult, &'static str> {
    if window.label() != crate::tray::MAIN_WINDOW_LABEL || crate::is_screenshot_demo() {
        return Err("unavailable");
    }
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = proxy::load_proxy_config();
        let ep = cfg.endpoint(request.edition);
        if !proxy::running_with_revision(request.edition, &request.revision) {
            return Err("changed");
        }
        write_profile(target(request.agent, request.edition)?, &request, ep)
    }).await.map_err(|_| "writeFailed")?
}
