//! What is going on: the tasks of every account (copies, archives, disks, services, updates) and the uploads under
//! way. Whoever manages the accounts sees them and stops those that can be stopped; the command line does the same
//! through [`crate::control`].

use crate::api::AppState;
use feroxd_core::tasks::TaskId;
use serde::{Deserialize, Serialize};

/// One thing under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Operation {
    /// `task:12` or `upload:<id>`.
    pub id: String,
    pub kind: &'static str,
    /// Whose it is (empty: the system, such as the weekly update).
    pub user: String,
    pub title: String,
    /// Percent, when it can tell.
    pub progress: Option<u8>,
    pub started: Option<String>,
    /// It can be stopped without harm. Work on disks and packages cannot.
    pub cancellable: bool,
}

/// Which operations a request is about. Nothing given is nothing (`all` must be said).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub all: bool,
}

impl Filter {
    /// Does it ask for something?
    #[must_use]
    pub fn is_given(&self) -> bool {
        self.all || self.user.is_some() || self.id.is_some()
    }

    fn matches(&self, op: &Operation) -> bool {
        self.user.as_ref().is_none_or(|u| *u == op.user)
            && self.id.as_ref().is_none_or(|i| *i == op.id)
    }
}

/// What a request to stop did.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Outcome {
    /// What was stopped.
    pub cancelled: Vec<String>,
    /// What cannot be stopped without harm, and goes on.
    pub kept: Vec<String>,
}

/// Everything under way, oldest first.
#[must_use]
pub fn list(state: &AppState) -> Vec<Operation> {
    let mut out: Vec<Operation> = state
        .tasks
        .list()
        .into_iter()
        .filter(|t| !t.state.is_finished())
        .map(|t| Operation {
            id: format!("task:{}", t.id.0),
            kind: "task",
            user: t.owner.unwrap_or_default(),
            title: t.title,
            progress: t.progress,
            started: Some(t.started),
            cancellable: t.cancellable && !t.cancel_asked,
        })
        .collect();
    let uploads = crate::uploads::Uploads::new(&state.state_dir);
    for s in uploads.active(unix_now()) {
        let received = s.received();
        out.push(Operation {
            id: format!("upload:{}", s.id),
            kind: "upload",
            progress: (s.size > 0)
                .then(|| u8::try_from((received * 100 / s.size).min(100)).unwrap_or(100)),
            title: format!("{}/{}", s.share, s.path),
            user: s.user,
            started: None,
            // the file is read again and named by the service meanwhile: it ends by itself
            cancellable: s.state == crate::uploads::State::Receiving,
        });
    }
    out
}

fn unix_now() -> i64 {
    feroxd_core::time::now()
}

/// Stops what the filter says and can be stopped; says what could not. `actor` is who asked (for the journal).
pub fn cancel(state: &AppState, filter: &Filter, actor: &str) -> Outcome {
    let mut out = Outcome::default();
    if !filter.is_given() {
        return out;
    }
    for op in list(state).into_iter().filter(|o| filter.matches(o)) {
        let who = if op.user.is_empty() {
            "the system"
        } else {
            op.user.as_str()
        };
        let label = format!("{} ({who})", op.title);
        if !op.cancellable {
            out.kept.push(label);
            continue;
        }
        let stopped = match op.id.split_once(':') {
            Some(("task", n)) => n.parse().is_ok_and(|n| state.tasks.cancel(TaskId(n))),
            Some(("upload", id)) => {
                let uploads = crate::uploads::Uploads::new(&state.state_dir);
                match uploads.get(id, &op.user) {
                    Some(s) => {
                        crate::api::files::give_up(state, &s);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if stopped {
            state.journal.info(
                "operations",
                &format!("{actor} stopped {} of {who}", op.title),
            );
            out.cancelled.push(label);
        }
    }
    out
}
