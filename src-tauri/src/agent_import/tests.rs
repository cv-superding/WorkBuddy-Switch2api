use super::*;
use std::fs;

fn fixture() -> (proxy::Endpoint, ImportRequest) {
    let ep = proxy::Endpoint {
        enabled: true,
        listen: "0.0.0.0:17863".into(),
        api_key: "test-main".into(),
        api_keys: vec![
            proxy::ApiKeyEntry { key: "test-limited".into(), models: vec!["demo-*".into()], ..Default::default() },
            proxy::ApiKeyEntry { key: "test-other".into(), ..Default::default() },
        ],
        aliases: [("fast".into(), "demo-fast".into()), ("slow".into(), "different".into())].into(),
        ..Default::default()
    };
    let request = ImportRequest {
        agent: Agent::Opencode,
        edition: Edition::Domestic,
        listen: ep.listen.clone(),
        model: "fast".into(),
        key_index: Some(0),
        revision: ep.import_revision(Edition::Domestic),
        replace_existing: false,
        capabilities: None,
    };
    (ep, request)
}

#[test]
fn stale_key_order_or_alias_fails_before_creating_a_file() {
    let (mut ep, request) = fixture();
    let path = std::env::temp_dir().join(format!("wb-{}.json", uuid::Uuid::new_v4()));
    let reloaded: proxy::Endpoint = serde_json::from_value(json!(&ep)).unwrap();
    assert_eq!(reloaded.import_revision(request.edition), request.revision);
    assert_ne!(ep.import_revision(Edition::International), request.revision);
    ep.api_keys.swap(0, 1);
    assert_eq!(write_profile(path.clone(), &request, &ep).err(), Some("changed"));
    ep.api_keys.swap(0, 1);
    ep.aliases.insert("fast".into(), "demo-new".into());
    assert_eq!(write_profile(path.clone(), &request, &ep).err(), Some("changed"));
    assert!(!path.exists());
}

#[test]
fn keys_respect_aliases_and_refuse_ambiguous_selection() {
    let (mut ep, mut request) = fixture();
    assert_eq!(selected_key(&request, &ep), Ok("test-limited"));
    request.model = "slow".into();
    assert_eq!(selected_key(&request, &ep), Err("restricted"));
    ep.api_keys[0].key = ep.api_key.clone();
    assert_eq!(selected_key(&request, &ep), Err("duplicateKey"));
    request.key_index = None;
    ep.api_key.clear();
    assert_eq!(selected_key(&request, &ep), Err("changed"));
    ep.api_keys.clear();
    assert_eq!(selected_key(&request, &ep), Ok("wb-local"));
}

