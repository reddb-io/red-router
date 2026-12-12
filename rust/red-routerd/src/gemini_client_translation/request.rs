//! GenerateContent to Chat. The public v1beta route's convertGeminiToInternal.ts
//! preserves the caller's output ceiling even with tools. Use that contract and
//! the thought separation from open-sse/translator/request/gemini-to-openai.ts.
//! Reject controls or parts with no safe Chat representation before dispatch.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};

fn only(value: &Value, keys: &[&str]) -> Result<(), ()> {
    if value
        .as_object()
        .ok_or(())?
        .keys()
        .all(|key| keys.contains(&key.as_str()))
    {
        Ok(())
    } else {
        Err(())
    }
}

fn nonempty(value: &Value) -> Result<&str, ()> {
    value.as_str().filter(|s| !s.trim().is_empty()).ok_or(())
}

fn system_text(system: &Value) -> Result<String, ()> {
    if let Some(text) = system.as_str() {
        return Ok(text.to_owned());
    }
    only(system, &["role", "parts"])?;
    let mut lines = Vec::new();
    for part in system["parts"].as_array().ok_or(())? {
        only(part, &["text"])?;
        lines.push(part["text"].as_str().ok_or(())?);
    }
    Ok(lines.join("\n"))
}

fn generation(config: &Value, chat: &mut Value) -> Result<(), ()> {
    for (key, v) in config.as_object().ok_or(())? {
        let target = match key.as_str() {
            "maxOutputTokens" if v.as_u64().is_some_and(|n| n > 0) => "max_tokens",
            "temperature" if v.is_number() => "temperature",
            "topP" if v.is_number() => "top_p",
            "presencePenalty" if v.is_number() => "presence_penalty",
            "frequencyPenalty" if v.is_number() => "frequency_penalty",
            "seed" if v.is_i64() => "seed",
            "stopSequences"
                if v.as_array().is_some_and(|seq| {
                    (1..=4).contains(&seq.len()) && seq.iter().all(|s| nonempty(s).is_ok())
                }) =>
            {
                "stop"
            }
            "candidateCount" if v.as_u64() == Some(1) => continue,
            "responseMimeType" if v == "text/plain" => continue,
            "responseModalities" if *v == json!(["TEXT"]) => continue,
            _ => return Err(()),
        };
        chat[target] = v.clone();
    }
    Ok(())
}

// Gemini's Schema enum may arrive as OBJECT, STRING, etc. Change type values
// only at schema positions. A property can itself be named "type".
fn schema(node: &mut Value) -> Result<(), ()> {
    let object = node.as_object_mut().ok_or(())?;
    if let Some(kind) = object.get_mut("type") {
        let name = kind.as_str().ok_or(())?.to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
        ) {
            return Err(());
        }
        *kind = name.into();
    }
    if let Some(props) = object.get_mut("properties") {
        for property in props.as_object_mut().ok_or(())?.values_mut() {
            schema(property)?;
        }
    }
    if let Some(items) = object.get_mut("items") {
        schema(items)?;
    }
    if let Some(variants) = object.get_mut("anyOf") {
        for variant in variants.as_array_mut().ok_or(())? {
            schema(variant)?;
        }
    }
    Ok(())
}

fn declarations(tools: &Value) -> Result<Vec<Value>, ()> {
    let mut converted = Vec::new();
    let mut names = HashSet::new();
    for tool in tools.as_array().ok_or(())? {
        only(tool, &["functionDeclarations"])?;
        for decl in tool["functionDeclarations"].as_array().ok_or(())? {
            only(
                decl,
                &["name", "description", "parameters", "parametersJsonSchema"],
            )?;
            let name = nonempty(&decl["name"])?;
            if !names.insert(name) {
                return Err(());
            }
            let description = decl
                .get("description")
                .map_or(Ok(""), |d| d.as_str().ok_or(()))?;
            let parameters = match (decl.get("parameters"), decl.get("parametersJsonSchema")) {
                (Some(p), None) => {
                    let mut params = p.clone();
                    schema(&mut params)?;
                    params
                }
                (None, Some(p)) if p.is_object() => p.clone(),
                (None, None) => json!({"type":"object","properties":{}}),
                _ => return Err(()),
            };
            converted.push(json!({"type":"function","function": {
                "name":name, "description":description,"parameters":parameters
            }}));
        }
    }
    Ok(converted)
}

