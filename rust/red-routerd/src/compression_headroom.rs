//! The legacy `headroom` engine (SmartCrusher, `engines/headroom`): a JSON
//! array of at least `minRows` objects, a whole message or a ```json fence
//! in one, becomes the smaller of its GCF generic encoding (`gcf/generic.ts`
//! and `gcf/scalar.ts`, vendored from gcf-typescript) and its TOON encoding
//! (`@toon-format/toon` 4.4.0 `encode` with the default options), when that
//! is strictly smaller than the JSON. Lossless; system and developer
//! messages are never touched.

use crate::compression_aggressive::Json;
use serde_json::Value;

/// Legacy `DEFAULT_MIN_ROWS`.
pub(crate) const DEFAULT_MIN_ROWS: u32 = 8;
/// The rule a compaction reports (legacy `rulesApplied`).
pub(crate) const RULE: &str = "tabular-compaction";

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}

fn is_object(value: &Json) -> bool {
    matches!(value, Json::Object(_))
}

fn is_primitive(value: &Json) -> bool {
    !matches!(value, Json::Array(_) | Json::Object(_))
}

const NO_ENTRIES: &[(String, Json)] = &[];

fn entries(value: &Json) -> &[(String, Json)] {
    match value {
        Json::Object(entries) => entries,
        _ => NO_ENTRIES,
    }
}

fn get<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    entries(value)
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// JavaScript `String(number)`.
fn js_number(value: f64) -> String {
    crate::response_cache::js_number(value)
}

/// The GCF generic profile encoder (legacy `encodeGeneric` of an array).
mod gcf {
    use super::{entries, get, is_object, is_primitive, js_number, js_space, Json};

    fn indent(depth: usize) -> String {
        "  ".repeat(depth)
    }

    pub(super) fn encode(items: &[Json]) -> String {
        let mut out = String::from("GCF profile=generic\n");
        out.push_str(&root_array(items));
        out
    }

    /// `/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/`.
    fn json_number(text: &str) -> bool {
        let bytes = text.as_bytes();
        let mut at = 0;
        let digits = |at: &mut usize| {
            let start = *at;
            while *at < bytes.len() && bytes[*at].is_ascii_digit() {
                *at += 1;
            }
            *at > start
        };
        if bytes.first() == Some(&b'-') {
            at += 1;
        }
        match bytes.get(at) {
            Some(b'0') => at += 1,
            Some(b'1'..=b'9') => {
                digits(&mut at);
            }
            _ => return false,
        }
        if bytes.get(at) == Some(&b'.') {
            at += 1;
            if !digits(&mut at) {
                return false;
            }
        }
        if matches!(bytes.get(at), Some(b'e' | b'E')) {
            at += 1;
            if matches!(bytes.get(at), Some(b'+' | b'-')) {
                at += 1;
            }
            if !digits(&mut at) {
                return false;
            }
        }
        at == bytes.len()
    }

    /// `/^[+-]\.?\d|^\.\d|^0\d/`.
    fn numeric_like(text: &str) -> bool {
        let bytes = text.as_bytes();
        let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
        match bytes.first() {
            Some(b'+' | b'-') => digit(1) || (bytes.get(1) == Some(&b'.') && digit(2)),
            Some(b'.') | Some(b'0') => digit(1),
            _ => false,
        }
    }

    /// `/\[[^\]]*\]\s*:/`.
    fn inline_array(text: &str) -> bool {
        let mut rest = text;
        while let Some(open) = rest.find('[') {
            let after = &rest[open + 1..];
            let Some(close) = after.find(']') else {
                return false;
            };
            if after[close + 1..]
                .trim_start_matches(js_space)
                .starts_with(':')
            {
                return true;
            }
            rest = after;
        }
        false
    }

    /// Legacy `needsQuote`.
    fn needs_quote(text: &str) -> bool {
        if text.is_empty() || matches!(text, "-" | "~" | "^" | "true" | "false") {
            return true;
        }
        if json_number(text) || numeric_like(text) {
            return true;
        }
        if text.starts_with([' ', '#', '@', '.']) || text.ends_with(' ') {
            return true;
        }
        if inline_array(text) {
            return true;
        }
        text.chars().any(|c| {
            let code = c as u32;
            matches!(c, '"' | '\\' | '|' | ',')
                || code < 0x20
                || (0x80..=0x9f).contains(&code)
                || matches!(
                    code,
                    0xa0 | 0x2028 | 0x2029 | 0xfeff | 0x1680 | 0x202f | 0x205f | 0x3000
                )
                || (0x2000..=0x200a).contains(&code)
        })
    }

