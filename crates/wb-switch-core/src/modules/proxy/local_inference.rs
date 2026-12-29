//! OpenAI-compatible inference on the proxy host. No caller-supplied URLs or headers.
use super::*;

const SERVICES: [(&str, u16); 2] = [("ollama", 11434), ("lmstudio", 1234)];

fn services(routing: &ModelRouting) -> impl Iterator<Item = (&'static str, u16)> + '_ {
    let services = SERVICES;
    #[cfg(test)]
    let services = [("ollama", routing.test_ollama_port.unwrap_or(services[0].1)), services[1]];
    services.into_iter().filter(|(name, _)| {
        routing.has_local() && match *name {
            "ollama" => routing.ollama,
            "lmstudio" => routing.lmstudio,
            _ => false,
        }
    })
}

pub(super) fn is_local(id: &str) -> bool {
    id.starts_with("ollama/") || id.starts_with("lmstudio/")
}

fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 512 || name.trim() != name {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !name.chars().any(char::is_control) && !lower.contains(":cloud") && !lower.contains("-cloud")
}

fn target<'a>(routing: &ModelRouting, id: &'a str) -> Option<(u16, &'a str)> {
    let (provider, name) = id.split_once('/')?;
    let (_, port) = services(routing).find(|(p, _)| *p == provider)?;
    valid_name(name).then_some((port, name))
}

impl ModelRouting {
    /// Local model names use the provider's byte limit, excluding the routing prefix.
    pub fn accepts_import_id(&self, id: &str) -> bool {
        if is_local(id) {
            target(self, id).is_some()
        } else {
            !id.is_empty() && id.len() <= 256 && id.trim() == id
        }
    }
}

pub(super) fn validate(cfg: &ProxyConfig) -> Result<(), String> {
    for edition in Edition::ALL {
        let route = &cfg.endpoint(edition).model_routing;
        if route.mode == RoutingMode::Local && !route.has_local() {
            return Err("纯本地模式请至少启用一项本机服务".into());
        }
        let preferred = route.local_model.trim();
        if route.has_local() && !preferred.is_empty() && target(route, preferred).is_none() {
            return Err("首选本地模型需属于已启用的本机服务".into());
        }
        for (_, port) in services(route) {
            for other in Edition::ALL {
                let ep = cfg.endpoint(other);
                if ep.enabled && ep.listen.parse::<SocketAddr>().is_ok_and(|addr| addr.port() == port) {
                    return Err(format!("代理监听端口与本机推理服务 {port} 冲突"));
                }
            }
        }
    }
    Ok(())
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .read_timeout(Duration::from_secs(180))
        .build()
        .map_err(|_| "无法初始化本机连接".into())
}

async fn models_at(client: &reqwest::Client, provider: &str, port: u16) -> Result<Vec<String>, String> {
    let response = client.get(format!("http://127.0.0.1:{port}/v1/models"))
        .timeout(Duration::from_secs(4)).send().await
        .map_err(|_| format!("无法连接 {provider} ({port})"))?;
    if !response.status().is_success() {
        return Err(format!("{provider} 返回 {}", response.status()));
    }
    let catalog = response.json::<Value>().await.map_err(|_| format!("{provider} 目录格式错误"))?;
    let mut ids = Vec::new();
    for item in catalog["data"].as_array().into_iter().flatten() {
        if let Some(id) = item["id"].as_str().filter(|s| valid_name(s) && !is_non_chat_model(s)) {
            push_unique(&mut ids, &format!("{provider}/{id}"));
        }
    }
    if ids.is_empty() { return Err(format!("{provider} 没有可用的本地聊天模型")); }
    Ok(ids)
}

pub(super) async fn discover(route: &ModelRouting) -> Result<Vec<String>, String> {
    let client = client()?;
    let requests = services(route).map(|(name, port)| models_at(&client, name, port));
    let mut ids = Vec::new();
    let mut errors = Vec::new();
    for result in futures::future::join_all(requests).await {
        match result {
            Ok(models) => ids.extend(models),
            Err(error) => errors.push(error),
        }
    }
    if ids.is_empty() { Err(errors.join("，")) } else { Ok(ids) }
}

pub(super) async fn chat(route: &ModelRouting, id: &str, incoming: Value) -> Response {
    let Some((port, name)) = target(route, id) else {
        return error(StatusCode::BAD_REQUEST, "本机服务未启用或模型名称无效");
    };
    chat_at(port, name, incoming).await
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":{"message":message,"type":"local_inference"}}))).into_response()
}

