//! Model selection for the client API and the desktop catalog.
use super::*;
use local_inference::is_local;

const AUTO: &str = "workbuddy-auto";
const FREE: &str = "workbuddy-free";
const LOCAL: &str = "workbuddy-local";
const CODER: &str = "workbuddy-coder";
const ROUTES: [&str; 4] = [AUTO, FREE, LOCAL, CODER];

pub(super) fn is_virtual(id: &str) -> bool {
    ROUTES.contains(&id)
}

pub(super) fn reserved(id: &str) -> bool {
    is_virtual(id) || is_local(id)
}

pub(super) fn blocked(reason: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({"error":{"message":reason,"type":"model_routing"}}))).into_response()
}

// Compare the base price as text. Rounded promotional prices, historic names,
// and malformed or missing prices cannot authorize a request.
pub(super) fn zero_price(meta: &ModelMeta) -> bool {
    let Some(credits) = meta.credits.as_deref() else { return false };
    let amount = credits.trim().strip_prefix(['x', 'X']).unwrap_or(credits.trim());
    !meta.non_chat && (amount == "0" || amount.strip_prefix("0.")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c == b'0')))
}

fn confirmed_free(catalog: &EditionModels, model: &str) -> bool {
    catalog.ids.iter().any(|s| s == model) && catalog.meta.get(model).is_some_and(zero_price)
}

/// Check the exact outgoing model on each attempt. A missing price is a policy
/// refusal (None), so the transport retry loop never retries a price refusal.
/// `payload` is the encoded `body` (possibly gzipped); `request` already carries
/// the matching `Content-Type` / `Content-Encoding` headers.
pub(super) async fn send_chat(
    request: reqwest::RequestBuilder,
    body: &Value,
    payload: Vec<u8>,
    require_free: bool,
    catalog: impl std::future::Future<Output = Result<EditionModels, String>>,
) -> Option<reqwest::Result<reqwest::Response>> {
    if require_free {
        let model = body.get("model")?.as_str()?;
        let current = tokio::time::timeout(Duration::from_secs(10), catalog).await.ok()?.ok()?;
        if !confirmed_free(&current, model) {
            return None;
        }
    }
    Some(request.body(payload).send().await)
}

fn route_enabled(route: &ModelRouting, id: &str) -> bool {
    match id {
        LOCAL => route.has_local(),
        AUTO | CODER => route.mode != RoutingMode::Cloud,
        FREE => true,
        _ => false,
    }
}

async fn cloud_catalog(cfg: &ProxyConfig, edition: Edition, refresh: bool, strict: bool) -> Result<EditionModels, String> {
    if strict {
        let account = pick_account_of(cfg, Some(edition)).await.ok_or("没有可用的云端账号")?;
        let client = cfg.apply_upstream_proxy(reqwest::Client::builder().timeout(Duration::from_secs(10)))
            .build().map_err(|e| e.to_string())?;
        return fetch_v3_catalog(&client, &account).await;
    }
    if !refresh { return fetch_edition_models(cfg, edition).await; }
    match fetch_edition_models_uncached(cfg, edition).await {
        Ok(catalog) => {
            store_models_cache(edition, &catalog);
            Ok(catalog)
        }
        Err(err) => stale_models(edition).ok_or(err),
    }
}

pub(super) async fn catalog(cfg: &ProxyConfig, edition: Edition, refresh: bool, request: Option<&str>) -> Result<EditionModels, String> {
    local_inference::validate(cfg)?;
    let route = &cfg.endpoint(edition).model_routing;
    let strict = route.free_only || request == Some(FREE);
    let local_only = route.mode == RoutingMode::Local || request == Some(LOCAL);
    let local = async {
        if !route.has_local() { return Ok(Vec::new()); }
        local_inference::discover(route).await
    };
    let cloud = async {
        if local_only { return Ok(None); }
        cloud_catalog(cfg, edition, refresh, strict).await.map(Some)
    };
    let (local, cloud) = tokio::join!(local, cloud);
    let mut catalog = match cloud {
        Ok(Some(mut data)) => {
            data.ids.retain(|id| !is_local(id) && !ROUTES.contains(&id.as_str())
                && (!strict || data.meta.get(id).is_some_and(zero_price)));
            data
        }
        Err(error) if local.as_ref().is_ok_and(Vec::is_empty) => return Err(error),
        Err(error) if local.is_err() => return Err(format!("{}，{error}", local.unwrap_err())),
        _ => EditionModels { ids: Vec::new(), meta: HashMap::new(), source: String::new(), source_url: String::new() },
    };
    match local {
        Ok(ids) if !ids.is_empty() => {
            if !catalog.source.is_empty() { catalog.source.push_str(" + "); }
            catalog.source.push_str("localhost");
            catalog.ids.extend(ids);
        }
        Err(message) if catalog.ids.is_empty() => return Err(message),
        _ => {}
    }
    if catalog.ids.is_empty() { return Err("当前策略下没有可用模型，请检查本机服务或云端零价目录".into()); }
    Ok(catalog)
}