    /// Legacy `quoteString`.
    fn quote(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 2);
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    /// Legacy `formatKey`.
    fn key(text: &str) -> String {
        let bare = text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if bare {
            text.to_owned()
        } else {
            quote(text)
        }
    }

    /// Legacy `formatNumber`: plain below 2^53, exponent form otherwise.
    fn number(value: f64) -> String {
        if value == 0.0 {
            return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
        }
        if (1e-6..9_007_199_254_740_992.0).contains(&value.abs()) {
            return js_number(value);
        }
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        match exponent.strip_prefix('-') {
            Some(negative) => format!("{mantissa}e-{negative}"),
            None => format!("{mantissa}e+{exponent}"),
        }
    }

    /// Legacy `formatScalar`.
    fn scalar(value: &Json, delimiter: Option<char>) -> String {
        match value {
            Json::Null => "-".to_owned(),
            Json::Bool(value) => value.to_string(),
            Json::Number(value) => number(*value),
            Json::String(text) => {
                if needs_quote(text) || delimiter.is_some_and(|delimiter| text.contains(delimiter))
                {
                    quote(text)
                } else {
                    text.clone()
                }
            }
            Json::Array(_) | Json::Object(_) => "-".to_owned(),
        }
    }

    fn scalars(items: &[Json]) -> String {
        items
            .iter()
            .map(|item| scalar(item, Some(',')))
            .collect::<Vec<_>>()
            .join(",")
    }

    fn all_primitives(items: &[Json]) -> bool {
        items.iter().all(is_primitive)
    }

    fn root_array(items: &[Json]) -> String {
        if items.is_empty() {
            return "## [0]\n".to_owned();
        }
        if all_primitives(items) {
            return format!("## [{}]: {}\n", items.len(), scalars(items));
        }
        match tabular_fields(items) {
            Some(fields) => tabular("## ", items, &fields, 0),
            None => expanded("## ", items, 0),
        }
    }

    fn object(fields: &[(String, Json)], depth: usize) -> String {
        let prefix = indent(depth);
        let mut out = String::new();
        for (name, value) in fields {
            let name = key(name);
            match value {
                Json::Array(items) => out.push_str(&named_array(&name, items, depth)),
                Json::Object(inner) => {
                    out.push_str(&format!("{prefix}## {name}\n"));
                    out.push_str(&object(inner, depth + 1));
                }
                _ => out.push_str(&format!("{prefix}{name}={}\n", scalar(value, None))),
            }
        }
        out
    }

    fn named_array(name: &str, items: &[Json], depth: usize) -> String {
        let prefix = indent(depth);
        if items.is_empty() {
            return format!("{prefix}## {name} [0]\n");
        }
        if all_primitives(items) {
            return format!("{prefix}{name}[{}]: {}\n", items.len(), scalars(items));
        }
        let header = format!("{prefix}## {name} ");
        match tabular_fields(items) {
            Some(fields) => tabular(&header, items, &fields, depth),
            None => expanded(&header, items, depth),
        }
    }

    fn tabular_fields(items: &[Json]) -> Option<Vec<String>> {
        let mut order: Vec<String> = Vec::new();
        for item in items {
            let Json::Object(fields) = item else {
                return None;
            };
            for (name, _) in fields {
                if !order.contains(name) {
                    order.push(name.clone());
                }
            }
        }
        (!order.is_empty()).then_some(order)
    }

