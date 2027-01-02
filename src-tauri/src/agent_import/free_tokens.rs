//! Batch export the independent cloud gateway using the existing protected config writers.
use super::{custom_models, files, local_origin, target, Agent, ImportRequest, ImportResult};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use wb_switch_core::modules::{edition::Edition, free_tokens::{self as gateway, AgentConnection}};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    agent: Agent,
    models: Vec<String>,
    #[serde(default)]
    replace_existing: bool,
}

fn merge(root: &mut Value, request: &Request, connection: &AgentConnection) -> Result<(), &'static str> {
    let origin = local_origin(&connection.listen)?;
    if connection.api_key.is_empty() || !connection.api_key.bytes().all(|c| c.is_ascii_graphic()) || connection.api_key.contains('{') { return Err("invalidKey"); }
    if connection.models.iter().any(|m| m.id.is_empty() || m.id.contains(['{', '}']) || m.id.bytes().any(|c| c == 92) || m.id.chars().any(char::is_control)) { return Err("invalidModel"); }
    match request.agent {
        Agent::Opencode => {
            let providers = root.as_object_mut().ok_or("invalidConfig")?.entry("provider")
                .or_insert_with(|| json!({})).as_object_mut().ok_or("invalidConfig")?;
            let provider = providers.entry("wb-switch-free").or_insert_with(|| json!({
                "npm":"@ai-sdk/openai-compatible", "name":"无限 Token", "options":{}, "models":{}
            }));
            if provider["npm"] != "@ai-sdk/openai-compatible" { return Err("conflict"); }
            let options = provider.get_mut("options").and_then(Value::as_object_mut).ok_or("invalidConfig")?;
            let base = format!("{origin}/v1");
            if !request.replace_existing && (options.get("baseURL").is_some_and(|v| v != &base)
                || options.get("apiKey").is_some_and(|v| v != &connection.api_key)) { return Err("conflict"); }
            options.insert("baseURL".into(), json!(base));
            options.insert("apiKey".into(), json!(connection.api_key));
            let models = provider.get_mut("models").and_then(Value::as_object_mut).ok_or("invalidConfig")?;
            for model in &connection.models {
                let item = models.entry(model.id.clone()).or_insert_with(|| json!({"name":model.name}));
                if !item.is_object() || item.get("id").is_some_and(|v| v != &model.id) { return Err("conflict"); }
            }
        }
        Agent::Codebuddy | Agent::CodebuddyCli | Agent::Workbuddy => {
            for model in &connection.models {
                let single = ImportRequest { agent: request.agent, edition: Edition::Domestic, listen: connection.listen.clone(),
                    model: model.id.clone(), key_index: None, revision: String::new(),
                    replace_existing: request.replace_existing, capabilities: None };
                custom_models::merge(root, &single, &origin, &connection.api_key)?;
                if let Some(item) = root["models"].as_array_mut().and_then(|models| models.iter_mut().find(|item| item["id"] == model.id)) {
                    if item["name"] == format!("WB Switch (domestic) · {}", model.id) {
                        item["name"] = json!(format!("无限 Token · {}", model.name));
                    }
                }
            }
        }
        Agent::Claude => return Err("unsupportedProtocol"),
    }
    Ok(())
}

fn write(path: PathBuf, request: &Request, connection: &AgentConnection) -> Result<ImportResult, &'static str> {
    let backup = match request.agent {
        Agent::Opencode => files::update(&path, |root| merge(root, request, connection)),
        Agent::Codebuddy | Agent::CodebuddyCli | Agent::Workbuddy => files::update_models(&path, |root| merge(root, request, connection)),
        Agent::Claude => return Err("unsupportedProtocol"),
    }?;
    Ok(ImportResult { path, backup })
}

#[tauri::command]
pub async fn import_free_token_models(window: tauri::WebviewWindow, request: Request) -> Result<ImportResult, String> {
    if window.label() != crate::tray::MAIN_WINDOW_LABEL || crate::is_screenshot_demo() { return Err("unavailable".into()); }
    if matches!(request.agent, Agent::Claude) { return Err("unsupportedProtocol".into()); }
    let connection = gateway::agent_connection(&request.models).await?;
    tauri::async_runtime::spawn_blocking(move || {
        write(target(request.agent, Edition::Domestic)?, &request, &connection)
    }).await.map_err(|_| "writeFailed".to_owned())?.map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connection() -> AgentConnection {
        AgentConnection { listen: "127.0.0.1:7898".into(), api_key: "local-only-test-key".into(),
            models: ["kilo/a", "kilo/b"].into_iter().map(|id| gateway::Model {
                id: id.into(), name: id.into(), upstream_id: id.into(), provider: "kilo".into(), context_length: None
            }).collect() }
    }
    fn request(agent: Agent) -> Request { Request { agent, models: vec![], replace_existing: false } }
    #[test]
    fn opencode_merges_a_batch_preserving_other_providers() {
        let mut root = json!({"provider":{"other":{"keep":true}},"model":"other/default"});
        merge(&mut root, &request(Agent::Opencode), &connection()).unwrap();
        assert_eq!(root["provider"]["wb-switch-free"]["models"].as_object().unwrap().len(), 2);
        assert_eq!(root["provider"]["other"]["keep"], true);
        assert_eq!(root["model"], "other/default");
        let mut changed = connection(); changed.api_key = "another-key".into();
        assert_eq!(merge(&mut root, &request(Agent::Opencode), &changed), Err("conflict"));
    }
    #[test]
    fn custom_model_batch_preserves_existing_and_rejects_foreign_collision() {
        let mut root = json!({"models":[{"id":"existing","name":"Existing"}]});
        merge(&mut root, &request(Agent::Workbuddy), &connection()).unwrap();
        assert_eq!(root["models"].as_array().unwrap().len(), 3);
        assert_eq!(root["models"][1]["url"], "http://127.0.0.1:7898/v1/chat/completions");
        assert_eq!(root["models"][1]["id"], "kilo/a");
        let mut collision = json!({"models":[{"id":"kilo/a"}]});
        assert_eq!(merge(&mut collision, &request(Agent::Codebuddy), &connection()), Err("modelConflict"));
    }
    #[test]
    fn batch_conflict_leaves_the_entire_existing_file_unchanged() {
        let directory = std::env::temp_dir().join(format!("wb-batch-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("models.json");
        let original = br#"{ "models": [{"id":"kilo/b","name":"Personal"}], "keep": true }"#;
        std::fs::write(&path, original).unwrap();
        assert_eq!(write(path.clone(), &request(Agent::Codebuddy), &connection()).err(), Some("modelConflict"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        // This is a unique directory created above, containing only this test's file.
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }
}
