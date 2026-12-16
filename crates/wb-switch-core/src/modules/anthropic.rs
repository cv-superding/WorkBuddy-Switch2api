//! Anthropic Messages API ⇄ OpenAI Chat Completions 的协议转换。
//!
//! 为什么需要：Claude Code 等客户端只会说 Anthropic Messages（`/v1/messages`），
//! 而上游只认 OpenAI 的 chat/completions。这里把两端翻译一下 —— 请求转过去、
//! 响应和 SSE 流转回来，**主链路（鉴权 / 别名 / 版本防火墙 / 选号 / 重试 /
//! 积分保护）仍然复用 chat_completions**，本模块只负责「翻译」。
//!
//! 覆盖范围：
//! - 请求：system（字符串 / 文本块数组）、messages（text / image / tool_use /
//!   tool_result）、tools、tool_choice、max_tokens、temperature、top_p、
//!   stop_sequences → `stop`；
//! - 非流式响应：text + tool_calls → content blocks，stop_reason 映射，usage；
//! - 流式：OpenAI SSE chunk → Anthropic SSE 事件（message_start / content_block_*
//!   / message_delta / message_stop）。

use serde_json::{json, Map, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------- 请求：Anthropic → OpenAI

/// 把一条 Anthropic 的 `content`（字符串或块数组）拆成 OpenAI 的多段内容。
fn map_content_blocks(blocks: &[Value]) -> (String, Vec<Value>, Vec<Value>, Vec<Value>) {
    // 返回：(纯文本拼接, OpenAI 多模态 content parts, assistant tool_calls, tool_result 列表)
    let mut text = String::new();
    let mut parts: Vec<Value> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut tool_results: Vec<Value> = Vec::new();

    for block in blocks {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let t = block.get("text").and_then(Value::as_str).unwrap_or("");
                if !t.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(t);
                    parts.push(json!({ "type": "text", "text": t }));
                }
            }
            "image" => {
                // Anthropic: {"type":"image","source":{"type":"base64","media_type":"image/png","data":"..."}}
                // 或 {"type":"image","source":{"type":"url","url":"https://..."}}
                if let Some(src) = block.get("source") {
                    let url = match src.get("type").and_then(Value::as_str).unwrap_or("") {
                        "base64" => {
                            let mt = src
                                .get("media_type")
                                .and_then(Value::as_str)
                                .unwrap_or("image/png");
                            let data = src.get("data").and_then(Value::as_str).unwrap_or("");
                            if data.is_empty() {
                                None
                            } else {
                                Some(format!("data:{mt};base64,{data}"))
                            }
                        }
                        "url" => src.get("url").and_then(Value::as_str).map(String::from),
                        _ => None,
                    };
                    if let Some(url) = url {
                        parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                }
            }
            "tool_use" => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                let arguments = serde_json::to_string(&input).unwrap_or_else(|_| "{}".into());
                tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments }
                }));
            }
            "tool_result" => {
                let id = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // tool_result.content 可以是字符串，也可以是 text 块数组
                let content = match block.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(arr)) => arr
                        .iter()
                        .filter_map(|b| b.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Some(other) if !other.is_null() => other.to_string(),
                    _ => String::new(),
                };
                tool_results.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": content
                }));
            }
            // thinking / redacted_thinking / document 等：上游无对应语义，忽略。
            _ => {}
        }
    }

    (text, parts, tool_calls, tool_results)
}

