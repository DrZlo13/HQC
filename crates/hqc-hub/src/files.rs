//! The files of the owner's sessions (SPEC §15 "Files", since 0.391): `GET /api/files`, newest
//! first, by the file's name and caption, its type, the time of its event, a project and a
//! session.
//!
//! - What is a file: an artifact an event carries — an `attachment` (`hqc_attach`, a
//!   publication; not a background task's output, a `<task_id>.output` text the feed draws
//!   inside the task's line), the `artifact_ids` of a `user.message` (not one taken back) or of a
//!   `peer.message` (not a room's input to its agent, which the room has). A file in several
//!   events is a hit of each: each opens its own place in the feed.
//! - The events with files are a few of a session's: the partial index `events_files`
//!   (migration `0088`) holds only them, so the newest of all the owner's sessions are read
//!   without the rest.
//! - Matching: every word of the query is in the name or in the caption (an `attachment`'s, or
//!   the text of the message the file came with), ignoring case; no word: every file.
//! - Type: `image` (kind image or an `image/*` type), `video`, `audio` (by the type), `other`.
//! - Cost: the search's caps (SPEC §20, `search::admit`): it counts as a search of the owner
//!   and runs under the search's `statement_timeout`.

use axum::{
    extract::{Query, State},
    Json,
};
use chrono::{DateTime, Utc};
use hqc_proto::{
    api::{FileHit, FilePage},
    event::ArtifactKind,
};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::CurrentUser,
    error::{ApiError, ApiResult},
    search::{self, SearchError},
};

/// Files a page holds by default, and at most.
pub const PAGE: usize = 50;
pub const MAX_PAGE: usize = 200;
/// Longest query, in characters, and most words in it.
const MAX_QUERY: usize = 200;
const MAX_WORDS: usize = 8;
/// The longest caption a hit carries, in characters: the start of a long message.
const CAPTION: usize = 300;

/// The types of `type=`.
const TYPES: [&str; 4] = ["image", "video", "audio", "other"];

/// The filters and page of [`find`].
#[derive(Debug, Default, Clone)]
pub struct Filter {
    pub text: String,
    pub project_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    /// One of [`TYPES`].
    pub file_type: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub cursor: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct FilesQuery {
    #[serde(default)]
    pub q: String,
    pub project: Option<String>,
    pub session: Option<String>,
    #[serde(rename = "type")]
    pub file_type: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

/// `GET /api/files?q=&project=&session=&type=&since=&until=&cursor=&limit=` (SPEC §15): the
/// user's sessions only; another user's project is `404`, as a missing one, and another user's
/// session has no files.
pub async fn files(
    State(app): State<AppState>,
    user: CurrentUser,
    Query(q): Query<FilesQuery>,
) -> ApiResult<Json<FilePage>> {
    let bad = |m: &str| ApiError::BadRequest(m.into());
    let project_id = match q.project.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => Some(
            search::project_of(&app.db, user.id, p)
                .await?
                .ok_or(ApiError::NotFound)?,
        ),
        None => None,
    };
    let session_id = match q.session.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(
            s.parse::<Uuid>()
                .map_err(|_| bad("session is not a session id"))?,
        ),
        None => None,
    };
    let file_type = match q.file_type.as_deref().filter(|t| !t.is_empty()) {
        Some(t) if TYPES.contains(&t) => Some(t.to_owned()),
        Some(_) => return Err(bad("type is one of image, video, audio, other")),
        None => None,
    };
    let time = |name: &str, v: Option<&str>| -> ApiResult<Option<DateTime<Utc>>> {
        match v.filter(|s| !s.is_empty()) {
            Some(s) => Ok(Some(
                DateTime::parse_from_rfc3339(s)
                    .map_err(|_| bad(&format!("{name} is not an RFC 3339 time")))?
                    .to_utc(),
            )),
            None => Ok(None),
        }
    };
    let filter = Filter {
        text: q.q,
        project_id,
        session_id,
        file_type,
        since: time("since", q.since.as_deref())?,
        until: time("until", q.until.as_deref())?,
        cursor: q.cursor.filter(|c| !c.is_empty()),
        limit: q.limit.unwrap_or(PAGE),
    };
    let _permit = search::admit(&app, user.id, false).map_err(refusal)?;
    find(&app.db, user.id, &filter)
        .await
        .map(Json)
        .map_err(refusal)
}

