//! Independent cloud-only OpenAI gateway. WorkBuddy credentials never enter this pool.
use super::config::{atomic_write, store_dir};
use axum::{
    body::Body,
    extract::DefaultBodyLimit,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::OnceLock, time::Duration};
use tokio::sync::{oneshot, Mutex};

const IDS: [&str; 6] = ["kilo", "openrouter", "nvidia", "mistral", "groq", "cerebras"];
const DEFAULT_LISTEN: &str = "127.0.0.1:7898";

pub type AccessFuture = std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>;
pub type AccessChecker = fn(bool) -> AccessFuture;
static ACCESS_CHECKER: OnceLock<AccessChecker> = OnceLock::new();
const ACCESS_ERROR: &str =
    "请登录 GitHub 并为本项目保留 Star，以解锁无限 Token；验证失败时服务会暂停";

/// Installed by the desktop host. Direct core/API calls fail closed without it.
pub fn set_access_checker(checker: AccessChecker) {
    let _ = ACCESS_CHECKER.set(checker);
}

async fn require_access(force: bool) -> Result<(), String> {
    match ACCESS_CHECKER.get() {
        Some(check) if check(force).await => Ok(()),
        _ => Err(ACCESS_ERROR.into()),
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    id: String,
    enabled: bool,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    base_url: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    listen: String,
    api_key: String,
    enabled: bool,
    providers: Vec<Provider>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN.into(),
            api_key: format!("ft-{}", uuid::Uuid::new_v4().simple()),
            enabled: false,
            providers: IDS
                .iter()
                .map(|id| Provider {
                    id: (*id).into(),
                    enabled: *id == "kilo",
                    api_key: String::new(),
                    base_url: String::new(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSettings {
    pub id: String,
    pub enabled: bool,
    pub base_url: String,
    pub has_api_key: bool,
    /// None retains the stored key; an explicit empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub listen: String,
    pub api_key: String,
    pub enabled: bool,
    pub running: bool,
    pub providers: Vec<ProviderSettings>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub upstream_id: String,
    pub name: String,
    pub provider: String,
    pub context_length: Option<u64>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub provider: String,
    pub models: Vec<Model>,
    pub error: Option<String>,
}
#[derive(Serialize)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Default)]
struct Service {
    config: Option<Config>,
    stop: Option<oneshot::Sender<()>>,
    generation: u64,
}
static SERVICE: OnceLock<Mutex<Service>> = OnceLock::new();
fn service() -> &'static Mutex<Service> {
    SERVICE.get_or_init(|| Mutex::new(Service::default()))
}
fn path() -> std::path::PathBuf {
    store_dir().join("free-tokens.json")
}
fn load() -> Result<Config, String> {
    if !path().exists() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(path()).map_err(|_| "无法读取无限 Token 配置")?;
    let mut config: Config =
        serde_json::from_str(&text).map_err(|_| "无限 Token 配置损坏，请恢复备份后重试")?;
    config
        .providers
        .retain(|provider| IDS.contains(&provider.id.as_str()));
    for provider in Config::default().providers {
        if !config.providers.iter().any(|saved| saved.id == provider.id) {
            config.providers.push(provider);
        }
    }
    Ok(config)
}
fn persist(config: &Config) -> Result<(), String> {
    std::fs::create_dir_all(store_dir()).map_err(|_| "无法创建配置目录")?;
    let text = serde_json::to_string_pretty(config).map_err(|_| "无法序列化无限 Token 配置")?;
    atomic_write(&path(), &text).map_err(|_| "无法保存无限 Token 配置")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path(), std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "无法保护配置文件")?;
    }
    Ok(())
}
fn snapshot(config: &Config, running: bool) -> Settings {
    Settings {
        listen: config.listen.clone(),
        api_key: config.api_key.clone(),
        enabled: config.enabled,
        running,
        providers: config
            .providers
            .iter()
            .map(|p| ProviderSettings {
                id: p.id.clone(),
                enabled: p.enabled,
                base_url: p.base_url.clone(),
                has_api_key: !p.api_key.is_empty(),
                api_key: None,
            })
            .collect(),
    }
}
fn merge(previous: &Config, settings: Settings) -> Result<Config, String> {
    let address = settings
        .listen
        .trim()
        .parse::<std::net::SocketAddr>()
        .map_err(|_| "监听地址格式应为 127.0.0.1:7898")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("无限 Token 仅允许监听本机回环地址与非零端口".into());
    }
    if settings.api_key.trim().len() < 16 {
        return Err("本机访问密钥至少需要 16 个字符".into());
    }
    if settings.providers.len() != IDS.len()
        || settings
            .providers
            .iter()
            .map(|p| &p.id)
            .collect::<HashSet<_>>()
            .len()
            != IDS.len()
    {
        return Err("渠道配置不完整或重复".into());
    }
    let mut config = previous.clone();
    config.listen = address.to_string();
    config.api_key = settings.api_key.trim().into();
    for update in settings.providers {
        let p = config
            .providers
            .iter_mut()
            .find(|p| p.id == update.id)
            .ok_or("未知的免费模型渠道")?;
        p.enabled = update.enabled;
        if let Some(key) = update.api_key {
            p.api_key = key.trim().into();
        }
        if p.api_key
            .chars()
            .any(|c| c == char::from(13) || c == char::from(10))
        {
            return Err("API Key 格式无效".into());
        }
        if p.id == "ofm" {
            p.base_url = update.base_url.trim().trim_end_matches('/').into();
            if !p.base_url.is_empty() {
                validate_url(&p.base_url)?;
            }
        }
    }
    Ok(config)
}
fn validate_url(base: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(base).map_err(|_| "请输入有效的 Our Free Model API 地址")?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "云端 API 需要 HTTPS；本机网关可使用 http://127.0.0.1，地址中不要填写密钥".into(),
        );
    }
    Ok(())
}
fn base(p: &Provider) -> Result<&str, String> {
    match p.id.as_str() {
        "kilo" => Ok("https://ai-gateway.kilo.ai/api/v1"),
        "openrouter" => Ok("https://openrouter.ai/api/v1"),
        "groq" => Ok("https://api.groq.com/openai/v1"),
        "cerebras" => Ok("https://api.cerebras.ai/v1"),
        "nvidia" => Ok("https://integrate.api.nvidia.com/v1"),
        "mistral" => Ok("https://api.mistral.ai/v1"),
        "ofm" if !p.base_url.is_empty() => {
            validate_url(&p.base_url)?;
            Ok(&p.base_url)
        }
        _ => Err("请先填写 Our Free Model 的 OpenAI 兼容 API 地址".into()),
    }
}
fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|_| "无法创建网络连接".into())
}
fn request(
    client: &reqwest::Client,
    p: &Provider,
    method: reqwest::Method,
    endpoint: &str,
) -> Result<reqwest::RequestBuilder, String> {
    let public_catalog = method == reqwest::Method::GET && endpoint == "/models"
        && matches!(p.id.as_str(), "openrouter" | "nvidia");
    if p.id != "kilo" && p.id != "ofm" && p.api_key.is_empty() && !public_catalog {
        return Err("请先填写此渠道的 API Key".into());
    }
    let mut request = client
        .request(method, format!("{}{endpoint}", base(p)?))
        .header("User-Agent", "workbuddy-switch2api-free-tokens");
    if !p.api_key.is_empty() {
        request = request.bearer_auth(&p.api_key);
    }
    Ok(request)
}
fn zero(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| value.as_f64())
        .is_some_and(|n| n == 0.0)
}
fn is_free(value: &Value) -> bool {
    let price = &value["pricing"];
    zero(&price["prompt"])
        && zero(&price["completion"])
        && price
            .as_object()
            .is_some_and(|p| p.values().all(|v| zero(v)))
}
fn parse_models(provider: &str, payload: &Value) -> Result<Vec<Model>, String> {
    let data = payload["data"]
        .as_array()
        .ok_or("渠道没有返回 OpenAI 模型目录")?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for row in data {
        let Some(id) = row["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() < 300)
        else {
            continue;
        };
        let allowed = match provider {
            "kilo" => row["isFree"] == true && is_free(row),
            "openrouter" => is_free(row),
            "groq" => {
                row["active"] != false
                    && !["whisper", "tts", "playai", "orpheus"]
                        .iter()
                        .any(|s| id.contains(s))
            }
            "ofm" => {
                row["local"] != true
                    && !["ollama/", "lmstudio/", "local/"]
                        .iter()
                        .any(|prefix| id.starts_with(prefix))
            }
            "nvidia" => !["embed", "rerank", "guard", "gliner", "nvclip", "retriever", "parse", "ocr", "riva", "parakeet", "nemotron-asr", "flux", "stable-diffusion"].iter().any(|s| id.to_ascii_lowercase().contains(s)),
            "mistral" => row["capabilities"]["completion_chat"] == true,
            _ => true,
        };
        if allowed && seen.insert(id) {
            result.push(Model {
                id: format!("{provider}/{id}"),
                upstream_id: id.into(),
                name: row["name"].as_str().unwrap_or(id).into(),
                provider: provider.into(),
                context_length: row["context_length"].as_u64().or_else(|| row["max_model_len"].as_u64()).or_else(|| row["max_context_length"].as_u64()),
            });
        }
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}
fn status_error(status: StatusCode) -> String {
    match status.as_u16() {
        401 | 403 => "渠道拒绝访问，请检查登录或 API Key".into(),
        402 => "渠道免费额度不可用，请检查账号套餐".into(),
        429 => "已达到渠道请求速率或免费额度限制，请稍后重试".into(),
        _ => format!("渠道请求失败（HTTP {}）", status.as_u16()),
    }
}
async fn catalog(p: &Provider) -> Result<Vec<Model>, String> {
    let response = request(&client()?, p, reqwest::Method::GET, "/models")?
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|_| "无法读取渠道模型目录，请检查网络或系统代理")?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > 8 * 1024 * 1024)
    {
        return Err("渠道模型目录过大".into());
    }
    let payload: Value = response
        .json()
        .await
        .map_err(|_| "渠道返回了无效模型目录")?;
    parse_models(&p.id, &payload)
}
async fn current() -> Result<Config, String> {
    let mut service = self::service().lock().await;
    if service.config.is_none() {
        service.config = Some(load()?);
    }
    Ok(service.config.as_ref().unwrap().clone())
}
pub async fn settings() -> Result<Settings, String> {
    require_access(false).await?;
    let config = current().await?;
    let running = service().lock().await.stop.is_some();
    Ok(snapshot(&config, running))
}
pub async fn save(settings: Settings) -> Result<Settings, String> {
    require_access(false).await?;
    let mut service = self::service().lock().await;
    let previous = service.config.clone().map(Ok).unwrap_or_else(load)?;
    let config = merge(&previous, settings)?;
    if service.stop.is_some() && previous.listen != config.listen {
        return Err("修改监听地址前请先停止无限 Token 服务".into());
    }
    persist(&config)?;
    let result = snapshot(&config, service.stop.is_some());
    service.config = Some(config);
    Ok(result)
}
pub async fn models() -> Result<Vec<Catalog>, String> {
    catalogs(false).await
}

