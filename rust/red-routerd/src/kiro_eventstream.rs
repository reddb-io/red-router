//! The AWS EventStream binary framing of Kiro (AWS CodeWhisperer) answers
//! (legacy `open-sse/executors/kiro/eventstream.ts`: `ByteQueue`, `crc32`,
//! `parseEventFrame`).
//!
//! A frame is a 12-byte prelude (total length, headers length, prelude CRC),
//! typed headers, a JSON payload and a message CRC. As the legacy, only the
//! prelude CRC is checked (the message CRC is opt-in debugging there), only
//! string headers (type 7) are read, an empty or blank payload is `None` and a
//! payload that is not JSON is kept as `{"raw": text}`. Payloads keep their
//! member order ([`JsJson`]) so a re-serialized tool input reads as the
//! legacy `JSON.stringify` of it.

use std::collections::VecDeque;

/// A queue of received chunks read as one contiguous byte stream.
#[derive(Default)]
pub(crate) struct ByteQueue {
    chunks: VecDeque<Vec<u8>>,
    head_offset: usize,
    length: usize,
}

impl ByteQueue {
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        self.chunks.push_back(chunk.to_vec());
        self.length += chunk.len();
    }

    pub(crate) fn queued(&self) -> usize {
        self.length
    }

    /// The big-endian `u32` at `offset`, when four bytes are there.
    pub(crate) fn peek_u32_be(&self, offset: usize) -> Option<u32> {
        if self.length < offset.checked_add(4)? {
            return None;
        }
        let mut value = 0u32;
        for index in 0..4 {
            value = (value << 8) | u32::from(self.byte_at(offset + index));
        }
        Some(value)
    }

    /// Takes `length` bytes off the front, when that many are queued.
    pub(crate) fn read(&mut self, length: usize) -> Option<Vec<u8>> {
        if self.length < length {
            return None;
        }
        let mut output = Vec::with_capacity(length);
        while output.len() < length {
            let head = self.chunks.front()?;
            let take = (head.len() - self.head_offset).min(length - output.len());
            output.extend_from_slice(&head[self.head_offset..self.head_offset + take]);
            self.head_offset += take;
            self.length -= take;
            if self.head_offset >= head.len() {
                self.chunks.pop_front();
                self.head_offset = 0;
            }
        }
        Some(output)
    }

    fn byte_at(&self, offset: usize) -> u8 {
        let mut remaining = offset;
        for (index, chunk) in self.chunks.iter().enumerate() {
            let start = if index == 0 { self.head_offset } else { 0 };
            let available = chunk.len() - start;
            if remaining < available {
                return chunk[start + remaining];
            }
            remaining -= available;
        }
        0
    }
}

/// CRC-32 (IEEE polynomial), as the legacy lookup table.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        let mut c = (crc ^ u32::from(*byte)) & 0xff;
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        crc = c ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

/// A JSON value that keeps object members in their received order (a later
/// duplicate member replaces the value in the first one's place, as
/// `JSON.parse` does).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum JsJson {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsJson>),
    Object(Vec<(String, JsJson)>),
}

