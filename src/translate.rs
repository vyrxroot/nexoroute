// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Format translation between OpenAI, Anthropic, Gemini and the OpenAI
//! Responses API wire formats, including multimodal content parts
//! (text / image / audio / tool calls) and tool definitions.

use serde_json::{json, Value};

/// Extract plain text from any content shape (string, parts array).
pub fn content_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            let mut out = String::new();
            for p in a {
                if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                    out.push_str(t);
                } else if let Some(t) = p.get("content").and_then(|t| t.as_str()) {
                    out.push_str(t);
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// Convert OpenAI-style content parts to Anthropic content blocks,
/// preserving images (base64 + URL) and tool results.
fn parts_to_anthropic(content: Option<&Value>) -> Value {
    match content {
        Some(Value::String(s)) => json!([{"type":"text","text":s}]),
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for p in a {
                let ty = p.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match ty {
                    "text" => out.push(json!({"type":"text","text": p.get("text").and_then(|t| t.as_str()).unwrap_or("")})),
                    "image_url" => {
                        let url = p.get("image_url").and_then(|i| i.get("url")).and_then(|u| u.as_str()).unwrap_or("");
                        if let Some(data) = url.strip_prefix("data:") {
                            // data:image/png;base64,XXXX
                            let (mime, b64) = match data.find(';') {
                                Some(i) => (&data[..i], data[i + 7..].trim_start_matches("base64,")),
                                None => ("image/png", data),
                            };
                            out.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":b64}}));
                        } else if !url.is_empty() {
                            out.push(json!({"type":"image","source":{"type":"url","url":url}}));
                        }
                    }
                    "input_audio" => {
                        let data = p.get("input_audio").and_then(|i| i.get("data")).and_then(|d| d.as_str()).unwrap_or("");
                        let fmt = p.get("input_audio").and_then(|i| i.get("format")).and_then(|f| f.as_str()).unwrap_or("wav");
                        out.push(json!({"type":"document","source":{"type":"base64","media_type":format!("audio/{}", fmt),"data":data}}));
                    }
                    "tool_result" => {
                        out.push(json!({"type":"tool_result","tool_use_id": p.get("tool_use_id").and_then(|t| t.as_str()).unwrap_or(""),"content": content_text(Some(p.get("content").unwrap_or(&Value::Null)))}));
                    }
                    _ => {
                        if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                            out.push(json!({"type":"text","text":t}));
                        }
                    }
                }
            }
            if out.is_empty() {
                json!([{"type":"text","text":""}])
            } else {
                json!(out)
            }
        }
        _ => json!([{"type":"text","text":""}]),
    }
}

/// Convert OpenAI-style content parts to Gemini parts.
fn parts_to_gemini(content: Option<&Value>) -> Value {
    match content {
        Some(Value::String(s)) => json!([{"text": s}]),
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for p in a {
                let ty = p.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match ty {
                    "text" => out.push(json!({"text": p.get("text").and_then(|t| t.as_str()).unwrap_or("")})),
                    "image_url" => {
                        let url = p.get("image_url").and_then(|i| i.get("url")).and_then(|u| u.as_str()).unwrap_or("");
                        if let Some(data) = url.strip_prefix("data:") {
                            let (mime, b64) = match data.find(';') {
                                Some(i) => (&data[..i], data[i + 7..].trim_start_matches("base64,")),
                                None => ("image/png", data),
                            };
                            out.push(json!({"inlineData":{"mimeType":mime,"data":b64}}));
                        } else if !url.is_empty() {
                            out.push(json!({"fileData":{"fileUri":url,"mimeType":"image/*"}}));
                        }
                    }
                    "input_audio" => {
                        let data = p.get("input_audio").and_then(|i| i.get("data")).and_then(|d| d.as_str()).unwrap_or("");
                        let fmt = p.get("input_audio").and_then(|i| i.get("format")).and_then(|f| f.as_str()).unwrap_or("wav");
                        out.push(json!({"inlineData":{"mimeType":format!("audio/{}", fmt),"data":data}}));
                    }
                    _ => {
                        if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                            out.push(json!({"text":t}));
                        }
                    }
                }
            }
            if out.is_empty() {
                json!([{"text":""}])
            } else {
                json!(out)
            }
        }
        _ => json!([{"text":""}]),
    }
}

