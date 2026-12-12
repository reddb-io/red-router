//! Legacy responseSanitizer.applyTextualToolCallSanitization on whole Chat
//! answers translated from Claude. The output contract is deliberately stricter:
//! a single complete envelope, no surrounding prose, only a caller-declared
//! function actually sent on this attempt, and only object arguments. Unknown,
//! malformed, truncated and disallowed calls remain text. No execution here.
use super::ToolNames;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct ClientContract {
    tools: Vec<Value>,
    #[serde(default)]
    tool_choice: Value,
    #[serde(default)]
    response_format: Value,
}

impl ClientContract {
    fn permits(&self, name: &str) -> bool {
        if !self.response_format.is_null() && self.response_format["type"] != "text" {
            return false;
        }
        let permitted = match &self.tool_choice {
            Value::Null => true,
            Value::String(choice) => matches!(choice.as_str(), "auto" | "required"),
            Value::Object(_) => {
                self.tool_choice["type"] == "function"
                    && self.tool_choice["function"]["name"] == name
            }
            _ => false,
        };
        if !permitted {
            return false;
        }
        let mut matches = self
            .tools
            .iter()
            .filter(|tool| tool["type"] == "function" && tool["function"]["name"] == name);
        let Some(declared) = matches.next() else {
            return false;
        };
        // Never claim to satisfy a strict schema from an untyped text block.
        matches.next().is_none() && declared["function"]["strict"] != true
    }
}

fn candidate(message: &Value, names: &ToolNames, request: &[u8]) -> Option<Value> {
    if message.get("tool_calls").is_some()
        || message.get("function_call").is_some()
        || !message["refusal"].is_null()
    {
        return None;
    }
    let text = message.get("content")?.as_str()?.trim();
    let text = text.strip_prefix("(empty)").unwrap_or(text);
    if !text.starts_with("[Tool call:") || text.matches("[Tool call:").nth(1).is_some() {
        return None;
    }
    let (upstream, args) = crate::gemini_translation::whole_textual_tool_call(text)?;
    if !args.is_object() {
        return None;
    }
    let name = names.whole_name(&upstream);
    if !names.exact.values().any(|n| n == name) && !names.unprefixed.iter().any(|n| n == name) {
        return None;
    }
    // Parse the original client's contract, not injected tools, prompt history
    // or a provider error message. This work happens only for a valid marker.
    if !serde_json::from_slice::<ClientContract>(request)
        .ok()?
        .permits(name)
    {
        return None;
    }
    Some(json!({
        "id": format!("call_{}_0", super::now().as_millis()),
        "type":"function",
        "function": {"name":name,"arguments":serde_json::to_string(&args).ok()?}
    }))
}

pub(crate) fn promote(answer: &mut Value, names: &ToolNames, request: &[u8]) -> bool {
    let Some(choice) = answer.pointer_mut("/choices/0") else {
        return false;
    };
    if choice["finish_reason"] != "stop" {
        return false;
    }
    let Some(call) = candidate(&choice["message"], names, request) else {
        return false;
    };
    choice["message"]["content"] = Value::Null;
    choice["message"]["tool_calls"] = Value::Array(vec![call]);
    choice["finish_reason"] = json!("tool_calls");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation::{chat_output::Options, request_capped};

    fn contract() -> Value {
        json!({
            "messages":[{"role":"user","content":"lookup"}],
            "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{}}}}]
        })
    }

    fn answer(text: &str) -> Value {
        json!({"choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}]})
    }

    #[test]
    fn claude_textual_tools_match_the_typescript_sanitizer() {
        let rows: Value =
            serde_json::from_str(include_str!("claude_textual_tools_oracle.json")).unwrap();
        let request = contract();
        let (_, names) = request_capped(&request, "claude-sonnet-4-5", None).unwrap();
        for row in rows.as_array().unwrap() {
            let mut value =
                json!({"choices":[row["input"]],"usage":{"prompt_tokens":7,"completion_tokens":9}});
            Options::default().sanitize(&mut value, "anthropic", "claude-sonnet-4-5");
            let promoted = promote(&mut value, &names, request.to_string().as_bytes());
            let choice = &mut value["choices"][0];
            if let Some(call) = choice.pointer_mut("/message/tool_calls/0") {
                if promoted {
                    assert!(call["id"].as_str().unwrap().starts_with("call_"));
                    call["id"] = json!("call_TIMESTAMP_0");
                }
                let args: Value =
                    serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
                call["function"]["arguments"] = args;
            }
            assert_eq!(*choice, row["expected"], "{row}");
            assert_eq!(
                value["usage"],
                json!({"prompt_tokens":7,"completion_tokens":9})
            );
        }
    }

    #[test]
    fn claude_textual_tools_never_authorize_prose_undeclared_or_malformed_calls() {
        let mut request = contract();
        let (_, names) = request_capped(&request, "claude-sonnet-4-5", None).unwrap();
        let good = "[Tool call: proxy_lookup]\nArguments: {}";
        for text in [
            "Example: [Tool call: lookup]\nArguments: {}",
            "[Tool call: lookup]\nArguments: {}\n[Tool call: lookup]\nArguments: {}",
            "[Tool call: unknown]\nArguments: {}",
            "[Tool call: lookup]\nArguments: {",
            "[Tool call: lookup]\nArguments: [1]",
            "[Tool call: lookup]\nArguments: {} trailing prose",
        ] {
            let mut value = answer(text);
            assert!(!promote(&mut value, &names, request.to_string().as_bytes()));
            assert_eq!(value, answer(text));
        }
        let mut truncated = answer(good);
        truncated["choices"][0]["finish_reason"] = json!("length");
        assert!(!promote(
            &mut truncated,
            &names,
            request.to_string().as_bytes()
        ));
        assert!(!promote(
            &mut answer(good),
            &ToolNames::default(),
            request.to_string().as_bytes()
        ));
        for choice in [
            json!("none"),
            json!({"type":"function","function":{"name":"other"}}),
        ] {
            request["tool_choice"] = choice;
            assert!(!promote(
                &mut answer(good),
                &names,
                request.to_string().as_bytes()
            ));
        }
        request["tool_choice"] = json!({"type":"function","function":{"name":"lookup"}});
        let mut accepted = answer(good);
        assert!(promote(
            &mut accepted,
            &names,
            request.to_string().as_bytes()
        ));
        assert_eq!(
            accepted["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "lookup"
        );
        request["tools"][0]["function"]["strict"] = json!(true);
        assert!(!promote(
            &mut answer(good),
            &names,
            request.to_string().as_bytes()
        ));
    }
}