    fn present<'a>(item: &'a Json, field: &str) -> Option<&'a Json> {
        get(item, field).filter(|value| !matches!(value, Json::Null))
    }

    /// Legacy `inlineSchemaFields`.
    fn inline_schema_fields(items: &[Json], field: &str) -> Option<Vec<String>> {
        if !is_object(get(items.first()?, field)?) {
            return None;
        }
        let mut canonical: Option<Vec<String>> = None;
        for item in items {
            let Some(value) = present(item, field) else {
                continue;
            };
            let Json::Object(inner) = value else {
                return None;
            };
            if !inner.iter().all(|(_, value)| is_primitive(value)) {
                return None;
            }
            let names: Vec<String> = inner.iter().map(|(name, _)| name.clone()).collect();
            match &canonical {
                None => canonical = Some(names),
                Some(canonical) if *canonical != names => return None,
                Some(_) => {}
            }
        }
        canonical.filter(|names| names.len() >= 3)
    }

    /// Legacy `sharedArraySchema`.
    fn shared_array_schema(items: &[Json], field: &str) -> Option<Vec<String>> {
        if !matches!(get(items.first()?, field)?, Json::Array(_)) {
            return None;
        }
        let mut canonical: Option<Vec<String>> = None;
        for item in items {
            let Some(value) = present(item, field) else {
                continue;
            };
            let Json::Array(rows) = value else {
                return None;
            };
            let fields = tabular_fields(rows)?;
            if !rows
                .iter()
                .all(|row| entries(row).iter().all(|(_, value)| is_primitive(value)))
            {
                return None;
            }
            match &canonical {
                None => canonical = Some(fields),
                Some(canonical) if *canonical != fields => return None,
                Some(_) => {}
            }
        }
        canonical
    }

    struct Leaf {
        path: String,
        keys: Vec<String>,
    }

    fn unsafe_key(name: &str) -> bool {
        matches!(name, "__proto__" | "constructor" | "prototype")
    }

    static EMPTY: Json = Json::Object(Vec::new());

    /// Legacy `analyzeFlattenable`: the leaf columns a fixed-shape nested
    /// object field flattens into.
    fn flattenable(items: &[&Json], field: &str, parent: &str) -> Option<Vec<Leaf>> {
        if field.contains('>') {
            return None;
        }
        // Each key of the first shape, and whether it holds an object.
        let mut shape: Option<Vec<(String, bool)>> = None;
        for item in items {
            let Some(value) = get(item, field) else {
                continue;
            };
            if matches!(value, Json::Null) {
                if !parent.is_empty() {
                    return None;
                }
                continue;
            }
            let Json::Object(inner) = value else {
                return None;
            };
            match &shape {
                None => {
                    let mut first = Vec::new();
                    for (name, value) in inner {
                        if name.contains('>') || unsafe_key(name) {
                            return None;
                        }
                        match value {
                            Json::Object(_) => first.push((name.clone(), true)),
                            Json::Array(_) => return None,
                            _ => first.push((name.clone(), false)),
                        }
                    }
                    shape = Some(first);
                }
                Some(shape) => {
                    if inner.len() != shape.len() {
                        return None;
                    }
                    for (name, value) in inner {
                        let (_, nested) = shape.iter().find(|(known, _)| known == name)?;
                        let fits = if *nested {
                            matches!(value, Json::Null | Json::Object(_))
                        } else {
                            is_primitive(value)
                        };
                        if !fits {
                            return None;
                        }
                    }
                }
            }
        }
        let shape = shape?;
        let path = if parent.is_empty() {
            field.to_owned()
        } else {
            format!("{parent}>{field}")
        };
        let mut parent_keys: Vec<String> = if parent.is_empty() {
            Vec::new()
        } else {
            parent.split('>').map(str::to_owned).collect()
        };
        parent_keys.push(field.to_owned());
        let mut leaves = Vec::new();
        for (name, nested) in &shape {
            if !nested {
                let mut keys = parent_keys.clone();
                keys.push(name.clone());
                leaves.push(Leaf {
                    path: format!("{path}>{name}"),
                    keys,
                });
                continue;
            }
            let children: Vec<&Json> = items
                .iter()
                .map(|item| match present(item, field) {
                    Some(value) => value,
                    None => &EMPTY,
                })
                .collect();
            let nested_leaves = flattenable(&children, name, &path)?;
            if nested_leaves.is_empty() {
                return None;
            }
            leaves.extend(nested_leaves);
        }
        if !leaves.is_empty() {
            for item in items {
                if present(item, field).is_none() {
                    continue;
                }
                let all_null = leaves
                    .iter()
                    .all(|leaf| matches!(resolve(item, &leaf.keys), Some(Json::Null)));
                if all_null {
                    return None;
                }
            }
        }
        Some(leaves)
    }

    /// Legacy `resolveKeyChain`: the value at the end of the key chain, a
    /// null where the walk stops on one, `None` when the chain does not exist.
    fn resolve<'a>(item: &'a Json, keys: &[String]) -> Option<&'a Json> {
        let (first, rest) = keys.split_first()?;
        let mut current = get(item, first)?;
        if matches!(current, Json::Null) {
            return Some(current);
        }
        for name in rest {
            if !is_object(current) {
                return None;
            }
            current = get(current, name)?;
        }
        Some(current)
    }

    struct Column<'a> {
        header: String,
        field: &'a str,
        /// The key chain of a flattened leaf.
        keys: Option<&'a [String]>,
    }

    struct Attachment<'a> {
        name: &'a str,
        value: &'a Json,
        inline: Option<&'a [String]>,
    }

    /// Legacy `encodeTabular`.
    fn tabular(header_prefix: &str, items: &[Json], fields: &[String], depth: usize) -> String {
        let prefix = indent(depth);
        let refs: Vec<&Json> = items.iter().collect();
        let flattened: Vec<(&str, Vec<Leaf>)> = fields
            .iter()
            .filter_map(|field| {
                flattenable(&refs, field, "")
                    .filter(|leaves| !leaves.is_empty())
                    .map(|leaves| (field.as_str(), leaves))
            })
            .collect();
        let leaves_of = |field: &str| {
            flattened
                .iter()
                .find(|(name, _)| *name == field)
                .map(|(_, leaves)| leaves)
        };
        let gt_fields: Vec<&str> = fields
            .iter()
            .map(String::as_str)
            .filter(|field| leaves_of(field).is_none() && field.contains('>'))
            .collect();
        let mut columns: Vec<Column> = Vec::new();
        for field in fields {
            if gt_fields.contains(&field.as_str()) {
                continue;
            }
            match leaves_of(field) {
                Some(leaves) => {
                    for leaf in leaves {
                        columns.push(Column {
                            header: key(&leaf.path),
                            field,
                            keys: Some(&leaf.keys),
                        });
                    }
                }
                None => columns.push(Column {
                    header: key(field),
                    field,
                    keys: None,
                }),
            }
        }
        if columns.is_empty() {
            return expanded(header_prefix, items, depth);
        }
        let mut inline_schemas: Vec<(&str, Vec<String>)> = Vec::new();
        let mut shared_schemas: Vec<(&str, Vec<String>)> = Vec::new();
        for field in fields {
            if leaves_of(field).is_some() {
                continue;
            }
            if let Some(schema) = inline_schema_fields(items, field) {
                inline_schemas.push((field, schema));
            }
            if let Some(schema) = shared_array_schema(items, field) {
                shared_schemas.push((field, schema));
            }
        }
        let schema_of = |schemas: &[(&str, Vec<String>)], field: &str| {
            schemas.iter().position(|(name, _)| *name == field)
        };
        let headers: Vec<&str> = columns
            .iter()
            .map(|column| column.header.as_str())
            .collect();
        let mut out = format!(
            "{header_prefix}[{}]{{{}}}\n",
            items.len(),
            headers.join(",")
        );
        for (index, item) in items.iter().enumerate() {
            let mut cells: Vec<String> = Vec::new();
            let mut attachments: Vec<Attachment> = Vec::new();
            let mut row_has_attachment = false;
            for column in &columns {
                if let Some(keys) = column.keys {
                    let cell = match get(item, &keys[0]) {
                        None => "~".to_owned(),
                        Some(Json::Null) => "-".to_owned(),
                        Some(_) => match resolve(item, keys) {
                            None => "~".to_owned(),
                            Some(Json::Null) => "-".to_owned(),
                            Some(value) => scalar(value, Some('|')),
                        },
                    };
                    cells.push(cell);
                    continue;
                }
                let Some(value) = get(item, column.field) else {
                    cells.push("~".to_owned());
                    continue;
                };
                match value {
                    Json::Null => cells.push("-".to_owned()),
                    Json::Object(_) | Json::Array(_) => {
                        let inline = schema_of(&inline_schemas, column.field)
                            .filter(|_| is_object(value))
                            .map(|position| inline_schemas[position].1.as_slice());
                        match inline {
                            Some(schema) => {
                                if index == 0 {
                                    let names: Vec<String> =
                                        schema.iter().map(|name| key(name)).collect();
                                    cells.push(format!("^{{{}}}", names.join(",")));
                                } else {
                                    cells.push("^".to_owned());
                                }
                            }
                            None => cells.push("^".to_owned()),
                        }
                        attachments.push(Attachment {
                            name: column.field,
                            value,
                            inline,
                        });
                        row_has_attachment = true;
                    }
                    _ => cells.push(scalar(value, Some('|'))),
                }
            }
            for field in &gt_fields {
                if let Some(value) = get(item, field) {
                    row_has_attachment = true;
                    attachments.push(Attachment {
                        name: field,
                        value,
                        inline: None,
                    });
                }
            }
            let row = cells.join("|");
            if row_has_attachment {
                out.push_str(&format!("{prefix}@{index} {row}\n"));
            } else {
                out.push_str(&format!("{prefix}{row}\n"));
            }
            for attachment in attachments {
                let name = key(attachment.name);
                if let Some(schema) = attachment.inline {
                    let values: Vec<String> = schema
                        .iter()
                        .map(|field| match get(attachment.value, field) {
                            None => "~".to_owned(),
                            Some(value) => scalar(value, Some('|')),
                        })
                        .collect();
                    out.push_str(&format!("{prefix}{}\n", values.join("|")));
                    continue;
                }
                match attachment.value {
                    Json::Array(rows) => {
                        let shared = schema_of(&shared_schemas, attachment.name)
                            .map(|position| shared_schemas[position].1.as_slice());
                        match shared {
                            Some(shared) if index > 0 => out.push_str(&attachment_array_shared(
                                &prefix,
                                &name,
                                rows,
                                depth + 2,
                                shared,
                            )),
                            _ => out.push_str(&attachment_array(&prefix, &name, rows, depth + 2)),
                        }
                    }
                    Json::Object(inner) => {
                        out.push_str(&format!("{prefix}.{name} {{}}\n"));
                        out.push_str(&object(inner, depth + 2));
                    }
                    Json::Null => out.push_str(&format!("{prefix}.{name} =-\n")),
                    value => out.push_str(&format!("{prefix}.{name} ={}\n", scalar(value, None))),
                }
            }
        }
        out
    }

    fn attachment_array(prefix: &str, name: &str, items: &[Json], depth: usize) -> String {
        if items.is_empty() {
            return format!("{prefix}.{name} [0]\n");
        }
        if all_primitives(items) {
            return format!("{prefix}.{name} [{}]: {}\n", items.len(), scalars(items));
        }
        let header = format!("{prefix}.{name} ");
        match tabular_fields(items) {
            Some(fields) => tabular(&header, items, &fields, depth),
            None => expanded(&header, items, depth),
        }
    }

    fn attachment_array_shared(
        prefix: &str,
        name: &str,
        items: &[Json],
        depth: usize,
        shared: &[String],
    ) -> String {
        if items.is_empty() {
            return format!("{prefix}.{name} [0]\n");
        }
        if all_primitives(items) {
            return format!("{prefix}.{name} [{}]: {}\n", items.len(), scalars(items));
        }
        if tabular_fields(items).is_some_and(|fields| fields == shared) {
            let row_prefix = indent(depth);
            let mut out = format!("{prefix}.{name} [{}]\n", items.len());
            for item in items {
                let cells: Vec<String> = shared
                    .iter()
                    .map(|field| match get(item, field) {
                        None => "~".to_owned(),
                        Some(Json::Null) => "-".to_owned(),
                        Some(value) => scalar(value, Some('|')),
                    })
                    .collect();
                out.push_str(&format!("{row_prefix}{}\n", cells.join("|")));
            }
            return out;
        }
        attachment_array(prefix, name, items, depth)
    }

    fn expanded(header_prefix: &str, items: &[Json], depth: usize) -> String {
        let prefix = indent(depth);
        let mut out = format!("{header_prefix}[{}]\n", items.len());
        for (index, item) in items.iter().enumerate() {
            match item {
                Json::Array(inner) => out.push_str(&expanded_item(&prefix, index, inner, depth)),
                Json::Object(fields) => {
                    out.push_str(&format!("{prefix}@{index} {{}}\n"));
                    out.push_str(&object(fields, depth + 1));
                }
                _ => out.push_str(&format!("{prefix}@{index} ={}\n", scalar(item, None))),
            }
        }
        out
    }

    fn expanded_item(prefix: &str, index: usize, items: &[Json], depth: usize) -> String {
        if items.is_empty() {
            return format!("{prefix}@{index} [0]\n");
        }
        if all_primitives(items) {
            return format!("{prefix}@{index} [{}]: {}\n", items.len(), scalars(items));
        }
        let header = format!("{prefix}@{index} ");
        match tabular_fields(items) {
            Some(fields) => tabular(&header, items, &fields, depth + 1),
            None => expanded(&header, items, depth + 1),
        }
    }
}