pub fn openai_to_anthropic(body: &Value) -> Value {
    let mut system = String::new();
    let mut msgs = Vec::new();
    if let Some(arr) = body.get("messages").and_then(|m| m.as_array()) {
        for m in arr {
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            if role == "system" {
                let t = content_text(m.get("content"));
                if !system.is_empty() { system.push('\n'); }
                system.push_str(&t);
            } else if role == "tool" {
                msgs.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id": m.get("tool_call_id").and_then(|t| t.as_str()).unwrap_or(""),"content": content_text(m.get("content"))}]}));
            } else if role == "assistant" {
                // preserve tool_calls from assistant messages
                let mut blocks: Vec<Value> = Vec::new();
                let text = content_text(m.get("content"));
                if !text.is_empty() {
                    blocks.push(json!({"type":"text","text":text}));
                }
                if let Some(calls) = m.get("tool_calls").and_then(|c| c.as_array()) {
                    for c in calls {
                        let f = c.get("function");
                        blocks.push(json!({
                            "type":"tool_use",
                            "id": c.get("id").and_then(|i| i.as_str()).unwrap_or(""),
                            "name": f.and_then(|x| x.get("name")).and_then(|n| n.as_str()).unwrap_or(""),
                            "input": serde_json::from_str::<Value>(f.and_then(|x| x.get("arguments")).and_then(|a| a.as_str()).unwrap_or("{}")).unwrap_or(json!({}))
                        }));
                    }
                }
                if blocks.is_empty() {
                    blocks.push(json!({"type":"text","text":""}));
                }
                msgs.push(json!({"role":"assistant","content":blocks}));
            } else {
                msgs.push(json!({"role":"user","content": parts_to_anthropic(m.get("content"))}));
            }
        }
    }
    let mut out = json!({
        "model": body.get("model").cloned().unwrap_or(json!("")),
        "max_tokens": body.get("max_tokens").cloned().unwrap_or(json!(1024)),
        "messages": msgs,
    });
    if !system.is_empty() {
        out["system"] = json!(system);
    }
    if let Some(t) = body.get("temperature") { out["temperature"] = t.clone(); }
    if let Some(t) = body.get("top_p") { out["top_p"] = t.clone(); }
    if let Some(t) = body.get("stop") { out["stop_sequences"] = t.clone(); }
    if let Some(t) = body.get("tools") {
        let tools: Vec<Value> = t.as_array().map(|a| a.iter().map(|tool| {
            json!({
                "name": tool.get("function").and_then(|f| f.get("name")).cloned().unwrap_or(json!("")),
                "description": tool.get("function").and_then(|f| f.get("description")).cloned().unwrap_or(json!("")),
                "input_schema": tool.get("function").and_then(|f| f.get("parameters")).cloned().unwrap_or(json!({"type":"object"}))
            })
        }).collect()).unwrap_or_default();
        out["tools"] = json!(tools);
    }
    out
}

