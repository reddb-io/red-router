//! Read-only dashboard routes from src/app/api/agent-skills. The registry
//! and documents are shared with MCP, with no runtime file or network access.
use super::*;
use axum::extract::{Path as RoutePath, RawQuery};

fn failure(status: StatusCode, message: &str) -> Response {
    let value = crate::public_error::build_error_body(
        status.as_u16(),
        message,
        None,
        &crate::public_error::Classification::default(),
    );
    (status, Json(value)).into_response()
}

async fn authorize(state: &ProxyState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(control) = state.control_plane.as_ref() else {
        return Err(failure(StatusCode::NOT_FOUND, "Management API is disabled"));
    };
    if control.authorized_admin_actor(headers).await.is_none() {
        return Err(failure(StatusCode::UNAUTHORIZED, "Unauthorized"));
    }
    Ok(())
}

pub async fn agent_skills(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }
    let raw = query.unwrap_or_default();
    // URLSearchParams.get observes the first value. An empty area is ignored.
    let first = |name: &str| {
        url::form_urlencoded::parse(raw.as_bytes())
            .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
    };
    let category = first("category");
    if category
        .as_deref()
        .is_some_and(|s| !matches!(s, "api" | "cli" | "config"))
    {
        return failure(StatusCode::BAD_REQUEST, "Invalid skill category");
    }
    Json(agent_skill_list_view(
        category.as_deref(),
        first("area").as_deref(),
    ))
    .into_response()
}

pub async fn agent_skills_coverage(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }
    Json(bundled_coverage()).into_response()
}

fn unknown(id: &str) -> Response {
    if id.is_empty() {
        return failure(StatusCode::BAD_REQUEST, "Missing skill id");
    }
    failure(StatusCode::NOT_FOUND, &format!("Skill not found: {id}"))
}

pub async fn agent_skill(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Response {
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }
    match agent_skill_metadata(&id) {
        Some(skill) => Json(skill).into_response(),
        None => unknown(&id),
    }
}

/// The legacy raw route rewrites the front matter, retaining only name
/// and description. Do not forward arbitrary YAML fields.
pub async fn agent_skill_raw(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Response {
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }
    if agent_skill_metadata(&id).is_none() {
        return unknown(&id);
    }
    let Some(raw) = documents::markdown(&id) else {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to fetch skill content",
        );
    };
    let (frontmatter, body) = parse_frontmatter(raw);
    let name = frontmatter["name"].as_str().unwrap_or_default();
    let description = frontmatter["description"].as_str().unwrap_or_default();
    let text = if name.is_empty() {
        body
    } else {
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
    };
    let stamp = now_iso();
    (
        [
            ("content-type", "text/markdown; charset=utf-8"),
            ("cache-control", "public, max-age=3600"),
            ("x-skill-source", "filesystem"),
            ("x-skill-fetched-at", stamp.as_str()),
        ],
        text,
    )
        .into_response()
}
