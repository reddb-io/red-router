//! The Conductor bridge logic (legacy `src/lib/conductor/bridge.ts`,
//! `fleetSkills.ts`, `hubProxy.ts` and the delegation of
//! `src/app/api/a2a/tasks/route.ts`), pinned to `conductor_oracle.json`.
//!
//! The OmniConductor hub owns a fleet of runners that execute coding tasks
//! in disposable git worktrees. This module holds the pure parts: the hub
//! event to A2A state mapping, the incremental server-sent events parser,
//! the mirror steps, the Agent Card fleet skills and the whitelisted shapes
//! the dashboard sees (runner and hub tokens never pass through). Untrusted
//! hub answers are validated like the legacy Zod schemas: a field the
//! schema reads with the wrong type rejects the whole answer.
use crate::a2a::Message;
use serde_json::{json, Map, Value};

/// The skill of mirrored hub tasks and the generic delegation skill.
pub(crate) const SKILL: &str = "conductor";
/// The per-CLI delegation skills of the Agent Cards.
pub(crate) const CLI_SKILL_PREFIX: &str = "conductor-cli-";

/// Legacy `conductorStateFor`: the A2A state a hub event moves its task to;
/// `None` for events that are not task states (runner, council, terminal
/// and future types are tolerated). The hub spells `canceled` like A2A
/// upstream; the task store spells `cancelled`.
pub(crate) fn state_for(event_type: &str) -> Option<&'static str> {
    match event_type {
        "task.created" => Some("submitted"),
        "task.scheduled" | "task.input_required" => Some("working"),
        "task.completed" => Some("completed"),
        "task.failed" => Some("failed"),
        "task.canceled" => Some("cancelled"),
        _ => None,
    }
}

/// Legacy `climb`: the transitions that take a task from `current` to
/// `target`. Terminal tasks ignore late events, `completed` climbs through
/// `working` (the store rejects skips) and `submitted` is never a target.
pub(crate) fn climb(current: &str, target: &str) -> Vec<&'static str> {
    if current == target
        || crate::a2a::is_terminal(current)
        || target == "submitted"
        || state_for_target(target).is_none()
    {
        return Vec::new();
    }
    match (current, target) {
        ("submitted", "completed") => vec!["working", "completed"],
        (_, "completed") => vec!["completed"],
        (_, target) => state_for_target(target).into_iter().collect(),
    }
}

fn state_for_target(target: &str) -> Option<&'static str> {
    crate::a2a::STATES
        .iter()
        .copied()
        .find(|state| *state == target)
}

/// One hub frame of the server-sent events feed.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct SseFrame {
    pub(crate) id: Option<String>,
    pub(crate) event: Option<String>,
    pub(crate) data: String,
}

/// Legacy `SseParser`: feed chunks, take complete frames. Blocks end at a
/// blank line (`\n\n`); comments are dropped and a pure comment block
/// yields no frame. Splitting on bytes is safe because `\n` never occurs
/// inside a multi-byte UTF-8 sequence.
#[derive(Default)]
pub(crate) struct SseParser {
    buffer: Vec<u8>,
}

/// JavaScript `String.prototype.trimStart` / `trim`.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

impl SseParser {
    /// The bytes of the frame still incomplete.
    pub(crate) fn pending(&self) -> usize {
        self.buffer.len()
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(cut) = self.buffer.windows(2).position(|pair| pair == b"\n\n") {
            let block: Vec<u8> = self.buffer.drain(..cut + 2).take(cut).collect();
            let block = String::from_utf8_lossy(&block);
            let mut frame = SseFrame::default();
            let mut data = Vec::new();
            for line in block.split('\n') {
                if line.starts_with(':') {
                    continue;
                }
                if let Some(id) = line.strip_prefix("id:") {
                    frame.id = Some(id.trim_matches(js_space).to_owned());
                } else if let Some(event) = line.strip_prefix("event:") {
                    frame.event = Some(event.trim_matches(js_space).to_owned());
                } else if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.trim_start_matches(js_space));
                }
            }
            if frame.id.is_none() && frame.event.is_none() && data.is_empty() {
                continue;
            }
            frame.data = data.join("\n");
            frames.push(frame);
        }
        frames
    }
}

/// Legacy `hubDataSchema`: the `payload` object of a frame's JSON data.
pub(crate) fn frame_payload(data: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(data)
        .ok()?
        .get_mut("payload")?
        .take()
    {
        Value::Object(payload) => Some(payload),
        _ => None,
    }
}