/// A virtual model is a selector, never an additional grant on a restricted key.
fn eligible(route: &ModelRouting, catalog: &EditionModels, key: Option<&ApiKeyEntry>, selector: &str, id: &str) -> bool {
    if !model_allowed(key, id) || is_virtual(id) { return false; }
    if is_local(id) { return route.has_local(); }
    route.mode != RoutingMode::Local && selector != LOCAL
        && (!(route.free_only || selector == FREE) || confirmed_free(catalog, id))
}

pub(super) fn visible_ids(ep: &Endpoint, catalog: &EditionModels, key: Option<&ApiKeyEntry>) -> Vec<String> {
    let route = &ep.model_routing;
    let mut ids = catalog.ids.clone();
    if route.mode != RoutingMode::Local && !route.free_only && !catalog.source.starts_with("localhost") {
        ids = merge_extra_models(ids, &ep.extra_models);
    }
    for selector in ROUTES { push_unique(&mut ids, selector); }
    let mut aliases: Vec<_> = ep.aliases.keys().collect();
    aliases.sort();
    for alias in aliases { push_unique(&mut ids, alias); }
    ids.retain(|id| {
        let real = resolve_model_alias(&ep.aliases, id);
        if !model_allowed(key, &real) { return false; }
        if is_virtual(&real) {
            return route_enabled(route, &real) && catalog.ids.iter().any(|candidate| eligible(route, catalog, key, &real, candidate));
        }
        if is_local(&real) { return route.has_local() && catalog.ids.contains(&real); }
        if route.mode == RoutingMode::Local || catalog.source.starts_with("localhost") { return false; }
        !route.free_only || confirmed_free(catalog, &real)
    });
    ids
}

fn choose<'a>(route: &ModelRouting, catalog: &'a EditionModels, key: Option<&ApiKeyEntry>, selector: &str, request: &Value) -> Option<&'a str> {
    let tools = request["tools"].as_array().is_some_and(|items| !items.is_empty())
        || request["functions"].as_array().is_some_and(|items| !items.is_empty());
    let images = request["messages"].as_array().into_iter().flatten()
        .filter_map(|message| message["content"].as_array()).flatten()
        .any(|part| matches!(part["type"].as_str(), Some("image_url" | "input_image")));
    catalog.ids.iter().map(String::as_str)
        .filter(|id| eligible(route, catalog, key, selector, id))
        .filter(|id| !catalog.meta.get(*id).is_some_and(|m| m.non_chat
            || (tools && m.supports_tool_call == Some(false))
            || (images && m.supports_images == Some(false))))
        .min_by_key(|id| {
            let coding = selector == CODER && id.to_ascii_lowercase().contains("cod");
            (!is_local(id), *id != route.local_model.trim(), !coding, !confirmed_free(catalog, id))
        })
}