impl JsJson {
    pub(crate) fn get(&self, key: &str) -> Option<&JsJson> {
        match self {
            JsJson::Object(members) => members
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            JsJson::String(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            JsJson::Number(value) => Some(*value),
            _ => None,
        }
    }

    /// JavaScript truthiness.
    pub(crate) fn truthy(&self) -> bool {
        match self {
            JsJson::Null => false,
            JsJson::Bool(value) => *value,
            JsJson::Number(value) => *value != 0.0 && !value.is_nan(),
            JsJson::String(value) => !value.is_empty(),
            JsJson::Array(_) | JsJson::Object(_) => true,
        }
    }

    /// `typeof value === "object" && value !== null` (arrays included).
    pub(crate) fn is_object_like(&self) -> bool {
        matches!(self, JsJson::Array(_) | JsJson::Object(_))
    }

    /// `Object.entries(value)`: array-index keys first, ascending, then the
    /// others in insertion order (empty for a non-object).
    pub(crate) fn entries(&self) -> Vec<(&str, &JsJson)> {
        let JsJson::Object(members) = self else {
            return Vec::new();
        };
        let mut indexed: Vec<(u32, &(String, JsJson))> = members
            .iter()
            .filter_map(|member| array_index(&member.0).map(|index| (index, member)))
            .collect();
        indexed.sort_by_key(|(index, _)| *index);
        indexed
            .into_iter()
            .map(|(_, member)| member)
            .chain(
                members
                    .iter()
                    .filter(|member| array_index(&member.0).is_none()),
            )
            .map(|(name, value)| (name.as_str(), value))
            .collect()
    }

    /// `JSON.stringify(value)`.
    pub(crate) fn stringify(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            JsJson::Null => out.push_str("null"),
            JsJson::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            JsJson::Number(value) if value.is_finite() => {
                out.push_str(&crate::response_cache::js_number(*value))
            }
            JsJson::Number(_) => out.push_str("null"),
            JsJson::String(value) => out.push_str(&json_string(value)),
            JsJson::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            JsJson::Object(members) => {
                // A JavaScript object lists its array-index keys first, in
                // ascending order, then the others in insertion order.
                let mut indexed: Vec<(u32, &(String, JsJson))> = members
                    .iter()
                    .filter_map(|member| array_index(&member.0).map(|index| (index, member)))
                    .collect();
                indexed.sort_by_key(|(index, _)| *index);
                let ordered = indexed.into_iter().map(|(_, member)| member).chain(
                    members
                        .iter()
                        .filter(|member| array_index(&member.0).is_none()),
                );
                out.push('{');
                for (index, (name, value)) in ordered.enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&json_string(name));
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    /// Converts to a `serde_json::Value` (object members then sort).
    #[cfg(test)]
    pub(crate) fn to_value(&self) -> serde_json::Value {
        serde_json::from_str(&self.stringify()).unwrap_or_default()
    }
}

/// The value of an ECMAScript array-index key (a canonical decimal below
/// 2^32 - 1).
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index != u32::MAX)
}

/// A JSON string literal, escaped as `JSON.stringify` escapes it.
pub(crate) fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