/// What one hub event does to the mirror (legacy `applyConductorEvent`).
#[derive(Debug, PartialEq)]
pub(crate) struct MirrorStep {
    pub(crate) target: &'static str,
    pub(crate) conductor_id: String,
    /// The `metadata.conductor` fields to set.
    pub(crate) updates: Vec<(&'static str, Value)>,
}

/// The mirror step of an event, `None` for events the mirror ignores.
pub(crate) fn mirror_step(event_type: &str, payload: &Map<String, Value>) -> Option<MirrorStep> {
    let target = state_for(event_type)?;
    let conductor_id = payload.get("task_id")?.as_str()?.to_owned();
    let mut updates = Vec::new();
    match event_type {
        "task.scheduled" => {
            if let Some(runner) = payload.get("runner_id").and_then(Value::as_str) {
                updates.push(("runner", json!(runner)));
            }
        }
        "task.input_required" => updates.push(("input_required", json!(true))),
        "task.completed" | "task.failed" => {
            if let Some(manifest) = payload.get("manifest").and_then(Value::as_object) {
                for field in ["summary", "branch", "error"] {
                    if let Some(text) = manifest.get(field).and_then(Value::as_str) {
                        updates.push((field, json!(text)));
                    }
                }
            }
        }
        _ => {}
    }
    Some(MirrorStep {
        target,
        conductor_id,
        updates,
    })
}

/// Legacy `ensureMirrored`: the message and metadata of a new mirror task.
pub(crate) fn mirror_task(conductor_id: &str, payload: &Map<String, Value>) -> (Message, Value) {
    let mode = payload
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned();
    let mut conductor = json!({"task_id": conductor_id, "mode": mode});
    if let Some(from) = payload.get("from").and_then(Value::as_str) {
        conductor["from"] = json!(from);
    }
    (
        Message {
            role: "user".to_owned(),
            content: format!("Conductor task {conductor_id} ({mode})"),
        },
        json!({ "conductor": conductor }),
    )
}

// ---- Zod-like readers ----

/// A Zod `.optional()` field: absent, or of the expected type.
fn optional<'a, T>(
    object: &'a Map<String, Value>,
    key: &str,
    read: impl Fn(&'a Value) -> Option<T>,
) -> Result<Option<T>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => read(value).map(Some).ok_or(()),
    }
}

/// A Zod `.nullish()` field: absent, null, or of the expected type.
fn nullish<'a, T>(
    object: &'a Map<String, Value>,
    key: &str,
    read: impl Fn(&'a Value) -> Option<T>,
) -> Result<Option<T>, ()> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => read(value).map(Some).ok_or(()),
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// A Zod `z.array(item)`: every item must parse.
fn array<'a, T>(value: &'a Value, item: impl Fn(&'a Value) -> Option<T>) -> Option<Vec<T>> {
    value.as_array()?.iter().map(item).collect()
}

// ---- Fleet skills ----

/// One online runner CLI of the hub registry (legacy `runnersSchema`).
struct RunnerCli<'a> {
    profile: &'a str,
    models: Vec<&'a str>,
}

struct SkillRunner<'a> {
    online: bool,
    clis: Vec<RunnerCli<'a>>,
    skills: Vec<&'a str>,
}

fn skill_runner(value: &Value) -> Option<SkillRunner<'_>> {
    let runner = value.as_object()?;
    let online = optional(runner, "online", Value::as_bool).ok()?;
    let capabilities = runner.get("capabilities")?.as_object()?;
    let clis = optional(capabilities, "clis", |clis| {
        array(clis, |cli| {
            let cli = cli.as_object()?;
            let profile = cli.get("profile")?.as_str()?;
            let models = optional(cli, "models", |models| {
                array(models, |model| model.as_object()?.get("id")?.as_str())
            })
            .ok()?;
            Some(RunnerCli {
                profile,
                models: models.unwrap_or_default(),
            })
        })
    })
    .ok()?;
    let skills = optional(capabilities, "skills", |skills| array(skills, text)).ok()?;
    Some(SkillRunner {
        online: online != Some(false),
        clis: clis.unwrap_or_default(),
        skills: skills.unwrap_or_default(),
    })
}