/// Anthropic `/v1/messages` 请求体 → OpenAI `/v1/chat/completions` 请求体。
pub fn anthropic_to_openai(body: &Value) -> Value {
    let mut out = Map::new();
    out.insert(
        "model".into(),
        body.get("model").cloned().unwrap_or_else(|| json!("")),
    );

    let mut messages: Vec<Value> = Vec::new();

    // system：字符串或文本块数组
    if let Some(sys) = body.get("system") {
        let text = match sys {
            Value::String(s) => s.clone(),
            Value::Array(arr) => arr
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if !text.is_empty() {
            messages.push(json!({ "role": "system", "content": text }));
        }
    }

    if let Some(arr) = body.get("messages").and_then(Value::as_array) {
        for m in arr {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = m.get("content");
            match content {
                Some(Value::String(s)) => {
                    messages.push(json!({ "role": role, "content": s }));
                }
                Some(Value::Array(blocks)) => {
                    let (text, parts, tool_calls, tool_results) = map_content_blocks(blocks);
                    if !tool_results.is_empty() {
                        // 工具结果在 OpenAI 是独立的 role=tool 消息，必须紧跟在请求前面。
                        messages.extend(tool_results);
                    }
                    if role == "assistant" {
                        if !tool_calls.is_empty() {
                            let mut msg = Map::new();
                            msg.insert("role".into(), json!("assistant"));
                            // OpenAI 里 content 可以为 null；有文本才填
                            msg.insert(
                                "content".into(),
                                if text.is_empty() {
                                    Value::Null
                                } else {
                                    json!(text)
                                },
                            );
                            msg.insert("tool_calls".into(), json!(tool_calls));
                            messages.push(Value::Object(msg));
                        } else if !text.is_empty() {
                            messages.push(json!({ "role": "assistant", "content": text }));
                        }
                    } else {
                        // user：有图片就发多模态 parts，否则纯文本
                        if parts.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("image_url")) {
                            messages.push(json!({ "role": "user", "content": parts }));
                        } else if !text.is_empty() {
                            messages.push(json!({ "role": "user", "content": text }));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out.insert("messages".into(), json!(messages));

    // tools：Anthropic {name, description, input_schema} → OpenAI function 工具
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let name = t.get("name").and_then(Value::as_str)?;
                let params = t
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": t.get("description").and_then(Value::as_str).unwrap_or(""),
                        "parameters": params,
                    }
                }))
            })
            .collect();
        if !converted.is_empty() {
            out.insert("tools".into(), json!(converted));
        }
    }

    // tool_choice：{type:"auto"|"any"|"tool", name?} → "auto" | "required" | {type:function}
    if let Some(tc) = body.get("tool_choice") {
        match tc.get("type").and_then(Value::as_str).unwrap_or("") {
            "auto" => {
                out.insert("tool_choice".into(), json!("auto"));
            }
            "any" => {
                out.insert("tool_choice".into(), json!("required"));
            }
            "none" => {
                out.insert("tool_choice".into(), json!("none"));
            }
            "tool" => {
                if let Some(name) = tc.get("name").and_then(Value::as_str) {
                    out.insert(
                        "tool_choice".into(),
                        json!({ "type": "function", "function": { "name": name } }),
                    );
                }
            }
            _ => {}
        }
    }

    for k in ["max_tokens", "temperature", "top_p"] {
        if let Some(v) = body.get(k) {
            if !v.is_null() {
                out.insert(k.into(), v.clone());
            }
        }
    }
    if let Some(stops) = body.get("stop_sequences").and_then(Value::as_array) {
        if !stops.is_empty() {
            out.insert("stop".into(), json!(stops));
        }
    }
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    out.insert("stream".into(), json!(stream));

    Value::Object(out)
}

// ---------------------------------------------------------------- 响应：OpenAI → Anthropic

fn stop_reason_of(finish: &str) -> &'static str {
    match finish {
        "length" => "max_tokens",
        "tool_calls" | "function_call" => "tool_use",
        _ => "end_turn",
    }
}

fn parse_tool_arguments(raw: &str) -> Value {
    serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({}))
}

/// OpenAI 非流式响应 → Anthropic Message。
pub fn openai_to_anthropic(resp: &Value, model_hint: &str) -> Value {
    let msg = resp
        .pointer("/choices/0/message")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut content: Vec<Value> = Vec::new();

    if let Some(text) = msg.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
        for (i, c) in calls.iter().enumerate() {
            let id = c
                .get("id")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("toolu_{i}"));
            let name = c
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = c
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            content.push(json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": parse_tool_arguments(args),
            }));
        }
    }

    let finish = resp
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("stop");
    let usage = resp.get("usage").cloned().unwrap_or_else(|| json!({}));
    let input_tokens = usage
        .get("prompt_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output_tokens = usage
        .get("completion_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let id = resp
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| "msg_0".to_string());
    let model = resp
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(model_hint);

    json!({
        "id": format!("msg_{id}"),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason_of(finish),
        "stop_sequence": null,
        "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens }
    })
}

