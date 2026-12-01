//! The `caveman` engine of the legacy built-in stacked pipeline, ported from
//! `cavemanCompress` (`open-sse/services/compression/caveman.ts`) with its
//! English rule packs (`rules/en/*.json`, loaded in file order like
//! `loadAllRulesForLanguage`), the preservation of code, links, math and
//! other structure (`preservation.ts`) and the validation that falls back to
//! the original text when a preserved span changed (`validation.ts`).
//!
//! Caveman is lossy by design: it deletes pleasantries, hedges and filler,
//! shortens stock phrases and, at the `ultra` intensity, abbreviates common
//! words. The rule patterns are JavaScript regular expressions; they run on
//! `regress`, an ECMAScript regex engine, so lookbehind, `\b` and the
//! case-insensitive matching follow the legacy semantics. The rule packs of
//! the eleven legacy languages are embedded (`caveman_rules.json`); without
//! a language configuration the English pack runs, with one (the operator's
//! `languageConfig`, or the default combo's) the language is the configured
//! one or, with auto-detection, `detectCompressionLanguage` of each text.
//! Divergence: a pattern runs on code points, where JavaScript without the
//! `u` flag sees surrogate halves (only `.`-like classes on astral
//! characters differ).
//! Pinned to `caveman_oracle.json`, generated from the legacy modules.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

/// A JavaScript regular expression with its `g` flag.
pub(crate) struct JsRegex {
    regex: regress::Regex,
    global: bool,
}

impl JsRegex {
    pub(crate) fn new(pattern: &str, flags: &str) -> Result<Self, regress::Error> {
        Ok(Self {
            regex: regress::Regex::with_flags(pattern, flags)?,
            global: flags.contains('g'),
        })
    }

    fn compiled(pattern: &str, flags: &str) -> Self {
        Self::new(pattern, flags).expect("legacy pattern")
    }

    /// The number of matches of `text.match(globalPattern)`.
    pub(crate) fn count(&self, text: &str) -> usize {
        self.regex.find_iter(text).count()
    }

    /// `RegExp.prototype.test` from index 0.
    pub(crate) fn test(&self, text: &str) -> bool {
        self.regex.find(text).is_some()
    }

    /// `String.prototype.replace` with a replacement function.
    pub(crate) fn replace_with(
        &self,
        text: &str,
        mut replacement: impl FnMut(&regress::Match) -> String,
    ) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for found in self.regex.find_iter(text) {
            out.push_str(&text[last..found.start()]);
            out.push_str(&replacement(&found));
            last = found.end();
            if !self.global {
                break;
            }
        }
        out.push_str(&text[last..]);
        out
    }

    /// `String.prototype.replace` with a replacement string (`$$`, `$&`,
    /// `` $` ``, `$'` and `$n` substitutions).
    pub(crate) fn replace(&self, text: &str, replacement: &str) -> String {
        self.replace_with(text, |found| substitute(found, text, replacement))
    }
}

/// JavaScript `GetSubstitution` without named groups.
fn substitute(found: &regress::Match, text: &str, replacement: &str) -> String {
    if !replacement.contains('$') {
        return replacement.to_owned();
    }
    let group = |index: usize| {
        found
            .group(index)
            .map_or(String::new(), |range| text[range].to_owned())
    };
    let captures = found.captures.len();
    let chars: Vec<char> = replacement.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c != '$' || index + 1 >= chars.len() {
            out.push(c);
            index += 1;
            continue;
        }
        match chars[index + 1] {
            '$' => {
                out.push('$');
                index += 2;
            }
            '&' => {
                out.push_str(found.as_str(text));
                index += 2;
            }
            '`' => {
                out.push_str(&text[..found.start()]);
                index += 2;
            }
            '\'' => {
                out.push_str(&text[found.end()..]);
                index += 2;
            }
            digit @ '0'..='9' => {
                let one = digit as usize - '0' as usize;
                let two = chars
                    .get(index + 2)
                    .filter(|next| next.is_ascii_digit())
                    .map(|next| one * 10 + (*next as usize - '0' as usize));
                match two {
                    Some(number) if (1..=captures).contains(&number) => {
                        out.push_str(&group(number));
                        index += 3;
                    }
                    _ if (1..=captures).contains(&one) => {
                        out.push_str(&group(one));
                        index += 2;
                    }
                    _ => {
                        out.push('$');
                        index += 1;
                    }
                }
            }
            _ => {
                out.push('$');
                index += 1;
            }
        }
    }
    out
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Intensity {
    #[default]
    Lite,
    Full,
    Ultra,
}

impl Intensity {
    fn rank(self) -> u8 {
        match self {
            Self::Lite => 0,
            Self::Full => 1,
            Self::Ultra => 2,
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "lite" => Some(Self::Lite),
            "full" => Some(Self::Full),
            "ultra" => Some(Self::Ultra),
            _ => None,
        }
    }
}

/// The options of legacy `cavemanCompress` (a merged `CavemanConfig`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CavemanOptions {
    pub(crate) enabled: bool,
    pub(crate) compress_roles: Vec<String>,
    pub(crate) skip_rules: Vec<String>,
    pub(crate) min_message_length: usize,
    pub(crate) preserve_patterns: Vec<String>,
    pub(crate) intensity: Intensity,
    /// The legacy language fields; `None` runs the English pack.
    pub(crate) language: Option<LanguageOptions>,
}

/// Legacy `language`, `autoDetectLanguage` and `enabledLanguagePacks`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LanguageOptions {
    pub(crate) default: String,
    pub(crate) auto_detect: bool,
    pub(crate) packs: Vec<String>,
}

