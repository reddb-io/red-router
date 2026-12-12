//! open-sse/mcp-server/tools/localCorpusTools.ts and src/lib/localCorpus/.
//! Only an operator-set, dedicated directory is indexed. An MCP argument
//! can select an indexed text by name, never a filesystem path or root.
use super::*;
use crate::cursor_proto::js_trim;
use crate::skill_injection::locale_compare;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

const SCOPE: &str = "read:local-corpus";
const MAX_FILES: usize = 5_000;
const FILE_BYTES: u64 = 1_048_576;
const TOTAL_BYTES: u64 = 67_108_864;
const MAX_LINES: usize = 400;
const CHUNK: usize = 4_000;
const NOT_CONFIGURED: &str = "Local corpus is not configured";
const UNAVAILABLE: &str = "Local corpus is not accessible";

pub(super) const STATUS: Tool = Tool {
    name: "local_corpus_status",
    scopes: &[SCOPE],
    source_endpoints: &[],
    description: "Report local corpus configuration and index size without exposing the root.",
    schema: || object_schema(json!({}), &[]),
    validate: |args| args.is_empty(),
};
pub(super) const SEARCH: Tool = Tool {
    name: "local_corpus_search",
    scopes: &[SCOPE],
    source_endpoints: &[],
    description: "Search the configured local corpus for line-scoped snippets with relative paths.",
    schema: || {
        object_schema(
            json!({
                "query":{"type":"string","minLength":1,"maxLength":500},
                "limit":{"type":"integer","minimum":1,"maximum":20,"default":10},
                "refresh":{"type":"boolean","default":false}
            }),
            &["query"],
        )
    },
    validate: |args| {
        args.keys()
            .all(|k| matches!(k.as_str(), "query" | "limit" | "refresh"))
            && nonempty(args, "query", 500)
            && optional_int(args, "limit", 1., 20.)
            && args.get("refresh").is_none_or(Value::is_boolean)
    },
};
pub(super) const READ: Tool = Tool {
    name: "local_corpus_read",
    scopes: &[SCOPE],
    source_endpoints: &[],
    description:
        "Read a bounded range of lines from a permitted indexed text using its relative path.",
    schema: || {
        object_schema(
            json!({
                "relativePath":{"type":"string","minLength":1,"maxLength":2048},
                "startLine":{"type":"integer","minimum":1},
                "endLine":{"type":"integer","minimum":1}
            }),
            &["relativePath"],
        )
    },
    validate: |args| {
        args.keys()
            .all(|k| matches!(k.as_str(), "relativePath" | "startLine" | "endLine"))
            && nonempty(args, "relativePath", 2048)
            && args["relativePath"]
                .as_str()
                .is_some_and(|p| js_trim(p).split(['/', '\\']).all(valid_segment))
            && optional_int(args, "startLine", 1., 9_007_199_254_740_991.)
            && optional_int(args, "endLine", 1., 9_007_199_254_740_991.)
    },
};

fn nonempty(args: &Args, name: &str, max: usize) -> bool {
    args.get(name)
        .and_then(Value::as_str)
        .map(js_trim)
        .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= max)
}

fn allowed(caller: &Caller) -> bool {
    // Hard boundary, even if general scope enforcement is disabled. Caller
    // metadata alone must never grant access to operator files.
    caller.key_id.is_none()
        || (caller.scopes.iter().any(|s| {
            matches!(
                s.as_str(),
                crate::self_service::ADMIN_SCOPE | crate::self_service::MANAGE_SCOPE
            )
        }) && caller.scopes.iter().any(|s| scope_matches(s, SCOPE)))
}

pub(super) async fn execute(name: &str, context: &ToolContext, args: &Args) -> Outcome {
    if !allowed(&context.caller) {
        return proxied(Err(
            "Local corpus requires management and read:local-corpus scopes".into(),
        ));
    }
    static INDEX: LazyLock<Mutex<Index>> = LazyLock::new(|| Mutex::new(Index::default()));
    static WORKER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(permit) = WORKER.acquire().await else {
        return proxied(Err(UNAVAILABLE.into()));
    };
    let args = args.clone();
    let name = name.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let root = std::env::var_os("RED_ROUTER_LOCAL_CORPUS_ROOT")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let mut index = INDEX.lock().map_err(|_| UNAVAILABLE)?;
        index.call(root.as_deref(), &name, &args, now_ms())
    })
    .await
    .unwrap_or(Err(UNAVAILABLE));
    proxied(result.map_err(str::to_owned)).audit_output(json!({"content":"omitted"}))
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.ends_with([' ', '.'])
        && !s.contains(['/', '\\', ':', '\0'])
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "node_modules" | "coverage" | "dist" | "secrets"
        )
}