pub fn anthropic_to_openai(body: &Value) -> Value {
    let mut msgs = Vec::new();
    if let Some(sys) = body.get("system") {
        let t = content_text(Some(sys));
        if !t.is_empty() {
            msgs.push(json!({"role":"system","content":t}));
        }
    }
    if let Some(arr) = body.get("messages").and_then(|m| m.as_array()) {
        for m in arr {
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            // expand tool_result blocks into tool messages
            if let Some(content) = m.get("content").and_then(|c| c.as_array()) {
                let mut handled = false;
                for b in content {
                    if b.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                        msgs.push(json!({
                            "role":"tool",
                            "tool_call_id": b.get("tool_use_id").and_then(|t| t.as_str()).unwrap_or(""),
                            "content": content_text(b.get("content"))
                        }));
                        handled = true;
                    }
                }
                if handled {
                    continue;
                }
            }
            msgs.push(json!({"role": role, "content": content_text(m.get("content"))}));
        }
    }
    let mut out = json!({
        "model": body.get("model").cloned().unwrap_or(json!("")),
        "messages": msgs,
        "max_tokens": body.get("max_tokens").cloned().unwrap_or(json!(1024)),
    });
    if let Some(t) = body.get("temperature") { out["temperature"] = t.clone(); }
    if let Some(t) = body.get("tools") {
        let tools: Vec<Value> = t.as_array().map(|a| a.iter().map(|tool| {
            json!({"type":"function","function":{
                "name": tool.get("name").cloned().unwrap_or(json!("")),
                "description": tool.get("description").cloned().unwrap_or(json!("")),
                "parameters": tool.get("input_schema").cloned().unwrap_or(json!({"type":"object"}))
            }})
        }).collect()).unwrap_or_default();
        out["tools"] = json!(tools);
    }
    out
}

pub fn openai_to_gemini(body: &Value) -> Value {
    let mut contents = Vec::new();
    let mut system_text = String::new();
    if let Some(arr) = body.get("messages").and_then(|m| m.as_array()) {
        for m in arr {
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            if role == "system" {
                system_text = content_text(m.get("content"));
            } else if role == "tool" {
                contents.push(json!({"role":"user","parts":[{"text": content_text(m.get("content"))}]}));
            } else {
                let r = if role == "assistant" { "model" } else { "user" };
                let mut parts = match parts_to_gemini(m.get("content")) {
                    Value::Array(a) => a,
                    other => vec![other],
                };
                if let Some(calls) = m.get("tool_calls").and_then(|c| c.as_array()) {
                    for call in calls {
                        let f = call.get("function");
                        let name = f.and_then(|x| x.get("name")).and_then(|x| x.as_str()).unwrap_or("");
                        let args_raw = f.and_then(|x| x.get("arguments")).and_then(|x| x.as_str()).unwrap_or("{}");
                        let args: Value = serde_json::from_str(args_raw).unwrap_or_else(|_| json!({}));
                        parts.push(json!({"functionCall": {"name": name, "args": args}}));
                    }
                }
                contents.push(json!({"role": r, "parts": parts}));
            }
        }
    }
    let mut out = json!({"contents": contents});
    if !system_text.is_empty() {
        out["systemInstruction"] = json!({"parts": [{"text": system_text}]});
    }
    let mut gen = json!({});
    if let Some(t) = body.get("temperature") { gen["temperature"] = t.clone(); }
    if let Some(t) = body.get("top_p") { gen["topP"] = t.clone(); }
    if let Some(t) = body.get("max_tokens") { gen["maxOutputTokens"] = t.clone(); }
    if let Some(t) = body.get("stop") { gen["stopSequences"] = t.clone(); }
    out["generationConfig"] = gen;
    if let Some(t) = body.get("tools") {
        let fns: Vec<Value> = t.as_array().map(|a| a.iter().map(|tool| {
            json!({"name": tool.get("function").and_then(|f| f.get("name")).cloned().unwrap_or(json!("")),
                   "description": tool.get("function").and_then(|f| f.get("description")).cloned().unwrap_or(json!("")),
                   "parameters": tool.get("function").and_then(|f| f.get("parameters")).cloned().unwrap_or(json!({"type":"object"}))})
        }).collect()).unwrap_or_default();
        out["tools"] = json!([{"functionDeclarations": fns}]);
    }
    out
}