fn refusal(e: SearchError) -> ApiError {
    match e {
        SearchError::Invalid(m) => ApiError::BadRequest(m),
        SearchError::Limited(m) => ApiError::Limited("search_limit", m),
        SearchError::Busy => ApiError::Busy,
        SearchError::Db(e) => e.into(),
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    artifact_id: Uuid,
    name: String,
    kind: String,
    mime: String,
    size: i64,
    session_id: Uuid,
    title: String,
    project_slug: String,
    slug: String,
    archived: bool,
    seq: i64,
    ts: DateTime<Utc>,
    event_type: String,
    author_kind: Option<String>,
    note: Option<String>,
}

/// The words of a query, each a `LIKE` pattern's inside: `\`, `%` and `_` escaped.
fn patterns(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            let mut p = String::with_capacity(w.len() + 2);
            for c in w.chars() {
                if matches!(c, '\\' | '%' | '_') {
                    p.push('\\');
                }
                p.push(c);
            }
            p
        })
        .collect()
}

/// The owner's files under `f`, newest first.
pub async fn find(db: &PgPool, owner: Uuid, f: &Filter) -> Result<FilePage, SearchError> {
    let text = f.text.trim();
    if text.chars().count() > MAX_QUERY {
        return Err(SearchError::Invalid(format!(
            "the query is longer than {MAX_QUERY} characters"
        )));
    }
    if text.contains('\0') {
        return Err(SearchError::Invalid("the query has a NUL character".into()));
    }
    let words = patterns(text);
    if words.len() > MAX_WORDS {
        return Err(SearchError::Invalid(format!(
            "at most {MAX_WORDS} words in a query"
        )));
    }
    let offset = f
        .cursor
        .as_deref()
        .map(search::parse_cursor)
        .transpose()?
        .unwrap_or(0);
    let limit = f.limit.clamp(1, MAX_PAGE);
    // The predicate on `e` is the one of the index `events_files` (migration 0088), word for
    // word, so the planner reads the index of the files' events only.
    const SQL: &str = r#"WITH s AS (
             SELECT s.id, s.title, s.slug, s.archived, p.slug AS project_slug
             FROM sessions s JOIN projects p ON p.id = s.project_id
             WHERE s.owner_id = $1 AND NOT s.system AND ($2::uuid IS NULL OR s.project_id = $2)
                 AND ($3::uuid IS NULL OR s.id = $3)
         ), f AS (
             SELECT e.session_id, e.seq, e.ts, e.type, e.author ->> 'kind' AS author_kind,
                    CASE WHEN e.type = 'attachment' THEN e.payload ->> 'caption'
                         ELSE e.payload ->> 'text' END AS note,
                    x.aid, x.ord
             FROM events e JOIN s ON s.id = e.session_id
             CROSS JOIN LATERAL (
                 SELECT (e.payload ->> 'artifact_id')::uuid AS aid, 0::bigint AS ord
                 WHERE e.type = 'attachment'
                 UNION ALL
                 SELECT t.v::uuid, t.n FROM jsonb_array_elements_text(
                     CASE WHEN e.type <> 'attachment' THEN e.payload -> 'artifact_ids' END
                 ) WITH ORDINALITY AS t(v, n)
             ) x
             WHERE (e.type = 'attachment'
                    OR (e.type IN ('user.message', 'peer.message')
                        AND e.payload -> 'artifact_ids' <> '[]'::jsonb))
                 AND e.delivery IS DISTINCT FROM 'withdrawn'
                 AND NOT (e.type = 'peer.message' AND e.payload ? 'room')
                 AND ($4::timestamptz IS NULL OR e.ts >= $4::timestamptz)
                 AND ($5::timestamptz IS NULL OR e.ts < $5::timestamptz)
         )
         SELECT a.id AS artifact_id, a.name, a.kind, a.mime, a.size, f.session_id, s.title,
                s.project_slug, s.slug, s.archived, f.seq, f.ts, f.type AS event_type,
                f.author_kind, f.note
         FROM f JOIN s ON s.id = f.session_id
              JOIN artifacts a ON a.id = f.aid AND a.owner_id = $1
         WHERE NOT (f.type = 'attachment' AND a.kind = 'text' AND a.name LIKE '%.output')
             AND ($6::text IS NULL
                  OR ($6 = 'image' AND (a.kind = 'image' OR a.mime LIKE 'image/%'))
                  OR ($6 = 'video' AND a.mime LIKE 'video/%')
                  OR ($6 = 'audio' AND a.mime LIKE 'audio/%')
                  OR ($6 = 'other' AND NOT (a.kind = 'image' OR a.mime LIKE 'image/%'
                                            OR a.mime LIKE 'video/%' OR a.mime LIKE 'audio/%')))
             AND NOT EXISTS (
                 SELECT 1 FROM unnest($7::text[]) w
                 WHERE NOT (a.name ILIKE '%' || w || '%'
                            OR coalesce(f.note, '') ILIKE '%' || w || '%'))
         ORDER BY f.ts DESC, f.seq DESC, f.ord
         OFFSET $8 LIMIT $9"#;
    let mut tx = search::begin(db).await?;
    let mut rows: Vec<Row> = sqlx::query_as(SQL)
        .persistent(false)
        .bind(owner)
        .bind(f.project_id)
        .bind(f.session_id)
        .bind(f.since)
        .bind(f.until)
        .bind(f.file_type.as_deref())
        .bind(&words)
        .bind(offset as i64)
        .bind(limit as i64 + 1)
        .fetch_all(&mut *tx)
        .await
        .map_err(search::refused)?;
    tx.commit().await?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let results = rows.into_iter().map(hit).collect();
    Ok(FilePage {
        results,
        next_cursor: more.then(|| (offset + limit as u32).to_string()),
    })
}