async fn chat_at(port: u16, name: &str, mut incoming: Value) -> Response {
    let Ok(client) = client() else { return error(StatusCode::INTERNAL_SERVER_ERROR, "无法初始化本机连接"); };
    incoming["model"] = json!(name);
    let stream = incoming["stream"].as_bool().unwrap_or(false);
    let result = client.post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(&incoming).send().await;
    let Ok(response) = result else { return error(StatusCode::BAD_GATEWAY, "本机推理连接失败，请检查服务和模型"); };
    let status = response.status();
    if !status.is_success() {
        let code = if status.is_client_error() || status.is_server_error() { status } else { StatusCode::BAD_GATEWAY };
        return error(code, &format!("本机推理服务返回 {status}"));
    }
    let content_type = if stream { "text/event-stream" } else { "application/json" };
    let body = axum::body::Body::from_stream(response.bytes_stream());
    ([("content-type", content_type), ("cache-control", "no-cache")], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_pool_serves_local_models_and_chat_without_forwarding_headers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (received, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let events = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
        let app = Router::new()
            .route("/v1/models", get(|| async {
                Json(json!({"data":[{"id":"mini:latest"},{"id":"other:cloud"}]}))
            }))
            .route("/v1/chat/completions", post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                let stream = body["stream"] == true;
                received.send((headers, body)).unwrap();
                if stream {
                    ([("content-type", "text/event-stream")], events).into_response()
                } else {
                    Json(json!({"choices":[{"message":{"content":"ok"}}]})).into_response()
                }
            }));
        let mock = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut cfg = ProxyConfig::default();
        let ep = &mut cfg.domestic;
        ep.enabled = true;
        ep.listen = "127.0.0.1:0".into();
        ep.api_key = "test-key".into();
        ep.model_routing = ModelRouting {
            mode: RoutingMode::Local,
            ollama: true,
            test_ollama_port: Some(port),
            ..Default::default()
        };
        ep.extra_models.push("paid".into());
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let (ready, started) = std::sync::mpsc::channel();
        let proxy = tokio::spawn(run_endpoint_until(
            Edition::Domestic, ep.clone(), Arc::new(Pool::new(vec![])), Arc::new(cfg), shutdown, ready,
        ));
        let addr = tokio::task::spawn_blocking(move || started.recv_timeout(Duration::from_secs(5)))
            .await.unwrap().unwrap().unwrap();
        let base = format!("http://{addr}/v1");
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let models = client.get(format!("{base}/models")).bearer_auth("test-key")
            .send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        let entries = models["data"].as_array().unwrap();
        assert!(entries.iter().any(|m| m["id"] == "ollama/mini:latest" && m["local"] == true));
        assert!(entries.iter().any(|m| m["id"] == "workbuddy-local"));
        assert!(entries.iter().all(|m| m["id"] != "paid" && m["id"] != "ollama/other:cloud"));
        let chat = |id: &str, stream: bool| client.post(format!("{base}/chat/completions"))
            .bearer_auth("test-key").header("x-client-test", "private")
            .json(&json!({"model":id,"messages":[{"role":"user","content":"hello"}],"stream":stream}));
        assert_eq!(chat("paid", false).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        for (id, stream) in [("ollama/mini:latest", false), ("workbuddy-local", true)] {
            let reply = chat(id, stream).send().await.unwrap().error_for_status().unwrap();
            if stream {
                assert_eq!(reply.headers()["content-type"], "text/event-stream");
                assert_eq!(reply.text().await.unwrap(), events);
            } else {
                assert_eq!(reply.json::<Value>().await.unwrap()["choices"][0]["message"]["content"], "ok");
            }
            let (headers, body) = requests.try_recv().unwrap();
            assert!(!headers.contains_key("authorization") && !headers.contains_key("x-client-test"));
            assert_eq!(body["model"], "mini:latest");
            assert_eq!(body["messages"][0]["content"], "hello");
            assert_eq!(body["stream"], stream);
        }
        assert!(requests.try_recv().is_err());

        // A previously advertised model must not fall back to cloud after the local service exits.
        mock.abort();
        assert!(mock.await.unwrap_err().is_cancelled());
        for id in ["ollama/mini:latest", "workbuddy-local", "workbuddy-auto", "workbuddy-free"] {
            let reply = chat(id, false).send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::FORBIDDEN, "{id}");
            let body = reply.json::<Value>().await.unwrap();
            assert_eq!(body["error"]["type"], "model_routing");
            assert!(body["error"]["message"].as_str().unwrap().contains("ollama"));
        }

        drop(client);
        stop.send(()).unwrap();
        proxy.await.unwrap().unwrap();
    }
}