fn tool_choice(config: &Value, tools: &[Value]) -> Result<Value, ()> {
    only(config, &["functionCallingConfig"])?;
    let calling = &config["functionCallingConfig"];
    only(calling, &["mode", "allowedFunctionNames"])?;
    match (
        calling["mode"].as_str(),
        calling.get("allowedFunctionNames"),
    ) {
        (Some("AUTO"), None) if !tools.is_empty() => Ok(json!("auto")),
        (Some("NONE"), None) => Ok(json!("none")),
        (Some("ANY"), None) if !tools.is_empty() => Ok(json!("required")),
        (Some("ANY"), Some(names)) => {
            let [name] = names.as_array().ok_or(())?.as_slice() else {
                return Err(());
            };
            if !tools.iter().any(|tool| tool["function"]["name"] == *name) {
                return Err(());
            }
            Ok(json!({"type":"function","function":{"name":name}}))
        }
        _ => Err(()),
    }
}

/// geminiToolCallIds.ts: id-less responses take generated calls by name in
/// FIFO order before client-assigned ids. Reserve all client ids up front.
#[derive(Default)]
struct Pairing<'a> {
    reserved: HashSet<&'a str>,
    next: usize,
    generated: HashMap<&'a str, VecDeque<String>>,
    explicit: HashMap<&'a str, &'a str>,
    by_name: HashMap<&'a str, VecDeque<&'a str>>,
    round_ended: bool,
}

impl<'a> Pairing<'a> {
    fn new(contents: &'a [Value]) -> Self {
        let reserved = contents
            .iter()
            .flat_map(|turn| turn["parts"].as_array().into_iter().flatten())
            .filter_map(|part| part["functionCall"]["id"].as_str())
            .collect();
        Self {
            reserved,
            ..Self::default()
        }
    }

    fn call(&mut self, function: &'a Value) -> Result<Value, ()> {
        only(function, &["id", "name", "args"])?;
        let name = nonempty(&function["name"])?;
        let arguments = match function.get("args") {
            None => "{}".to_owned(),
            Some(args) if args.is_object() => args.to_string(),
            _ => return Err(()),
        };
        if self.round_ended {
            self.generated.clear();
            self.explicit.clear();
            self.by_name.clear();
            self.round_ended = false;
        }
        let id = if let Some(raw) = function.get("id") {
            let id = nonempty(raw)?;
            if self.explicit.insert(id, name).is_some() {
                return Err(());
            }
            self.by_name.entry(name).or_default().push_back(id);
            id.to_owned()
        } else {
            let id = loop {
                self.next += 1;
                let candidate = format!("call_gemini_{}", self.next);
                if !self.reserved.contains(candidate.as_str()) {
                    break candidate;
                }
            };
            self.generated
                .entry(name)
                .or_default()
                .push_back(id.clone());
            id
        };
        Ok(json!({"id":id, "type":"function", "function":{"name":name,"arguments":arguments}}))
    }

    fn result(&mut self, response: &Value) -> Result<Value, ()> {
        only(response, &["id", "name", "response"])?;
        let name = nonempty(&response["name"])?;
        let id = if let Some(raw) = response.get("id") {
            let id = nonempty(raw)?;
            if self.explicit.remove(id) != Some(name) {
                return Err(());
            }
            id.to_owned()
        } else if let Some(id) = self.generated.get_mut(name).and_then(VecDeque::pop_front) {
            id
        } else {
            // Skip ids already consumed out of order by an explicit response.
            let queue = self.by_name.get_mut(name).ok_or(())?;
            loop {
                let id = queue.pop_front().ok_or(())?;
                if self.explicit.remove(id).is_some() {
                    break id.to_owned();
                }
            }
        };
        let payload = response
            .get("response")
            .filter(|v| v.is_object())
            .ok_or(())?;
        let content = payload.get("result").unwrap_or(payload).to_string();
        Ok(json!({"role":"tool","tool_call_id":id,"content":content}))
    }
}

fn image(data: &Value) -> Result<Value, ()> {
    only(data, &["data", "mimeType", "mime_type"])?;
    let mime = match (data.get("mimeType"), data.get("mime_type")) {
        (Some(m), None) | (None, Some(m)) => nonempty(m)?,
        (None, None) => "image/png",
        _ => return Err(()),
    };
    if !matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) {
        return Err(());
    }
    let bytes = nonempty(&data["data"])?;
    Ok(json!({"type":"image_url", "image_url":{"url":format!("data:{mime};base64,{bytes}")}}))
}

