//! The previous versions of what the shares hold (see `versions`): for whoever may open the share, with no more
//! rights than it gives them. The visitors of a link have none.

use super::files::{PASTE_WAIT, add_tree, disposition, file_error, file_response, open_share, stream, too_many_running};
use super::{ApiError, Authed, Shared, blocking, shares_of_user};
use crate::files::{Entry, Share};
use crate::shares::{RECYCLE_DIR, Right, ShareDef};
use crate::versions::{Opened, Restore, Version, Versions, target};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

/// The routes of the previous versions.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/files/{share}/versions", get(list))
        .route("/api/files/{share}/versions/{snapshot}/list", get(browse))
        .route("/api/files/{share}/versions/{snapshot}/raw", get(raw))
        .route("/api/files/{share}/versions/{snapshot}/restore", post(restore))
}

/// A share open to somebody, with the backups that may hold versions of it.
struct Place {
    share: Share,
    def: ShareDef,
    right: Right,
    owner: crate::files::Owner,
    jobs: Vec<crate::backup::Job>,
}

impl Place {
    fn open(state: &Shared, who: &Authed, name: &str, need: Right) -> Result<Self, ApiError> {
        let (share, right, owner) = open_share(state, &who.user, name, need)?;
        let def = super::files::def_of(state, &who.user, name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let jobs = crate::backup::Store::in_dir(&state.state_dir).list();
        Ok(Self { share, def, right, owner, jobs })
    }

    fn versions<'a>(&'a self, state: &'a Shared) -> Versions<'a> {
        Versions { volumes: &state.volumes_dir, jobs: &self.jobs, folder: &self.def.path }
    }

    fn version(&self, state: &Shared, path: &str, id: &str) -> Result<Opened, ApiError> {
        self.versions(state).open(&self.share, path, id).map_err(file_error)
    }
}

fn allowed(state: &Shared, who: &Authed) -> Result<(), ApiError> {
    who.require(state, "files.browse")?;
    who.deny_visitor()
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
    /// Shown in the page rather than saved.
    #[serde(default)]
    inline: bool,
}

/// A place the explorer can go to.
#[derive(Serialize)]
struct Shown {
    share: String,
    path: String,
}

#[derive(Serialize)]
struct VersionView {
    #[serde(flatten)]
    version: Version,
    /// Where the snapshot has it, when it is in a share the person may only read.
    place: Option<Shown>,
}

#[derive(Serialize)]
struct Listing {
    share: String,
    path: String,
    /// What the path is now, if it is still there.
    kind: Option<&'static str>,
    /// `r` or `rw`.
    right: Right,
    versions: Vec<VersionView>,
}

async fn list(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
) -> Result<Json<Listing>, ApiError> {
    allowed(&state, &who)?;
    blocking(move || {
        let place = Place::open(&state, &who, &name, Right::Read)?;
        let found = place.versions(&state).list(&place.share, &q.path).map_err(file_error)?;
        // only where nothing can be written: a snapshot is not a place to work in
        let readable: Vec<_> = shares_of_user(&state, &who.user)
            .into_iter()
            .filter(|(_, right)| *right == Right::Read)
            .filter_map(|(s, _)| Some((s.name, std::fs::canonicalize(&s.path).ok()?)))
            .collect();
        let shown = |v: &Version| {
            v.kind?;
            readable.iter().find_map(|(share, folder)| {
                let path = v.real.strip_prefix(folder).ok()?.to_str()?;
                Some(Shown { share: share.clone(), path: path.trim_end_matches('/').to_owned() })
            })
        };
        Ok(Json(Listing {
            share: name,
            kind: place.share.entry(&q.path).ok().map(|e| e.kind),
            path: q.path.trim_matches('/').to_owned(),
            right: place.right,
            versions: found
                .into_iter()
                .map(|version| VersionView { place: shown(&version), version })
                .collect(),
        }))
    })
    .await
}

/// What a folder of a version holds, without the recycle bins of the share.
fn entries_of(version: &Opened, path: &str) -> Result<Vec<Entry>, ApiError> {
    let mut entries = version.share.list(&version.path).map_err(file_error)?;
    if path.trim_matches('/').is_empty() {
        entries.retain(|e| e.name != RECYCLE_DIR);
    }
    Ok(entries)
}

#[derive(Serialize)]
struct Folder {
    entries: Vec<Entry>,
}

async fn browse(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
    Query(q): Query<PathQuery>,
) -> Result<Json<Folder>, ApiError> {
    allowed(&state, &who)?;
    blocking(move || {
        let place = Place::open(&state, &who, &name, Right::Read)?;
        let version = place.version(&state, &q.path, &id)?;
        Ok(Json(Folder { entries: entries_of(&version, &q.path)? }))
    })
    .await
}

/// A version to save: a file as it is (or shown in the page), a folder as a tar archive made as it is sent.
async fn raw(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
    Query(q): Query<PathQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    allowed(&state, &who)?;
    let range = headers.get(header::RANGE).cloned();
    blocking(move || {
        let place = Place::open(&state, &who, &name, Right::Read)?;
        let version = place.version(&state, &q.path, &id)?;
        let leaf = q.path.trim_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(&name).to_owned();
        if version.share.entry(&version.path).map_err(file_error)?.kind != "dir" {
            let file = version.share.open_file(&version.path).map_err(file_error)?;
            let size = file.metadata().map_or(0, |m| m.len());
            return file_response(file, size, &leaf, range.as_ref(), q.inline);
        }
        let entries = entries_of(&version, &q.path)?;
        let file_name = format!("{leaf} {}.tar", version.snapshot);
        let mut response = stream(move |w| {
            let mut tar = crate::tar::TarWriter::new(w);
            for e in &entries {
                let from = if version.path.is_empty() { e.name.clone() } else { format!("{}/{}", version.path, e.name) };
                add_tree(&version.share, &mut tar, &from, &format!("{leaf}/{}", e.name))?;
            }
            tar.finish().map(|_| ())
        })
        .into_response();
        let h = response.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-tar"));
        h.insert(header::CONTENT_DISPOSITION, disposition("attachment", &file_name));
        Ok(response)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    path: String,
    /// Under a name of its own, beside what is there now.
    #[serde(default)]
    beside: bool,
}

#[derive(Serialize)]
struct Restored {
    ok: bool,
    /// Where it goes.
    path: String,
    /// The task that goes on, when it is not over yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// Puts a version back, in the place of what is there or beside it. What takes long goes on as a task.
async fn restore(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
    Json(b): Json<RestoreBody>,
) -> Result<Json<Restored>, ApiError> {
    allowed(&state, &who)?;
    let (task, title, to, ended) = blocking(move || {
        let place = Place::open(&state, &who, &name, Right::Write)?;
        let version = place.version(&state, &b.path, &id)?;
        // said at once, not at the end of a task
        version.share.entry(&version.path).map_err(file_error)?;
        let to = target(&place.share, &b.path, &version, b.beside).map_err(file_error)?;
        too_many_running(&state, &who.user)?;
        let title = format!("{} → {name}/{to}", version.snapshot);
        let task = state.tasks.start_for(&title, &who.user);
        task.set_cancellable();
        let number = task.id().0;
        let (say, ended) = tokio::sync::oneshot::channel();
        let dest = to.clone();
        std::thread::spawn(move || {
            let result = Restore {
                live: &place.share,
                owner: place.owner,
                bin: place.def.recycle.then_some(who.user.as_str()),
                watch: &mut |_| !task.cancel_asked(),
            }
            .run(&version, &dest)
            .map_err(file_error);
            let outcome = result.and_then(|done| {
                state.journal.info(
                    "files",
                    &format!("{} restored {name}/{dest} from {id}: {} file(s)", who.user, done.restored),
                );
                for line in &done.left {
                    task.log(line);
                }
                done.problem().map_or(Ok(()), |p| Err(ApiError::new(StatusCode::CONFLICT, p)))
            });
            match &outcome {
                Ok(()) => task.succeed(),
                Err(_) if task.cancel_asked() => task.stop("cancelled"),
                Err(e) => task.fail(&e.message),
            }
            // nobody waits any more once the answer is gone
            let _ = say.send(outcome);
        });
        Ok((number, title, to, ended))
    })
    .await?;
    let over = match tokio::time::timeout(PASTE_WAIT, ended).await {
        Ok(outcome) => {
            outcome.map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "the restoration was interrupted"))??;
            true
        }
        Err(_) => false,
    };
    Ok(Json(Restored {
        ok: true,
        path: to,
        task: (!over).then_some(task),
        title: (!over).then_some(title),
    }))
}
