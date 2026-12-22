//! 官方客户端身份头的公共构件（trace 头族 / 请求 ID）。
//!
//! 口径来自 WorkBuddy 5.13.2 内置 `agent-harness` 的 `injectOtelSpanHeaders`：
//! `traceparent` / `b3` / `X-B3-*` / `X-Trace-ID` 是**每次模型调用**都会带的，
//! 不是可选装饰。反代出站请求缺这一族时，请求形状与官方桌面端不一致。
//!
//! 这里只放无状态的纯函数，chat / refresh / 登录链路共用，避免三处各写一份
//! 之后又漂移。

use base64::Engine;
use std::collections::HashMap;

/// 32 位十六进制 trace id（W3C traceparent 的 trace-id）。
pub fn trace_id() -> String {
    format!("{:032x}", uuid::Uuid::new_v4().as_u128())
}

/// 16 位十六进制 span id。
pub fn span_id() -> String {
    let bytes = uuid::Uuid::new_v4();
    let raw = bytes.as_bytes();
    let mut out = String::with_capacity(16);
    for b in raw.iter().take(8) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 官方 `injectOtelSpanHeaders` 的等价头族。
///
/// - `traceparent: 00-<32hex>-<16hex>-01`
/// - `b3: <32hex>-<16hex>-1`
/// - `X-B3-TraceId / X-B3-SpanId / X-B3-Sampled / X-Trace-ID`
pub fn trace_headers() -> HashMap<String, String> {
    let trace = trace_id();
    let span = span_id();
    let mut h = HashMap::new();
    h.insert("traceparent".into(), format!("00-{trace}-{span}-01"));
    h.insert("b3".into(), format!("{trace}-{span}-1"));
    h.insert("X-B3-TraceId".into(), trace.clone());
    h.insert("X-B3-SpanId".into(), span);
    h.insert("X-B3-Sampled".into(), "1".into());
    h.insert("X-Trace-ID".into(), trace);
    h
}

/// 官方 `runIdentityHeaders()` 里的 `X-Userinfo`。
///
/// 官方把它定义为 base64(`{"uin": <uid>}`)，有企业信息时再补 `owner_uin`。
/// 这里只写确实知道的 `uin`，不猜 `id_source` / `token_source` —— 官方代码里
/// 这两个字段只在对应来源存在时才带上，编造反而会成为新的判据。
pub fn userinfo_header(uid: &str) -> Option<String> {
    if uid.trim().is_empty() {
        return None;
    }
    let raw = serde_json::json!({ "uin": uid }).to_string();
    Some(base64::engine::general_purpose::STANDARD.encode(raw.as_bytes()))
}

/// 官方 Linux 客户端在 `X-Device-Token-Error` 里报的原文。
///
/// 官方 Turing SDK 只编译了 darwin / win32，Linux 上 `requireConfiguredBinding()`
/// 抛 `Turing SDK is only supported on desktop macOS and Windows (current
/// platform: linux)`，再经 `extractErrorCode()` / `sanitizeTuringHeaderValue()`
/// 截成 64 个可见 ASCII 字符。2026-12-22 对官方 WorkBuddy 5.11.8（Ubuntu）
/// 真机抓包，chat 与第一方接口上带的就是这一串。
pub const LINUX_DEVICE_TOKEN_ERROR: &str =
    "Turing SDK is only supported on desktop macOS and Windows (curre";

/// 官方 `client-identity.js` 给第一方请求统一加的三个身份头。
pub fn client_identity_headers(
    platform: crate::modules::edition::ClientPlatform,
) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert(
        "X-Client-Version".into(),
        crate::modules::edition::desktop_version(),
    );
    h.insert("X-Client-Platform".into(), platform.header_value().into());
    // 官方取 `product.applicationName`，国内版是 `WorkBuddy`。
    h.insert("X-Client-Product".into(), "WorkBuddy".into());
    h
}

/// UUIDv7 形态的 id（48 位毫秒时间戳 + 随机位）。
///
/// 官方 agent-harness 的 `acp-connection-id` / 请求 id 都是 v7：同一时段生成的
/// id 前缀相同（抓包里的 `01a299f4…`）。v4 随机 id 在形状上一眼可辨。
pub fn uuid_v7() -> uuid::Uuid {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut bytes = *uuid::Uuid::new_v4().as_bytes();
    let ts = ms.to_be_bytes();
    bytes[..6].copy_from_slice(&ts[2..8]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70; // version 7
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    uuid::Uuid::from_bytes(bytes)
}

/// 32 位十六进制的 v7 id（官方 `X-Request-ID` / `X-Conversation-Message-ID` 的形态）。
pub fn hex_v7() -> String {
    uuid_v7().simple().to_string()
}

/// 官方 Linux CLI（agent-harness 2.176.0）模型请求上的 trace 头族。
///
/// 与 [`trace_headers`] 的区别：每次模型调用是会话 span 的子 span，带
/// `X-B3-ParentSpanId`，`b3` 是四段式 `<trace>-<span>-1-<parent>`。
pub fn trace_headers_with_parent(trace: &str, parent: &str) -> HashMap<String, String> {
    let span = span_id();
    let mut h = HashMap::new();
    h.insert("traceparent".into(), format!("00-{trace}-{span}-01"));
    h.insert("b3".into(), format!("{trace}-{span}-1-{parent}"));
    h.insert("X-B3-TraceId".into(), trace.to_string());
    h.insert("X-B3-ParentSpanId".into(), parent.to_string());
    h.insert("X-B3-SpanId".into(), span);
    h.insert("X-B3-Sampled".into(), "1".into());
    h.insert("X-Trace-ID".into(), trace.to_string());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_device_token_error_matches_official_truncation() {
        let full = "Turing SDK is only supported on desktop macOS and Windows (current platform: linux)";
        let official: String = full.chars().take(64).collect();
        assert_eq!(LINUX_DEVICE_TOKEN_ERROR, official.trim());
        assert_eq!(LINUX_DEVICE_TOKEN_ERROR.len(), 64);
    }

    #[test]
    fn uuid_v7_has_version_variant_and_time_prefix() {
        let a = uuid_v7();
        let b = uuid_v7();
        assert_eq!(a.get_version_num(), 7);
        assert_eq!(a.as_bytes()[8] & 0xc0, 0x80);
        assert_ne!(a, b);
        // 高 48 位是当前毫秒时间戳。
        let mut ts = [0u8; 8];
        ts[2..].copy_from_slice(&a.as_bytes()[..6]);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(now.abs_diff(u64::from_be_bytes(ts)) < 5_000);
        assert_eq!(hex_v7().len(), 32);
    }

    #[test]
    fn parented_trace_headers_follow_b3_four_part_form() {
        let trace = trace_id();
        let parent = span_id();
        let h = trace_headers_with_parent(&trace, &parent);
        let span = &h["X-B3-SpanId"];
        assert_eq!(h["b3"], format!("{trace}-{span}-1-{parent}"));
        assert_eq!(h["traceparent"], format!("00-{trace}-{span}-01"));
        assert_eq!(h["X-B3-ParentSpanId"], parent);
        assert_eq!(h["X-Trace-ID"], trace);
    }
}