/// Legacy `deriveSkills`: one skill per CLI profile of the online runners
/// (profiles in `localeCompare` order, at most eight models listed) and one
/// per declared OASF skill (code unit order). An answer that fails the
/// schema yields no skills, so the card stays valid without the fleet.
pub(crate) fn fleet_skills(runners: &Value) -> Vec<Value> {
    let Some(runners) = array(runners, skill_runner) else {
        return Vec::new();
    };
    let mut profiles: Vec<(&str, usize, Vec<&str>)> = Vec::new();
    let mut oasf: Vec<&str> = Vec::new();
    for runner in runners.iter().filter(|runner| runner.online) {
        for cli in &runner.clis {
            let index = match profiles.iter().position(|(name, ..)| *name == cli.profile) {
                Some(index) => index,
                None => {
                    profiles.push((cli.profile, 0, Vec::new()));
                    profiles.len() - 1
                }
            };
            let entry = &mut profiles[index];
            entry.1 += 1;
            for model in &cli.models {
                if !entry.2.contains(model) {
                    entry.2.push(*model);
                }
            }
        }
        for skill in &runner.skills {
            if !oasf.contains(skill) {
                oasf.push(*skill);
            }
        }
    }
    profiles.sort_by(|a, b| crate::skill_injection::locale_compare(a.0, b.0));
    oasf.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut skills = Vec::new();
    for (profile, count, models) in profiles {
        let models = models.iter().take(8).copied().collect::<Vec<_>>();
        let listed = if models.is_empty() {
            String::new()
        } else {
            format!("; models: {}", models.join(", "))
        };
        skills.push(json!({
            "id": format!("{CLI_SKILL_PREFIX}{profile}"),
            "name": format!("Conductor fleet: {profile} CLI"),
            "description": format!(
                "Delegate coding tasks to the Conductor fleet's {profile} CLI ({count} runner(s) online{listed}). Tasks run in disposable git worktrees; results come back as branches with graduated manifests."
            ),
            "tags": ["conductor", "fleet", "cli", profile],
        }));
    }
    for skill in oasf {
        skills.push(json!({
            "id": format!("conductor-skill-{skill}"),
            "name": format!("Conductor fleet skill: {skill}"),
            "description": format!("OASF skill \"{skill}\" declared by online runners of the Conductor fleet."),
            "tags": ["conductor", "fleet", "skill"],
        }));
    }
    skills
}

// ---- Whitelisted hub shapes ----

/// Legacy `hubRunnerSchema` mapped to a `FleetRunner`.
fn fleet_runner(value: &Value) -> Option<Value> {
    let runner = value.as_object()?;
    let id = runner.get("id")?.as_str()?;
    let online = optional(runner, "online", Value::as_bool).ok()?;
    let draining = optional(runner, "draining", Value::as_bool).ok()?;
    let capabilities = runner.get("capabilities")?.as_object()?;
    let name = optional(capabilities, "name", text).ok()?;
    let clis = optional(capabilities, "clis", |clis| {
        array(clis, |cli| cli.as_object()?.get("profile")?.as_str())
    })
    .ok()?;
    Some(json!({
        "id": id,
        "name": name.unwrap_or("?"),
        "clis": clis.unwrap_or_default(),
        "online": online != Some(false),
        "draining": draining == Some(true),
    }))
}

/// A hub task parsed like the legacy `hubTaskSchema`.
struct HubTask<'a> {
    id: &'a str,
    status: &'a str,
    mode: Option<&'a str>,
    repo_url: Option<&'a str>,
    base_ref: Option<&'a str>,
    prompt: Option<&'a str>,
    runner: Option<&'a str>,
    summary: Option<&'a str>,
    branch: Option<&'a str>,
    error: Option<&'a str>,
    tests: Value,
    cli: Option<&'a str>,
    model: Option<&'a str>,
    council: Value,
    created_at: Option<&'a str>,
    updated_at: Option<&'a str>,
}

/// Legacy `requirements`: any shape it does not expect becomes null
/// (`.catch(null)`) instead of failing the task.
fn requirements(task: &Map<String, Value>) -> (Option<&str>, Option<&str>) {
    let parsed = nullish(task, "requirements", |value| {
        let object = value.as_object()?;
        Some((
            nullish(object, "cli", text).ok()?,
            nullish(object, "model", text).ok()?,
        ))
    });
    parsed.ok().flatten().unwrap_or((None, None))
}

