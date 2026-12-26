//! issue #22 A 类端到端回归：切号不能把客户端 `$wbEncrypted` 信封回灌到账号库顶层。
//!
//! 这里走真实的 `switch_account_in_edition`（仅 `restart=false`，不关/不启动客户端），
//! 用 `WB_SWITCH_HOME_OVERRIDE` 把账号库与认证文件隔离到临时目录。场景：
//! - 账号 A/B 均为 OAuth 明文；
//! - 客户端每次刷新后把当前账号的 token 写成信封；
//! - 多轮切换 + 一次从认证文件采集；
//! - 断言 A/B 顶层始终是明文，信封只存在于 `desktop_credentials`。
//! - 桌面采集保留同一 API 凭据的拒绝状态，重新授权仅清除对应账号的旧状态。
//!
//! 若本机 WorkBuddy 正在运行，`switch` 会按设计拒绝执行；此时跳过而不是误报失败。

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

use wb_switch_core::modules::account;
use wb_switch_core::modules::auth_file;
use wb_switch_core::modules::client_ctl;
use wb_switch_core::modules::edition::Edition;
use wb_switch_core::modules::process;
use wb_switch_core::modules::switch;

const A_ID: &str = "issue22-account-a";
const A_UID: &str = "issue22-user-a";
const B_ID: &str = "issue22-account-b";
const B_UID: &str = "issue22-user-b";

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn plain_account(id: &str, uid: &str, nickname: &str, now: i64, expires_at: i64) -> Value {
    json!({
        "id": id,
        "uid": uid,
        "edition": "domestic",
        "nickname": nickname,
        "access_token": format!("oauth-plain-access-{uid}"),
        "refresh_token": format!("oauth-plain-refresh-{uid}"),
        "token_type": "Bearer",
        "domain": "www.codebuddy.cn",
        "expiresAt": expires_at,
        "refreshExpiresAt": now + 28 * 86_400_000,
        "refreshedAt": now - 3_600_000,
        "credentials_encrypted": false,
    })
}

fn client_auth(uid: &str, nickname: &str, generation: i64, now: i64) -> Value {
    json!({
        "account": {"uid": uid, "nickname": nickname},
        "auth": {
            "accessToken": {
                "$wbEncrypted": 1,
                "envelope": format!("synthetic-client-access-{uid}-{generation}")
            },
            "refreshToken": {
                "$wbEncrypted": 1,
                "envelope": format!("synthetic-client-refresh-{uid}-{generation}")
            },
            "tokenType": "Bearer",
            "domain": "www.codebuddy.cn",
            "expiresAt": now + 3_600_000 + generation * 1000,
            "refreshExpiresAt": now + 28 * 86_400_000,
            "lastRefreshTime": now - 1000 + generation * 1000,
        },
    })
}

fn find_by_uid<'a>(accounts: &'a [Value], uid: &str) -> &'a Value {
    accounts
        .iter()
        .find(|account| account.get("uid").and_then(Value::as_str) == Some(uid))
        .unwrap_or_else(|| panic!("account {uid} disappeared from the store"))
}

fn assert_plaintext(account: &Value, label: &str) {
    assert!(
        account.get("access_token").is_some_and(Value::is_string),
        "{label}: access_token must remain plaintext, got {:?}",
        account.get("access_token")
    );
    assert!(
        account.get("refresh_token").is_some_and(Value::is_string),
        "{label}: refresh_token must remain plaintext, got {:?}",
        account.get("refresh_token")
    );
    assert_eq!(
        account.get("credentials_encrypted"),
        Some(&json!(false)),
        "{label}: credentials_encrypted must stay false"
    );
}

fn assert_snapshot_bound_to_api_pair(account: &Value, label: &str) {
    let snapshot = account
        .get("desktop_credentials")
        .unwrap_or_else(|| panic!("{label}: missing desktop snapshot"));
    let envelope = snapshot.get("access_token").expect("snapshot access token");
    assert!(
        envelope.get("$wbEncrypted").is_some(),
        "{label}: desktop snapshot must keep the opaque envelope"
    );
    assert_eq!(
        snapshot.get("api_access_token"),
        account.get("access_token"),
        "{label}: snapshot must be bound to the current API access token"
    );
    assert_eq!(
        snapshot.get("api_refresh_token"),
        account.get("refresh_token"),
        "{label}: snapshot must be bound to the current API refresh token"
    );
}

fn sandbox_home() -> PathBuf {
    std::env::temp_dir().join(format!("wb-switch-issue22-{}", uuid::Uuid::new_v4()))
}