/// Convert an OpenAI Responses API request body to chat.completions shape.
pub fn responses_to_openai(body: &Value) -> Value {
    let mut msgs = Vec::new();
    if let Some(inst) = body.get("instructions").and_then(|i| i.as_str()) {
        if !inst.is_empty() {
            msgs.push(json!({"role":"system","content":inst}));
        }
    }
    match body.get("input") {
        Some(Value::String(s)) => msgs.push(json!({"role":"user","content":s})),
        Some(Value::Array(a)) => {
            for item in a {
                let ty = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let role = item.get("role").and_then(|r| r.as_str()).unwrap_or("user");
                if ty == "function_call_output" {
                    msgs.push(json!({
                        "role":"tool",
                        "tool_call_id": item.get("call_id").and_then(|c| c.as_str()).unwrap_or(""),
                        "content": item.get("output").and_then(|o| o.as_str()).unwrap_or("")
                    }));
                } else if ty == "function_call" {
                    msgs.push(json!({
                        "role":"assistant","content":"",
                        "tool_calls":[{"id": item.get("call_id").and_then(|c| c.as_str()).unwrap_or(""),
                                        "type":"function",
                                        "function":{"name": item.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                                                    "arguments": item.get("arguments").and_then(|a| a.as_str()).unwrap_or("{}")}}]
                    }));
                } else {
                    // message item with content parts
                    let content = item.get("content").cloned().unwrap_or(Value::Null);
                    msgs.push(json!({"role": role, "content": content}));
                }
            }
        }
        _ => {}
    }
    let mut out = json!({
        "model": body.get("model").cloned().unwrap_or(json!("")),
        "messages": msgs,
    });
    if let Some(t) = body.get("max_output_tokens") { out["max_tokens"] = t.clone(); }
    if let Some(t) = body.get("temperature") { out["temperature"] = t.clone(); }
    if let Some(t) = body.get("tools") {
        out["tools"] = t.clone();
    }
    out
}

/// Convert an OpenAI chat.completion response to Responses API shape.
pub fn openai_to_responses(resp: &Value, model: &str) -> Value {
    if resp.get("object").and_then(|o| o.as_str()) == Some("response") {
        return resp.clone();
    }
    let openai = to_openai_response(resp, model);
    let choice = openai.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first());
    let text = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let (i, o) = usage_of(&openai);
    json!({
        "id": resp.get("id").cloned().unwrap_or(json!("resp_nexoroute")),
        "object": "response",
        "created_at": crate::util::now_secs(),
        "status": "completed",
        "model": model,
        "output": [{
            "type": "message",
            "id": "msg_nexoroute",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }],
        "usage": {"input_tokens": i, "output_tokens": o, "total_tokens": i + o}
    })
}

/// Extract (prompt_tokens, completion_tokens) from any provider response.
pub fn usage_of(v: &Value) -> (u64, u64) {
    if let Some(u) = v.get("usage") {
        let i = u.get("prompt_tokens").and_then(|x| x.as_u64())
            .or_else(|| u.get("input_tokens").and_then(|x| x.as_u64())).unwrap_or(0);
        let o = u.get("completion_tokens").and_then(|x| x.as_u64())
            .or_else(|| u.get("output_tokens").and_then(|x| x.as_u64())).unwrap_or(0);
        return (i, o);
    }
    if let Some(u) = v.get("usageMetadata") {
        let i = u.get("promptTokenCount").and_then(|x| x.as_u64()).unwrap_or(0);
        let o = u.get("candidatesTokenCount").and_then(|x| x.as_u64()).unwrap_or(0);
        return (i, o);
    }
    (0, 0)
}