// ---------------------------------------------------------------- 流式：OpenAI chunk → Anthropic SSE

fn sse_event(kind: &str, data: &Value) -> String {
    format!("event: {kind}\ndata: {data}\n\n")
}

/// OpenAI 流式 chunk 的转换状态机。
///
/// 事件顺序（Anthropic 客户端按这个解析）：
/// message_start → content_block_start → content_block_delta* → content_block_stop
/// → (下一个块 …) → message_delta → message_stop
///
/// 文本块与工具块共用同一套 `index` 递增；开工具块前若有未关闭的文本块会先关掉，
/// 因为 Anthropic 要求块按顺序开合。
pub struct AnthropicSse {
    model: String,
    started: bool,
    next_index: usize,
    open_text: Option<usize>,
    /// OpenAI tool_call index → (Anthropic block index, 是否已发过 start)
    tool_blocks: HashMap<i64, usize>,
    stop_reason: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    /// 已发过 message_start 的 message id
    msg_id: String,
}

impl AnthropicSse {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            started: false,
            next_index: 0,
            open_text: None,
            tool_blocks: HashMap::new(),
            stop_reason: None,
            input_tokens: 0,
            output_tokens: 0,
            msg_id: "msg_0".to_string(),
        }
    }

    fn ensure_started(&mut self, out: &mut String, chunk: &Value) {
        if self.started {
            return;
        }
        self.started = true;
        if let Some(id) = chunk.get("id").and_then(Value::as_str) {
            self.msg_id = format!("msg_{id}");
        }
        if let Some(m) = chunk.get("model").and_then(Value::as_str) {
            if !m.is_empty() {
                self.model = m.to_string();
            }
        }
        // usage 有时在第一个 chunk 里（prompt_tokens）
        if let Some(u) = chunk.get("usage") {
            if let Some(n) = u.get("prompt_tokens").and_then(Value::as_i64) {
                self.input_tokens = n;
            }
        }
        let start = json!({
            "type": "message_start",
            "message": {
                "id": self.msg_id,
                "type": "message",
                "role": "assistant",
                "model": self.model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": { "input_tokens": self.input_tokens, "output_tokens": 0 }
            }
        });
        out.push_str(&sse_event("message_start", &start));
    }

    fn close_open_text(&mut self, out: &mut String) {
        if let Some(idx) = self.open_text.take() {
            out.push_str(&sse_event(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": idx }),
            ));
        }
    }

    /// 消费一个 OpenAI 流式 chunk，返回要写给客户端的 Anthropic SSE 文本（可能为空）。
    pub fn push(&mut self, chunk: &Value) -> String {
        let mut out = String::new();
        // 没有 choices 的 usage-only 帧也要先保证 message_start 发出（带 input_tokens）
        if !self.started {
            self.ensure_started(&mut out, chunk);
        }
        if let Some(u) = chunk.get("usage") {
            if let Some(n) = u.get("prompt_tokens").and_then(Value::as_i64) {
                self.input_tokens = n;
            }
            if let Some(n) = u.get("completion_tokens").and_then(Value::as_i64) {
                self.output_tokens = n;
            }
        }

        let Some(choice) = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        else {
            return out;
        };

        if let Some(delta) = choice.get("delta") {
            // 文本
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    let idx = match self.open_text {
                        Some(i) => i,
                        None => {
                            let i = self.next_index;
                            self.next_index += 1;
                            self.open_text = Some(i);
                            out.push_str(&sse_event(
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": i,
                                    "content_block": { "type": "text", "text": "" }
                                }),
                            ));
                            i
                        }
                    };
                    out.push_str(&sse_event(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": { "type": "text_delta", "text": text }
                        }),
                    ));
                }
            }
            // 工具调用
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for c in calls {
                    let oi = c.get("index").and_then(Value::as_i64).unwrap_or(0);
                    let block_idx = match self.tool_blocks.get(&oi) {
                        Some(i) => *i,
                        None => {
                            // 开新工具块前，先把打开的文本块关掉
                            self.close_open_text(&mut out);
                            let i = self.next_index;
                            self.next_index += 1;
                            self.tool_blocks.insert(oi, i);
                            let id = c
                                .get("id")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .unwrap_or_else(|| format!("toolu_{oi}"));
                            let name = c
                                .pointer("/function/name")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            out.push_str(&sse_event(
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": i,
                                    "content_block": {
                                        "type": "tool_use", "id": id, "name": name, "input": {}
                                    }
                                }),
                            ));
                            i
                        }
                    };
                    if let Some(args) = c.pointer("/function/arguments").and_then(Value::as_str) {
                        if !args.is_empty() {
                            out.push_str(&sse_event(
                                "content_block_delta",
                                &json!({
                                    "type": "content_block_delta",
                                    "index": block_idx,
                                    "delta": { "type": "input_json_delta", "partial_json": args }
                                }),
                            ));
                        }
                    }
                }
            }
        }

        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop_reason = Some(stop_reason_of(fr).to_string());
        }
        out
    }

    /// 流结束：关块 → message_delta → message_stop。
    pub fn finish(&mut self) -> String {
        let mut out = String::new();
        if !self.started {
            // 一个 chunk 都没收到（极少见）：也要给一份完整的空消息，不然客户端挂住
            self.started = true;
            let start = json!({
                "type": "message_start",
                "message": {
                    "id": self.msg_id, "type": "message", "role": "assistant",
                    "model": self.model, "content": [], "stop_reason": null,
                    "stop_sequence": null, "usage": { "input_tokens": 0, "output_tokens": 0 }
                }
            });
            out.push_str(&sse_event("message_start", &start));
        }
        self.close_open_text(&mut out);
        // 工具块按 index 顺序关闭
        let mut idxs: Vec<usize> = self.tool_blocks.values().copied().collect();
        idxs.sort_unstable();
        for i in idxs {
            out.push_str(&sse_event(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": i }),
            ));
        }
        let reason = self
            .stop_reason
            .clone()
            .unwrap_or_else(|| "end_turn".to_string());
        out.push_str(&sse_event(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": { "stop_reason": reason, "stop_sequence": null },
                "usage": { "output_tokens": self.output_tokens }
            }),
        ));
        out.push_str(&sse_event("message_stop", &json!({ "type": "message_stop" })));
        out
    }
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_system_messages_tools() {
        let body = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 512,
            "system": "You are a helper.",
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": [
                    { "type": "text", "text": "let me check" },
                    { "type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": { "city": "Paris" } }
                ]},
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_1", "content": "sunny" },
                    { "type": "text", "text": "and tomorrow?" }
                ]}
            ],
            "tools": [
                { "name": "get_weather", "description": "weather", "input_schema": { "type": "object", "properties": { "city": { "type": "string" } } } }
            ],
            "tool_choice": { "type": "auto" },
            "stop_sequences": ["STOP"],
            "stream": true
        });
        let o = anthropic_to_openai(&body);
        assert_eq!(o["model"], "claude-sonnet-4-5");
        assert_eq!(o["max_tokens"], 512);
        assert_eq!(o["stop"], json!(["STOP"]));
        assert_eq!(o["stream"], true);
        assert_eq!(o["tool_choice"], "auto");
        let msgs = o["messages"].as_array().unwrap();
        // system + user + assistant(tool_calls) + tool + user
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "You are a helper.");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[2]["content"], "let me check");
        let tc = &msgs[2]["tool_calls"][0];
        assert_eq!(tc["id"], "toolu_1");
        assert_eq!(tc["function"]["name"], "get_weather");
        assert_eq!(
            serde_json::from_str::<Value>(tc["function"]["arguments"].as_str().unwrap()).unwrap(),
            json!({"city": "Paris"})
        );
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["tool_call_id"], "toolu_1");
        assert_eq!(msgs[3]["content"], "sunny");
        assert_eq!(msgs[4]["content"], "and tomorrow?");
        assert_eq!(o["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(o["tools"][0]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn converts_image_and_tool_choice_any() {
        let body = json!({
            "model": "m",
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": "what is this?" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
            ]}],
            "tool_choice": { "type": "any" }
        });
        let o = anthropic_to_openai(&body);
        assert_eq!(o["tool_choice"], "required");
        let parts = o["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAAA");
    }

    #[test]
    fn converts_non_stream_response_text_and_tools() {
        let resp = json!({
            "id": "chatcmpl-1",
            "model": "deepseek-v4.1-flash",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "hello",
                    "tool_calls": [{
                        "id": "call_9", "type": "function",
                        "function": { "name": "get_weather", "arguments": "{\"city\":\"Paris\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 22 }
        });
        let a = openai_to_anthropic(&resp, "fallback");
        assert_eq!(a["type"], "message");
        assert_eq!(a["role"], "assistant");
        assert_eq!(a["stop_reason"], "tool_use");
        assert_eq!(a["usage"]["input_tokens"], 11);
        assert_eq!(a["usage"]["output_tokens"], 22);
        let content = a["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "hello");
        assert_eq!(content[1]["type"], "tool_use");
        assert_eq!(content[1]["name"], "get_weather");
        assert_eq!(content[1]["input"], json!({"city": "Paris"}));
    }

    #[test]
    fn stream_text_and_tool_events() {
        let mut s = AnthropicSse::new("claude-x");
        let mut all = String::new();
        // 文本
        all += &s.push(&json!({"id":"c1","model":"m","choices":[{"delta":{"content":"Hi"}}]}));
        all += &s.push(&json!({"choices":[{"delta":{"content":" there"},"finish_reason":null}]}));
        // 工具
        all += &s.push(&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"get_weather","arguments":"{\"city\":"}}]}}]}));
        all += &s.push(&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Paris\"}"}}]}}]}));
        // 结束
        all += &s.push(&json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));
        all += &s.finish();
        // JSON 对象键的序列化顺序不影响协议，按事件内容而不是字串顺序断言。
        let events: Vec<Value> = all.split("\n\n")
            .filter(|block| !block.is_empty())
            .map(|block| {
                let mut lines = block.lines();
                let event = lines.next().unwrap().strip_prefix("event: ").unwrap();
                let data = lines.next().unwrap().strip_prefix("data: ").unwrap();
                let value: Value = serde_json::from_str(data).unwrap();
                assert_eq!(value["type"], event);
                value
            })
            .collect();
        assert_eq!(events[0]["type"], "message_start");
        assert_eq!(events[0]["message"]["model"], "m");
        let text: Vec<&str> = events.iter()
            .filter(|event| event["delta"]["type"] == "text_delta")
            .map(|event| event["delta"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(text, ["Hi", " there"]);
        let tool = events.iter().find(|event| event["content_block"]["type"] == "tool_use").unwrap();
        assert_eq!(tool["index"], 1);
        assert_eq!(tool["content_block"]["id"], "call_1");
        assert_eq!(tool["content_block"]["name"], "get_weather");
        let arguments: String = events.iter()
            .filter(|event| event["delta"]["type"] == "input_json_delta")
            .map(|event| event["delta"]["partial_json"].as_str().unwrap())
            .collect();
        assert_eq!(serde_json::from_str::<Value>(&arguments).unwrap(), json!({"city":"Paris"}));
        let stopped: Vec<Value> = events.iter()
            .filter(|event| event["type"] == "content_block_stop")
            .map(|event| event["index"].clone())
            .collect();
        assert_eq!(stopped, vec![json!(0), json!(1)]);
        let delta = events.iter().find(|event| event["type"] == "message_delta").unwrap();
        assert_eq!(delta["delta"]["stop_reason"], "tool_use");
        assert_eq!(events.last().unwrap()["type"], "message_stop");
    }
}
