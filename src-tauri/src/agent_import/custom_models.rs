//! Merge the documented CodeBuddy / WorkBuddy `models.json` format.
//!
//! The model ID is also sent to the OpenAI-compatible endpoint, so IDs cannot be
//! namespaced per proxy edition or API key. Replacing a connection therefore
//! requires explicit confirmation whenever an existing ID belongs elsewhere.

use super::{ImportRequest, ModelCapabilities};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const VENDOR: &str = "WB Switch";

pub(super) fn merge(
    root: &mut Value,
    request: &ImportRequest,
    origin: &str,
    key: &str,
) -> Result<(), &'static str> {
    // The clients strip this runtime namespace before sending a request.
    // A literal proxy model ID with this prefix cannot round-trip.
    if request.model.starts_with("custom-local:") {
        return Err("invalidModel");
    }
    // Keep callers' in-memory state unchanged on every validation/conflict error.
    let mut next = root.clone();
    let object = next.as_object_mut().ok_or("invalidConfig")?;
    let url = format!("{}/v1/chat/completions", origin.trim_end_matches('/'));

    if let Some(available) = object.get("availableModels") {
        let available = available.as_array().ok_or("invalidConfig")?;
        if available.iter().any(|value| {
            value.as_str().map_or(true, |id| id.trim().is_empty())
        }) {
            return Err("invalidConfig");
        }
    }

    let models = object
        .entry("models")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("invalidConfig")?;
    let mut ids = HashSet::new();
    let mut existing = None;
    for (index, model) in models.iter().enumerate() {
        let item = model.as_object().ok_or("invalidConfig")?;
        let id = item.get("id").and_then(Value::as_str).ok_or("invalidConfig")?;
        if id.trim().is_empty() || !ids.insert(id) {
            return Err("invalidConfig");
        }
        if id == request.model {
            existing = Some(index);
        }
    }

    if let Some(index) = existing {
        let item = models[index].as_object_mut().ok_or("invalidConfig")?;
        let owned = item.get("vendor").and_then(Value::as_str) == Some(VENDOR);
        let same_connection = item.get("url").and_then(Value::as_str) == Some(url.as_str())
            && item.get("apiKey").and_then(Value::as_str) == Some(key);
        let compatible_protocol = routing_is_compatible(item);
        if (!owned || !same_connection || !compatible_protocol) && !request.replace_existing {
            return Err("modelConflict");
        }
        item.insert("url".into(), json!(url));
        item.insert("apiKey".into(), json!(key));
        item.insert("vendor".into(), json!(VENDOR));
        let generated_names = [
            format!("WB Switch (domestic) · {}", request.model),
            format!("WB Switch (international) · {}", request.model),
        ];
        if item.get("name").and_then(Value::as_str)
            .is_some_and(|name| generated_names.iter().any(|generated| generated == name))
        {
            item.insert("name".into(), json!(format!("WB Switch ({}) · {}", request.edition.key(), request.model)));
        }
        if !compatible_protocol {
            // The documented default is OpenAI Chat Completions. Drop stale
            // routing hints only after the user confirms replacing this model.
            item.remove("api");
            item.remove("provider");
            item.remove("useCustomProtocol");
            item.remove("local");
            item.remove("disabled");
        }
        update_capabilities(item, request.capabilities.as_ref())?;
    } else {
        let mut item = json!({
            "id": request.model,
            "name": format!("WB Switch ({}) · {}", request.edition.key(), request.model),
            "vendor": VENDOR,
            "url": url,
            "apiKey": key,
        });
        update_capabilities(item.as_object_mut().ok_or("invalidConfig")?, request.capabilities.as_ref())?;
        models.push(item);
    }

    if let Some(available) = object.get_mut("availableModels") {
        let available = available.as_array_mut().ok_or("invalidConfig")?;
        // An empty list means all models. Creating a whitelist would hide the
        // user's built-in models, so extend only an already active whitelist.
        if !available.is_empty() && !available.iter().any(|value| value.as_str() == Some(&request.model)) {
            available.push(json!(request.model));
        }
    }
    *root = next;
    Ok(())
}