fn text_file(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "cfg"
                    | "csv"
                    | "geojson"
                    | "htm"
                    | "html"
                    | "ini"
                    | "js"
                    | "json"
                    | "jsonl"
                    | "jsx"
                    | "log"
                    | "md"
                    | "mjs"
                    | "ps1"
                    | "py"
                    | "sh"
                    | "sql"
                    | "toml"
                    | "ts"
                    | "tsx"
                    | "txt"
                    | "xml"
                    | "yaml"
                    | "yml"
            )
        })
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Hidden, system and all reparse points, including junctions.
        if blocked_windows_attributes(meta.file_attributes()) {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.is_file() && meta.nlink() != 1 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(any(windows, test))]
fn blocked_windows_attributes(attributes: u32) -> bool {
    attributes & (0x2 | 0x4 | 0x400) != 0
}

/// Keep each scanned directory and its parents open without write/delete
/// sharing. A junction cannot replace an already checked directory between
/// discovery and opening a candidate beneath it.
#[cfg(windows)]
fn lock_directories(root: &Path, dir: &Path) -> Option<Vec<fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut handles = Vec::new();
    let mut path = root.to_owned();
    let relative = dir.strip_prefix(root).ok()?;
    for segment in std::iter::once(None).chain(relative.iter().map(Some)) {
        if let Some(segment) = segment {
            path.push(segment);
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(&path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_dir() || linked(&meta) {
            return None;
        }
        handles.push(file);
    }
    Some(handles)
}

#[derive(Default)]
struct Index {
    root: Option<PathBuf>,
    files: BTreeMap<String, Document>,
    last: Option<i64>,
    truncated: bool,
}

struct Document {
    size: u64,
    modified: SystemTime,
    text: String,
    chunks: Vec<Chunk>,
}

struct Chunk {
    from: usize,
    to: usize,
    start_line: usize,
    end_line: usize,
}

fn chunks(text: &str) -> Vec<Chunk> {
    let mut result = Vec::new();
    let (mut start_line, mut from, mut cursor, mut length) = (1, 0, 0, 0);
    let mut end_line = 0;
    for (i, line) in text.split('\n').enumerate() {
        end_line = i + 1;
        let len = line.encode_utf16().count();
        if start_line < end_line && length + 1 + len > CHUNK {
            result.push(Chunk {
                from,
                to: cursor - 1,
                start_line,
                end_line: i,
            });
            from = cursor;
            start_line = end_line;
            length = 0;
        }
        if len > CHUNK {
            let mut units = 0;
            for (offset, ch) in line.char_indices() {
                if units + ch.len_utf16() > CHUNK {
                    result.push(Chunk {
                        from,
                        to: cursor + offset,
                        start_line,
                        end_line,
                    });
                    from = cursor + offset;
                    units = 0;
                }
                units += ch.len_utf16();
            }
            result.push(Chunk {
                from,
                to: cursor + line.len(),
                start_line,
                end_line,
            });
            from = cursor + line.len() + 1;
            start_line = end_line + 1;
            length = 0;
        } else {
            length += len + usize::from(start_line < end_line);
        }
        cursor += line.len() + 1;
    }
    if start_line <= end_line {
        result.push(Chunk {
            from,
            to: text.len(),
            start_line,
            end_line,
        });
    }
    result
}

fn read_document(path: &Path, expected: &fs::Metadata) -> Option<Document> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1).custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file()
        || linked(&opened)
        || opened.len() != expected.len()
        || path.canonicalize().ok()? != path
    {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != expected.dev() || opened.ino() != expected.ino() {
            return None;
        }
    }
    let mut text = String::new();
    file.take(FILE_BYTES + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 != opened.len() || text.contains('\0') {
        return None;
    }
    let text = text.replace("\r\n", "\n");
    Some(Document {
        size: opened.len(),
        modified: opened.modified().ok()?,
        chunks: chunks(&text),
        text,
    })
}

