//! Local token budgets and safe handling of a bound session after a model limit.
use super::*;

pub(super) fn validate(endpoint: &mut Endpoint) -> Result<(), String> {
    model_budget::validate_rules(&mut endpoint.model_budgets)?;
    for rule in &endpoint.model_budgets {
        let resolved = resolve_model_alias(&endpoint.aliases, &rule.model);
        if resolved != rule.model
            || model_routing::reserved(&rule.model)
            || local_inference::is_local(&rule.model)
        {
            return Err(format!(
                "模型预算需要填写实际云端模型 ID，当前填写的是 {}",
                rule.model
            ));
        }
    }
    Ok(())
}

enum BlockKind {
    Paused { pause_percent: u8, resume_at: i64 },
    Unavailable,
    ProviderLimit { account: String, resume_at: i64 },
}

pub(super) struct BudgetBlock {
    model: String,
    kind: BlockKind,
}

impl BudgetBlock {
    fn resume_at(&self) -> Option<i64> {
        match self.kind {
            BlockKind::Paused { resume_at, .. }
            | BlockKind::ProviderLimit { resume_at, .. } => Some(resume_at),
            BlockKind::Unavailable => None,
        }
    }

    pub(super) fn response(self) -> Response {
        let (status, message, kind, code, resume_at) = match self.kind {
            BlockKind::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "本地模型预算账本暂不可用，已暂停发送。请核对用量页中的账本错误后重试。"
                    .to_string(),
                "local_model_budget",
                "model_budget_unavailable",
                None,
            ),
            BlockKind::Paused {
                pause_percent,
                resume_at,
            } => (
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "模型 {} 已达到本机设置的 {}% 预算暂停阈值。请先保存项目日志和交接记录，再等待窗口恢复或新建会话选择其他可用账号；当前会话不会自动迁移到其他账号。",
                    self.model, pause_percent,
                ),
                "local_model_budget",
                "model_budget_paused",
                Some(resume_at),
            ),
            BlockKind::ProviderLimit {
                account,
                resume_at,
            } => (
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "账号「{account}」的模型 {} 已触发上游额度或频率限制。为避免同一会话跨账号继续，当前绑定会话已停止发送。请先保存项目日志和交接记录，再等待恢复或新建会话。",
                    self.model,
                ),
                "upstream_model_limit",
                "model_quota_exhausted",
                Some(resume_at),
            ),
        };
        let mut response = (
            status,
            Json(json!({"error": {
                "message": message,
                "type": kind,
                "code": code,
                "model": self.model,
                "resume_at_ms": resume_at,
                "handoff_required": true,
            }})),
        )
            .into_response();
        if let Some(until) = resume_at {
            let seconds = until.saturating_sub(now_ms_i64()).saturating_add(999) / 1000;
            if let Ok(value) = HeaderValue::from_str(&seconds.max(1).to_string()) {
                response.headers_mut().insert("Retry-After", value);
            }
        }
        response
    }
}

pub(super) fn account_blocked(
    cfg: &ProxyConfig,
    edition: Edition,
    uid: &str,
    model: &str,
) -> Option<BudgetBlock> {
    let rule = cfg
        .endpoint(edition)
        .model_budgets
        .iter()
        .find(|rule| rule.model == model)?;
    let (resume_at, unavailable) =
        match model_budget::decision(edition, uid, model, rule, now_ms_i64()) {
            Ok(None) => return None,
            Ok(Some(until)) => (until, false),
            Err(_) => (now_ms_i64(), true),
        };
    Some(BudgetBlock {
        model: model.to_string(),
        kind: if unavailable {
            BlockKind::Unavailable
        } else {
            BlockKind::Paused {
                pause_percent: rule.pause_percent,
                resume_at,
            }
        },
    })
}

pub(super) fn paused(
    cfg: &ProxyConfig,
    edition: Edition,
    uid: &str,
    model: Option<&str>,
) -> bool {
    model.is_some_and(|model| account_blocked(cfg, edition, uid, model).is_some())
}

fn provider_model_limit(
    pool: &Pool,
    edition: Edition,
    uid: &str,
    model: &str,
) -> Option<i64> {
    let now = std::time::Instant::now();
    let now_ms = now_ms_i64();
    pool.leases.iter().find_map(|slot| {
        let lease = slot.lock().ok()?;
        if lease.edition != edition || lease.uid != uid {
            return None;
        }
        let until = lease.model_cooldowns.get(model)?;
        if *until <= now {
            return None;
        }
        Some(now_ms.saturating_add(until.saturating_duration_since(now).as_millis() as i64))
    })
}

/// Pause an already-bound conversation instead of silently continuing it on
/// another account. An expired binding without an active pause, or a brand-new
/// conversation, may select any eligible account normally. While a pause is
/// active, keep the binding until its reset time plus the rolling sticky TTL.
pub(super) fn session_blocked(
    st: &AppState,
    model: &str,
    session: Option<&str>,
) -> Option<BudgetBlock> {
    let session = session?;
    let sticky_key = format!("{}:{session}", st.edition.key());
    let bound_uid = {
        let sticky = st.pool.sticky.lock().ok()?;
        let (uid, _) = sticky.get(&sticky_key)?;
        uid.clone()
    };
    let block = account_blocked(&st.cfg, st.edition, &bound_uid, model).or_else(|| {
        provider_model_limit(&st.pool, st.edition, &bound_uid, model).map(|resume_at| {
            BudgetBlock {
                model: model.to_string(),
                kind: BlockKind::ProviderLimit {
                    account: bound_uid,
                    resume_at,
                },
            }
        })
    })?;

    // A 30-minute sticky TTL is shorter than most quota windows. Keep the
    // original binding alive at least through the reported reset so recovery
    // cannot silently rotate this conversation to another account on retry.
    let resume_in_ms = block
        .resume_at()
        .map(|until| until.saturating_sub(now_ms_i64()).max(0) as u64)
        .unwrap_or(0);
    let refreshed = std::time::Instant::now()
        + STICKY_TTL
        + std::time::Duration::from_millis(resume_in_ms);
    if let Ok(mut sticky) = st.pool.sticky.lock() {
        if let Some((_, expires)) = sticky.get_mut(&sticky_key) {
            *expires = (*expires).max(refreshed);
        }
    }
    Some(block)
}

