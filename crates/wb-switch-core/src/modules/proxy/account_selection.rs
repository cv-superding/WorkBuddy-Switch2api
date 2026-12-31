use super::{
    edition_of, load_accounts, now_ms_i64, proxy_ineligible_reason, refresh_account_token, Arc,
    Duration, Edition, LeaseGuard, Pool, ProxyConfig, Value, REFRESH_MARGIN_MS,
};

fn access_token_expired(account: &Value, now_ms: i64) -> bool {
    account
        .get("expiresAt")
        .and_then(Value::as_i64)
        .is_some_and(|expires| expires > 0 && expires <= now_ms)
}

/// Pick a current account record, skipping stale pool entries within this request.
/// A request-local exclusion list bounds retries without extending upstream cooldowns.
fn pick_usable_account(
    pool: &Arc<Pool>,
    cfg: &ProxyConfig,
    want: Option<Edition>,
    model: Option<&str>,
    session: Option<&str>,
    active_uid: Option<&str>,
    priority: Option<&[String]>,
    skipped: &[(String, Edition)],
    accounts: &[Value],
) -> Option<(Value, LeaseGuard)> {
    let floor = want
        .map(|edition| cfg.endpoint(edition).min_credits)
        .unwrap_or(0.0);
    let mut skipped = skipped.to_vec();
    for _ in 0..pool.leases.len() {
        let mut guard =
            pool.pick_excluding(want, model, session, floor, active_uid, priority, &skipped);
        if guard.is_none() {
            if let Some(active) = active_uid {
                if std::env::var_os("WB_SWITCH_RESERVE_ACTIVE_ACCOUNT").is_some() {
                    eprintln!("[反代] 没有备用账号，已保留客户端当前账号 uid={active}（WB_SWITCH_RESERVE_ACTIVE_ACCOUNT）");
                    return None;
                }
                guard = pool.pick_excluding(want, model, session, floor, None, priority, &skipped);
                if guard.is_some() {
                    eprintln!("[反代] 无备用号，使用客户端当前账号 uid={active}（只读 access token，不刷新）");
                }
            }
        }
        let guard = guard?;
        let uid = guard.uid();
        let edition = guard.edition();
        if super::budget_guard::paused(cfg, edition, uid, model) {
            skipped.push((uid.to_string(), edition));
            continue;
        }
        if let Some(account) = accounts.iter().find(|account| {
            account.get("uid").and_then(Value::as_str) == Some(uid)
                && edition_of(account) == edition
                && proxy_ineligible_reason(edition, account, &cfg.endpoint(edition).accounts)
                    .is_none()
        }) {
            return Some((account.clone(), guard));
        }
        skipped.push((uid.to_string(), edition));
        // Dropping the rejected guard returns its concurrency slot before the next pick.
    }
    None
}

/// Acquire a usable account and its concurrency slot, refreshing only when needed.
/// A stale entry or failed refresh must not hide other healthy accounts in the pool.
pub(super) async fn take_account(
    pool: &Arc<Pool>,
    cfg: &ProxyConfig,
    want: Option<Edition>,
    model: Option<&str>,
    session: Option<&str>,
) -> Option<(Value, LeaseGuard)> {
    take_account_excluding(pool, cfg, want, model, session, &[]).await
}