impl LanguageOptions {
    /// The language whose pack compresses a text (legacy `cavemanCompress`).
    fn resolve(&self, text: &str) -> String {
        let detected = if self.auto_detect {
            detect_language(text).to_owned()
        } else {
            self.default.clone()
        };
        if self.auto_detect || self.packs.contains(&detected) {
            detected
        } else if self.packs.iter().any(|pack| pack == "en") {
            "en".to_owned()
        } else {
            detected
        }
    }
}

/// The languages with a rule pack.
pub(crate) const LANGUAGES: [&str; 11] = [
    "de", "en", "es", "fr", "hu", "id", "it", "ja", "pt-BR", "ru", "zh",
];

/// The Han and kana tests and the keyword hints of each language.
type LanguageHints = (JsRegex, JsRegex, Vec<(&'static str, Vec<JsRegex>)>);

/// Legacy `detectCompressionLanguage`: Han without kana is Chinese, else the
/// language with the most native keyword hits (the earlier one on a tie),
/// English without any.
pub(crate) fn detect_language(text: &str) -> &'static str {
    static HINTS: OnceLock<LanguageHints> = OnceLock::new();
    let (han, kana, hints) = HINTS.get_or_init(|| {
        let compile = |pattern: &str, flags: &str| JsRegex::compiled(pattern, flags);
        (
            compile("[\\u4e00-\\u9fff]", ""),
            compile("[\\u3040-\\u30ff]", ""),
            vec![
                ("it", vec![compile("\\b(?:perche|perché|pero|però|cioe|cioè|quindi|potresti|vorrei|adesso|errore|grazie|devo|voglio|questo|quello|anche|sono|molto)\\b", "gi")]),
                ("pt-BR", vec![compile("\\b(?:voce|você|preciso|arquivo|codigo|código|erro|falha|obrigado)\\b", "gi")]),
                ("es", vec![compile("\\b(?:necesito|archivo|codigo|código|fallo|gracias|puedes)\\b", "gi")]),
                ("de", vec![compile("\\b(?:ich|datei|fehler|bitte|kannst|konfiguration|danke)\\b", "gi")]),
                ("fr", vec![compile("\\b(?:fichier|erreur|merci|peux|besoin)\\b", "gi")]),
                ("ru", vec![
                    compile("\\b(?:\\u044d\\u0442\\u043e|\\u0447\\u0442\\u043e|\\u043a\\u0430\\u043a|\\u0435\\u0441\\u043b\\u0438|\\u0447\\u0442\\u043e\\u0431\\u044b|\\u043a\\u043e\\u0442\\u043e\\u0440\\u044b\\u0439|\\u043c\\u043e\\u0436\\u0435\\u0442|\\u043d\\u0443\\u0436\\u043d\\u043e|\\u0435\\u0441\\u0442\\u044c|\\u0431\\u044b\\u043b\\u043e|\\u0431\\u0443\\u0434\\u0435\\u0442|\\u043c\\u043e\\u0436\\u043d\\u043e|\\u0434\\u043e\\u043b\\u0436\\u0435\\u043d|\\u0444\\u0430\\u0439\\u043b|\\u043e\\u0448\\u0438\\u0431\\u043a\\u0430|\\u043f\\u0440\\u043e\\u0431\\u043b\\u0435\\u043c\\u0430|\\u0434\\u0430\\u043d\\u043d\\u044b\\u0435)\\b", "gi"),
                    compile("[\\u0430-\\u044f\\u0451]", "gi"),
                ]),
                ("ja", vec![compile("[\\u3040-\\u30ff]", "g")]),
                ("hu", vec![compile("\\b(?:kérlek|tudnád|szeretném|magyarázd|mutasd|miért|hogyan|függvény|beállítás|adatbázis|következő|problémám|megoldani|hiba|fájl)\\b", "gi")]),
                ("id", vec![compile("\\b(?:saya|kamu|anda|dengan|untuk|yang|tidak|bisa|terima\\s+kasih|dari)\\b", "gi")]),
            ],
        )
    });
    if han.test(text) && !kana.test(text) {
        return "zh";
    }
    let mut best = "en";
    let mut best_score = 0;
    for (language, patterns) in hints {
        let score: usize = patterns.iter().map(|pattern| pattern.count(text)).sum();
        if score > best_score {
            best_score = score;
            best = *language;
        }
    }
    best
}

/// Legacy `DEFAULT_CAVEMAN_CONFIG.preservePatterns`.
pub(crate) fn default_preserve_patterns() -> Vec<String> {
    [
        "```[\\s\\S]*?```",
        "`[^`\\n]+`",
        "\\b(https?://\\S+)",
        "(?:^|\\s)(\\.{0,2}/[\\w./\\-]+)",
        "^\\s*(Error|TypeError|RangeError|SyntaxError|ReferenceError):",
        "^\\s+at\\s",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRule {
    name: String,
    pattern: String,
    #[serde(default)]
    replacement: Option<String>,
    #[serde(default)]
    replacement_map: Option<HashMap<String, String>>,
    #[serde(default)]
    flags: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    min_intensity: Option<Intensity>,
}

enum Replacement {
    Text(String),
    /// Legacy `compileReplacement` of a `replacementMap`: the normalized
    /// match, else the fallback, else the match itself.
    Map {
        map: HashMap<String, String>,
        fallback: Option<String>,
    },
}

struct Rule {
    name: String,
    regex: JsRegex,
    replacement: Replacement,
    context: String,
    min_intensity: Intensity,
}

/// Legacy `normalizeReplacementKey`.
fn replacement_key(value: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in js_trim(value).chars() {
        if js_space(c) {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    out.to_lowercase()
}

/// The rules of a language pack, in loader order (the English pack for a
/// language without one, which the settings never select).
fn rules(language: &str) -> &'static [Rule] {
    static RULES: OnceLock<HashMap<String, Vec<Rule>>> = OnceLock::new();
    let packs = RULES.get_or_init(|| {
        let packs: HashMap<String, Vec<FileRule>> =
            serde_json::from_str(include_str!("caveman_rules.json")).expect("rule packs");
        packs
            .into_iter()
            .map(|(language, rules)| (language, compile_rules(rules)))
            .collect()
    });
    packs
        .get(language)
        .or_else(|| packs.get("en"))
        .map_or(&[], Vec::as_slice)
}

fn compile_rules(rules: Vec<FileRule>) -> Vec<Rule> {
    {
        rules
            .into_iter()
            .map(|rule| Rule {
                regex: JsRegex::compiled(&rule.pattern, rule.flags.as_deref().unwrap_or("gi")),
                replacement: match rule.replacement_map {
                    Some(map) => Replacement::Map {
                        map: map
                            .into_iter()
                            .map(|(key, value)| (replacement_key(&key), value))
                            .collect(),
                        fallback: rule.replacement,
                    },
                    None => Replacement::Text(rule.replacement.unwrap_or_default()),
                },
                context: rule.context.unwrap_or_else(|| "all".to_owned()),
                min_intensity: rule.min_intensity.unwrap_or_default(),
                name: rule.name,
            })
            .collect()
    }
}

/// The rule names with a keyword prefilter in legacy `RULE_KEYWORDS`; for a
/// rule pack rule the prefilter is its own pattern on the lowercased text.
const KEYWORD_RULES: &[&str] = &[
    "redundant_phrasing",
    "redundant_because",
    "redundant_directive",
    "pleasantries",
    "polite_framing",
    "hedging",
    "verbose_instructions",
    "filler_adverbs",
    "filler_phrases",
    "redundant_openers",
    "verbose_requests",
    "leader_phrases",
    "self_reference",
    "excessive_gratitude",
    "qualifier_removal",
    "softeners",
    "uncertainty_fillers",
    "assistant_fillers",
    "compound_collapse",
    "explanatory_prefix",
    "question_to_directive",
    "context_setup",
    "intent_clarification",
    "background_removal",
    "meta_commentary",
    "purpose_statement",
    "list_conjunction",
    "purpose_phrases",
    "redundant_quantifiers",
    "all_quantifier",
    "verbose_connectors",
    "transition_removal",
    "emphasis_removal",
    "passive_voice",
    "repeated_context",
    "repeated_question",
    "reestablished_context",
    "summary_replacement",
    "ultra_abbreviations",
    "ultra_config_abbreviation",
    "ultra_function_abbreviation",
    "ultra_request_abbreviation",
    "ultra_response_abbreviation",
    "ultra_implementation_abbreviation",
    "ultra_authentication_abbreviation",
    "ultra_authorization_abbreviation",
    "ultra_application_abbreviation",
    "ultra_dependency_abbreviation",
    "ultra_common_abbreviations",
];

struct Patterns {
    article_hint: JsRegex,
    protected: JsRegex,
    regions: Vec<JsRegex>,
    built_ins: Vec<JsRegex>,
    cleanup: [JsRegex; 7],
    recapitalize: JsRegex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        article_hint: JsRegex::compiled(r"\b(?:a|an|the)\b", ""),
        protected: JsRegex::compiled(
            r#"```|~~~|`|https?:\/\/|\[[^\]\n]{1,1000}\]\([^)[ \t\n]{1,2000}(?:[ \t]+"[^"]{0,1000}")?\)|^#{1,6}\s+|^[ \t]*\|(?:[^|\n]{0,1000}\|){1,100}[ \t]*$|\$\$|\\\[|\\begin\{|^\s*#(?:set|show|let|import|include)\b|\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b|\bprocess\.env\.[A-Za-z_][A-Za-z0-9_]*\b|\$[A-Z_][A-Z0-9_]*\b|\b\d+(?:\.\d+){1,3}(?:[-+][A-Za-z0-9.-]+)?\b|\b[a-zA-Z_$][\w$]*(?:\.[a-zA-Z_$][\w$]*)+\(\)?|\b[A-Za-z_$][\w$]*[ \t]*\([^()\n]{0,1000}\)|(?:^|\s)(?:\.{0,2}\/[A-Za-z0-9_@./-]+|[A-Za-z]:\\[A-Za-z0-9_.\\/-]+)|\b(?:TypeError|ReferenceError|SyntaxError|RangeError|URIError|EvalError|Error|Exception):[^\n]{0,1000}"#,
            "im",
        ),
        regions: [
            r"<system-reminder>[\s\S]*?<\/system-reminder>",
            r"<instructions?>[\s\S]*?<\/instructions?>",
            r"<project[- ]instructions?>[\s\S]*?<\/project[- ]instructions?>",
        ]
        .into_iter()
        .map(|pattern| JsRegex::compiled(pattern, "g"))
        .collect(),
        built_ins: [
            (r"\$\$[\s\S]*?\$\$", "g"),
            (r"\\\[[\s\S]*?\\\]", "g"),
            (
                r"(?<!\$)\$(?![\s$\d])(?:\\.|[^$\n\\]){1,160}?(?<!\s)\$(?!\$)",
                "g",
            ),
            (r"\\begin\{[A-Za-z*]+\}[\s\S]*?\\end\{[A-Za-z*]+\}", "g"),
            (r"^#{1,6}\s+.+$", "gm"),
            (r"^\s*\|.*\|\s*$", "gm"),
            (r"^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+\|?\s*$", "gm"),
            (r"^\s*#(?:set|show|let|import|include)\b.+$", "gm"),
            (r"`[^`\n]+`", "g"),
            (r#"\[[^\]\n]+\]\([^) \n]+(?:\s+"[^"]*")?\)"#, "g"),
            (r#"\bhttps?:\/\/[^\s)\]"'>]+"#, "gi"),
            (r"\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b", "g"),
            (r"\bprocess\.env\.[A-Za-z_][A-Za-z0-9_]*\b", "g"),
            (r"\$[A-Z_][A-Z0-9_]*\b", "g"),
            (r"\b\d+(?:\.\d+){1,3}(?:[-+][A-Za-z0-9.-]+)?\b", "g"),
            (r"\b[a-zA-Z_$][\w$]*(?:\.[a-zA-Z_$][\w$]*)+\(\)?", "g"),
            (r"\b[A-Za-z_$][\w$]*\s*\([^()\n]*\)", "g"),
            (
                r"(?:^|\s)(?:\.{0,2}\/[A-Za-z0-9_@./-]+|[A-Za-z]:\\[A-Za-z0-9_.\\/-]+)",
                "g",
            ),
            (
                r"\b(?:TypeError|ReferenceError|SyntaxError|RangeError|URIError|EvalError|Error|Exception):[^\n]+",
                "g",
            ),
        ]
        .into_iter()
        .map(|(pattern, flags)| JsRegex::compiled(pattern, flags))
        .collect(),
        cleanup: [
            JsRegex::compiled(r"[ \t]{2,}", "g"),
            JsRegex::compiled(r"[ \t]+([,.;:!?])", "g"),
            JsRegex::compiled(r"([.!?]){2,}", "g"),
            JsRegex::compiled(r"[ \t]+$", "gm"),
            JsRegex::compiled(r"\n{3,}", "g"),
            JsRegex::compiled(r"^\n+", ""),
            JsRegex::compiled(r"\n+$", ""),
        ],
        recapitalize: JsRegex::compiled(r"(^|[.!?][ \t]|\n[ \t]*)([a-z])", "g"),
    })
}

/// Legacy `applyRulesToText`: each rule in order, behind its prefilter on
/// the text as the earlier rules left it.
fn apply_rules(text: &str, rules: &[&Rule], applied: &mut Vec<String>) -> String {
    let mut result = text.to_owned();
    let mut lower = text.to_lowercase();
    let mut lower_source = text.to_owned();
    for rule in rules {
        if lower_source != result {
            lower = result.to_lowercase();
            lower_source = result.clone();
        }
        let attempt = if rule.name == "articles" {
            patterns().article_hint.test(&lower)
        } else if KEYWORD_RULES.contains(&rule.name.as_str()) {
            rule.regex.test(&lower)
        } else {
            true
        };
        if !attempt {
            continue;
        }
        let next = match &rule.replacement {
            Replacement::Text(replacement) => rule.regex.replace(&result, replacement),
            Replacement::Map { map, fallback } => rule.regex.replace_with(&result, |found| {
                let matched = found.as_str(&result);
                match map.get(&replacement_key(matched)) {
                    Some(value) => value.clone(),
                    None => fallback.clone().unwrap_or_else(|| matched.to_owned()),
                }
            }),
        };
        if next != result {
            applied.push(rule.name.clone());
            result = next;
        }
    }
    result
}

/// Legacy `cleanupArtifacts`.
fn cleanup(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let [spaces, before_punctuation, repeated, trailing, blank_lines, leading, ending] =
        &patterns().cleanup;
    let text = spaces.replace(text, " ");
    let text = before_punctuation.replace(&text, "$1");
    let text = repeated.replace_with(&text, |found| {
        found
            .as_str(&text)
            .chars()
            .last()
            .map(String::from)
            .unwrap_or_default()
    });
    let text = trailing.replace(&text, "");
    let text = blank_lines.replace(&text, "\n\n");
    let text = leading.replace(&text, "");
    ending.replace(&text, "")
}

/// Legacy `recapitalizeSentences`.
fn recapitalize(text: &str) -> String {
    patterns().recapitalize.replace_with(text, |found| {
        let part = |index: usize| found.group(index).map_or("", |range| &text[range]);
        format!("{}{}", part(1), part(2).to_uppercase())
    })
}

/// Legacy `isCodeLikeLine` (`toolResultCompressor.ts`).
fn code_like(line: &str) -> bool {
    let line = line.trim_start_matches(js_space);
    [
        "import ",
        "export ",
        "function ",
        "class ",
        "const ",
        "let ",
        "var ",
        "return ",
        "if(",
        "if (",
        "for(",
        "for (",
        "while(",
        "while (",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

/// Legacy `isCodeDominantText`: at least three non-blank lines, 30% of them
/// code-like.
fn code_dominant(text: &str) -> bool {
    let lines: Vec<&str> = text
        .split('\n')
        .filter(|line| !js_trim(line).is_empty())
        .collect();
    lines.len() >= 3
        && lines.iter().filter(|line| code_like(line)).count() as f64 / lines.len() as f64 >= 0.3
}

/// Legacy `hasProtectedStructure`.
fn protected_structure(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            '`' | '~' | '[' | ']' | '|' | '$' | '#' | '\\' | '/' | ':' | '_' | '(' | ')'
        ) || c.is_ascii_digit()
    }) && patterns().protected.test(text)
}

const SENTINEL_PREFIX: &str = "\u{0}OMNI_CAVEMAN";

/// Legacy `text.match(/[^\n]*(?:\n|$)/g)`: lines with their newline, then
/// an empty last match.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    lines.push("");
    lines
}

/// The fence of an opening (`any_rest`) or closing line: up to three spaces
/// or tabs, then three or more backticks or tildes.
fn fence(line: &str, any_rest: bool) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let first = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = rest.len() - rest.trim_start_matches(first).len();
    if length < 3 {
        return None;
    }
    let after = &rest[length..];
    (any_rest || after.chars().all(js_space)).then_some(&rest[..length])
}

/// Legacy `extractFencedCodeBlocks`.
fn fenced_blocks(text: &str, mut add: impl FnMut(&str) -> String) -> String {
    let lines = split_lines(text);
    let mut output = String::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.is_empty() && index == lines.len() - 1 {
            break;
        }
        let Some(opening) = fence(line, true) else {
            output.push_str(line);
            index += 1;
            continue;
        };
        let fence_char = opening.chars().next().unwrap_or('`');
        let mut block = line.to_owned();
        let mut next = index + 1;
        let mut closed = false;
        while next < lines.len() {
            let candidate = lines[next];
            block.push_str(candidate);
            if fence(candidate, false)
                .is_some_and(|close| close.starts_with(fence_char) && close.len() >= opening.len())
            {
                closed = true;
                break;
            }
            next += 1;
        }
        if !closed {
            output.push_str(line);
            index += 1;
            continue;
        }
        output.push_str(&add(&block));
        index = next + 1;
    }
    output
}