fn turn<'a>(
    content: &'a Value,
    ids: &mut Pairing<'a>,
    messages: &mut Vec<Value>,
) -> Result<(), ()> {
    only(content, &["role", "parts"])?;
    let model = match content.get("role") {
        None => false,
        Some(role) if role == "user" || role == "function" => false,
        Some(role) if role == "model" => true,
        _ => return Err(()),
    };
    let parts = content["parts"]
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or(())?;
    // A result next to another call answers the previous round. Emit every
    // result first, then keep any text, image or next call from the same turn.
    let mut responded = false;
    for part in parts {
        if let Some(response) = part.get("functionResponse") {
            only(part, &["functionResponse"])?;
            messages.push(ids.result(response)?);
            responded = true;
        }
    }
    let has_calls = parts.iter().any(|part| part.get("functionCall").is_some());
    if !model && (responded || !has_calls) {
        ids.round_ended = true;
    }
    let mut visible = Vec::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    let mut multimodal = false;
    for part in parts {
        if part.get("functionResponse").is_some() {
            continue;
        }
        if let Some(text) = part.get("text") {
            only(part, &["text", "thought"])?;
            let text = text.as_str().ok_or(())?;
            match part.get("thought") {
                Some(Value::Bool(true)) if model => reasoning.push_str(text),
                None | Some(Value::Bool(false)) => visible.push(json!({"type":"text","text":text})),
                _ => return Err(()),
            }
        } else if let Some(call) = part.get("functionCall") {
            only(part, &["functionCall"])?;
            calls.push(ids.call(call)?);
        } else if let Some(data) = part.get("inlineData").or_else(|| part.get("inline_data")) {
            if model || has_calls || part.as_object().ok_or(())?.len() != 1 {
                return Err(());
            }
            multimodal = true;
            visible.push(image(data)?);
        } else {
            return Err(());
        }
    }
    let role = if model || has_calls {
        "assistant"
    } else {
        "user"
    };
    let mut message = json!({"role":role});
    if multimodal {
        message["content"] = Value::Array(visible);
    } else if !visible.is_empty() {
        let text = visible
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() || (!responded && !has_calls) {
            message["content"] = text.into();
        }
    }
    if !reasoning.is_empty() {
        message["reasoning_content"] = reasoning.into();
    }
    if has_calls {
        message["tool_calls"] = Value::Array(calls);
    }
    if message.get("content").is_some() || message.get("reasoning_content").is_some() || has_calls {
        messages.push(message);
    } else if !responded {
        return Err(());
    }
    Ok(())
}