/// Only report budget exhaustion when every account in this edition is blocked
/// locally. A merely busy or credit-protected unpaused account must retain its
/// normal capacity error.
pub(super) fn pool_blocked(st: &AppState, model: &str) -> Option<BudgetBlock> {
    let mut found = false;
    let mut first_block = None;
    for slot in &st.pool.leases {
        let lease = slot.lock().ok()?;
        if lease.edition != st.edition {
            continue;
        }
        found = true;
        let Some(block) = account_blocked(&st.cfg, st.edition, &lease.uid, model) else {
            return None;
        };
        if first_block.is_none() {
            first_block = Some(block);
        }
    }
    if found {
        first_block
    } else {
        None
    }
}

pub(super) fn record(meta: &UsageMeta, usage: Option<&Value>) {
    if let Err(error) =
        model_budget::record_usage(meta.edition, &meta.uid, &meta.model, usage, now_ms_i64())
    {
        eprintln!("[模型预算] 用量尚未持久化，后续预算模型请求将保护性暂停: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_rules_only_accept_exact_cloud_model_ids() {
        let mut endpoint = Endpoint::default();
        for invalid in ["workbuddy-auto", "ollama/qwen", "fast"] {
            endpoint.model_budgets = vec![model_budget::ModelBudgetRule {
                model: invalid.to_string(),
                limit_tokens: 1_000,
                window_hours: 24,
                warn_percent: 80,
                pause_percent: 95,
            }];
            if invalid == "fast" {
                endpoint
                    .aliases
                    .insert("fast".to_string(), "deepseek-v4.1-flash".to_string());
            }
            assert!(validate(&mut endpoint).is_err(), "{invalid} must be rejected");
        }

        endpoint.model_budgets[0].model = "deepseek-v4.1-flash".to_string();
        assert!(validate(&mut endpoint).is_ok());
    }

    #[test]
    fn provider_cooldown_is_scoped_to_account_edition_and_model() {
        let pool = Arc::new(Pool::new(vec![
            ("uid-1".to_string(), Edition::Domestic),
            ("uid-1".to_string(), Edition::International),
        ]));
        pool.mark_model_failed_until(
            "uid-1",
            Edition::Domestic,
            "model-a",
            now_ms_i64() + 60_000,
        );

        assert!(provider_model_limit(
            &pool,
            Edition::Domestic,
            "uid-1",
            "model-a"
        )
        .is_some());
        assert!(provider_model_limit(
            &pool,
            Edition::Domestic,
            "uid-1",
            "model-b"
        )
        .is_none());
        assert!(provider_model_limit(
            &pool,
            Edition::International,
            "uid-1",
            "model-a"
        )
        .is_none());
    }

    #[test]
    fn expired_sticky_binding_still_blocks_and_stays_attached_through_resume() {
        let edition = Edition::Domestic;
        let pool = Arc::new(Pool::new(vec![
            ("uid-1".to_string(), edition),
            ("uid-2".to_string(), edition),
        ]));
        let until_ms = now_ms_i64() + 2 * 60 * 60 * 1000;
        pool.mark_model_failed_until("uid-1", edition, "model-a", until_ms);

        let session = "bound-conversation";
        let sticky_key = format!("{}:{session}", edition.key());
        pool.sticky.lock().unwrap().insert(
            sticky_key.clone(),
            ("uid-1".to_string(), Instant::now() - Duration::from_secs(60)),
        );
        let st = AppState {
            cfg: Arc::new(ProxyConfig::default()),
            pool: pool.clone(),
            edition,
            endpoint: Arc::new(Endpoint::default()),
        };

        let block = session_blocked(&st, "model-a", Some(session))
            .expect("a paused binding must not be skipped just because its TTL elapsed");
        assert!(matches!(
            block.kind,
            BlockKind::ProviderLimit { ref account, .. } if account == "uid-1"
        ));

        let expires = pool.sticky.lock().unwrap()[&sticky_key].1;
        assert!(expires >= Instant::now() + STICKY_TTL + Duration::from_secs(110 * 60));
        assert!(session_blocked(&st, "model-a", Some(session)).is_some());
        assert_eq!(
            pool.sticky.lock().unwrap()[&sticky_key].0.as_str(),
            "uid-1"
        );
    }

    #[tokio::test]
    async fn local_pause_response_requires_handoff_without_changing_account() {
        let response = BudgetBlock {
            model: "model-a".to_string(),
            kind: BlockKind::Paused {
                pause_percent: 95,
                resume_at: now_ms_i64() + 60_000,
            },
        }
        .response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().contains_key("Retry-After"));
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["code"], "model_budget_paused");
        assert_eq!(body["error"]["handoff_required"], true);
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("不会自动迁移"));
    }

    #[tokio::test]
    async fn provider_limit_response_pauses_the_bound_session() {
        let response = BudgetBlock {
            model: "model-a".to_string(),
            kind: BlockKind::ProviderLimit {
                account: "uid-1".to_string(),
                resume_at: now_ms_i64() + 60_000,
            },
        }
        .response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["code"], "model_quota_exhausted");
        assert_eq!(body["error"]["handoff_required"], true);
    }
}