#[test]
fn profiles_keep_user_options_and_use_the_correct_protocol() {
    let (ep, mut request) = fixture();
    let origin = local_origin(&ep.listen).unwrap();
    assert_eq!(local_origin("[::]:7864"), Ok("http://[::1]:7864".into()));
    assert_eq!(local_origin("192.0.2.1:7863"), Err("address"));
    let mut root = json!({"model":"other/default", "provider":{"other": {"name":"Existing"}}});
    merge_opencode(&mut root, &request, &origin, selected_key(&request, &ep).unwrap()).unwrap();
    let first = root.clone();
    merge_opencode(&mut root, &request, &origin, "test-limited").unwrap();
    assert_eq!(root, first);
    request.key_index = None;
    merge_opencode(&mut root, &request, &origin, "test-main").unwrap();
    assert_eq!(root["model"], "other/default");
    assert_eq!(root["provider"]["other"]["name"], "Existing");
    let options = &root["provider"]["wb-switch-domestic-key-1"]["options"];
    assert_eq!(options["baseURL"], "http://127.0.0.1:17863/v1");
    assert_eq!(options["apiKey"], "test-limited");
    let mut claude = json!({"env":{"LANG":"en"}});
    merge_claude(&mut claude, "fast", &origin, "test-main").unwrap();
    assert_eq!(claude["env"]["LANG"], "en");
    assert_eq!(claude["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:17863");
    assert_eq!(claude["env"]["ANTHROPIC_AUTH_TOKEN"], "test-main");
    assert_eq!(claude["model"], "fast");
}

#[test]
fn import_writes_both_editions_and_idempotent_repeats() {
    let temp = std::env::temp_dir();
    #[cfg(unix)]
    let temp = temp.canonicalize().unwrap();
    let dir = temp.join(format!("wb-agent-{}", uuid::Uuid::new_v4()));
    let path = dir.join("opencode.json");
    let (mut ep, mut request) = fixture();
    for edition in Edition::ALL {
        request.edition = edition;
        request.key_index = None;
        request.model = format!("demo-{}", edition.key());
        ep.listen = proxy::default_listen_of(edition).into();
        request.listen = ep.listen.clone();
        request.revision = ep.import_revision(edition);
        write_profile(path.clone(), &request, &ep).unwrap();
        let repeat = write_profile(path.clone(), &request, &ep).unwrap();
        assert!(repeat.backup.is_none());
        request.agent = Agent::Claude;
        write_profile(dir.join(format!("claude-{}.json", edition.key())), &request, &ep).unwrap();
        request.agent = Agent::Opencode;
    }
    let config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(config["provider"].as_object().unwrap().len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn local_model_ids_round_trip_with_their_provider_and_full_name() {
    let temp = std::env::temp_dir();
    #[cfg(unix)]
    let temp = temp.canonicalize().unwrap();
    let dir = temp.join(format!("wb-local-model-{}", uuid::Uuid::new_v4()));
    let (mut ep, mut request) = fixture();
    ep.model_routing.mode = proxy::RoutingMode::Local;
    ep.model_routing.ollama = true;
    ep.model_routing.lmstudio = true;
    request.key_index = None;
    request.revision = ep.import_revision(request.edition);
    let name = format!("org/{}:q4", "a".repeat(505));
    assert_eq!(name.len(), 512);

    for provider in ["ollama", "lmstudio"] {
        request.model = format!("{provider}/{name}");
        for agent in [Agent::Opencode, Agent::Claude, Agent::Codebuddy, Agent::CodebuddyCli, Agent::Workbuddy] {
            request.agent = agent;
            let path = dir.join(match agent {
                Agent::Opencode => format!("{provider}-opencode.json"),
                Agent::Claude => format!("{provider}-claude.json"),
                Agent::Codebuddy => format!("{provider}-codebuddy.json"),
                Agent::CodebuddyCli => format!("{provider}-codebuddy-cli.json"),
                Agent::Workbuddy => format!("{provider}-workbuddy.json"),
            });
            write_profile(path.clone(), &request, &ep).unwrap();
            let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            match agent {
                Agent::Opencode => {
                    let models = &config["provider"]["wb-switch-domestic"]["models"];
                    assert_eq!(models[&request.model]["name"], request.model);
                }
                Agent::Claude => {
                    assert_eq!(config["model"], request.model);
                    assert_eq!(config["env"]["ANTHROPIC_MODEL"], request.model);
                }
                Agent::Codebuddy | Agent::CodebuddyCli | Agent::Workbuddy => {
                    assert_eq!(config["models"][0]["id"], request.model);
                    assert_eq!(config["models"][0]["url"], "http://127.0.0.1:17863/v1/chat/completions");
                }
            }
        }
    }
    let rejected = dir.join("rejected.json");
    for invalid in [format!("ollama/{name}x"), "c".repeat(257), "ollama/{env:EXAMPLE}".into()] {
        request.model = invalid;
        assert_eq!(write_profile(rejected.clone(), &request, &ep).err(), Some("invalidModel"));
    }
    assert!(!rejected.exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saved_listener_and_import_revision_use_the_same_canonical_address() {
    let (mut ep, req) = fixture();
    ep.listen = "[0:0:0:0:0:0:0:1]:07863".into();
    ep.normalize_listen(req.edition).unwrap();
    assert_eq!(ep.listen, "[::1]:7863");
    let revision = ep.import_revision(req.edition);
    ep.normalize_listen(req.edition).unwrap();
    assert_eq!(ep.import_revision(req.edition), revision);
    assert_eq!(local_origin(&ep.listen).unwrap(), "http://[::1]:7863");
}

#[test]
fn custom_model_files_preserve_legacy_arrays_and_backup_conflicting_replacements() {
    let temp = std::env::temp_dir();
    #[cfg(unix)]
    let temp = temp.canonicalize().unwrap();
    let dir = temp.join(format!("wb-custom-model-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let (mut ep, mut request) = fixture();
    request.key_index = None;
    request.agent = Agent::Workbuddy;
    for agent in [Agent::Workbuddy, Agent::Codebuddy] {
        request.agent = agent;
        request.replace_existing = false;
        let path = dir.join(if matches!(agent, Agent::Workbuddy) { "workbuddy.json" } else { "codebuddy.json" });
        let original = b"[{\"id\":\"personal\",\"note\":\"retain\"}]";
        fs::write(&path, original).unwrap();
        let first = write_profile(path.clone(), &request, &ep).unwrap();
        assert_eq!(fs::read(first.backup.unwrap()).unwrap(), original);
        let saved = fs::read(&path).unwrap();
        let repeat = write_profile(path.clone(), &request, &ep).unwrap();
        assert!(repeat.backup.is_none());
        ep.api_key = "replacement-key".into();
        request.revision = ep.import_revision(request.edition);
        assert_eq!(write_profile(path.clone(), &request, &ep).err(), Some("modelConflict"));
        assert_eq!(fs::read(&path).unwrap(), saved);
        request.replace_existing = true;
        let replaced = write_profile(path.clone(), &request, &ep).unwrap();
        assert_eq!(fs::read(replaced.backup.unwrap()).unwrap(), saved);
        let config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(config["models"][0]["note"], "retain");
        assert_eq!(config["models"][1]["apiKey"], "replacement-key");
        ep.api_key = "test-main".into();
        request.revision = ep.import_revision(request.edition);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn custom_configuration_paths_match_client_home_expansion() {
    let home = std::env::current_dir().unwrap().join("fixture-home");
    let absolute = home.join("client-config");
    assert_eq!(resolve_config_directory(&home, absolute.clone(), true), Ok(absolute.clone()));
    assert_eq!(resolve_config_directory(&home, absolute.clone(), false), Ok(absolute));
    assert_eq!(resolve_config_directory(&home, PathBuf::from("~/custom"), true), Ok(home.join("custom")));
    assert_eq!(resolve_config_directory(&home, PathBuf::from("~"), true), Ok(home.clone()));
    for relative in ["~/custom", "config", ""] {
        assert_eq!(resolve_config_directory(&home, relative.into(), false), Err("configDirectory"));
    }
    assert_eq!(resolve_config_directory(&home, "config".into(), true), Err("configDirectory"));
}
