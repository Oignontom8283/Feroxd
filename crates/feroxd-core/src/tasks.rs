//! Tasks: every action started from the interface is a task with a status and its own log.
//!
//! A task ends in one of three ways: it succeeded, it failed, or Feroxd *stopped* on a situation it
//! does not know how to handle (nothing was touched). The last two are told apart on purpose: a
//! failure is something that went wrong, a stop is Feroxd refusing to guess.

use crate::journal::{Journal, Level};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_TASKS: usize = 100;
const MAX_LINES_PER_TASK: usize = 1000;

/// Identifier of a task, unique for the lifetime of the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskId(pub u32);

/// Where a task stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    /// Still going.
    Running,
    /// Finished and verified.
    Succeeded,
    /// Something went wrong; the message says what.
    Failed(String),
    /// Feroxd met an unknown or unsupported situation, touched nothing more and stopped.
    Stopped(String),
}

impl TaskState {
    /// Is the task over?
    #[must_use]
    pub fn is_finished(&self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// A snapshot of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Identifier.
    pub id: TaskId,
    /// What the task does, as shown to the user.
    pub title: String,
    /// RFC 3339 UTC start time.
    pub started: String,
    /// RFC 3339 UTC end time, once finished.
    pub finished: Option<String>,
    /// Current state.
    pub state: TaskState,
    /// The task's own log, one line per entry.
    pub lines: Vec<String>,
    /// How far it is, in percent, when it can tell.
    pub progress: Option<u8>,
    /// The account that started it (it may follow it and cancel it).
    pub owner: Option<String>,
    /// Somebody asked it to stop; the task stops at its next step.
    pub cancel_asked: bool,
    /// It can be stopped without harm (copying files, making an archive). Work on disks and packages cannot: stopped
    /// half way, it would leave them in a state nobody planned.
    pub cancellable: bool,
}

struct Inner {
    next_id: u32,
    tasks: VecDeque<Task>,
}

/// The list of recent tasks. Cloning gives another handle on the same list.
#[derive(Clone)]
pub struct TaskRegistry {
    inner: Arc<Mutex<Inner>>,
    journal: Journal,
}

/// The way a running task reports what it does and how it ends.
pub struct TaskHandle {
    id: TaskId,
    registry: TaskRegistry,
}

impl TaskRegistry {
    /// Creates an empty registry that mirrors everything into `journal`.
    #[must_use]
    pub fn new(journal: Journal) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                next_id: 1,
                tasks: VecDeque::new(),
            })),
            journal,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Starts a task.
    #[must_use]
    pub fn start(&self, title: &str) -> TaskHandle {
        let started = self.journal.timestamp();
        let id = {
            let mut inner = self.lock();
            let id = TaskId(inner.next_id);
            inner.next_id = inner.next_id.wrapping_add(1);
            if inner.tasks.len() == MAX_TASKS {
                // Drop the oldest finished task; if every task is still running, drop the oldest anyway.
                let pos = inner
                    .tasks
                    .iter()
                    .position(|t| t.state.is_finished())
                    .unwrap_or(0);
                inner.tasks.remove(pos);
            }
            inner.tasks.push_back(Task {
                id,
                title: title.to_owned(),
                started,
                finished: None,
                state: TaskState::Running,
                lines: Vec::new(),
                progress: None,
                owner: None,
                cancel_asked: false,
                cancellable: false,
            });
            id
        };
        self.journal
            .info("task", &format!("#{} started: {title}", id.0));
        TaskHandle {
            id,
            registry: self.clone(),
        }
    }

    /// Starts a task for an account: it may follow it and cancel it.
    #[must_use]
    pub fn start_for(&self, title: &str, owner: &str) -> TaskHandle {
        let handle = self.start(title);
        self.update(handle.id, |t| t.owner = Some(owner.to_owned()));
        handle
    }

    /// Asks a running task to stop. Returns false when there is no such task running.
    pub fn cancel(&self, id: TaskId) -> bool {
        let mut done = false;
        self.update(id, |t| {
            if !t.state.is_finished() {
                t.cancel_asked = true;
                done = true;
            }
        });
        done
    }

    /// All remembered tasks, oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<Task> {
        self.lock().tasks.iter().cloned().collect()
    }

    /// One task by identifier, if it is still remembered.
    #[must_use]
    pub fn get(&self, id: TaskId) -> Option<Task> {
        self.lock().tasks.iter().find(|t| t.id == id).cloned()
    }

    fn update(&self, id: TaskId, f: impl FnOnce(&mut Task)) {
        let mut inner = self.lock();
        if let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) {
            f(task);
        }
    }
}

impl TaskHandle {
    /// The task's identifier.
    #[must_use]
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// Adds a line to the task's log (and to the journal).
    pub fn log(&self, line: &str) {
        self.registry.update(self.id, |t| {
            if t.lines.len() < MAX_LINES_PER_TASK {
                t.lines.push(line.to_owned());
            }
        });
        self.registry
            .journal
            .info("task", &format!("#{}: {line}", self.id.0));
    }

    /// Says that the task can be stopped at any time without harm.
    pub fn set_cancellable(&self) {
        self.registry.update(self.id, |t| t.cancellable = true);
    }

    /// Says how far the task is (percent, 0 to 100).
    pub fn progress(&self, percent: u8) {
        self.registry
            .update(self.id, |t| t.progress = Some(percent.min(100)));
    }