impl Index {
    fn status(&self, configured: bool) -> Value {
        json!({
            "configured":configured,
            "source":self.root.as_deref().and_then(Path::file_name).and_then(|name|name.to_str()),
            "indexedFiles":self.files.len(),
            "indexedBytes":self.files.values().map(|d|d.size).sum::<u64>(),
            "chunks":self.files.values().map(|d|d.chunks.len()).sum::<usize>(),
            "lastIndexedAt":self.last.map(crate::control_plane::proxy_registry::iso),
            "truncated":self.truncated,
            "limits":{"maxFiles":MAX_FILES,"maxFileBytes":FILE_BYTES,"maxTotalBytes":TOTAL_BYTES,"maxReadLines":MAX_LINES}
        })
    }

    fn refresh(&mut self, root: &Path, now: i64) -> Result<(), &'static str> {
        let mut next = Index {
            root: Some(root.to_owned()),
            last: Some(now),
            ..Self::default()
        };
        let mut directories = vec![root.to_owned()];
        let mut bytes = 0;
        let mut remaining = 50_000usize;
        while let Some(dir) = directories.pop() {
            #[cfg(windows)]
            let Some(_locks) = lock_directories(root, &dir) else {
                if dir == root {
                    return Err(UNAVAILABLE);
                }
                continue;
            };
            if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir() && !linked(&meta)) {
                continue;
            }
            if dir.canonicalize().ok().as_deref() != Some(&dir) {
                continue;
            }
            let entries = match fs::read_dir(&dir) {
                Ok(items) => items,
                Err(_) if dir == root => return Err(UNAVAILABLE),
                Err(_) => continue,
            };
            let mut entries: Vec<_> = entries.take(remaining + 1).flatten().collect();
            if entries.len() > remaining {
                entries.truncate(remaining);
                next.truncated = true;
            }
            remaining -= entries.len();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let name = entry.file_name();
                if !name.to_str().is_some_and(valid_segment) {
                    continue;
                }
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if linked(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    directories.push(path);
                    continue;
                }
                if !meta.is_file() || meta.len() > FILE_BYTES || !text_file(&path) {
                    continue;
                }
                if next.files.len() == MAX_FILES || bytes + meta.len() > TOTAL_BYTES {
                    next.truncated = true;
                    continue;
                }
                let Some(id) = path
                    .strip_prefix(root)
                    .ok()
                    .and_then(|p| p.to_str())
                    .map(|s| s.replace('\\', "/"))
                else {
                    continue;
                };
                let cached = self
                    .files
                    .remove(&id)
                    .filter(|d| d.size == meta.len() && Some(d.modified) == meta.modified().ok());
                if let Some(doc) = cached.or_else(|| read_document(&path, &meta)) {
                    bytes += doc.size;
                    next.files.insert(id, doc);
                }
            }
            if remaining == 0 {
                next.truncated = true;
                break;
            }
        }
        *self = next;
        Ok(())
    }

    fn call(
        &mut self,
        configured: Option<&Path>,
        name: &str,
        args: &Args,
        now: i64,
    ) -> Result<Value, &'static str> {
        let Some(input) = configured else {
            *self = Self::default();
            return if name == STATUS.name {
                Ok(self.status(false))
            } else {
                Err(NOT_CONFIGURED)
            };
        };
        let raw = input.to_string_lossy();
        if !input.is_absolute()
            || input.parent().is_none()
            || input
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || !input
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(valid_segment)
            || raw.starts_with("\\\\")
            || raw.starts_with("//")
            || linked(&fs::symlink_metadata(input).map_err(|_| UNAVAILABLE)?)
        {
            return Err(UNAVAILABLE);
        }
        let root = input.canonicalize().map_err(|_| UNAVAILABLE)?;
        if !root.is_dir() || root.parent().is_none() {
            return Err(UNAVAILABLE);
        }
        if self.root.as_deref() != Some(&root) {
            *self = Self::default();
        }
        if name == STATUS.name {
            return Ok(self.status(true));
        }
        if name == READ.name
            || args.get("refresh") == Some(&Value::Bool(true))
            || self
                .last
                .is_none_or(|last| now.saturating_sub(last) >= 30_000)
        {
            self.refresh(&root, now)?;
        }
        let number = |key: &str, default: usize| {
            args.get(key)
                .and_then(Value::as_f64)
                .map_or(default, |n| n as usize)
        };
        if name == READ.name {
            let id = js_trim(
                args.get("relativePath")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
            .replace('\\', "/");
            if !id.split('/').all(valid_segment) {
                return Err("Local corpus file path must be a permitted relative path");
            }
            let doc = self
                .files
                .get(&id)
                .ok_or("Local corpus file is not accessible")?;
            let lines = doc.text.split('\n').count();
            let requested = number("startLine", 1);
            let end = number("endLine", requested.saturating_add(MAX_LINES - 1));
            if end < requested {
                return Err("Local corpus endLine must be greater than or equal to startLine");
            }
            let start = requested.clamp(1, lines);
            let end = end.min(lines).min(start + MAX_LINES - 1);
            let content = doc
                .text
                .split('\n')
                .skip(start - 1)
                .take(end - start + 1)
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(
                json!({"relativePath":id,"content":content,"startLine":start,"endLine":end,
                "totalLines":lines,"truncated":start>1||end<lines}),
            );
        }
        let query = js_trim(
            args.get("query")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        if query.is_empty() {
            return Err("Local corpus search query is required");
        }
        let results = self.search(query, number("limit", 10));
        Ok(json!({"query":query,"results":results,"status":self.status(true)}))
    }

    fn search(&self, query: &str, limit: usize) -> Vec<Value> {
        let query = query.to_lowercase();
        let tokens: BTreeSet<_> = query.split_whitespace().collect();
        let mut hits = Vec::new();
        for (id, doc) in &self.files {
            for chunk in &doc.chunks {
                let text = &doc.text[chunk.from..chunk.to];
                let lower = text.to_lowercase();
                let mut score = if lower.contains(&query) { 100 } else { 0 };
                for token in &tokens {
                    let count = lower.matches(*token).take(10).count();
                    if count == 0 {
                        score = 0;
                        break;
                    }
                    score += count;
                }
                if score == 0 {
                    continue;
                }
                hits.push((score, id, chunk, text));
            }
        }
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| locale_compare(a.1, b.1))
                .then_with(|| a.2.start_line.cmp(&b.2.start_line))
        });
        hits.into_iter().take(limit.min(20)).map(|(score,id,chunk,text)|{
            let lower=text.to_lowercase();
            let pivot=lower.find(&query).or_else(||lower.find(query.split_whitespace().next()?)).unwrap_or(0);
            let start=lower[..pivot].encode_utf16().count().saturating_sub(600);
            let units:Vec<_>=text.encode_utf16().collect();
            let end=units.len().min(start+1200);
            let middle=String::from_utf16_lossy(&units[start.min(end)..end]);
            let snippet=format!("{}{}{}",if start>0{"…"}else{""},js_trim(&middle),if end<units.len(){"…"}else{""});
            json!({"relativePath":id,"startLine":chunk.start_line,"endLine":chunk.end_line,"score":score,"snippet":snippet})
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_corpus_authorization_and_arguments_are_strict() {
        for flags in [0x400, 0x410, 2, 4, 0x12] {
            assert!(blocked_windows_attributes(flags));
        }
        assert!(!blocked_windows_attributes(0x10));
        for path in [
            "C:\\docs\\readme.md",
            "..\\doc.md",
            "\\\\share\\file.md",
            ".hidden/doc.md",
            "file.md:stream",
        ] {
            assert!(!(READ.validate)(
                json!({"relativePath":path}).as_object().unwrap()
            ));
        }
        let mut caller = Caller {
            key_id: Some("client".into()),
            scopes: vec![MCP_CONNECT_SCOPE.into(), SCOPE.into()],
        };
        assert!(!allowed(&caller));
        caller.scopes = vec![crate::self_service::MANAGE_SCOPE.into()];
        assert!(!allowed(&caller));
        caller.scopes.push(SCOPE.into());
        assert!(allowed(&caller));
        assert!(allowed(&Caller::default()));
        for tool in [READ, SEARCH, STATUS] {
            assert!(served_tools().any(|entry| entry.name == tool.name));
            assert_eq!(tool.scopes, [SCOPE]);
            let dynamic =
                json!({"absoluteRootPath":"/unexpected","query":"text","relativePath":"doc.md"});
            assert!(!(tool.validate)(dynamic.as_object().unwrap()));
        }
        assert!(!(SEARCH.validate)(
            json!({"query":"x","limit":21}).as_object().unwrap()
        ));
        assert!(!(READ.validate)(
            json!({"relativePath":"x.md","startLine":0})
                .as_object()
                .unwrap()
        ));
        assert!(is_key_scope(SCOPE));
    }

    #[test]
    fn local_corpus_indexes_only_bounded_operator_approved_text() {
        let mut index = Index::default();
        let args = Args::new();
        assert_eq!(
            index.call(None, STATUS.name, &args, 0).unwrap()["configured"],
            false
        );
        assert_eq!(
            index.call(None, SEARCH.name, &args, 0).unwrap_err(),
            NOT_CONFIGURED
        );
        let directory = tempfile::TempDir::new().unwrap();
        let root = directory.path().join("manuals");
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::create_dir_all(root.join("secrets")).unwrap();
        let outside = directory.path().join("private.txt");
        fs::write(&outside, "sensitive").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link.txt")).unwrap();
            fs::hard_link(&outside, root.join("hard.txt")).unwrap();
        }
        fs::write(root.join("secrets/keys.json"), "sensitive").unwrap();
        fs::create_dir_all(root.join(".config")).unwrap();
        fs::write(root.join(".config/hidden.txt"), "sensitive").unwrap();
        fs::write(root.join(".env.local.txt"), "sensitive").unwrap();
        fs::write(root.join("binary.md"), b"sensitive\0").unwrap();
        fs::write(root.join("unsupported.exe"), "sensitive").unwrap();
        fs::write(root.join("notes/a.md"), "first\r\nBlue sky\r\nlast").unwrap();
        fs::write(root.join("more.txt"), "sky bright blue").unwrap();
        let search = json!({"query":" blue SKY "});
        let found = index
            .call(Some(&root), SEARCH.name, search.as_object().unwrap(), 1000)
            .unwrap();
        assert_eq!(found["query"], "blue SKY");
        assert_eq!(
            found["results"][0],
            json!({
            "relativePath":"notes/a.md","startLine":1,"endLine":3,"score":102,"snippet":"first\nBlue sky\nlast"})
        );
        assert_eq!(found["results"][1]["score"], 2);
        assert_eq!(found["status"]["indexedFiles"], 2);
        assert!(!found.to_string().contains("sensitive"));
        assert!(!found
            .to_string()
            .contains(&directory.path().display().to_string()));
        let read = json!({"relativePath":"notes/a.md","startLine":2,"endLine":2});
        let page = index
            .call(Some(&root), READ.name, read.as_object().unwrap(), 1001)
            .unwrap();
        assert_eq!(
            page,
            json!({"relativePath":"notes/a.md","content":"Blue sky","startLine":2,"endLine":2,"totalLines":3,"truncated":true})
        );
        for id in [
            "../private.txt",
            "/private.txt",
            "C:/private.txt",
            "secrets/keys.json",
            "link.txt",
            "hard.txt",
            "binary.md",
            "notes\\..\\more.txt",
        ] {
            let req = json!({"relativePath":id});
            assert!(
                index
                    .call(Some(&root), READ.name, req.as_object().unwrap(), 1002)
                    .is_err(),
                "{id}"
            );
        }
        fs::remove_file(root.join("more.txt")).unwrap();
        let refreshed = index
            .call(
                Some(&root),
                SEARCH.name,
                search.as_object().unwrap(),
                32_000,
            )
            .unwrap();
        assert_eq!(refreshed["results"].as_array().unwrap().len(), 1);
        assert_eq!(
            index.call(None, STATUS.name, &args, 35_000).unwrap()["indexedFiles"],
            0
        );
    }
}