fn hub_task(value: &Value) -> Option<HubTask<'_>> {
    let task = value.as_object()?;
    let repo = nullish(task, "repo", |repo| {
        let repo = repo.as_object()?;
        Some((
            optional(repo, "url", text).ok()?,
            optional(repo, "base_ref", text).ok()?,
        ))
    })
    .ok()?;
    let spec = nullish(task, "spec", |spec| {
        optional(spec.as_object()?, "prompt", text).ok()
    })
    .ok()?;
    let manifest = nullish(task, "manifest", |manifest| {
        let manifest = manifest.as_object()?;
        Some((
            nullish(manifest, "summary", text).ok()?,
            nullish(manifest, "branch", text).ok()?,
            nullish(manifest, "error", text).ok()?,
            manifest.get("tests").cloned().unwrap_or(Value::Null),
        ))
    })
    .ok()?;
    let (cli, model) = requirements(task);
    let (summary, branch, error, tests) = manifest.unwrap_or((None, None, None, Value::Null));
    Some(HubTask {
        id: task.get("id")?.as_str()?,
        status: task.get("status")?.as_str()?,
        mode: optional(task, "mode", text).ok()?,
        repo_url: repo.and_then(|repo| repo.0),
        base_ref: repo.and_then(|repo| repo.1),
        prompt: spec.flatten(),
        runner: nullish(task, "assigned_runner", text).ok()?,
        summary,
        branch,
        error,
        tests,
        cli,
        model,
        council: task.get("council").cloned().unwrap_or(Value::Null),
        created_at: optional(task, "created_at", text).ok()?,
        updated_at: optional(task, "updated_at", text).ok()?,
    })
}

/// Legacy `toFleetTask`.
fn fleet_task(task: &HubTask<'_>) -> Value {
    json!({
        "id": task.id,
        "status": task.status,
        "mode": task.mode.unwrap_or("solo"),
        "repo": task.repo_url,
        "runner": task.runner,
        "summary": task.summary,
        "branch": task.branch,
        "error": task.error,
        "updated_at": task.updated_at,
    })
}

/// Legacy `getFleetSnapshot` over the two hub answers; `None` (the
/// degraded offline snapshot) when either fails the schema.
pub(crate) fn fleet_snapshot(runners: &Value, tasks: &Value) -> Option<(Vec<Value>, Vec<Value>)> {
    let runners = array(runners, fleet_runner)?;
    let tasks = array(tasks, hub_task)?;
    Some((runners, tasks.iter().map(fleet_task).collect()))
}

/// The offline fleet snapshot.
pub(crate) fn offline_snapshot() -> Value {
    json!({"offline": true, "runners": [], "tasks": []})
}

/// Legacy `getConductorTaskDetail` over the hub answer.
pub(crate) fn task_detail(raw: &Value) -> Option<Value> {
    let task = hub_task(raw)?;
    let mut detail = fleet_task(&task);
    let extra = json!({
        "prompt": task.prompt,
        "base_ref": task.base_ref,
        "tests": task.tests,
        "council": task.council,
        "created_at": task.created_at,
        "cli": task.cli,
        "model": task.model,
    });
    if let (Value::Object(detail), Value::Object(extra)) = (&mut detail, extra) {
        detail.extend(extra);
    }
    Some(detail)
}

// ---- Task creation ----

/// Legacy `DelegationInput`.
#[derive(Debug, Default, Clone)]
pub(crate) struct Delegation {
    pub(crate) repo_url: String,
    pub(crate) prompt: String,
    pub(crate) base_ref: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) cli: Option<String>,
    pub(crate) model: Option<String>,
}

fn trimmed(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(|value| value.trim_matches(js_space))
        .filter(|value| !value.is_empty())
}

/// Legacy `createConductorTask`: the `POST /v1/tasks` body.
pub(crate) fn create_body(input: &Delegation) -> Value {
    let mut body = json!({
        "repo": {"url": input.repo_url, "base_ref": trimmed(&input.base_ref).unwrap_or("main")},
        "spec": {"prompt": input.prompt},
        "mode": trimmed(&input.mode).unwrap_or("solo"),
    });
    let mut requirements = Map::new();
    if let Some(cli) = trimmed(&input.cli) {
        requirements.insert("cli".to_owned(), json!(cli));
    }
    if let Some(model) = trimmed(&input.model) {
        requirements.insert("model".to_owned(), json!(model));
    }
    if !requirements.is_empty() {
        body["requirements"] = Value::Object(requirements);
    }
    body
}

