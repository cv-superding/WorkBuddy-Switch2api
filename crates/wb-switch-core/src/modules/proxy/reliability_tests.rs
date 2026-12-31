use super::*;

fn usage_meta(edition: Edition) -> UsageMeta {
    UsageMeta {
        uid: "issue34-stream-fixture".into(),
        nickname: "fixture".into(),
        model: "fixture-model".into(),
        stream: true,
        edition,
    }
}

const COMPLETE_STREAM: &[u8] =
    br#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}

data: {"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":1}}

data: [DONE]

"#;

#[test]
fn non_stream_aggregate_failure_records_unknown_budget_usage() {
    let meta = usage_meta(Edition::Domestic);
    let failure: Result<Value, String> = Err("upstream body was truncated".into());
    let mut recorded = Vec::new();
    record_aggregate_budget(&meta, &failure, |_, usage| {
        recorded.push(usage.is_none());
    });
    assert_eq!(recorded, vec![true]);

    let success: Result<Value, String> =
        Ok(json!({"usage":{"prompt_tokens":2,"completion_tokens":1}}));
    let mut recorded_tokens = Vec::new();
    record_aggregate_budget(&meta, &success, |_, usage| {
        recorded_tokens.push(
            usage
                .and_then(|value| value.get("prompt_tokens"))
                .and_then(Value::as_u64),
        );
    });
    assert_eq!(recorded_tokens, vec![Some(2)]);
}

#[tokio::test]
async fn completed_stream_releases_lease_without_waiting_for_connection_close() {
    for edition in [Edition::Domestic, Edition::International] {
        let pool = Arc::new(Pool::new(vec![("fixture-account".into(), edition)]));
        let lease = pool.pick(Some(edition), None, None, 0.0).unwrap();
        let upstream = futures::stream::iter([Ok::<_, reqwest::Error>(bytes::Bytes::from_static(
            COMPLETE_STREAM,
        ))])
        .chain(futures::stream::pending());
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut task = tokio::spawn(async move {
            sse_pump(upstream, tx, usage_meta(edition)).await;
            drop(lease);
        });
        let result = tokio::time::timeout(Duration::from_secs(1), &mut task).await;
        if result.is_err() {
            task.abort();
            let _ = task.await;
        }
        assert!(
            result.is_ok(),
            "[DONE] must release the lease even if the upstream stays open"
        );
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
        let mut output = Vec::new();
        while let Some(chunk) = rx.recv().await {
            output.extend_from_slice(&chunk.unwrap());
        }
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("ok"));
        assert!(output.contains("prompt_tokens"));
        assert_eq!(output.matches("data: [DONE]").count(), 1);
    }
}

#[tokio::test]
async fn cancelled_stream_releases_all_account_slots_without_an_upstream_chunk() {
    for edition in [Edition::Domestic, Edition::International] {
        let pool = Arc::new(Pool::new(vec![("fixture-account".into(), edition)]));
        let capacity = match edition {
            Edition::Domestic => MAX_INFLIGHT_DOMESTIC,
            Edition::International => MAX_INFLIGHT_INTERNATIONAL,
        };
        let mut requests = Vec::new();
        for _ in 0..capacity {
            let lease = pool.pick(Some(edition), None, None, 0.0).unwrap();
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let (started, ready) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                started.send(()).unwrap();
                sse_pump(futures::stream::pending(), tx, usage_meta(edition)).await;
                drop(lease);
            });
            ready.await.unwrap();
            requests.push((task, rx));
        }
        assert!(pool.pick(Some(edition), None, None, 0.0).is_none());
        let mut released = true;
        for (mut task, rx) in requests {
            drop(rx);
            let result = tokio::time::timeout(Duration::from_secs(1), &mut task).await;
            if result.is_err() {
                released = false;
                task.abort();
                let _ = task.await;
            }
        }
        assert!(
            released,
            "client cancellation must release every occupied slot"
        );
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
        assert!(pool.pick(Some(edition), None, None, 0.0).is_some());
    }
}

#[tokio::test]
async fn aggregate_completes_at_done_without_waiting_for_connection_close() {
    let upstream = futures::stream::iter([Ok::<_, reqwest::Error>(bytes::Bytes::from_static(
        COMPLETE_STREAM,
    ))])
    .chain(futures::stream::pending());
    let result = tokio::time::timeout(Duration::from_secs(1), aggregate(upstream, "fixture-model"))
        .await
        .expect("[DONE] must complete a non-streaming response")
        .unwrap();
    assert_eq!(result["choices"][0]["message"]["content"], "ok");
    assert_eq!(result["usage"]["prompt_tokens"], 2);
}

#[test]
fn structured_user_messages_have_distinct_sticky_sessions() {
    let request = |prompt: &str| {
        json!({"messages": [
            {"role":"system", "content":"shared system"},
            {"role":"user", "content":[{"type":"text", "text":prompt}]},
        ]})
    };
    let first = request("first conversation");
    let second = request("second conversation");
    assert_ne!(session_key(&first), session_key(&second));
    let mut continuation = first.clone();
    continuation["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user", "content":"next turn"}));
    assert_eq!(session_key(&first), session_key(&continuation));
}