pub(super) async fn take_account_excluding(
    pool: &Arc<Pool>,
    cfg: &ProxyConfig,
    want: Option<Edition>,
    model: Option<&str>,
    session: Option<&str>,
    skipped: &[(String, Edition)],
) -> Option<(Value, LeaseGuard)> {
    // Preserve active-client avoidance and the existing explicit strict-reservation option.
    let active_uid = want.and_then(crate::modules::auth_file::active_client_uid_for);
    let priority = want.and_then(|edition| {
        crate::modules::expiry_priority::priority_order_for_config(edition, cfg)
    });
    let mut skipped = skipped.to_vec();
    for _ in 0..pool.leases.len() {
        let (mut account, guard) = pick_usable_account(
            pool,
            cfg,
            want,
            model,
            session,
            active_uid.as_deref(),
            priority.as_deref(),
            &skipped,
            &load_accounts(),
        )?;
        let uid = guard.uid();
        let edition = guard.edition();
        let expires = account
            .get("expiresAt")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if expires.saturating_sub(now_ms_i64()) < REFRESH_MARGIN_MS {
            match tokio::time::timeout(
                Duration::from_secs(30),
                refresh_account_token(account.clone()),
            )
            .await
            {
                Ok(refreshed) => {
                    if proxy_ineligible_reason(edition, &refreshed, &cfg.endpoint(edition).accounts)
                        .is_some()
                    {
                        pool.mark_failed(uid, edition);
                        skipped.push((uid.to_string(), edition));
                        continue;
                    }
                    // A failed refresh may return the unchanged account. Skip an explicitly
                    // expired token for this request without creating an upstream cooldown.
                    if access_token_expired(&refreshed, now_ms_i64()) {
                        skipped.push((uid.to_string(), edition));
                        continue;
                    }
                    account = refreshed;
                }
                Err(_) => {
                    eprintln!("[反代] 刷新超时 uid={uid}");
                    pool.mark_failed(uid, edition);
                    skipped.push((uid.to_string(), edition));
                    continue;
                }
            }
        }
        // Refresh persists through the account transaction. Do not write this snapshot back.
        return Some((account, guard));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    fn account(uid: &str) -> Value {
        json!({
            "uid": uid,
            "edition": "international",
            "access_token": "test-only-token",
        })
    }

    #[test]
    fn refresh_result_with_known_expired_token_is_rejected() {
        let now = 1_000_000_i64;
        assert!(access_token_expired(&json!({"expiresAt": now - 1}), now));
        assert!(access_token_expired(&json!({"expiresAt": now}), now));
    }

    #[test]
    fn refresh_result_with_future_expiry_is_usable() {
        let now = 1_000_000_i64;
        assert!(!access_token_expired(
            &json!({"expiresAt": now + REFRESH_MARGIN_MS + 1}),
            now,
        ));
    }

    #[test]
    fn refresh_result_with_unknown_expiry_remains_compatible() {
        let now = 1_000_000_i64;
        for value in [
            json!({}),
            json!({"expiresAt": null}),
            json!({"expiresAt": 0}),
            json!({"expiresAt": -1}),
            json!({"expiresAt": "unknown"}),
        ] {
            assert!(!access_token_expired(&value, now), "{value}");
        }
    }

    #[test]
    fn refresh_result_with_near_expiry_token_is_still_usable() {
        let now = 1_000_000_i64;
        assert!(!access_token_expired(&json!({"expiresAt": now + 1}), now));
    }

    fn pool() -> Arc<Pool> {
        Arc::new(Pool::new(vec![
            ("stale".into(), Edition::International),
            ("healthy".into(), Edition::International),
        ]))
    }

    fn assert_healthy_after_stale(accounts: &[Value], cfg: &ProxyConfig) {
        let pool = pool();
        // Expiry priority previously selected the stale entry on every request.
        let priority = vec!["stale".into(), "healthy".into()];
        let (account, guard) = pick_usable_account(
            &pool,
            cfg,
            Some(Edition::International),
            None,
            Some("session"),
            None,
            Some(&priority),
            &[],
            accounts,
        )
        .expect("a stale entry must not hide a healthy account");
        assert_eq!(account["uid"], "healthy");
        assert_eq!(guard.uid(), "healthy");
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 1);
        let stale = pool.leases[0].lock().unwrap();
        assert!(
            stale.failed_at.is_none(),
            "local filtering must not extend upstream cooldowns"
        );
        assert_eq!(stale.inflight, 0);
        drop(stale);
        drop(guard);
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn missing_account_does_not_cause_false_pool_exhaustion() {
        assert_healthy_after_stale(&[account("healthy")], &ProxyConfig::default());
    }

    #[test]
    fn relogin_account_does_not_hide_healthy_account() {
        let mut stale = account("stale");
        stale["needs_relogin"] = json!(true);
        assert_healthy_after_stale(&[stale, account("healthy")], &ProxyConfig::default());
    }

    #[test]
    fn encrypted_account_does_not_hide_healthy_account() {
        let mut stale = account("stale");
        stale["access_token"] = json!({"$wbEncrypted": 1, "envelope": "test-only"});
        assert_healthy_after_stale(&[stale, account("healthy")], &ProxyConfig::default());
    }

    #[test]
    fn changed_edition_does_not_hide_healthy_account() {
        let mut stale = account("stale");
        stale["edition"] = json!("domestic");
        assert_healthy_after_stale(&[stale, account("healthy")], &ProxyConfig::default());
    }

    #[test]
    fn selection_rechecks_the_endpoint_allowlist() {
        let mut cfg = ProxyConfig::default();
        cfg.international.accounts = vec!["healthy".into()];
        assert_healthy_after_stale(&[account("stale"), account("healthy")], &cfg);
    }

    #[test]
    fn all_stale_accounts_release_every_slot() {
        let pool = pool();
        let mut stale = account("stale");
        stale["needs_relogin"] = json!(true);
        assert!(pick_usable_account(
            &pool,
            &ProxyConfig::default(),
            Some(Edition::International),
            None,
            None,
            None,
            None,
            &[],
            &[stale],
        )
        .is_none());
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
        assert!(pool
            .leases
            .iter()
            .all(|slot| slot.lock().unwrap().inflight == 0));
    }

    #[test]
    fn valid_spare_is_preferred_to_active_client_account() {
        let pool = Arc::new(Pool::new(vec![
            ("active".into(), Edition::International),
            ("healthy".into(), Edition::International),
        ]));
        let (_, guard) = pick_usable_account(
            &pool,
            &ProxyConfig::default(),
            Some(Edition::International),
            None,
            None,
            Some("active"),
            None,
            &[],
            &[account("active"), account("healthy")],
        )
        .expect("a valid spare should be selected");
        assert_eq!(guard.uid(), "healthy");
        drop(guard);
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn request_exclusions_override_sticky_selection_without_cooling_the_account() {
        let pool = pool();
        let first = pool
            .pick_excluding(
                Some(Edition::International),
                None,
                Some("existing-session"),
                0.0,
                None,
                Some(&["stale".to_string()]),
                &[],
            )
            .unwrap();
        assert_eq!(first.uid(), "stale");
        drop(first);
        let (_, guard) = pick_usable_account(
            &pool,
            &ProxyConfig::default(),
            Some(Edition::International),
            None,
            Some("existing-session"),
            None,
            None,
            &[("stale".to_string(), Edition::International)],
            &[account("stale"), account("healthy")],
        )
        .expect("an already tried account must be skipped even when sticky");
        assert_eq!(guard.uid(), "healthy");
        drop(guard);
        let stale = pool.leases[0].lock().unwrap();
        assert!(stale.failed_at.is_none());
        assert_eq!(stale.inflight, 0);
        drop(stale);
        assert_eq!(pool.inflight_total.load(Ordering::Relaxed), 0);
    }
}