/// The TOON encoder (`@toon-format/toon` 4.4.0 `encode`, comma delimiter,
/// two-space indent).
mod toon {
    use super::{entries, get, is_object, is_primitive, js_number, Json};

    struct Field {
        name: String,
        children: Option<Vec<Field>>,
    }

    /// `/^[+-]?\d+(?:\.\d+)?(?:e[+-]?\d+)?$/i`.
    fn numeric_like(text: &str) -> bool {
        let bytes = text.as_bytes();
        let mut at = 0;
        let digits = |at: &mut usize| {
            let start = *at;
            while *at < bytes.len() && bytes[*at].is_ascii_digit() {
                *at += 1;
            }
            *at > start
        };
        if matches!(bytes.first(), Some(b'+' | b'-')) {
            at += 1;
        }
        if !digits(&mut at) {
            return false;
        }
        if bytes.get(at) == Some(&b'.') {
            at += 1;
            if !digits(&mut at) {
                return false;
            }
        }
        if matches!(bytes.get(at), Some(b'e' | b'E')) {
            at += 1;
            if matches!(bytes.get(at), Some(b'+' | b'-')) {
                at += 1;
            }
            if !digits(&mut at) {
                return false;
            }
        }
        at == bytes.len()
    }

    /// Legacy `isSafeUnquoted` with the comma delimiter.
    fn safe(text: &str) -> bool {
        !(text.is_empty()
            || text.starts_with([' ', '\t'])
            || text.ends_with([' ', '\t'])
            || matches!(text, "true" | "false" | "null")
            || numeric_like(text)
            || text.contains([':', '"', '\\', '[', ']', '{', '}', ','])
            || text.chars().any(|c| (c as u32) < 0x20)
            || text.starts_with(['-', '#']))
    }