    /// Was the task asked to stop?
    #[must_use]
    pub fn cancel_asked(&self) -> bool {
        // read in place: copying the task (and its log) at each step of a long copy would cost more than the copy
        let mut asked = false;
        self.registry.update(self.id, |t| asked = t.cancel_asked);
        asked
    }

    /// Ends the task successfully.
    pub fn succeed(self) {
        self.finish(TaskState::Succeeded, Level::Info, "succeeded");
    }

    /// Ends the task as failed.
    pub fn fail(self, message: &str) {
        self.finish(
            TaskState::Failed(message.to_owned()),
            Level::Error,
            &format!("failed: {message}"),
        );
    }

    /// Ends the task because Feroxd met a situation it does not handle. Nothing else is touched.
    pub fn stop(self, reason: &str) {
        self.finish(
            TaskState::Stopped(reason.to_owned()),
            Level::Warn,
            &format!("stopped, nothing more was touched: {reason}"),
        );
    }

    fn finish(&self, state: TaskState, level: Level, message: &str) {
        let finished = self.registry.journal.timestamp();
        self.registry.update(self.id, |t| {
            t.state = state;
            t.finished = Some(finished);
        });
        self.registry
            .journal
            .log(level, "task", &format!("#{} {message}", self.id.0));
    }
}

impl Drop for TaskHandle {
    /// A task whose work vanished without saying how it ended (a panic, a thread that was lost) does not stay
    /// "running" for ever.
    fn drop(&mut self) {
        let running = self
            .registry
            .get(self.id)
            .is_some_and(|t| !t.state.is_finished());
        if running {
            self.finish(
                TaskState::Failed("interrupted".to_owned()),
                Level::Error,
                "failed: interrupted",
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn registry() -> TaskRegistry {
        TaskRegistry::new(Journal::memory_only())
    }

    #[test]
    fn a_task_goes_from_running_to_succeeded() {
        let r = registry();
        let t = r.start("Create share Public");
        let id = t.id();
        assert_eq!(r.get(id).unwrap().state, TaskState::Running);
        t.log("writing the configuration");
        t.log("reloading the service");
        t.succeed();
        let done = r.get(id).unwrap();
        assert_eq!(done.state, TaskState::Succeeded);
        assert!(done.finished.is_some());
        assert_eq!(done.lines.len(), 2);
    }

    #[test]
    fn failure_and_stop_are_different_outcomes() {
        let r = registry();
        let a = r.start("a");
        let b = r.start("b");
        let (ia, ib) = (a.id(), b.id());
        a.fail("the disk returned an I/O error");
        b.stop("unknown filesystem feature");
        assert_eq!(
            r.get(ia).unwrap().state,
            TaskState::Failed("the disk returned an I/O error".into())
        );
        assert_eq!(
            r.get(ib).unwrap().state,
            TaskState::Stopped("unknown filesystem feature".into())
        );
    }

    #[test]
    fn a_task_says_whose_it_is_and_whether_it_can_be_stopped() {
        let r = registry();
        let a = r.start_for("copy", "anna");
        let b = r.start("update");
        let (ia, ib) = (a.id(), b.id());
        a.set_cancellable();
        assert_eq!(r.get(ia).unwrap().owner.as_deref(), Some("anna"));
        assert!(r.get(ia).unwrap().cancellable);
        assert!(!r.get(ib).unwrap().cancellable && r.get(ib).unwrap().owner.is_none());
        assert!(r.cancel(ia));
        assert!(r.get(ia).unwrap().cancel_asked);
    }

    #[test]
    fn a_task_that_is_dropped_without_an_end_is_marked_failed() {
        let r = registry();
        let id = {
            let t = r.start("lost");
            t.id()
        };
        assert_eq!(
            r.get(id).unwrap().state,
            TaskState::Failed("interrupted".to_owned())
        );
        let ok = r.start("fine");
        let id = ok.id();
        ok.succeed();
        assert_eq!(r.get(id).unwrap().state, TaskState::Succeeded);
    }

    #[test]
    fn identifiers_are_unique_and_ordered() {
        let r = registry();
        let ids: Vec<u32> = (0..5).map(|_| r.start("t").id().0).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn only_the_latest_tasks_are_remembered_and_finished_ones_go_first() {
        let r = registry();
        let keep = r.start("long running");
        for _ in 0..MAX_TASKS {
            r.start("short").succeed();
        }
        let tasks = r.list();
        assert_eq!(tasks.len(), MAX_TASKS);
        assert!(
            r.get(keep.id()).is_some(),
            "the running task must not be evicted"
        );
    }

    #[test]
    fn a_task_log_is_bounded() {
        let r = registry();
        let t = r.start("noisy");
        let id = t.id();
        for i in 0..(MAX_LINES_PER_TASK + 50) {
            t.log(&format!("line {i}"));
        }
        assert_eq!(r.get(id).unwrap().lines.len(), MAX_LINES_PER_TASK);
    }

    #[test]
    fn everything_is_mirrored_into_the_journal() {
        let journal = Journal::memory_only();
        let r = TaskRegistry::new(journal.clone());
        let t = r.start("Format volume");
        t.log("checking the partition is free");
        t.stop("the partition is in use");
        let text: Vec<String> = journal.recent(10).into_iter().map(|e| e.message).collect();
        assert!(text.iter().any(|m| m.contains("started: Format volume")));
        assert!(
            text.iter()
                .any(|m| m.contains("checking the partition is free"))
        );
        assert!(
            text.iter()
                .any(|m| m.contains("stopped, nothing more was touched"))
        );
        let last = journal.recent(1).pop().unwrap();
        assert_eq!(last.level, Level::Warn);
    }
}