fn routing_is_compatible(item: &Map<String, Value>) -> bool {
    let api = item.get("api").map_or(true, |api| api.as_str() == Some("openai-completions"));
    let provider = item.get("provider").map_or(true, |provider| provider.as_str() == Some("openai"));
    let custom = item.get("useCustomProtocol").map_or(true, |custom| custom.as_bool() == Some(false));
    let enabled = item.get("disabled").map_or(true, |value| value.as_bool() == Some(false));
    let uses_key = item.get("local").map_or(true, |value| value.as_bool() == Some(false));
    api && provider && custom && enabled && uses_key
}

fn update_capabilities(
    item: &mut Map<String, Value>,
    capabilities: Option<&ModelCapabilities>,
) -> Result<(), &'static str> {
    let Some(capabilities) = capabilities else { return Ok(()); };
    if capabilities.supports_reasoning == Some(false) {
        // Old reasoning options can otherwise survive replacing a model and
        // cause the client to force reasoning for this non-reasoning endpoint.
        item.remove("onlyReasoning");
        item.remove("reasoning");
    }
    for (field, value) in [
        ("maxInputTokens", capabilities.context_length),
        ("maxOutputTokens", capabilities.max_output_tokens),
    ] {
        if let Some(value) = value {
            if value == 0 { return Err("invalidModel"); }
            item.insert(field.into(), json!(value));
        }
    }
    for (field, value) in [
        ("supportsToolCall", capabilities.supports_tool_call),
        ("supportsImages", capabilities.supports_images),
        ("supportsReasoning", capabilities.supports_reasoning),
    ] {
        if let Some(value) = value {
            item.insert(field.into(), json!(value));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_import::Agent;
    use wb_switch_core::modules::edition::Edition;

    fn request() -> ImportRequest {
        ImportRequest {
            agent: Agent::Codebuddy,
            edition: Edition::Domestic,
            listen: "0.0.0.0:17863".into(),
            model: "demo/model".into(),
            key_index: None,
            revision: "fixture".into(),
            replace_existing: false,
            capabilities: None,
        }
    }

    fn imported() -> Value {
        let mut root = json!({});
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        root
    }

    #[test]
    fn creates_documented_openai_format_and_keeps_real_model_id() {
        let root = imported();
        assert_eq!(root, json!({"models": [{
            "id": "demo/model",
            "name": "WB Switch (domestic) · demo/model",
            "vendor": "WB Switch",
            "url": "http://127.0.0.1:17863/v1/chat/completions",
            "apiKey": "test-key",
        }]}));
        assert!(root.get("availableModels").is_none());
    }

    #[test]
    fn same_connection_is_idempotent_and_retains_user_fields() {
        let mut root = imported();
        root["models"][0]["name"] = json!("Personal display name");
        root["models"][0]["temperature"] = json!(0.5);
        root["models"][0]["supportsImages"] = json!(true);
        root["customRoot"] = json!({"keep": true});
        let original = root.clone();
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root, original);
    }

    #[test]
    fn appends_to_existing_nonempty_whitelist_once() {
        let mut root = json!({"models": [{"id": "other", "custom": 7}], "availableModels": ["builtin"]});
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root["models"][0], json!({"id": "other", "custom": 7}));
        assert_eq!(root["availableModels"], json!(["builtin", "demo/model"]));
        let original = root.clone();
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root, original);
    }

    #[test]
    fn empty_whitelist_still_means_show_all_models() {
        let mut root = json!({"availableModels": []});
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root["availableModels"], json!([]));
    }

    #[test]
    fn different_port_key_or_vendor_requires_confirmation_without_mutation() {
        for (field, value) in [
            ("url", json!("http://127.0.0.1:17864/v1/chat/completions")),
            ("apiKey", json!("other-key")),
            ("vendor", json!("Personal provider")),
        ] {
            let mut root = imported();
            root["models"][0][field] = value;
            let original = root.clone();
            assert_eq!(merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key"), Err("modelConflict"));
            assert_eq!(root, original);
        }
    }

    #[test]
    fn edition_collisions_cannot_silently_replace_a_connection() {
        let mut root = imported();
        let original = root.clone();
        let mut request = request();
        request.edition = Edition::International;
        assert_eq!(merge(&mut root, &request, "http://127.0.0.1:17864", "international-key"), Err("modelConflict"));
        assert_eq!(root, original);
    }

    #[test]
    fn explicit_replacement_updates_connection_preserving_unrelated_fields() {
        let mut root = imported();
        root["models"][0]["vendor"] = json!("Personal provider");
        root["models"][0]["name"] = json!("Keep this label");
        root["models"][0]["extra"] = json!({"setting": true});
        let mut request = request();
        request.replace_existing = true;
        merge(&mut root, &request, "http://[::1]:17864/", "new-key").unwrap();
        assert_eq!(root["models"][0]["url"], "http://[::1]:17864/v1/chat/completions");
        assert_eq!(root["models"][0]["apiKey"], "new-key");
        assert_eq!(root["models"][0]["vendor"], "WB Switch");
        assert_eq!(root["models"][0]["name"], "Keep this label");
        assert_eq!(root["models"][0]["extra"], json!({"setting": true}));
        assert_eq!(root["models"][0]["id"], "demo/model");
    }

    #[test]
    fn replacing_the_edition_updates_the_generated_display_name() {
        let mut root = imported();
        let mut request = request();
        request.edition = Edition::International;
        request.replace_existing = true;
        merge(&mut root, &request, "http://127.0.0.1:17864", "international-key").unwrap();
        assert_eq!(root["models"][0]["name"], "WB Switch (international) · demo/model");
        assert_eq!(root["models"][0]["url"], "http://127.0.0.1:17864/v1/chat/completions");
    }

    #[test]
    fn incompatible_protocol_requires_confirmation_and_is_removed_on_replacement() {
        for (field, value) in [
            ("api", json!("openai-responses")),
            ("provider", json!("tencent-aihub")),
            ("useCustomProtocol", json!(true)),
        ] {
            let mut root = imported();
            root["models"][0][field] = value;
            let original = root.clone();
            let mut request = request();
            assert_eq!(merge(&mut root, &request, "http://127.0.0.1:17863", "test-key"), Err("modelConflict"));
            assert_eq!(root, original);
            request.replace_existing = true;
            merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
            assert!(root["models"][0].get(field).is_none());
        }
    }

    #[test]
    fn openai_protocol_hints_are_preserved() {
        let mut root = imported();
        root["models"][0]["api"] = json!("openai-completions");
        root["models"][0]["provider"] = json!("openai");
        root["models"][0]["useCustomProtocol"] = json!(false);
        let original = root.clone();
        merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root, original);
    }

    #[test]
    fn disabled_or_local_models_require_confirmation_then_use_the_selected_key() {
        for field in ["local", "disabled"] {
            let mut root = imported();
            root["models"][0][field] = json!(true);
            let original = root.clone();
            let mut request = request();
            assert_eq!(merge(&mut root, &request, "http://127.0.0.1:17863", "test-key"), Err("modelConflict"));
            assert_eq!(root, original);
            request.replace_existing = true;
            merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
            assert!(root["models"][0].get(field).is_none());
            assert_eq!(root["models"][0]["apiKey"], "test-key");
        }
    }

    #[test]
    fn copies_verified_capabilities_including_false_values() {
        let mut root = imported();
        root["models"][0]["supportsToolCall"] = json!(true);
        root["models"][0]["supportsImages"] = json!(true);
        let mut request = request();
        request.capabilities = Some(ModelCapabilities {
            context_length: Some(128_000),
            max_output_tokens: Some(8192),
            supports_tool_call: Some(false),
            supports_images: Some(false),
            supports_reasoning: Some(true),
        });
        merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
        let model = &root["models"][0];
        assert_eq!(model["maxInputTokens"], 128_000);
        assert_eq!(model["maxOutputTokens"], 8192);
        assert_eq!(model["supportsToolCall"], false);
        assert_eq!(model["supportsImages"], false);
        assert_eq!(model["supportsReasoning"], true);
    }

    #[test]
    fn unknown_capabilities_leave_existing_limits_and_flags_unchanged() {
        let mut root = imported();
        root["models"][0]["maxInputTokens"] = json!(32768);
        root["models"][0]["supportsToolCall"] = json!(false);
        let mut request = request();
        request.capabilities = Some(ModelCapabilities::default());
        let original = root.clone();
        merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
        assert_eq!(root, original);
    }

    #[test]
    fn malformed_collections_fail_without_mutation() {
        for mut root in [
            json!([]),
            json!({"models": null}),
            json!({"models": {}}),
            json!({"models": [7]}),
            json!({"models": [{}]}),
            json!({"models": [{"id": 1}]}),
            json!({"models": [{"id": " "}]}),
            json!({"models": [{"id": "same"}, {"id": "same"}]}),
            json!({"availableModels": null}),
            json!({"availableModels": {}}),
            json!({"availableModels": [7]}),
            json!({"availableModels": [" " ]}),
        ] {
            let original = root.clone();
            assert_eq!(merge(&mut root, &request(), "http://127.0.0.1:17863", "test-key"), Err("invalidConfig"));
            assert_eq!(root, original);
        }
    }

    #[test]
    fn invalid_capabilities_do_not_partially_update_an_existing_model() {
        let mut root = imported();
        let original = root.clone();
        let mut request = request();
        request.capabilities = Some(ModelCapabilities {
            context_length: Some(32768),
            max_output_tokens: Some(0),
            ..Default::default()
        });
        assert_eq!(merge(&mut root, &request, "http://127.0.0.1:17863", "test-key"), Err("invalidModel"));
        assert_eq!(root, original);
    }

    #[test]
    fn reserved_runtime_prefix_is_rejected_without_mutation() {
        for agent in [Agent::Codebuddy, Agent::CodebuddyCli, Agent::Workbuddy] {
            let mut root = imported();
            let original = root.clone();
            let mut request = request();
            request.agent = agent;
            request.model = "custom-local:demo/model".into();
            request.replace_existing = true;
            assert_eq!(merge(&mut root, &request, "http://127.0.0.1:17863", "test-key"), Err("invalidModel"));
            assert_eq!(root, original);
        }
    }

    #[test]
    fn explicit_non_reasoning_capability_removes_stale_reasoning_settings() {
        let mut root = imported();
        root["models"][0]["supportsReasoning"] = json!(true);
        root["models"][0]["onlyReasoning"] = json!(true);
        root["models"][0]["reasoning"] = json!({"defaultEffort": "high", "canDisableThinking": false});
        root["models"][0]["temperature"] = json!(0.5);
        let mut request = request();
        request.capabilities = Some(ModelCapabilities {
            supports_reasoning: Some(false),
            ..Default::default()
        });
        merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
        let model = &root["models"][0];
        assert_eq!(model["supportsReasoning"], false);
        assert!(model.get("onlyReasoning").is_none());
        assert!(model.get("reasoning").is_none());
        assert_eq!(model["temperature"], 0.5);
    }

    #[test]
    fn unknown_or_supported_reasoning_preserves_user_reasoning_settings() {
        for capabilities in [
            None,
            Some(ModelCapabilities::default()),
            Some(ModelCapabilities { supports_reasoning: Some(true), ..Default::default() }),
        ] {
            let mut root = imported();
            root["models"][0]["supportsReasoning"] = json!(true);
            root["models"][0]["onlyReasoning"] = json!(true);
            root["models"][0]["reasoning"] = json!({"defaultEffort": "high"});
            let original = root.clone();
            let mut request = request();
            request.capabilities = capabilities;
            merge(&mut root, &request, "http://127.0.0.1:17863", "test-key").unwrap();
            assert_eq!(root, original);
        }
    }
}