pub(crate) fn request(body: &Value, model: &str, stream: bool) -> Result<Value, ()> {
    only(
        body,
        &[
            "model",
            "stream",
            "contents",
            "systemInstruction",
            "generationConfig",
            "tools",
            "toolConfig",
        ],
    )?;
    let contents = body["contents"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or(())?;
    let mut chat = json!({"model":model,"stream":stream});
    if let Some(config) = body.get("generationConfig") {
        generation(config, &mut chat)?;
    }
    let tools = body
        .get("tools")
        .map(declarations)
        .transpose()?
        .unwrap_or_default();
    if let Some(config) = body.get("toolConfig") {
        chat["tool_choice"] = tool_choice(config, &tools)?;
    }
    if !tools.is_empty() {
        chat["tools"] = Value::Array(tools);
    }
    let mut messages = Vec::new();
    if let Some(system) = body.get("systemInstruction") {
        let text = system_text(system)?;
        if !text.is_empty() {
            messages.push(json!({"role":"system","content":text}));
        }
    }
    let mut ids = Pairing::new(contents);
    for content in contents {
        turn(content, &mut ids, &mut messages)?;
    }
    chat["messages"] = Value::Array(messages);
    Ok(chat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_controls_model_stream_and_preserves_generation_ceiling() {
        let body = json!({
            "model":"ignored","stream":false,
            "systemInstruction":{"parts":[{"text":"One"},{"text":"Two"}]},
            "contents":[{"parts":[{"text":"A"},{"text":"B"}]}],
            "generationConfig":{"temperature":0, "topP":0.75, "maxOutputTokens":80,
                "stopSequences":["stop"],"candidateCount":1,"seed":42},
            "tools":[{"functionDeclarations":[{"name":"run","parameters":{
                "type":"OBJECT","properties":{"type":{"type":"ARRAY","items":{"type":"STRING"}}}
            }}]}],
            "toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["run"]}}
        });
        let chat = request(&body, "upstream", true).unwrap();
        assert_eq!(
            chat,
            json!({
                "model":"upstream","stream":true,"temperature":0,"top_p":0.75,
                "max_tokens":80,"stop":["stop"],"seed":42,
                "messages":[{"role":"system","content":"One\nTwo"},{"role":"user","content":"A\nB"}],
                "tools":[{"type":"function","function":{"name":"run","description":"","parameters":{
                    "type":"object","properties":{"type":{"type":"array","items":{"type":"string"}}}
                }}}],
                "tool_choice":{"type":"function","function":{"name":"run"}}
            })
        );
    }

    #[test]
    fn parallel_results_match_generated_then_explicit_ids_and_keep_following_image() {
        let body = json!({"contents":[
            {"role":"model","parts":[
                {"functionCall":{"name":"read","id":"call_gemini_1"}},
                {"functionCall":{"name":"read","args":{"path":"a"}}},
                {"functionCall":{"name":"read","args":{"path":"b"}}}
            ]},
            {"role":"user","parts":[
                {"text":"Describe this."},
                {"functionResponse":{"name":"read","response":{"result":false}}},
                {"functionResponse":{"name":"read","id":"call_gemini_1","response":{"result":null}}},
                {"functionResponse":{"name":"read","response":{"output":0}}},
                {"inline_data":{"mime_type":"image/jpeg","data":"aGk="}}
            ]}
        ]});
        let chat = request(&body, "m", false).unwrap();
        let messages = &chat["messages"];
        let calls = &messages[0]["tool_calls"];
        assert_eq!(calls[0]["id"], "call_gemini_1");
        assert_eq!(calls[1]["function"]["arguments"], r#"{"path":"a"}"#);
        assert_ne!(calls[0]["id"], calls[1]["id"]);
        assert_ne!(calls[1]["id"], calls[2]["id"]);
        assert_eq!(messages[1]["tool_call_id"], calls[1]["id"]);
        assert_eq!(messages[1]["content"], "false");
        assert_eq!(messages[2]["tool_call_id"], calls[0]["id"]);
        assert_eq!(messages[2]["content"], "null");
        assert_eq!(messages[3]["tool_call_id"], calls[2]["id"]);
        assert_eq!(messages[3]["content"], r#"{"output":0}"#);
        assert_eq!(
            messages[4],
            json!({"role":"user","content":[
                {"type":"text","text":"Describe this."},
                {"type":"image_url","image_url":{"url":"data:image/jpeg;base64,aGk="}}
            ]})
        );
    }

    #[test]
    fn thought_does_not_split_calls_or_leak_and_a_new_round_cannot_reuse_stale_ids() {
        let body = json!({"contents":[
            {"role":"model","parts":[{"functionCall":{"name":"f"}}]},
            {"role":"model","parts":[{"thought":true,"text":"internal"}]},
            {"role":"model","parts":[{"functionCall":{"name":"f"}}]},
            {"role":"user","parts":[
                {"functionCall":{"name":"f"}},
                {"functionResponse":{"name":"f","response":{"result":0}}}
            ]},
            {"role":"user","parts":[{"functionResponse":{"name":"f","response":{"result":""}}}]},
            {"role":"model","parts":[{"thought":true,"text":"hidden"},{"text":"visible"}]}
        ]});
        let chat = request(&body, "m", false).unwrap();
        let messages = &chat["messages"];
        assert_eq!(
            messages[1],
            json!({"role":"assistant","reasoning_content":"internal"})
        );
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(
            messages[3]["tool_call_id"],
            messages[0]["tool_calls"][0]["id"]
        );
        assert_eq!(
            messages[5]["tool_call_id"],
            messages[4]["tool_calls"][0]["id"]
        );
        assert_ne!(
            messages[5]["tool_call_id"],
            messages[2]["tool_calls"][0]["id"]
        );
        assert_eq!(
            messages[6],
            json!({"role":"assistant","reasoning_content":"hidden","content":"visible"})
        );
    }

    #[test]
    fn rejects_unsupported_controls_parts_and_unpaired_tools() {
        for patch in [
            json!({"cachedContent":"cache"}),
            json!({"safetySettings":[{}]}),
            json!({"tools":[{"googleSearch":{}}]}),
            json!({"generationConfig":{"candidateCount":2}}),
            json!({"generationConfig":{"thinkingConfig":{"thinkingBudget":32}}}),
            json!({"generationConfig":{"responseSchema":{}}}),
            json!({"toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["absent"]}}}),
            json!({"contents":[{"parts":[{"text":"x","fileData":{"fileUri":"uri"}}]}]}),
            json!({"contents":[{"parts":[{"inlineData":{"mimeType":"audio/wav","data":"abc"}}]}]}),
            json!({"contents":[{"role":"model","parts":[{"inlineData":{"data":"abc"}}]}]}),
            json!({"contents":[{"parts":[{"functionResponse":{"name":"f","response":{}}}]}]}),
            json!({"contents":[
                {"role":"model","parts":[{"functionCall":{"id":"x","name":"one"}}]},
                {"parts":[{"functionResponse":{"id":"x","name":"two","response":{}}}]}
            ]}),
            json!({"contents":[{"role":"model","parts":[
                {"functionCall":{"id":"x","name":"one"}},{"functionCall":{"id":"x","name":"two"}}
            ]}]}),
        ] {
            let mut body = json!({"contents":[{"parts":[{"text":"x"}]}]});
            body.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(request(&body, "m", false).is_err(), "{body}");
        }
    }
}