fn hit(r: Row) -> FileHit {
    let kind =
        serde_json::from_value(serde_json::Value::String(r.kind)).unwrap_or(ArtifactKind::Unknown);
    let caption = r.note.map(|n| caption(&n)).filter(|c| !c.is_empty());
    FileHit {
        artifact_id: r.artifact_id,
        name: r.name,
        kind,
        mime: r.mime,
        size: r.size.max(0) as u64,
        session_id: r.session_id,
        address: format!("{}/{}", r.project_slug, r.slug),
        title: r.title,
        archived: r.archived,
        seq: r.seq.max(0) as u64,
        event_type: r.event_type,
        ts: r.ts,
        from: if r.author_kind.as_deref() == Some("user") {
            "user"
        } else {
            "agent"
        }
        .into(),
        caption,
    }
}

/// A caption on one line, cut to [`CAPTION`] characters with `…`.
fn caption(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= CAPTION {
        return line;
    }
    let mut cut: String = line.chars().take(CAPTION).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_like_patterns() {
        assert_eq!(
            patterns("  IMG_2041  50%  a\\b "),
            ["IMG\\_2041", "50\\%", "a\\\\b"]
        );
        assert!(patterns("   ").is_empty());
    }

    #[test]
    fn captions_are_one_cut_line() {
        assert_eq!(
            caption("the bracket\n\nafter  the print"),
            "the bracket after the print"
        );
        let long = "word ".repeat(100);
        let c = caption(&long);
        assert_eq!(c.chars().count(), CAPTION + 1);
        assert!(c.ends_with('…'));
    }
}