#[test]
fn switching_out_never_overwrites_api_plaintext_with_client_envelope() {
    if process::is_workbuddy_running() || client_ctl::is_running(Edition::Domestic) {
        // CI 里必须真的跑到这条端到端回归；被运行检测挡住就直接失败，不能静默变成 ok。
        assert!(
            std::env::var("WB_SWITCH_REQUIRE_SWITCH_REGRESSION").as_deref() != Ok("1"),
            "WorkBuddy is running, so the switch regression cannot execute; \
             stop the client locally or unset WB_SWITCH_REQUIRE_SWITCH_REGRESSION"
        );
        eprintln!(
            "skipping issue #22 switch regression: WorkBuddy is running, \
             switch refuses to modify its auth file"
        );
        return;
    }

    let home = sandbox_home();
    fs::create_dir_all(&home).unwrap();
    std::env::set_var("WB_SWITCH_HOME_OVERRIDE", &home);

    let now = chrono::Utc::now().timestamp_millis();
    let store = home.join(".wb-switch").join("accounts.json");
    let auth_path = home
        .join(".workbuddy")
        .join("auth")
        .join("workbuddy-desktop.info");

    write_json(
        &store,
        &json!([
            plain_account(A_ID, A_UID, "Account A", now, now - 60_000),
            plain_account(B_ID, B_UID, "Account B", now, now + 3_600_000),
        ]),
    );
    write_json(&auth_path, &client_auth(A_UID, "Account A", 0, now));

    // 真实切号路径：restart=false 只跳过关闭/启动客户端，回灌与落盘完全一致。
    let mut generation = 0;
    for (target_id, target_uid, target_name) in [
        (B_ID, B_UID, "Account B"),
        (A_ID, A_UID, "Account A"),
        (B_ID, B_UID, "Account B"),
    ] {
        let active_uid =
            auth_file::active_client_uid_for(Edition::Domestic).expect("active client uid");
        let active_name = if active_uid == A_UID { "Account A" } else { "Account B" };
        generation += 1;
        // 切出前，客户端已经在当前账号上把凭据刷新成新一代信封。
        write_json(
            &auth_path,
            &client_auth(&active_uid, active_name, generation, now),
        );

        let result = switch::switch_account_in_edition(
            None,
            target_id,
            false,
            false,
            &[],
            Edition::Domestic,
        );
        assert!(result.is_ok(), "switch to {target_name} failed: {result:?}");
        assert_eq!(
            auth_file::active_client_uid_for(Edition::Domestic).as_deref(),
            Some(target_uid),
            "auth file must point at the selected target"
        );

        let accounts = account::load_accounts();
        let a = find_by_uid(&accounts, A_UID);
        let b = find_by_uid(&accounts, B_UID);
        assert_plaintext(a, "Account A");
        assert_plaintext(b, "Account B");
        assert_eq!(
            account::account_meta(a)["credentialsEncrypted"],
            json!(false),
            "Account A must not be reported as client-encrypted"
        );
        assert_eq!(
            account::account_meta(b)["credentialsEncrypted"],
            json!(false),
            "Account B must not be reported as client-encrypted"
        );
        let switched_out = if target_uid == A_UID { b } else { a };
        assert_snapshot_bound_to_api_pair(switched_out, "switched-out account");
    }

    // 采集路径也不能把信封写回顶层：客户端当前账号再次刷新后从认证文件采集。
    generation += 1;
    write_json(&auth_path, &client_auth(A_UID, "Account A", generation, now));
    let imported = auth_file::import_from_auth_file_for(Edition::Domestic)
        .expect("client auth file should be importable");
    assert!(
        imported["access_token"].get("$wbEncrypted").is_some(),
        "fixture must simulate the client envelope"
    );
    let saved = account::save_collected_account(imported).expect("collection save should succeed");
    assert_plaintext(&saved, "collected Account A");
    let accounts = account::load_accounts();
    let a = find_by_uid(&accounts, A_UID);
    assert_plaintext(a, "stored Account A after collection");
    assert_snapshot_bound_to_api_pair(a, "stored Account A after collection");

    // 模拟 A 的 API 刷新被拒绝，B 收到明确吊销。采集桌面信封不能抹掉任一结论。
    account::update_accounts(|accounts| {
        for row in accounts {
            if row["id"] == A_ID {
                row["refresh_failure"] = json!("api_invalid_grant");
            } else if row["id"] == B_ID {
                row["refresh_failure"] = json!("revoked");
                row["needs_relogin"] = json!(true);
                row["session_revoked"] = json!(true);
            }
        }
        Ok(())
    }).unwrap();
    for (uid, name) in [(A_UID, "Account A"), (B_UID, "Account B")] {
        write_json(&auth_path, &client_auth(uid, name, generation + 1, now));
        let imported = auth_file::import_from_auth_file_for(Edition::Domestic).unwrap();
        let saved = account::save_collected_account(imported).unwrap();
        assert_snapshot_bound_to_api_pair(&saved, name);
        let meta = account::account_meta(&saved);
        assert_eq!(meta["apiRefreshRejected"], uid == A_UID);
        assert_eq!(meta["needsRelogin"], uid == B_UID);
        assert_eq!(meta["sessionRevoked"], uid == B_UID);
        assert_eq!(meta["credentialsEncrypted"], false);
    }

    let mut reauthorized = plain_account(A_ID, A_UID, "Account A", now, now + 3_600_000);
    reauthorized["access_token"] = json!("synthetic-reauthorized-access");
    reauthorized["refresh_token"] = json!("synthetic-reauthorized-refresh");
    account::save_collected_account(reauthorized).unwrap();
    let stored = account::load_accounts();
    let a = find_by_uid(&stored, A_UID);
    assert_eq!(account::account_meta(a)["apiRefreshRejected"], false);
    assert!(a.get("desktop_credentials").is_none());
    assert_eq!(account::account_meta(find_by_uid(&stored, B_UID))["sessionRevoked"], true);

    std::env::remove_var("WB_SWITCH_HOME_OVERRIDE");
    let _ = fs::remove_dir_all(&home);
}