fn find_fenced_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    fenced_blocks(text, |block| {
        blocks.push(block.to_owned());
        block.to_owned()
    });
    blocks
}

/// Legacy `extractFrontmatter` / `collectFrontmatter`: the end of a leading
/// `---` block.
fn frontmatter_end(text: &str) -> Option<usize> {
    if !text.starts_with("---\n") {
        return None;
    }
    let close = text[4..].find("\n---").map(|at| at + 4)?;
    Some(
        text.get(close + 4..)
            .and_then(|rest| rest.find('\n'))
            .map_or(text.len(), |at| close + 4 + at + 1),
    )
}

pub(crate) struct Preserved {
    pub(crate) text: String,
    /// Each placeholder with the content it stands for.
    pub(crate) blocks: Vec<(String, String)>,
}

/// Legacy `replacePattern`: every non-empty match without a sentinel
/// becomes a placeholder.
fn preserve_matches(text: &str, pattern: &JsRegex, add: &mut dyn FnMut(&str) -> String) -> String {
    pattern.replace_with(text, |found| {
        let matched = found.as_str(text);
        if matched.is_empty() || matched.contains(SENTINEL_PREFIX) {
            matched.to_owned()
        } else {
            add(matched)
        }
    })
}

/// Legacy `extractPreservedBlocks`.
pub(crate) fn extract_preserved(text: &str, custom: &[JsRegex]) -> Preserved {
    let mut seed = [0_u8; 8];
    let _ = getrandom::fill(&mut seed);
    let seed = format!("r{}", hex::encode(seed));
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut add = |content: &str| {
        let placeholder = format!("{SENTINEL_PREFIX}_{seed}_{}\u{0}", blocks.len());
        blocks.push((placeholder.clone(), content.to_owned()));
        placeholder
    };
    let mut result = match frontmatter_end(text) {
        Some(end) => format!("{}{}", add(&text[..end]), &text[end..]),
        None => text.to_owned(),
    };
    for pattern in custom.iter().chain(&patterns().regions) {
        result = preserve_matches(&result, pattern, &mut add);
    }
    result = fenced_blocks(&result, &mut add);
    for pattern in &patterns().built_ins {
        result = preserve_matches(&result, pattern, &mut add);
    }
    Preserved {
        text: result,
        blocks,
    }
}

