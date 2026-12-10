use async_stream::stream;
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use ide_core::message::{ContentBlock, Message, Role};
use serde_json::{json, Value};

use crate::provider::{Credentials, Provider, ProviderError};
use crate::types::{ChatEvent, ChatRequest, ChatStream, TokenUsage, ToolSchema};

/// Client for the OpenAI Chat Completions wire format. Covers OpenAI,
/// OpenRouter, Groq, DeepSeek, Together, Fireworks, Ollama, LM Studio and any
/// other `/v1/chat/completions` endpoint.
pub struct OpenAiProvider {
    id: String,
    base_url: String,
    http: reqwest::Client,
}

impl OpenAiProvider {
    pub fn new(id: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            http: crate::provider::http_client(),
        }
    }

    fn endpoint(&self, creds: &Credentials) -> String {
        let base = creds
            .base_url
            .as_deref()
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        format!("{base}/chat/completions")
    }

    /// POST a chat body with bearer auth, returning the raw response so the
    /// caller can inspect a 400 and retry with a different token field.
    async fn send(
        &self,
        creds: &Credentials,
        body: &Value,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut http = self.http.post(self.endpoint(creds)).json(body);
        if let Some(key) = &creds.api_key {
            http = http.bearer_auth(key);
        }
        Ok(http.send().await?)
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream_chat(
        &self,
        creds: &Credentials,
        request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        // Send, and if the model rejects a parameter with a 400, apply the fix it
        // asks for and retry (newer OpenAI models diverge from the classic wire).
        let mut body = openai_request_body(&request);
        let mut resp = self.send(creds, &body).await?;
        let mut attempts = 0;
        while !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let mut patched = false;
            if status == 400 && attempts < 3 {
                if let Some(object) = body.as_object_mut() {
                    if text.contains("max_completion_tokens")
                        && object.remove("max_tokens").is_some()
                    {
                        // gpt-5/6 and the o-series use `max_completion_tokens`.
                        if let Some(max) = request.max_tokens {
                            object.insert("max_completion_tokens".to_string(), json!(max));
                        }
                        patched = true;
                    } else if text.contains("reasoning_effort")
                        && !object.contains_key("reasoning_effort")
                    {
                        // Function tools need reasoning off on /chat/completions.
                        object.insert("reasoning_effort".to_string(), json!("none"));
                        patched = true;
                    }
                }
            }
            if !patched {
                return Err(ProviderError::api(status, text));
            }
            attempts += 1;
            resp = self.send(creds, &body).await?;
        }

        let events = resp.bytes_stream().eventsource();

        let out = stream! {
            let mut events = Box::pin(events);
            let mut tool_ids: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
            let mut tool_args: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            let mut tool_order: Vec<String> = Vec::new();
            let mut finished = false;

            while let Some(item) = events.next().await {
                let event = match item {
                    Ok(e) => e,
                    Err(e) => {
                        yield Err(ProviderError::Stream(format!("{e}")));
                        return;
                    }
                };

                if event.data.trim() == "[DONE]" {
                    break;
                }
                let value: Value = match serde_json::from_str(&event.data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                if let Some(err) = value.get("error") {
                    let message = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown provider error")
                        .to_string();
                    yield Err(ProviderError::api(200, message));
                    return;
                }

                if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
                    yield Ok(ChatEvent::Usage(TokenUsage {
                        input_tokens: usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                        output_tokens: usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                        cache_read_tokens: usage
                            .get("prompt_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        cache_write_tokens: 0,
                    }));
                }

                let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
                    continue;
                };
                let delta = choice.get("delta").cloned().unwrap_or(Value::Null);

                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    if !text.is_empty() {
                        yield Ok(ChatEvent::TextDelta(text.to_string()));
                    }
                }
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(text) = delta.get(key).and_then(Value::as_str) {
                        if !text.is_empty() {
                            yield Ok(ChatEvent::ReasoningDelta(text.to_string()));
                        }
                    }
                }

                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let id = call
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let name = call
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let args = call
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("");

                        let id = match (id, tool_ids.get(&index)) {
                            (Some(id), _) => {
                                let is_new = !tool_ids.values().any(|v| v == &id);
                                tool_ids.insert(index, id.clone());
                                if let Some(name) = name.clone() {
                                    if is_new {
                                        tool_order.push(id.clone());
                                        yield Ok(ChatEvent::ToolCallStart { id: id.clone(), name });
                                    }
                                }
                                id
                            }
                            (None, Some(id)) => id.clone(),
                            (None, None) => continue,
                        };

                        if !args.is_empty() {
                            tool_args.entry(id.clone()).or_default().push_str(args);
                            yield Ok(ChatEvent::ToolCallArgsDelta { id, delta: args.to_string() });
                        }
                    }
                }

                if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                    for id in tool_order.drain(..) {
                        let raw = tool_args.remove(&id).unwrap_or_default();
                        let input = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
                        yield Ok(ChatEvent::ToolCallEnd { id, input });
                    }
                    yield Ok(ChatEvent::Done { stop_reason: Some(reason.to_string()) });
                    finished = true;
                    break;
                }
            }

            if !finished {
                for id in tool_order.drain(..) {
                    let raw = tool_args.remove(&id).unwrap_or_default();
                    let input = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
                    yield Ok(ChatEvent::ToolCallEnd { id, input });
                }
                yield Ok(ChatEvent::Done { stop_reason: None });
            }
        };

        Ok(Box::pin(out))
    }

    async fn probe(&self, creds: &Credentials, _model: &str) -> Result<String, ProviderError> {
        let base = creds
            .base_url
            .as_deref()
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        let mut request = self.http.get(format!("{base}/models"));
        if let Some(key) = &creds.api_key {
            request = request.bearer_auth(key);
        }

        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::api(status.as_u16(), text));
        }

        let value: Value = response.json().await?;
        let count = value
            .get("data")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if count > 0 {
            Ok(format!("ok — {count} models available"))
        } else {
            Ok("ok".to_string())
        }
    }

    async fn list_models(&self, creds: &Credentials) -> Result<Vec<String>, ProviderError> {
        let base = creds
            .base_url
            .as_deref()
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        let mut request = self.http.get(format!("{base}/models"));
        if let Some(key) = &creds.api_key {
            request = request.bearer_auth(key);
        }

        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::api(status.as_u16(), text));
        }

        let value: Value = response.json().await?;
        let mut models: Vec<String> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|model| model.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        Ok(models)
    }
}