#[test]
fn account_retry_skips_failed_sticky_accounts_without_freezing_other_requests() {
    let edition = Edition::International;
    let pool = Arc::new(Pool::new(vec![
        ("first".into(), edition),
        ("second".into(), edition),
    ]));
    let first = pool
        .pick(Some(edition), Some("model"), Some("session"), 0.0)
        .unwrap();
    let failed = first.uid().to_string();
    pool.record_upstream_failure(
        &failed,
        edition,
        "model",
        StatusCode::BAD_GATEWAY,
        "temporary failure",
        &UpstreamError::parse("temporary failure"),
    );
    drop(first);
    let skipped = [(failed.clone(), edition)];
    let next = pool
        .pick_excluding(
            Some(edition),
            Some("model"),
            Some("session"),
            0.0,
            None,
            None,
            &skipped,
        )
        .unwrap();
    assert_ne!(next.uid(), failed);
    assert!(pool
        .leases
        .iter()
        .all(|slot| slot.lock().unwrap().open_until.is_none()));
    drop(next);
    assert!(pool
        .pick_excluding(Some(edition), None, None, 0.0, Some("second"), None, &[])
        .is_some());
}

#[test]
fn model_limit_is_recorded_before_retry_and_preserves_other_models() {
    let edition = Edition::International;
    let pool = Arc::new(Pool::new(vec![
        ("first".into(), edition),
        ("second".into(), edition),
    ]));
    let until = now_ms_i64() + 3_600_000;
    let reset = FixedOffset::east_opt(8 * 3600)
        .unwrap()
        .timestamp_millis_opt(until)
        .unwrap()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let text =
        json!({"code":60004,"msg":format!("Frequency limit resets at {reset} UTC+8")}).to_string();
    assert!(pool
        .record_upstream_failure(
            "first",
            edition,
            "limited",
            StatusCode::TOO_MANY_REQUESTS,
            &text,
            &UpstreamError::parse(&text)
        )
        .is_some());
    let slot = pool.leases[0].lock().unwrap();
    assert!(!lease_usable(&slot, Some(edition), Some("limited")));
    assert!(lease_usable(&slot, Some(edition), Some("another-model")));
    assert!(slot.rate_until.is_none());
    assert!(slot.failed_at.is_none());
}

#[test]
fn ordinary_request_errors_do_not_freeze_accounts_but_auth_failures_do() {
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::NOT_FOUND,
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
    ] {
        let edition = Edition::Domestic;
        let pool = Pool::new(vec![("account".into(), edition)]);
        let text =
            json!({"error":{"code":"invalid_request","message":"fixture error"}}).to_string();
        pool.record_upstream_failure(
            "account",
            edition,
            "model",
            status,
            &text,
            &UpstreamError::parse(&text),
        );
        let slot = pool.leases[0].lock().unwrap();
        let auth_failure = matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
        assert_eq!(
            lease_usable(&slot, Some(edition), Some("model")),
            !auth_failure,
            "{status}"
        );
    }
}

#[test]
fn ordinary_rate_limit_is_recorded_even_when_retry_is_disabled_or_exhausted() {
    for attempts in [0, MAX_ACCOUNT_RETRY] {
        let edition = Edition::Domestic;
        let pool = Pool::new(vec![("account".into(), edition)]);
        let text =
            json!({"error":{"message":"rate limited"},"retry_policy":{"retry":false}}).to_string();
        let failure = UpstreamError::parse(&text);
        assert!(!should_retry_account_error(
            StatusCode::TOO_MANY_REQUESTS,
            true,
            false,
            attempts
        ));
        pool.record_upstream_failure(
            "account",
            edition,
            "model",
            StatusCode::TOO_MANY_REQUESTS,
            &text,
            &failure,
        );
        let slot = pool.leases[0].lock().unwrap();
        assert!(slot.rate_until.is_some());
        assert!(!lease_usable(&slot, Some(edition), Some("model")));
    }
}

#[test]
fn expired_model_reset_still_applies_rate_limit_backoff() {
    let edition = Edition::International;
    let pool = Pool::new(vec![("account".into(), edition)]);
    let text = json!({"code":60004,"message":"reset 2000-01-01 00:00:00"}).to_string();
    assert!(pool
        .record_upstream_failure(
            "account",
            edition,
            "model",
            StatusCode::TOO_MANY_REQUESTS,
            &text,
            &UpstreamError::parse(&text)
        )
        .is_none());
    let slot = pool.leases[0].lock().unwrap();
    assert!(slot.rate_until.is_some());
    assert!(slot
        .model_cooldowns
        .get("model")
        .is_some_and(|until| *until > Instant::now()));
    assert!(!lease_usable(&slot, Some(edition), Some("model")));
}

#[test]
fn channel_rejections_and_model_transient_errors_do_not_freeze_accounts() {
    for code in [11128, 11133, 11134, 14003] {
        for status in [StatusCode::TOO_MANY_REQUESTS, StatusCode::BAD_GATEWAY] {
            let edition = Edition::Domestic;
            let pool = Pool::new(vec![("account".into(), edition)]);
            let text = json!({"code":code,"msg":"fixture rejection"}).to_string();
            pool.record_upstream_failure(
                "account",
                edition,
                "model",
                status,
                &text,
                &UpstreamError::parse(&text),
            );
            let slot = pool.leases[0].lock().unwrap();
            assert!(
                lease_usable(&slot, Some(edition), Some("model")),
                "{code}, {status}"
            );
            assert_eq!(slot.consecutive_5xx, 0);
        }
    }
}

#[test]
fn acquiring_account_slots_cannot_exceed_the_global_pool_limit() {
    let edition = Edition::Domestic;
    let entries = (0..MAX_INFLIGHT_POOL + 1)
        .map(|n| (format!("account-{n}"), edition))
        .collect();
    let pool = Pool::new(entries);
    for n in 0..MAX_INFLIGHT_POOL {
        assert!(pool.try_acquire(&format!("account-{n}"), edition, Some(edition), None));
    }
    assert!(!pool.try_acquire(
        &format!("account-{MAX_INFLIGHT_POOL}"),
        edition,
        Some(edition),
        None
    ));
    for n in 0..MAX_INFLIGHT_POOL {
        pool.release(&format!("account-{n}"), edition);
    }
    assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
}