fn restore_preserved(text: &str, blocks: &[(String, String)]) -> String {
    blocks
        .iter()
        .fold(text.to_owned(), |text, (placeholder, content)| {
            text.replace(placeholder, content)
        })
}

/// Legacy `validateCompression`: whether every preserved span of the
/// original is still present (otherwise the original is kept).
fn valid(original: &str, compressed: &str) -> bool {
    if !original.is_empty() && js_trim(compressed).is_empty() {
        return false;
    }
    let units: Vec<u16> = original.encode_utf16().collect();
    let groups = [
        find_fenced_blocks(original),
        validation::inline_code(&units),
        validation::urls(&units),
        validation::markdown_links(&units),
        frontmatter_end(original)
            .map(|end| vec![original[..end].to_owned()])
            .unwrap_or_default(),
        validation::headings(&units),
        validation::table_rows(&units),
        validation::math_blocks(&units),
        validation::inline_math(&units),
        validation::latex_blocks(&units),
        validation::versions(&units),
        validation::const_case(&units),
    ];
    groups
        .iter()
        .flatten()
        .all(|item| compressed.contains(item.as_str()))
        && find_fenced_blocks(compressed).len() >= find_fenced_blocks(original).len()
}

/// The span collectors of `validation.ts`, over UTF-16 code units.
mod validation {
    fn text(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    fn at(units: &[u16], index: usize) -> Option<u16> {
        units.get(index).copied()
    }

    fn is(unit: Option<u16>, c: char) -> bool {
        unit == Some(c as u16)
    }

    fn preview_space(unit: Option<u16>) -> bool {
        matches!(unit, Some(0x20 | 0x09 | 0x0a | 0x0d | 0x0c | 0x0b))
    }

    fn digit(unit: Option<u16>) -> bool {
        unit.is_some_and(|unit| (0x30..=0x39).contains(&unit))
    }

    fn upper(unit: Option<u16>) -> bool {
        unit.is_some_and(|unit| (0x41..=0x5a).contains(&unit))
    }

    fn letter(unit: Option<u16>) -> bool {
        upper(unit) || unit.is_some_and(|unit| (0x61..=0x7a).contains(&unit))
    }

    fn alphanumeric(unit: Option<u16>) -> bool {
        letter(unit) || digit(unit)
    }

    fn word(unit: Option<u16>) -> bool {
        alphanumeric(unit) || is(unit, '_')
    }

    fn find(units: &[u16], needle: &str, from: usize) -> Option<usize> {
        let needle: Vec<u16> = needle.encode_utf16().collect();
        (from..units.len()).find(|start| units[*start..].starts_with(&needle))
    }

    fn starts(units: &[u16], needle: &str, at: usize) -> bool {
        let needle: Vec<u16> = needle.encode_utf16().collect();
        units
            .get(at..)
            .is_some_and(|rest| rest.starts_with(&needle))
    }

    fn lines(units: &[u16]) -> Vec<&[u16]> {
        units.split(|unit| *unit == 0x0a).collect()
    }

    pub(super) fn inline_code(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            if !is(at(units, index), '`') {
                index += 1;
                continue;
            }
            let Some(end) = find(units, "`", index + 1) else {
                break;
            };
            let content = &units[index + 1..end];
            if !content.is_empty() && !content.contains(&0x0a) {
                matches.push(text(&units[index..=end]));
                index = end;
            }
            index += 1;
        }
        matches
    }