impl<'de> serde::Deserialize<'de> for JsJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = JsJson;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<JsJson, E> {
                Ok(JsJson::Null)
            }
            fn visit_none<E>(self) -> Result<JsJson, E> {
                Ok(JsJson::Null)
            }
            fn visit_bool<E>(self, value: bool) -> Result<JsJson, E> {
                Ok(JsJson::Bool(value))
            }
            fn visit_i64<E>(self, value: i64) -> Result<JsJson, E> {
                Ok(JsJson::Number(value as f64))
            }
            fn visit_u64<E>(self, value: u64) -> Result<JsJson, E> {
                Ok(JsJson::Number(value as f64))
            }
            fn visit_f64<E>(self, value: f64) -> Result<JsJson, E> {
                Ok(JsJson::Number(value))
            }
            fn visit_str<E>(self, value: &str) -> Result<JsJson, E> {
                Ok(JsJson::String(value.to_owned()))
            }
            fn visit_string<E>(self, value: String) -> Result<JsJson, E> {
                Ok(JsJson::String(value))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<JsJson, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(JsJson::Array(items))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<JsJson, A::Error> {
                let mut members: Vec<(String, JsJson)> = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, JsJson>()? {
                    match members.iter_mut().find(|(existing, _)| *existing == name) {
                        Some(member) => member.1 = value,
                        None => members.push((name, value)),
                    }
                }
                Ok(JsJson::Object(members))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// A decoded frame: its string headers (in order; a repeated name keeps its
/// first place) and its payload.
#[derive(Debug, PartialEq)]
pub(crate) struct EventFrame {
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) payload: Option<JsJson>,
}

impl EventFrame {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Legacy `TextDecoder.decode`: replacement characters for invalid UTF-8 and
/// a leading byte-order mark dropped.
fn decode(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
}

/// Legacy `parseEventFrame`: `None` for a frame shorter than its prelude or
/// whose prelude CRC does not match.
pub(crate) fn parse_event_frame(data: &[u8]) -> Option<EventFrame> {
    if data.len() < 12 {
        return None;
    }
    let word = |offset: usize| {
        u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ])
    };
    let headers_length = word(4) as usize;
    if word(8) != crc32(&data[..8]) {
        return None;
    }
    let byte = |offset: usize| data.get(offset).copied().unwrap_or(0);
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut offset = 12usize;
    let header_end = 12usize.saturating_add(headers_length);
    while offset < header_end && offset < data.len() {
        let name_length = usize::from(data[offset]);
        offset += 1;
        if offset + name_length > data.len() {
            break;
        }
        let name = decode(&data[offset..offset + name_length]);
        offset += name_length;
        let header_type = data.get(offset).copied();
        offset += 1;
        if header_type != Some(7) {
            break;
        }
        let value_length = (usize::from(byte(offset)) << 8) | usize::from(byte(offset + 1));
        offset += 2;
        if offset + value_length > data.len() {
            break;
        }
        let value = decode(&data[offset..offset + value_length]);
        offset += value_length;
        match headers.iter_mut().find(|(key, _)| *key == name) {
            Some(header) => header.1 = value,
            None => headers.push((name, value)),
        }
    }
    let payload_start = 12usize.saturating_add(headers_length);
    let payload_end = data.len() - 4;
    let mut payload = None;
    if payload_end > payload_start {
        let text = decode(&data[payload_start..payload_end]);
        if js_trim(&text).is_empty() {
            return Some(EventFrame {
                headers,
                payload: None,
            });
        }
        payload =
            Some(serde_json::from_str::<JsJson>(&text).unwrap_or_else(|_| {
                JsJson::Object(vec![("raw".to_owned(), JsJson::String(text))])
            }));
    }
    Some(EventFrame { headers, payload })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("kiro_oracle.json")).unwrap()
    }

    #[test]
    fn frames_decode_as_the_legacy_parser() {
        let oracle = oracle();
        for case in oracle["frames"].as_array().unwrap() {
            let bytes = hex::decode(case[0].as_str().unwrap()).unwrap();
            let parsed = parse_event_frame(&bytes).map(|frame| {
                let headers: serde_json::Map<String, Value> = frame
                    .headers
                    .into_iter()
                    .map(|(name, value)| (name, Value::String(value)))
                    .collect();
                serde_json::json!({
                    "headers": headers,
                    "payload": frame.payload.map_or(Value::Null, |payload| payload.to_value()),
                })
            });
            assert_eq!(parsed.unwrap_or(Value::Null), case[1], "{}", case[0]);
        }
        for case in oracle["crc"].as_array().unwrap() {
            assert_eq!(
                u64::from(crc32(case[0].as_str().unwrap().as_bytes())),
                case[1].as_u64().unwrap()
            );
        }
    }

    #[test]
    fn the_byte_queue_reads_across_chunks() {
        let mut queue = ByteQueue::default();
        for op in oracle()["queueOps"].as_array().unwrap() {
            let length = op.as_array().unwrap().last().unwrap().as_u64().unwrap() as usize;
            match op[0].as_str().unwrap() {
                "push" => {
                    let chunk: Vec<u8> = op[1]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|byte| byte.as_u64().unwrap() as u8)
                        .collect();
                    queue.push(&chunk);
                }
                "peek" => {
                    let offset = op[1].as_u64().unwrap() as usize;
                    assert_eq!(queue.peek_u32_be(offset).map(u64::from), op[2].as_u64());
                }
                _ => {
                    let read = match op[1].as_i64().unwrap() {
                        length if length < 0 => None,
                        length => queue.read(length as usize),
                    };
                    let expected = op[2].as_array().map(|bytes| {
                        bytes
                            .iter()
                            .map(|byte| byte.as_u64().unwrap() as u8)
                            .collect::<Vec<_>>()
                    });
                    assert_eq!(read, expected, "{op}");
                }
            }
            assert_eq!(queue.queued(), length, "{op}");
        }
    }

    #[test]
    fn payloads_keep_member_order_when_restringified() {
        let value: JsJson =
            serde_json::from_str(r#"{ "z": 1, "a": [1.5, {"y":"q"}], "z": 2, "e": "é" }"#).unwrap();
        assert_eq!(value.stringify(), r#"{"z":2,"a":[1.5,{"y":"q"}],"e":"é"}"#);
        // Array-index keys lead in ascending order, as a JavaScript object
        // lists them; other numeric-looking keys keep their place.
        let value: JsJson = serde_json::from_str(
            r#"{"b":1,"10":2,"2":3,"01":4,"-1":5,"4294967295":6,"4294967294":7,"a":8}"#,
        )
        .unwrap();
        assert_eq!(
            value.stringify(),
            r#"{"2":3,"10":2,"4294967294":7,"b":1,"01":4,"-1":5,"4294967295":6,"a":8}"#
        );
    }
}