/// The id of a created hub task (`z.object({id: z.string()})`).
pub(crate) fn created_id(raw: &Value) -> Option<String> {
    raw.get("id")?.as_str().map(str::to_owned)
}

/// Why a delegation body was refused (legacy `POST /api/a2a/tasks`).
pub(crate) const INVALID_DELEGATION: &str =
    "Invalid A2A task: provide messages[] (and metadata.conductor)";
pub(crate) const NOT_DELEGABLE: &str =
    "Only Conductor fleet skills are delegable here (conductor / conductor-cli-<profile>)";
pub(crate) const MISSING_REPO: &str =
    "Delegation requires metadata.conductor.repo.url (the fleet works on git repos)";

/// Legacy `delegationSchema` and the checks after it: the hub task an A2A
/// delegation creates.
pub(crate) fn delegation(body: &Value) -> Result<Delegation, &'static str> {
    let parsed = (|| {
        let body = body.as_object()?;
        let skill = optional(body, "skill", text).ok()?.unwrap_or(SKILL);
        let messages = array(body.get("messages")?, |message| {
            let message = message.as_object()?;
            Some((
                message.get("role")?.as_str()?,
                message.get("content")?.as_str()?,
            ))
        })?;
        if messages.is_empty() {
            return None;
        }
        let conductor = optional(body, "metadata", |metadata| {
            optional(metadata.as_object()?, "conductor", |conductor| {
                let conductor = conductor.as_object()?;
                let repo = optional(conductor, "repo", |repo| {
                    let repo = repo.as_object()?;
                    let url = repo.get("url")?.as_str().filter(|url| !url.is_empty())?;
                    Some((url, optional(repo, "base_ref", text).ok()?))
                })
                .ok()?;
                Some((
                    repo,
                    optional(conductor, "mode", text).ok()?,
                    optional(conductor, "cli", text).ok()?,
                    optional(conductor, "model", text).ok()?,
                ))
            })
            .ok()
        })
        .ok()?
        .flatten();
        Some((skill, messages, conductor))
    })();
    let (skill, messages, conductor) = parsed.ok_or(INVALID_DELEGATION)?;
    if skill != SKILL && !skill.starts_with(CLI_SKILL_PREFIX) {
        return Err(NOT_DELEGABLE);
    }
    let Some((Some((repo_url, base_ref)), mode, cli, model)) = conductor else {
        return Err(MISSING_REPO);
    };
    let prompt = messages
        .iter()
        .rev()
        .find(|(role, _)| *role == "user")
        .or(messages.last())
        .map_or("", |(_, content)| *content);
    Ok(Delegation {
        repo_url: repo_url.to_owned(),
        prompt: prompt.to_owned(),
        base_ref: base_ref.map(str::to_owned),
        mode: mode.map(str::to_owned),
        cli: skill
            .strip_prefix(CLI_SKILL_PREFIX)
            .or(cli)
            .map(str::to_owned),
        model: model.map(str::to_owned),
    })
}