    fn url_terminator(unit: Option<u16>) -> bool {
        preview_space(unit)
            || matches!(unit, Some(u) if [')', ']', '"', '\'', '>'].iter().any(|c| *c as u16 == u))
    }

    pub(super) fn urls(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            let https = starts(units, "https://", index);
            if !https && !starts(units, "http://", index) {
                index += 1;
                continue;
            }
            if index > 0 && word(at(units, index - 1)) {
                index += 1;
                continue;
            }
            let mut end = index + if https { 8 } else { 7 };
            while end < units.len() && !url_terminator(at(units, end)) {
                end += 1;
            }
            matches.push(text(&units[index..end]));
            index = end;
        }
        matches
    }

    pub(super) fn markdown_links(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            if !is(at(units, index), '[') {
                index += 1;
                continue;
            }
            let Some(label_end) = find(units, "]", index + 1) else {
                index += 1;
                continue;
            };
            if label_end - index - 1 > 1000
                || units[index + 1..label_end].contains(&0x0a)
                || !is(at(units, label_end + 1), '(')
            {
                index += 1;
                continue;
            }
            let target_start = label_end + 2;
            let max_end = units.len().min(target_start + 2000);
            let mut target_end = None;
            for cursor in target_start..max_end {
                if is(at(units, cursor), '\n') {
                    break;
                }
                if is(at(units, cursor), ')') {
                    target_end = Some(cursor);
                    break;
                }
            }
            match target_end {
                Some(end) => {
                    matches.push(text(&units[index..=end]));
                    index = end + 1;
                }
                None => index += 1,
            }
        }
        matches
    }

    pub(super) fn headings(units: &[u16]) -> Vec<String> {
        lines(units)
            .into_iter()
            .filter(|line| {
                let markers = line.iter().take_while(|unit| **unit == '#' as u16).count();
                (1..=6).contains(&markers)
                    && preview_space(line.get(markers).copied())
                    && line
                        .iter()
                        .skip(markers + 1)
                        .any(|unit| !preview_space(Some(*unit)))
            })
            .map(text)
            .collect()
    }

    pub(super) fn table_rows(units: &[u16]) -> Vec<String> {
        lines(units)
            .into_iter()
            .filter(|line| {
                let indent = line
                    .iter()
                    .take_while(|unit| matches!(**unit, 0x20 | 0x09))
                    .count();
                line.get(indent) == Some(&('|' as u16))
                    && line[indent..]
                        .iter()
                        .filter(|unit| **unit == '|' as u16)
                        .count()
                        >= 2
            })
            .map(text)
            .collect()
    }

    pub(super) fn math_blocks(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            let Some(start) = find(units, "$$", index) else {
                break;
            };
            let Some(end) = find(units, "$$", start + 2) else {
                break;
            };
            if end - start - 2 <= 10000 {
                matches.push(text(&units[start..end + 2]));
                index = end + 2;
            } else {
                index = start + 2;
            }
        }
        matches
    }

    pub(super) fn inline_math(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            let next = at(units, index + 1);
            if !is(at(units, index), '$')
                || (index > 0 && is(at(units, index - 1), '$'))
                || next.is_none()
                || preview_space(next)
                || is(next, '$')
                || digit(next)
            {
                index += 1;
                continue;
            }
            let max_end = units.len().min(index + 1 + 160);
            let mut cursor = index + 1;
            while cursor < max_end {
                let unit = at(units, cursor);
                if is(unit, '\n') {
                    break;
                }
                if is(unit, '\\') {
                    cursor += 2;
                    continue;
                }
                if is(unit, '$')
                    && !preview_space(at(units, cursor - 1))
                    && !is(at(units, cursor + 1), '$')
                {
                    matches.push(text(&units[index..=cursor]));
                    index = cursor;
                    break;
                }
                cursor += 1;
            }
            index += 1;
        }
        matches
    }

    pub(super) fn latex_blocks(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            let Some(start) = find(units, "\\begin{", index) else {
                break;
            };
            let env_start = start + 7;
            let env_end = find(units, "}", env_start);
            let Some(env_end) = env_end.filter(|end| (1..=50).contains(&(end - env_start))) else {
                index = env_start;
                continue;
            };
            let env = &units[env_start..env_end];
            if !env
                .iter()
                .all(|unit| letter(Some(*unit)) || *unit == '*' as u16)
            {
                index = env_start;
                continue;
            }
            let close = format!("\\end{{{}}}", text(env));
            let Some(close_start) = find(units, &close, env_end + 1) else {
                index = env_end + 1;
                continue;
            };
            if close_start - env_end - 1 <= 10000 {
                let end = close_start + close.encode_utf16().count();
                matches.push(text(&units[start..end]));
                index = end;
            } else {
                index = env_end + 1;
            }
        }
        matches
    }

    fn digits(units: &[u16], start: usize) -> usize {
        let mut cursor = start;
        while cursor < units.len() && digit(at(units, cursor)) {
            cursor += 1;
        }
        cursor
    }

    fn suffix(unit: Option<u16>) -> bool {
        alphanumeric(unit) || is(unit, '.') || is(unit, '-')
    }

    pub(super) fn versions(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            if !digit(at(units, index)) || (index > 0 && word(at(units, index - 1))) {
                index += 1;
                continue;
            }
            let mut cursor = digits(units, index);
            let mut groups = 0;
            while groups < 3 && is(at(units, cursor), '.') && digit(at(units, cursor + 1)) {
                cursor = digits(units, cursor + 1);
                groups += 1;
            }
            if groups < 1 {
                index += 1;
                continue;
            }
            if (is(at(units, cursor), '-') || is(at(units, cursor), '+'))
                && suffix(at(units, cursor + 1))
            {
                cursor += 1;
                while cursor < units.len() && suffix(at(units, cursor)) {
                    cursor += 1;
                }
            }
            if word(at(units, cursor)) {
                index += 1;
                continue;
            }
            matches.push(text(&units[index..cursor]));
            index = cursor;
        }
        matches
    }

    pub(super) fn const_case(units: &[u16]) -> Vec<String> {
        let mut matches = Vec::new();
        let mut index = 0;
        while index < units.len() {
            if !upper(at(units, index)) || (index > 0 && word(at(units, index - 1))) {
                index += 1;
                continue;
            }
            let mut cursor = index + 1;
            let mut underscore = false;
            while cursor < units.len() {
                let unit = at(units, cursor);
                if is(unit, '_') {
                    if !upper(at(units, cursor + 1)) && !digit(at(units, cursor + 1)) {
                        break;
                    }
                    underscore = true;
                    cursor += 1;
                    continue;
                }
                if !upper(unit) && !digit(unit) {
                    break;
                }
                cursor += 1;
            }
            if !underscore || word(at(units, cursor)) {
                index += 1;
                continue;
            }
            matches.push(text(&units[index..cursor]));
            index = cursor;
        }
        matches
    }
}