/// Keep the price requirement with the resolved ID until the actual account is known.
pub(super) async fn select(cfg: &ProxyConfig, edition: Edition, key: Option<&ApiKeyEntry>, resolved: &str, incoming: &Value) -> Result<(String, bool), String> {
    let route = &cfg.endpoint(edition).model_routing;
    if !model_allowed(key, resolved) {
        return Err(format!("该 API Key 不允许使用模型 {resolved}"));
    }
    if is_virtual(resolved) && !route_enabled(route, resolved) {
        return Err("当前路由模式未启用此入口".into());
    }
    let strict = route.free_only || resolved == FREE;
    if !is_virtual(resolved) && !is_local(resolved) {
        if route.mode == RoutingMode::Local {
            return Err("纯本地模式仅接受本机模型或已启用的虚拟入口".into());
        }
        return Ok((resolved.to_owned(), strict));
    }
    if is_local(resolved) && !route.has_local() {
        return Err("本机服务未启用".into());
    }
    let selector = if is_local(resolved) { LOCAL } else { resolved };
    let available = catalog(cfg, edition, false, Some(selector)).await?;
    if is_local(resolved) {
        if !available.ids.iter().any(|id| id == resolved) {
            return Err("未在本机服务中找到指定模型".into());
        }
        return Ok((resolved.to_owned(), false));
    }
    let selected = choose(route, &available, key, resolved, incoming)
        .ok_or("没有同时满足权限、价格和请求能力的可用模型")?;
    Ok((selected.to_owned(), strict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn from_config(data: &Value) -> EditionModels {
        let (ids, meta) = parse_v3_config_models(data);
        EditionModels { ids, meta, source: "v3/config".into(), source_url: String::new() }
    }

    #[tokio::test]
    async fn price_change_or_lookup_failure_blocks_the_post_before_it_leaves() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let lookups = Arc::new(AtomicUsize::new(0));
        let reads = lookups.clone();
        let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = messages.clone();
        let app = Router::new()
            .route("/v3/config", get(move || async move {
                let price = match reads.fetch_add(1, Ordering::SeqCst) {
                    0 => json!("x0.00"),
                    1 => json!("x0.01"),
                    2 => Value::Null,
                    _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                Json(json!({"data":{"models":[{"id":"chat-a","credits":price}]}})).into_response()
            }))
            .route("/chat", post(move |Json(body): Json<Value>| async move {
                received.lock().unwrap().push(body);
                StatusCode::OK
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let config_url = format!("{base}/v3/config");
        let chat_url = format!("{base}/chat");
        for attempt in 0..5 {
            let catalog = async {
                let data = get_model_json(&client, &config_url, HashMap::new()).await?;
                Ok(from_config(&data))
            };
            let body = json!({"model":"chat-a", "messages":[{"role":"user","content":attempt.to_string()}]});
            let request = client.post(&chat_url).header("Content-Type", "application/json");
            let payload = serde_json::to_vec(&body).unwrap();
            let sent = send_chat(request, &body, payload, attempt != 4, catalog).await;
            if matches!(attempt, 0 | 4) {
                assert_eq!(sent.unwrap().unwrap().status(), StatusCode::OK);
            } else {
                assert!(sent.is_none());
            }
        }
        server.abort();
        assert_eq!(lookups.load(Ordering::SeqCst), 4);
        let recorded = messages.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0]["messages"][0]["content"], "0");
        assert_eq!(recorded[1]["messages"][0]["content"], "4");
    }

    #[tokio::test]
    async fn encoded_chat_payload_and_headers_reach_the_wire_together() {
        use std::io::Read;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/chat", listener.local_addr().unwrap());
        let messages = Arc::new(Mutex::new(Vec::new()));
        let received = messages.clone();
        let app = Router::new().route("/chat", post(move |headers: HeaderMap, body: Bytes| {
            let received = received.clone();
            async move {
                received.lock().unwrap().push((headers, body));
                StatusCode::OK
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let acc = json!({"uid":"wire-test","access_token":"fake-test-token"});
        let body = json!({
            "model":"chat-a",
            "stream":true,
            "messages":[{"role":"user","content":"验证 Unicode 与 gzip 请求体"}]
        });
        let mut expected = Vec::new();
        for platform in [ClientPlatform::Windows, ClientPlatform::Linux] {
            let headers = chat_headers_for(platform, &acc, None, Some("wire-test-session"), 1);
            let payload = encode_chat_body(&headers, &body);
            expected.push(payload.clone());
            let mut request = client.post(&url);
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let catalog = async {
                Ok(from_config(&json!({"data":{"models":[{"id":"chat-a","credits":"x0"}]}})))
            };
            // Check the original JSON for price policy, then send its encoded bytes.
            let response = tokio::time::timeout(
                Duration::from_secs(10),
                send_chat(request, &body, payload, true, catalog),
            ).await.unwrap().unwrap().unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        server.abort();
        let recorded = messages.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        for (index, (headers, bytes)) in recorded.iter().enumerate() {
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(bytes.as_ref(), expected[index].as_slice());
            let decoded = if index == 1 {
                assert_eq!(headers["content-encoding"], "gzip");
                let mut decoded = Vec::new();
                flate2::read::GzDecoder::new(bytes.as_ref()).read_to_end(&mut decoded).unwrap();
                decoded
            } else {
                assert!(!headers.contains_key("content-encoding"));
                bytes.to_vec()
            };
            assert_eq!(serde_json::from_slice::<Value>(&decoded).unwrap(), body);
        }
    }

    #[test]
    fn virtual_routes_apply_real_model_permissions_and_capabilities() {
        let mut catalog = from_config(&json!({"data":{"models":[
            {"id":"paid", "credits":"x1"},
            {"id":"text", "credits":"x0", "supportsToolCall":false},
            {"id":"coder", "credits":"x0.00", "supportsToolCall":true, "supportsImages":false}
        ]}}));
        catalog.ids.push("ollama/test".into());
        let mut ep = ProxyConfig::default().domestic;
        ep.model_routing = ModelRouting { mode: RoutingMode::Smart, free_only: true, ollama: true, ..Default::default() };
        ep.aliases.insert("paid-alias".into(), "paid".into());
        let key = ApiKeyEntry { models: vec!["workbuddy-*".into(), "text".into(), "coder".into()], key: String::new(), note: String::new() };
        let ids = visible_ids(&ep, &catalog, Some(&key));
        assert!(ids.contains(&AUTO.to_owned()));
        assert!(!ids.iter().any(|id| id == LOCAL || is_local(id)));
        assert!(!visible_ids(&ep, &catalog, None).iter().any(|id| id.starts_with("paid")));
        let tools = json!({"tools":[{"type":"function"}]});
        assert_eq!(choose(&ep.model_routing, &catalog, None, AUTO, &tools), Some("ollama/test"));
        assert_eq!(choose(&ep.model_routing, &catalog, Some(&key), FREE, &tools), Some("coder"));
        let vision = json!({"tools":[{}],"messages":[{"content":[{"type":"image_url"}]}]});
        assert_eq!(choose(&ep.model_routing, &catalog, Some(&key), FREE, &vision), None);
    }
}