/// Convert a provider response back to OpenAI chat.completion shape.
pub fn to_openai_response(resp: &Value, model: &str) -> Value {
    if resp.get("choices").is_some() {
        return resp.clone();
    }
    if let Some(content) = resp.get("content") {
        let text = content_text(Some(content));
        let (i, o) = usage_of(resp);
        return json!({
            "id": resp.get("id").cloned().unwrap_or(json!("chatcmpl-nexoroute")),
            "object": "chat.completion",
            "model": model,
            "choices": [{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}],
            "usage": {"prompt_tokens": i, "completion_tokens": o, "total_tokens": i+o}
        });
    }
    if let Some(cands) = resp.get("candidates").and_then(|c| c.as_array()) {
        let text = cands.first()
            .and_then(|c| c.get("content"))
            .map(|c| content_text(c.get("parts")))
            .unwrap_or_default();
        let (i, o) = usage_of(resp);
        return json!({
            "id": "chatcmpl-nexoroute",
            "object": "chat.completion",
            "model": model,
            "choices": [{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}],
            "usage": {"prompt_tokens": i, "completion_tokens": o, "total_tokens": i+o}
        });
    }
    resp.clone()
}

/// Convert a provider response back to Anthropic message shape.
pub fn to_anthropic_response(resp: &Value, model: &str) -> Value {
    if resp.get("type").and_then(|t| t.as_str()) == Some("message") {
        return resp.clone();
    }
    let openai = to_openai_response(resp, model);
    let text = openai.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first())
        .and_then(|c| c.get("message")).and_then(|m| m.get("content")).and_then(|c| c.as_str())
        .unwrap_or("").to_string();
    let (i, o) = usage_of(&openai);
    json!({
        "id": resp.get("id").cloned().unwrap_or(json!("msg_nexoroute")),
        "type": "message", "role": "assistant", "model": model,
        "content": [{"type":"text","text": text}],
        "usage": {"input_tokens": i, "output_tokens": o}
    })
}

/// Convert a provider response back to Gemini generateContent shape.
pub fn to_gemini_response(resp: &Value, model: &str) -> Value {
    if resp.get("candidates").is_some() {
        return resp.clone();
    }
    let openai = to_openai_response(resp, model);
    let text = openai.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first())
        .and_then(|c| c.get("message")).and_then(|m| m.get("content")).and_then(|c| c.as_str())
        .unwrap_or("").to_string();
    let (i, o) = usage_of(&openai);
    json!({
        "candidates": [{"content": {"parts": [{"text": text}], "role": "model"}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": i, "candidatesTokenCount": o, "totalTokenCount": i + o},
        "modelVersion": model
    })
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    #[test]
    fn content_text_shapes() {
        assert_eq!(content_text(None), "");
        assert_eq!(content_text(Some(&serde_json::json!("hi"))), "hi");
        let parts = serde_json::json!([{"type":"text","text":"a"},{"type":"text","text":"b"}]);
        assert!(content_text(Some(&parts)).contains("a"));
    }
    #[test]
    fn openai_to_anthropic_tool_call() {
        let body = serde_json::json!({"model":"m","messages":[{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Tehran\"}"}}]}]});
        let out = openai_to_anthropic(&body);
        let s = out.to_string();
        assert!(s.contains("tool_use"), "tool call lost: {}", s);
        assert!(s.contains("get_weather"));
    }
    #[test]
    fn openai_to_gemini_tool_call() {
        let body = serde_json::json!({"model":"m","messages":[{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Tehran\"}"}}]}]});
        let out = openai_to_gemini(&body);
        let s = out.to_string();
        assert!(s.contains("functionCall"), "tool call lost: {}", s);
    }
    #[test]
    fn malformed_inputs_do_not_panic() {
        let _ = openai_to_anthropic(&serde_json::json!({}));
        let _ = openai_to_gemini(&serde_json::json!({}));
        let _ = openai_to_anthropic(&serde_json::json!({"messages":[{"role":"user"}]}));
        let _ = openai_to_gemini(&serde_json::json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}]}));
    }
    #[test]
    fn usage_of_reads_openai_usage() {
        let v = serde_json::json!({"usage":{"prompt_tokens":3,"completion_tokens":4}});
        assert_eq!(usage_of(&v), (3, 4));
    }
}