/// The result of a caveman run (legacy `CompressionResult` and the stats
/// the plan reads).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CavemanResult {
    pub(crate) body: Value,
    pub(crate) compressed: bool,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
    /// Each applied rule once, in first-applied order.
    pub(crate) rules: Vec<String>,
    /// A text part whose preserved spans changed was kept as it was.
    pub(crate) fallback_applied: bool,
}

/// The text of a message for the token estimate: a string, or the `text`
/// strings of its parts joined by newlines.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Legacy `isTextBlock`.
fn text_block(part: &Value) -> bool {
    part.get("text").is_some_and(Value::is_string)
        && match part.get("type") {
            None => true,
            Some(kind) => kind == "text" || kind == "input_text",
        }
}

struct Run<'a> {
    options: &'a CavemanOptions,
    custom: Vec<JsRegex>,
    rules: Vec<String>,
    fallback: bool,
}

impl Run<'_> {
    /// Legacy `compressTextPart`.
    fn text(&mut self, role: &str, text: &str) -> String {
        if text.is_empty() || utf16_len(text) < self.options.min_message_length {
            return text.to_owned();
        }
        let preserve = !self.custom.is_empty() || protected_structure(text);
        let extracted = if preserve {
            extract_preserved(text, &self.custom)
        } else {
            Preserved {
                text: text.to_owned(),
                blocks: Vec::new(),
            }
        };
        let rank = self.options.intensity.rank();
        let language = self
            .options
            .language
            .as_ref()
            .map_or_else(|| "en".to_owned(), |language| language.resolve(text));
        let rules: Vec<&Rule> = rules(&language)
            .iter()
            .filter(|rule| {
                (rule.context == "all" || rule.context == role)
                    && rule.min_intensity.rank() <= rank
                    && !self.options.skip_rules.contains(&rule.name)
            })
            .collect();
        let mut applied = Vec::new();
        let ruled = apply_rules(&extracted.text, &rules, &mut applied);
        for rule in applied {
            if !self.rules.contains(&rule) {
                self.rules.push(rule);
            }
        }
        let normalized = if code_dominant(&ruled) {
            ruled
        } else {
            recapitalize(&cleanup(&ruled))
        };
        let cleaned = if extracted.blocks.is_empty() {
            normalized
        } else {
            cleanup(&restore_preserved(&normalized, &extracted.blocks))
        };
        if (preserve || !extracted.blocks.is_empty()) && !valid(text, &cleaned) {
            self.fallback = true;
            return text.to_owned();
        }
        cleaned
    }
}