pub fn openai_request_body(request: &ChatRequest) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    if let Some(system) = &request.system {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.extend(request.messages.iter().flat_map(openai_messages));

    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(temp) = request.temperature {
        body["temperature"] = json!(temp);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(openai_tool).collect::<Vec<_>>());
        body["tool_choice"] = json!("auto");
    }
    body
}

fn openai_tool(tool: &ToolSchema) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.input_schema,
        }
    })
}

fn openai_messages(message: &Message) -> Vec<Value> {
    match message.role {
        Role::System => vec![json!({ "role": "system", "content": message.text_content() })],
        Role::User => {
            let has_image = message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::Image { .. }));
            if !has_image {
                return vec![json!({ "role": "user", "content": message.text_content() })];
            }
            let mut parts = Vec::new();
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } if !text.is_empty() => {
                        parts.push(json!({ "type": "text", "text": text }));
                    }
                    ContentBlock::Image { media_type, data } => {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{media_type};base64,{data}")
                            }
                        }));
                    }
                    _ => {}
                }
            }
            vec![json!({ "role": "user", "content": parts })]
        }
        Role::Assistant => {
            let text = message.text_content();
            let mut tool_calls = Vec::new();
            for block in &message.content {
                if let ContentBlock::ToolUse { id, name, input } = block {
                    tool_calls.push(json!({
                        "id": id.0,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": serde_json::to_string(input).unwrap_or_else(|_| "{}".into()),
                        }
                    }));
                }
            }
            let mut value = json!({ "role": "assistant" });
            if !text.is_empty() {
                value["content"] = json!(text);
            } else {
                value["content"] = Value::Null;
            }
            if !tool_calls.is_empty() {
                value["tool_calls"] = Value::Array(tool_calls);
            }
            vec![value]
        }
        Role::Tool => message
            .tool_results()
            .map(|(id, content, _)| {
                json!({ "role": "tool", "tool_call_id": id.0, "content": content })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_includes_system_message_and_tools() {
        let mut request = ChatRequest::new("gpt-x", vec![Message::user("hi")]);
        request.system = Some("be brief".into());
        request.tools = vec![ToolSchema {
            name: "read_file".into(),
            description: "read".into(),
            input_schema: json!({ "type": "object" }),
        }];

        let body = openai_request_body(&request);
        assert_eq!(body["model"], "gpt-x");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    }

    #[test]
    fn assistant_tool_use_becomes_tool_calls() {
        let message = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text { text: "ok".into() },
                ContentBlock::ToolUse {
                    id: ide_core::ToolCallId("c1".into()),
                    name: "read_file".into(),
                    input: json!({ "path": "a" }),
                },
            ],
            meta: None,
        };

        let mapped = openai_messages(&message);
        assert_eq!(mapped[0]["tool_calls"][0]["id"], "c1");
        assert!(mapped[0]["tool_calls"][0]["function"]["arguments"].is_string());
    }

    #[test]
    fn tool_results_map_to_tool_role() {
        let message = Message {
            role: Role::Tool,
            content: vec![ContentBlock::ToolResult {
                id: ide_core::ToolCallId("c1".into()),
                content: "file contents".into(),
                is_error: false,
            }],
            meta: None,
        };

        let mapped = openai_messages(&message);
        assert_eq!(mapped[0]["role"], "tool");
        assert_eq!(mapped[0]["tool_call_id"], "c1");
    }

    #[test]
    fn images_map_to_openai_image_url_parts() {
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "look".into(),
                },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                },
            ],
            meta: None,
        };
        let mapped = openai_messages(&message);
        let parts = mapped[0]["content"].as_array().expect("content array");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAAA");
    }
}