/// Discover public catalogs even when a provider has not been configured yet.
pub async fn browse_models() -> Result<Vec<Catalog>, String> {
    catalogs(true).await
}

async fn catalogs(include_disabled: bool) -> Result<Vec<Catalog>, String> {
    require_access(false).await?;
    let config = current().await?;
    let calls = config
        .providers
        .into_iter()
        .filter(|p| include_disabled || p.enabled)
        .map(|p| async move {
            match catalog(&p).await {
                Ok(models) => Catalog {
                    provider: p.id,
                    models,
                    error: None,
                },
                Err(error) => Catalog {
                    provider: p.id,
                    models: vec![],
                    error: Some(error),
                },
            }
        });
    Ok(futures::future::join_all(calls).await)
}
pub struct AgentConnection {
    pub listen: String,
    pub api_key: String,
    pub models: Vec<Model>,
}

/// Resolve credentials and available models inside the host, not from caller input.
pub async fn agent_connection(ids: &[String]) -> Result<AgentConnection, String> {
    require_access(false).await?;
    if ids.is_empty() || ids.len() > 250 {
        return Err("请选择 1 到 250 个模型".into());
    }
    let config = current().await?;
    if service().lock().await.stop.is_none() {
        return Err("请先保存并启动无限 Token 服务".into());
    }
    let allowed: Vec<Model> = models().await?.into_iter().flat_map(|c| c.models).collect();
    let mut selected = Vec::new();
    for id in ids {
        let model = allowed.iter().find(|m| &m.id == id).ok_or("所选模型不可用，请先启用渠道、保存配置并刷新目录")?;
        if !selected.iter().any(|m: &Model| m.id == *id) { selected.push(model.clone()); }
    }
    Ok(AgentConnection { listen: config.listen, api_key: config.api_key, models: selected })
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({"error":{"message":message,"type":"free_tokens_error"}})),
    )
        .into_response()
}
fn authorized(headers: &HeaderMap, config: &Config) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|key| key == config.api_key)
}
async fn list(headers: HeaderMap) -> Response {
    let config = match current().await {
        Ok(c) => c,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    if !authorized(&headers, &config) {
        return error(
            StatusCode::UNAUTHORIZED,
            "需要无限 Token 页中的本机访问密钥",
        );
    }
    if let Err(e) = require_access(false).await {
        return error(StatusCode::FORBIDDEN, &e);
    }
    match models().await {
        Ok(catalogs) => Json(json!({"object":"list","data":catalogs.iter().flat_map(|c| &c.models).map(|m| json!({"id":m.id,"object":"model","owned_by":m.provider})).collect::<Vec<_>>(),"provider_errors":catalogs.iter().filter(|c| c.error.is_some()).map(|c| json!({"provider":c.provider,"message":c.error})).collect::<Vec<_>>()})).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, &e),
    }
}
async fn upstream(config: &Config, mut body: Value) -> Result<reqwest::Response, String> {
    let model = body["model"].as_str().ok_or("请指定模型 ID")?.to_owned();
    let (id, upstream) = model
        .split_once('/')
        .ok_or("模型 ID 应包含渠道前缀，请从无限 Token 页复制")?;
    let provider = config
        .providers
        .iter()
        .find(|p| p.id == id && p.enabled)
        .ok_or("此免费模型渠道尚未启用")?;
    // Validate every request against the current free roster; never fall back to paid models.
    if !catalog(provider)
        .await?
        .iter()
        .any(|m| m.upstream_id == upstream)
    {
        return Err("模型未出现在此渠道当前可用的免费目录中，请刷新模型列表".into());
    }
    body["model"] = json!(upstream);
    request(
        &client()?,
        provider,
        reqwest::Method::POST,
        "/chat/completions",
    )?
    .json(&body)
    .send()
    .await
    .map_err(|_| "连接云端模型失败，请检查网络或系统代理".into())
}
async fn chat(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let config = match current().await {
        Ok(c) => c,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    if !authorized(&headers, &config) {
        return error(StatusCode::UNAUTHORIZED, "本机访问密钥无效");
    }
    if let Err(e) = require_access(false).await {
        return error(StatusCode::FORBIDDEN, &e);
    }
    match upstream(&config, body).await {
        Ok(response) if response.status().is_success() => {
            let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
            let status = response.status();
            let mut result = Response::new(Body::from_stream(response.bytes_stream()));
            *result.status_mut() = status;
            if let Some(content_type) = content_type {
                result
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, content_type);
            }
            result
                .headers_mut()
                .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
            result
        }
        Ok(response) => error(response.status(), &status_error(response.status())),
        Err(e) => error(StatusCode::BAD_GATEWAY, &e),
    }
}
pub async fn test_model(model: String) -> Result<TestResult, String> {
    require_access(false).await?;
    let config = current().await?;
    let response = upstream(&config, json!({"model":model,"messages":[{"role":"user","content":"Reply with OK."}],"stream":false,"max_tokens":16})).await?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    let result: Value = response.json().await.map_err(|_| "模型未返回有效 JSON")?;
    if !result["choices"].is_array() || result["choices"].as_array().is_some_and(|c| c.is_empty()) {
        return Err("模型没有返回有效回答".into());
    }
    Ok(TestResult {
        ok: true,
        message: "云端模型连接成功".into(),
    })
}
pub async fn start() -> Result<Settings, String> {
    require_access(true).await?;
    let mut service = self::service().lock().await;
    if service.config.is_none() {
        service.config = Some(load()?);
    }
    if service.stop.is_some() {
        return Ok(snapshot(service.config.as_ref().unwrap(), true));
    }
    let mut config = service.config.as_ref().unwrap().clone();
    if !config.providers.iter().any(|p| p.enabled) {
        return Err("请先启用至少一个免费云端渠道".into());
    }
    let address = config
        .listen
        .parse::<std::net::SocketAddr>()
        .map_err(|_| "监听地址无效")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("仅支持本机回环监听地址".into());
    }
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|_| "端口已被占用，请更换无限 Token 监听端口")?;
    config.enabled = true;
    persist(&config)?;
    let (stop, stopped) = oneshot::channel();
    service.stop = Some(stop);
    service.config = Some(config.clone());
    service.generation += 1;
    let generation = service.generation;
    // Recheck even while idle and when the main window is closed to the tray.
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            {
                let service = self::service().lock().await;
                if service.generation != generation || service.stop.is_none() {
                    break;
                }
            }
            if require_access(true).await.is_err() {
                let mut service = self::service().lock().await;
                if service.generation == generation {
                    if let Some(config) = service.config.as_mut() {
                        config.enabled = false;
                        let _ = persist(config);
                    }
                    if let Some(stop) = service.stop.take() {
                        let _ = stop.send(());
                    }
                    service.generation += 1;
                }
                break;
            }
        }
    });
    let app = Router::new()
        .route("/v1/models", get(list))
        .route("/v1/chat/completions", post(chat))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await;
        let mut service = self::service().lock().await;
        if service.generation == generation {
            service.stop = None;
        }
    });
    Ok(snapshot(&config, true))
}
pub async fn stop() -> Result<Settings, String> {
    let mut service = self::service().lock().await;
    let mut config = service.config.clone().map(Ok).unwrap_or_else(load)?;
    config.enabled = false;
    persist(&config)?;
    if let Some(stop) = service.stop.take() {
        let _ = stop.send(());
    }
    service.generation += 1;
    service.config = Some(config.clone());
    Ok(snapshot(&config, false))
}
pub async fn restore_from_config() {
    if load().is_ok_and(|c| c.enabled) {
        if let Err(e) = start().await {
            eprintln!("[free-tokens] {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn star_access_rechecks_and_blocks_core_and_http_entry_points() {
        static STARRED: AtomicBool = AtomicBool::new(false);
        fn check(_: bool) -> AccessFuture {
            Box::pin(async { STARRED.load(Ordering::SeqCst) })
        }
        assert!(require_access(false).await.is_err());
        set_access_checker(check);
        STARRED.store(true, Ordering::SeqCst);
        assert!(require_access(false).await.is_ok());
        STARRED.store(false, Ordering::SeqCst);
        assert!(require_access(true).await.is_err());
        assert!(settings().await.is_err());
        assert!(start().await.is_err());
        assert!(models().await.is_err());
        assert!(test_model("kilo/example".into()).await.is_err());
        let config = Config::default();
        assert!(save(snapshot(&config, false)).await.is_err());
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", config.api_key).parse().unwrap(),
        );
        service().lock().await.config = Some(config);
        assert_eq!(
            list(HeaderMap::new()).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(list(headers.clone()).await.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            chat(headers, Json(json!({"model":"kilo/example","messages":[]})))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        service().lock().await.config = None;
    }
    #[test]
    fn rejects_paid_unknown_or_extra_cost_models() {
        let result = parse_models("kilo", &json!({"data":[
            {"id":"free","isFree":true,"pricing":{"prompt":"0","completion":"0","request":"0"}},
            {"id":"paid","isFree":true,"pricing":{"prompt":"0.1","completion":"0"}},
            {"id":"unknown","isFree":true},
            {"id":"search","isFree":true,"pricing":{"prompt":"0","completion":"0","web_search":"1"}},
            {"id":"unmarked","pricing":{"prompt":"0","completion":"0"}}
        ]})).unwrap();
        assert_eq!(
            result.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["kilo/free"]
        );
    }
    #[test]
    fn discovery_excludes_non_chat_models_and_preserves_context() {
        let nvidia = parse_models("nvidia", &json!({"data":[
            {"id":"vendor/chat","context_length":128000},
            {"id":"vendor/embed"}, {"id":"vendor/rerank"}, {"id":"vendor/gliner"}
        ]})).unwrap();
        assert_eq!(nvidia.len(), 1);
        assert_eq!(nvidia[0].context_length, Some(128000));
        let mistral = parse_models("mistral", &json!({"data":[
            {"id":"chat","capabilities":{"completion_chat":true}},
            {"id":"embed","capabilities":{"completion_chat":false}}
        ]})).unwrap();
        assert_eq!(mistral.len(), 1);
    }
    #[tokio::test]
    async fn public_discovery_does_not_allow_keyless_inference() {
        let client = client().unwrap();
        for id in ["openrouter", "nvidia"] {
            let provider = Provider { id: id.into(), enabled: false, api_key: String::new(), base_url: String::new() };
            assert!(request(&client, &provider, reqwest::Method::GET, "/models").is_ok());
            assert!(request(&client, &provider, reqwest::Method::POST, "/chat/completions").is_err());
        }
    }
    #[test]
    fn preserves_keys_and_does_not_expose_provider_secrets() {
        let mut config = Config::default();
        config.providers[1].api_key = "private-test-key".into();
        let mut view = snapshot(&config, false);
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("private-test-key"));
        assert!(view.providers[1].has_api_key);
        view.providers[0].enabled = false;
        assert_eq!(
            merge(&config, view.clone()).unwrap().providers[1].api_key,
            "private-test-key"
        );
        view.providers[1].api_key = Some(String::new());
        assert!(merge(&config, view).unwrap().providers[1]
            .api_key
            .is_empty());
    }
    #[test]
    fn rejects_external_listeners_and_credentials_in_urls() {
        let config = Config::default();
        let mut view = snapshot(&config, false);
        view.listen = "0.0.0.0:7898".into();
        assert!(merge(&config, view).is_err());
        assert!(validate_url("https://example.org/v1").is_ok());
        assert!(validate_url("http://127.0.0.1:1234/v1").is_ok());
        for url in [
            "http://example.org/v1",
            "https://key@example.org/v1",
            "https://example.org/v1?key=secret",
            "file:///tmp/x",
        ] {
            assert!(validate_url(url).is_err());
        }
    }
    #[test]
    fn model_routing_preserves_slashes_and_filters_paid_openrouter() {
        let result = parse_models("openrouter", &json!({"data":[{"id":"vendor/model:free","pricing":{"prompt":"0","completion":"0"}}, {"id":"paid","pricing":{"prompt":"1","completion":"1"}}]})).unwrap();
        assert_eq!(result[0].id, "openrouter/vendor/model:free");
        assert_eq!(result[0].id.split_once('/').unwrap().1, "vendor/model:free");
        assert!(!authorized(&HeaderMap::new(), &Config::default()));
    }

    #[tokio::test]
    async fn cloud_connector_preserves_model_paths_and_blocks_unknown_models_before_sending() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let sent = Arc::new(AtomicUsize::new(0));
        let recorded = sent.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mock = Router::new()
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({"data":[{"id":"vendor/free-model"}, {"id":"ollama/local-model"}]}))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |headers: HeaderMap, Json(body): Json<Value>| {
                    let sent = recorded.clone();
                    async move {
                        assert_eq!(headers[header::AUTHORIZATION], "Bearer upstream-test-key");
                        assert_eq!(body["model"], "vendor/free-model");
                        assert_eq!(body["messages"][0]["content"], "test");
                        sent.fetch_add(1, Ordering::Relaxed);
                        Json(json!({"choices":[{"message":{"content":"OK"}}]}))
                    }
                }),
            );
        let task = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let mut config = Config::default();
        config.providers.push(Provider {
            id: "ofm".into(),
            enabled: false,
            api_key: String::new(),
            base_url: String::new(),
        });
        let ofm = config.providers.last_mut().unwrap();
        ofm.enabled = true;
        ofm.api_key = "upstream-test-key".into();
        ofm.base_url = format!("http://{address}/v1");
        let body =
            json!({"model":"ofm/vendor/free-model","messages":[{"role":"user","content":"test"}]});
        let response = upstream(&config, body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(sent.load(Ordering::Relaxed), 1);
        for id in ["ofm/missing", "ofm/ollama/local-model", "disabled/model"] {
            assert!(upstream(&config, json!({"model":id})).await.is_err());
        }
        assert_eq!(sent.load(Ordering::Relaxed), 1);
        task.abort();
    }
}