/// Legacy `cavemanCompress`.
pub(crate) fn compress(body: &Value, options: &CavemanOptions) -> CavemanResult {
    let empty = || {
        let tokens = crate::compression_stats::estimate_tokens(body);
        CavemanResult {
            body: body.clone(),
            compressed: false,
            original_tokens: tokens,
            compressed_tokens: tokens,
            rules: Vec::new(),
            fallback_applied: false,
        }
    };
    let messages = match body.get("messages") {
        Some(Value::Array(messages)) if options.enabled && !messages.is_empty() => messages,
        _ => return empty(),
    };
    let text_tokens = |text: &str| crate::compression_stats::estimate_tokens(&Value::from(text));
    let mut run = Run {
        options,
        custom: options
            .preserve_patterns
            .iter()
            .filter_map(|pattern| JsRegex::new(pattern, "g").ok())
            .collect(),
        rules: Vec::new(),
        fallback: false,
    };
    let (mut original_tokens, mut compressed_tokens) = (0, 0);
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let content = match message.get("content") {
            Some(content @ (Value::String(_) | Value::Array(_))) => content,
            _ => {
                out.push(message.clone());
                continue;
            }
        };
        let text = content_text(content);
        let tokens = text_tokens(&text);
        original_tokens += tokens;
        let role = message.get("role").and_then(Value::as_str);
        if text.is_empty()
            || utf16_len(&text) < options.min_message_length
            || !role.is_some_and(|role| options.compress_roles.iter().any(|item| item == role))
        {
            compressed_tokens += tokens;
            out.push(message.clone());
            continue;
        }
        let role = role.unwrap_or_default();
        // Legacy `mapTextContent`.
        let next = match content {
            Value::String(text) => {
                let mut next = message.clone();
                next["content"] = Value::from(run.text(role, text));
                next
            }
            Value::Array(parts) => {
                let mut changed = false;
                let parts: Vec<Value> = parts
                    .iter()
                    .map(|part| {
                        if !text_block(part) {
                            return part.clone();
                        }
                        let original = part["text"].as_str().unwrap_or_default();
                        let text = run.text(role, original);
                        if text == original {
                            return part.clone();
                        }
                        changed = true;
                        let mut part = part.clone();
                        part["text"] = Value::from(text);
                        part
                    })
                    .collect();
                if changed {
                    let mut next = message.clone();
                    next["content"] = Value::Array(parts);
                    next
                } else {
                    message.clone()
                }
            }
            _ => message.clone(),
        };
        compressed_tokens += text_tokens(&content_text(&next["content"]));
        out.push(next);
    }
    let mut body = body.clone();
    body["messages"] = Value::Array(out);
    CavemanResult {
        body,
        compressed: compressed_tokens < original_tokens,
        original_tokens,
        compressed_tokens,
        rules: run.rules,
        fallback_applied: run.fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(value: &Value) -> CavemanOptions {
        let strings = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        };
        CavemanOptions {
            enabled: value["enabled"] == true,
            compress_roles: strings("compressRoles"),
            skip_rules: strings("skipRules"),
            min_message_length: value["minMessageLength"].as_u64().unwrap() as usize,
            preserve_patterns: strings("preservePatterns"),
            intensity: Intensity::parse(value["intensity"].as_str().unwrap()).unwrap(),
            language: value["autoDetectLanguage"]
                .as_bool()
                .map(|auto_detect| LanguageOptions {
                    default: value["language"].as_str().unwrap_or("en").to_owned(),
                    auto_detect,
                    packs: value["enabledLanguagePacks"].as_array().map_or_else(
                        || {
                            // Legacy `enabledLanguagePacks ?? ["en", detected]`.
                            let default = value["language"].as_str().unwrap_or("en").to_owned();
                            vec!["en".to_owned(), default]
                        },
                        |packs| {
                            packs
                                .iter()
                                .map(|pack| pack.as_str().unwrap().to_owned())
                                .collect()
                        },
                    ),
                }),
        }
    }

    #[test]
    fn languages_are_detected_and_compressed_like_the_legacy_engine() {
        let oracle: Value =
            serde_json::from_str(include_str!("caveman_language_oracle.json")).unwrap();
        for case in oracle["detectLanguage"].as_array().unwrap() {
            assert_eq!(
                detect_language(case["text"].as_str().unwrap()),
                case["language"].as_str().unwrap(),
                "{case}"
            );
        }
        for (number, case) in oracle["cases"].as_array().unwrap().iter().enumerate() {
            let result = compress(&case["body"], &options(&case["options"]));
            assert_eq!(result.body, case["out"], "case {number}");
            assert_eq!(
                Value::from(result.compressed),
                case["compressed"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.rules.clone()),
                case["rules"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.original_tokens),
                case["originalTokens"],
                "case {number}"
            );
        }
    }

    #[test]
    fn caveman_compresses_like_the_legacy_engine() {
        let oracle: Value = serde_json::from_str(include_str!("caveman_oracle.json")).unwrap();
        for (number, case) in oracle["cases"].as_array().unwrap().iter().enumerate() {
            let result = compress(&case["body"], &options(&case["options"]));
            assert_eq!(result.body, case["out"], "case {number}");
            assert_eq!(
                Value::from(result.compressed),
                case["compressed"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.original_tokens),
                case["originalTokens"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.compressed_tokens),
                case["compressedTokens"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.rules.clone()),
                case["rules"],
                "case {number}"
            );
            assert_eq!(
                Value::from(result.fallback_applied),
                case["fallbackApplied"],
                "case {number}"
            );
        }
    }

    #[test]
    fn replacements_follow_get_substitution() {
        let regex = JsRegex::new("(a)(b)?", "g").unwrap();
        assert_eq!(regex.replace("xaby", "[$2$1$$$&]"), "x[ba$ab]y");
        assert_eq!(regex.replace("xa", "<$2|$3>"), "x<|$3>");
        let first = JsRegex::new("o", "").unwrap();
        assert_eq!(first.replace("foo", "0"), "f0o");
        assert_eq!(split_lines("a\nb"), ["a\n", "b", ""]);
        assert_eq!(fence("   ```js\n", true), Some("```"));
        assert_eq!(fence("    ```\n", true), None);
        assert_eq!(fence("~~~~ \n", false), Some("~~~~"));
        assert_eq!(fence("```x\n", false), None);
    }
}