    /// Legacy `escapeString`.
    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    fn literal(text: &str) -> String {
        if safe(text) {
            text.to_owned()
        } else {
            format!("\"{}\"", escape(text))
        }
    }

    /// Legacy `encodeKey`: `/^[A-Z_][\w.]*$/i` bare, else quoted.
    fn key(name: &str) -> String {
        let bare = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if bare {
            name.to_owned()
        } else {
            format!("\"{}\"", escape(name))
        }
    }

    fn primitive(value: &Json) -> String {
        match value {
            Json::Null => "null".to_owned(),
            Json::Bool(value) => value.to_string(),
            Json::Number(value) => js_number(*value),
            Json::String(text) => literal(text),
            Json::Array(_) | Json::Object(_) => String::new(),
        }
    }

    fn joined(values: &[&Json]) -> String {
        values
            .iter()
            .map(|value| primitive(value))
            .collect::<Vec<_>>()
            .join(",")
    }

    fn field_segment(fields: &[Field]) -> String {
        fields
            .iter()
            .map(|field| match &field.children {
                Some(children) => format!("{}{{{}}}", key(&field.name), field_segment(children)),
                None => key(&field.name),
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Legacy `formatHeader`.
    fn header(length: usize, name: Option<&str>, fields: Option<&[Field]>, keyed: bool) -> String {
        let mut out = name.map(key).unwrap_or_default();
        out.push_str(&format!("[{length}{}]", if keyed { ":" } else { "" }));
        if let Some(fields) = fields {
            out.push_str(&format!("{{{}}}", field_segment(fields)));
        }
        out.push(':');
        out
    }

    /// Legacy `extractTabularFields`.
    fn tabular_fields(rows: &[&Json]) -> Option<Vec<Field>> {
        let first: Vec<&str> = entries(rows.first()?)
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        if first.is_empty() {
            return None;
        }
        for row in rows {
            if entries(row).len() != first.len()
                || first.iter().any(|name| get(row, name).is_none())
            {
                return None;
            }
        }
        first
            .iter()
            .map(|name| {
                let values: Vec<&Json> = rows.iter().filter_map(|row| get(row, name)).collect();
                classify(name, &values)
            })
            .collect()
    }

    /// Legacy `classifyColumn`.
    fn classify(name: &str, values: &[&Json]) -> Option<Field> {
        if values.iter().all(|value| is_primitive(value)) {
            return Some(Field {
                name: name.to_owned(),
                children: None,
            });
        }
        if !values.iter().all(|value| non_empty_object(value)) {
            return None;
        }
        Some(Field {
            name: name.to_owned(),
            children: Some(tabular_fields(values)?),
        })
    }

    fn non_empty_object(value: &Json) -> bool {
        is_object(value) && !entries(value).is_empty()
    }

    /// Legacy `extractKeyedTabularFields`.
    fn keyed_fields(fields: &[(String, Json)]) -> Option<Vec<Field>> {
        if fields.len() < 2 || !fields.iter().all(|(_, value)| non_empty_object(value)) {
            return None;
        }
        let values: Vec<&Json> = fields.iter().map(|(_, value)| value).collect();
        tabular_fields(&values)
    }

    fn leaves<'a>(row: &'a Json, fields: &[Field], out: &mut Vec<&'a Json>) {
        for field in fields {
            let Some(value) = get(row, &field.name) else {
                continue;
            };
            match &field.children {
                Some(children) => leaves(value, children, out),
                None => out.push(value),
            }
        }
    }

    fn row_text(row: &Json, fields: &[Field]) -> String {
        let mut values = Vec::new();
        leaves(row, fields, &mut values);
        joined(&values)
    }

    fn line(depth: usize, content: &str) -> String {
        format!("{}{content}", " ".repeat(2 * depth))
    }

    fn list_item(depth: usize, content: &str) -> String {
        line(depth, &format!("- {content}"))
    }

    fn inline(values: &[Json], name: Option<&str>) -> String {
        let head = header(values.len(), name, None, false);
        if values.is_empty() {
            return head;
        }
        let refs: Vec<&Json> = values.iter().collect();
        format!("{head} {}", joined(&refs))
    }

    fn all_primitives(values: &[Json]) -> bool {
        values.iter().all(is_primitive)
    }

    pub(super) fn encode(items: &[Json]) -> String {
        let mut lines = Vec::new();
        array_lines(None, items, 0, &mut lines);
        lines.join("\n")
    }

    fn array_lines(name: Option<&str>, items: &[Json], depth: usize, lines: &mut Vec<String>) {
        if items.is_empty() {
            lines.push(line(
                depth,
                &name.map_or_else(|| "[]".to_owned(), |name| format!("{}: []", key(name))),
            ));
            return;
        }
        if all_primitives(items) {
            lines.push(line(depth, &inline(items, name)));
            return;
        }
        if items
            .iter()
            .all(|item| matches!(item, Json::Array(inner) if all_primitives(inner)))
        {
            lines.push(line(depth, &header(items.len(), name, None, false)));
            for item in items {
                if let Json::Array(inner) = item {
                    lines.push(list_item(depth + 1, &inline(inner, None)));
                }
            }
            return;
        }
        if items.iter().all(is_object) {
            let refs: Vec<&Json> = items.iter().collect();
            if let Some(fields) = tabular_fields(&refs) {
                lines.push(line(
                    depth,
                    &header(items.len(), name, Some(&fields), false),
                ));
                for item in items {
                    lines.push(line(depth + 1, &row_text(item, &fields)));
                }
                return;
            }
        }
        lines.push(line(depth, &header(items.len(), name, None, false)));
        for item in items {
            list_item_value(item, depth + 1, lines);
        }
    }

    fn object_lines(fields: &[(String, Json)], depth: usize, lines: &mut Vec<String>) {
        for (name, value) in fields {
            key_value(name, value, depth, lines);
        }
    }

    fn key_value(name: &str, value: &Json, depth: usize, lines: &mut Vec<String>) {
        match value {
            Json::Array(items) => array_lines(Some(name), items, depth, lines),
            Json::Object(inner) => {
                if let Some(fields) = keyed_fields(inner) {
                    keyed_object_lines(Some(name), inner, &fields, depth, lines);
                    return;
                }
                lines.push(line(depth, &format!("{}:", key(name))));
                if !inner.is_empty() {
                    object_lines(inner, depth + 1, lines);
                }
            }
            value => lines.push(line(depth, &format!("{}: {}", key(name), primitive(value)))),
        }
    }

    fn keyed_object_lines(
        name: Option<&str>,
        inner: &[(String, Json)],
        fields: &[Field],
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        lines.push(line(depth, &header(inner.len(), name, Some(fields), true)));
        keyed_rows(inner, fields, depth + 1, lines);
    }

    fn keyed_rows(
        inner: &[(String, Json)],
        fields: &[Field],
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        for (entry, value) in inner {
            lines.push(line(
                depth,
                &format!("{}: {}", key(entry), row_text(value, fields)),
            ));
        }
    }

    /// Legacy `encodeObjectAsListItemLines`.
    fn object_list_item(fields: &[(String, Json)], depth: usize, lines: &mut Vec<String>) {
        let Some(((first_name, first_value), rest)) = fields.split_first() else {
            lines.push(line(depth, "-"));
            return;
        };
        if let Json::Array(rows) = first_value {
            if rows.iter().all(is_object) {
                let refs: Vec<&Json> = rows.iter().collect();
                if let Some(table) = tabular_fields(&refs) {
                    lines.push(list_item(
                        depth,
                        &header(rows.len(), Some(first_name.as_str()), Some(&table), false),
                    ));
                    for row in rows {
                        lines.push(line(depth + 2, &row_text(row, &table)));
                    }
                    object_lines(rest, depth + 1, lines);
                    return;
                }
            }
        }
        if let Json::Object(inner) = first_value {
            if let Some(table) = keyed_fields(inner) {
                lines.push(list_item(
                    depth,
                    &header(inner.len(), Some(first_name.as_str()), Some(&table), true),
                ));
                keyed_rows(inner, &table, depth + 2, lines);
                object_lines(rest, depth + 1, lines);
                return;
            }
        }
        let name = key(first_name);
        match first_value {
            Json::Array(items) if items.is_empty() => {
                lines.push(list_item(depth, &format!("{name}: []")));
            }
            Json::Array(items) if all_primitives(items) => {
                lines.push(list_item(depth, &format!("{name}{}", inline(items, None))));
            }
            Json::Array(items) => {
                lines.push(list_item(
                    depth,
                    &format!("{name}{}", header(items.len(), None, None, false)),
                ));
                for item in items {
                    list_item_value(item, depth + 2, lines);
                }
            }
            Json::Object(inner) => {
                lines.push(list_item(depth, &format!("{name}:")));
                if !inner.is_empty() {
                    object_lines(inner, depth + 2, lines);
                }
            }
            value => lines.push(list_item(depth, &format!("{name}: {}", primitive(value)))),
        }
        object_lines(rest, depth + 1, lines);
    }

    /// Legacy `encodeListItemValueLines`.
    fn list_item_value(value: &Json, depth: usize, lines: &mut Vec<String>) {
        match value {
            Json::Array(items) if all_primitives(items) => {
                lines.push(list_item(depth, &inline(items, None)));
            }
            Json::Array(items) => {
                lines.push(list_item(depth, &header(items.len(), None, None, false)));
                for item in items {
                    list_item_value(item, depth + 1, lines);
                }
            }
            Json::Object(fields) => object_list_item(fields, depth, lines),
            value => lines.push(list_item(depth, &primitive(value))),
        }
    }
}

/// Legacy `pickSmallestEncoding`: GCF unless TOON is strictly smaller.
fn smallest_encoding(items: &[Json]) -> String {
    let gcf = format!("```gcf-generic\n{}\n```", gcf::encode(items));
    let toon = format!("```toon\n{}\n```", toon::encode(items));
    if units(&toon) < units(&gcf) {
        toon
    } else {
        gcf
    }
}

/// Legacy `tryCompactJson`.
fn compact_json(json: &str, min_rows: usize) -> Option<String> {
    let Ok(Json::Array(items)) = serde_json::from_str::<Json>(json) else {
        return None;
    };
    if items.len() < min_rows || !items.iter().all(is_object) {
        return None;
    }
    let compact = smallest_encoding(&items);
    (units(&compact) < units(json)).then_some(compact)
}

/// Legacy `crushText`: the whole text as an array, else every ```json fence.
fn crush_text(text: &str, min_rows: usize) -> String {
    if text.trim_start_matches(js_space).starts_with('[') {
        if let Some(compact) = compact_json(js_trim(text), min_rows) {
            return compact;
        }
    }
    const OPEN: &str = "```json\n";
    const CLOSE: &str = "\n```";
    let mut out = String::new();
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find(OPEN) {
        let start = search + found;
        let inner = start + OPEN.len();
        let Some(close) = text[inner..].find(CLOSE) else {
            break;
        };
        let end = inner + close + CLOSE.len();
        if let Some(compact) = compact_json(js_trim(&text[inner..inner + close]), min_rows) {
            out.push_str(&text[copied..start]);
            out.push_str(&compact);
            copied = end;
        }
        search = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Legacy `crushMessages`: the compacted messages when any changed.
pub(crate) fn crush_messages(messages: &[Value], min_rows: u32) -> Option<Vec<Value>> {
    let min_rows = min_rows as usize;
    let mut changed = false;
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message.get("role").and_then(Value::as_str);
        let mut next = message.clone();
        if role != Some("system") && role != Some("developer") {
            let mut crush = |text: &mut String| {
                let crushed = crush_text(text, min_rows);
                if crushed != *text {
                    *text = crushed;
                    changed = true;
                }
            };
            match next.get_mut("content") {
                Some(Value::String(text)) => crush(text),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        if part.get("type").and_then(Value::as_str) != Some("text") {
                            continue;
                        }
                        if let Some(Value::String(text)) = part.get_mut("text") {
                            crush(text);
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(next);
    }
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headroom_compacts_like_the_legacy_engine() {
        let oracle: Value = serde_json::from_str(include_str!("headroom_oracle.json")).unwrap();
        for (name, case) in oracle["encodings"].as_object().unwrap() {
            let Json::Array(items) =
                serde_json::from_str::<Json>(case["json"].as_str().unwrap()).unwrap()
            else {
                panic!("{name} is not an array");
            };
            assert_eq!(
                gcf::encode(&items),
                case["gcf"].as_str().unwrap(),
                "gcf of {name}"
            );
            assert_eq!(
                toon::encode(&items),
                case["toon"].as_str().unwrap(),
                "toon of {name}"
            );
            assert_eq!(
                smallest_encoding(&items),
                case["pick"].as_str().unwrap(),
                "pick of {name}"
            );
        }
        for case in oracle["textCases"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let min_rows = case["minRows"].as_u64().unwrap() as usize;
            assert_eq!(
                crush_text(text, min_rows),
                case["out"].as_str().unwrap(),
                "text {text:?} at {min_rows}"
            );
        }
        for case in oracle["applyCases"].as_array().unwrap() {
            let messages = case["messages"].as_array().unwrap();
            let min_rows = case["minRows"].as_u64().unwrap() as u32;
            let crushed = crush_messages(messages, min_rows);
            assert_eq!(crushed.is_some(), case["compressed"] == true, "{case}");
            assert_eq!(
                Value::Array(crushed.unwrap_or_else(|| messages.clone())),
                case["out"]
            );
        }
    }
}