/// Legacy `createTaskSchema` of `POST /api/conductor/tasks`.
pub(crate) fn task_request(body: &Value) -> Option<Delegation> {
    let body = body.as_object()?;
    let required = |key: &str| {
        body.get(key)?
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let field = |key: &str| optional(body, key, text).map(|value| value.map(str::to_owned));
    Some(Delegation {
        repo_url: required("repoUrl")?,
        prompt: required("prompt")?,
        base_ref: field("baseRef").ok()?,
        mode: field("mode").ok()?,
        cli: field("cli").ok()?,
        model: field("model").ok()?,
    })
}

/// Legacy `clampErrorStatus`: a hub status outside 400-599 becomes 502.
pub(crate) fn clamp_error_status(status: u16) -> u16 {
    if (400..=599).contains(&status) {
        status
    } else {
        502
    }
}

/// Legacy `askSchema` of `POST /api/conductor/ask`: 1 to 4000 UTF-16 units.
pub(crate) fn ask_message(body: &Value) -> Option<&str> {
    let message = body.as_object()?.get("message")?.as_str()?;
    let units = message.encode_utf16().count();
    (1..=4000).contains(&units).then_some(message)
}

/// Legacy `faroResponseSchema`: `{text, pending}`.
pub(crate) fn faro_answer(raw: &Value) -> Option<Value> {
    let answer = raw.as_object()?;
    let text = answer.get("text")?.as_str()?;
    Some(json!({"text": text, "pending": answer.get("pending").cloned().unwrap_or(Value::Null)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("conductor_oracle.json")).unwrap()
    }

    fn opt_str(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    #[test]
    fn hub_events_map_to_task_states_like_the_legacy_bridge() {
        for case in oracle()["states"].as_array().unwrap() {
            assert_eq!(
                state_for(case[0].as_str().unwrap()).map_or(Value::Null, |state| json!(state)),
                case[1],
                "{}",
                case[0]
            );
        }
    }

    #[test]
    fn the_sse_parser_frames_chunks_like_the_legacy_parser() {
        for case in oracle()["sse"].as_array().unwrap() {
            let mut parser = SseParser::default();
            for (chunk, expected) in case[0]
                .as_array()
                .unwrap()
                .iter()
                .zip(case[1].as_array().unwrap())
            {
                let frames = parser.push(chunk.as_str().unwrap().as_bytes());
                let expected = expected
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|frame| SseFrame {
                        id: opt_str(&frame["id"]),
                        event: opt_str(&frame["event"]),
                        data: frame["data"].as_str().unwrap().to_owned(),
                    })
                    .collect::<Vec<_>>();
                assert_eq!(frames, expected, "{chunk}");
            }
        }
        // A multi-byte character split across chunks survives.
        let mut parser = SseParser::default();
        let bytes = "id: 1\nevent: e\ndata: ação\n\n".as_bytes();
        assert!(parser.push(&bytes[..23]).is_empty());
        assert_eq!(parser.push(&bytes[23..])[0].data, "ação");
        assert_eq!(
            frame_payload(r#"{"ts":1,"payload":{"task_id":"a"}}"#).unwrap()["task_id"],
            "a"
        );
        assert!(frame_payload(r#"{"payload":[]}"#).is_none());
        assert!(frame_payload("nope").is_none());
    }

    /// Replays the legacy mirror sequences over an in-memory task table.
    #[test]
    fn the_mirror_follows_the_legacy_bridge() {
        for case in oracle()["mirror"].as_array().unwrap() {
            let mut tasks: std::collections::BTreeMap<String, Value> = Default::default();
            for event in case[0].as_array().unwrap() {
                let payload = event[1].as_object().unwrap();
                let Some(step) = mirror_step(event[0].as_str().unwrap(), payload) else {
                    continue;
                };
                let task = tasks.entry(step.conductor_id.clone()).or_insert_with(|| {
                    let (message, metadata) = mirror_task(&step.conductor_id, payload);
                    json!({"skill": SKILL, "state": "submitted", "content": message.content,
                        "metadata": metadata, "states": ["submitted"]})
                });
                for (field, value) in &step.updates {
                    task["metadata"]["conductor"][*field] = value.clone();
                }
                let current = task["state"].as_str().unwrap().to_owned();
                for state in climb(&current, step.target) {
                    task["state"] = json!(state);
                    task["states"].as_array_mut().unwrap().push(json!(state));
                }
            }
            assert_eq!(
                serde_json::to_value(&tasks).unwrap(),
                case[1],
                "{}",
                case[0]
            );
        }
        assert!(climb("working", "bogus").is_empty());
    }

    #[test]
    fn fleet_skills_derive_like_the_legacy_card_section() {
        for case in oracle()["fleetSkills"].as_array().unwrap() {
            if case[0].is_string() {
                continue; // hub failures, covered by the route
            }
            assert_eq!(json!(fleet_skills(&case[0])), case[1], "{}", case[0]);
        }
    }

    #[test]
    fn hub_answers_are_whitelisted_like_the_legacy_proxy() {
        let oracle = oracle();
        let ok = &oracle["snapshots"][0][1];
        let runners = json!([
            {"id": "r1", "online": true, "draining": true, "capabilities": {"name": "box", "clis": [{"profile": "codex"}, {"profile": "claude"}]}, "token": "secret"},
            {"id": "r2", "capabilities": {}},
            {"id": "r3", "online": false, "capabilities": {"clis": []}},
        ]);
        let tasks: Vec<Value> = oracle["details"]
            .as_array()
            .unwrap()
            .iter()
            .take(4)
            .map(|case| case[0].clone())
            .collect();
        let (fleet_runners, fleet_tasks) = fleet_snapshot(&runners, &json!(tasks)).unwrap();
        assert_eq!(json!(fleet_runners), ok["runners"]);
        assert_eq!(json!(fleet_tasks), ok["tasks"]);
        assert!(fleet_snapshot(&json!([{"id": "x"}]), &json!(tasks)).is_none());
        assert!(fleet_snapshot(&json!([]), &json!([{"id": "t", "status": 5}])).is_none());
        for case in oracle["details"].as_array().unwrap() {
            if case[0].is_string() {
                continue;
            }
            assert_eq!(
                task_detail(&case[0]).unwrap_or(Value::Null),
                case[1],
                "{}",
                case[0]
            );
        }
    }

    #[test]
    fn task_creation_bodies_follow_the_legacy_proxy() {
        for case in oracle()["creates"].as_array().unwrap() {
            let input = &case[2];
            let field = |key: &str| opt_str(&input[key]);
            let delegation = Delegation {
                repo_url: input["repoUrl"].as_str().unwrap().to_owned(),
                prompt: input["prompt"].as_str().unwrap().to_owned(),
                base_ref: field("baseRef"),
                mode: field("mode"),
                cli: field("cli"),
                model: field("model"),
            };
            let sent = &case[4][0];
            assert_eq!(create_body(&delegation), sent[3], "{input}");
            let token = case[0].as_str().unwrap_or("hub-token");
            assert_eq!(sent[2]["authorization"], format!("Bearer {token}"));
            let answer = &case[1];
            let expected = &case[3];
            if let Some(answer) = answer
                .as_object()
                .filter(|a| a["status"].as_u64() < Some(300))
            {
                assert_eq!(
                    created_id(&answer["body"]).map_or(Value::Null, |id| json!(id)),
                    expected.get("task_id").cloned().unwrap_or(Value::Null)
                );
            }
        }
    }

    #[test]
    fn delegations_are_validated_like_the_legacy_route() {
        let ok = delegation(&json!({
            "skill": "conductor-cli-codex",
            "messages": [{"role": "user", "content": "first"}, {"role": "user", "content": "fix"}, {"role": "assistant", "content": "a"}],
            "metadata": {"conductor": {"repo": {"url": "https://g/r", "base_ref": "dev"}, "cli": "claude", "mode": "council"}},
        }))
        .unwrap();
        assert_eq!(ok.prompt, "fix");
        assert_eq!(ok.cli.as_deref(), Some("codex"));
        assert_eq!(ok.base_ref.as_deref(), Some("dev"));
        let generic = delegation(&json!({
            "messages": [{"role": "system", "content": "only"}],
            "metadata": {"conductor": {"repo": {"url": "u"}, "cli": "claude"}},
        }))
        .unwrap();
        assert_eq!(
            (generic.prompt.as_str(), generic.cli.as_deref()),
            ("only", Some("claude"))
        );
        for (body, error) in [
            (json!({"messages": []}), INVALID_DELEGATION),
            (json!({"messages": [{"role": "user"}]}), INVALID_DELEGATION),
            (
                json!({"skill": 1, "messages": [{"role": "user", "content": "x"}]}),
                INVALID_DELEGATION,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "metadata": {"conductor": {"repo": {"url": ""}}}}),
                INVALID_DELEGATION,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "metadata": {"conductor": {"mode": 2}}}),
                INVALID_DELEGATION,
            ),
            (
                json!({"skill": "smart-routing", "messages": [{"role": "user", "content": "x"}]}),
                NOT_DELEGABLE,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}]}),
                MISSING_REPO,
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "metadata": {"conductor": {}}}),
                MISSING_REPO,
            ),
        ] {
            assert_eq!(delegation(&body).unwrap_err(), error, "{body}");
        }
        assert!(task_request(&json!({"repoUrl": "u", "prompt": "p", "cli": "c"})).is_some());
        assert!(task_request(&json!({"repoUrl": "", "prompt": "p"})).is_none());
        assert!(task_request(&json!({"repoUrl": "u", "prompt": "p", "mode": null})).is_none());
        assert_eq!(clamp_error_status(409), 409);
        assert_eq!(clamp_error_status(201), 502);
        assert_eq!(ask_message(&json!({"message": "hi"})), Some("hi"));
        assert!(ask_message(&json!({"message": ""})).is_none());
        assert!(ask_message(&json!({"message": "x".repeat(4001)})).is_none());
        assert_eq!(
            faro_answer(&json!({"text": "t", "extra": 1})).unwrap(),
            json!({"text": "t", "pending": null})
        );
        assert!(faro_answer(&json!({"pending": 1})).is_none());
    }
}
