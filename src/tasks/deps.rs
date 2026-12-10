//! Dependencies between tasks: a task waits, `Blocked`, until the tasks it
//! depends on are merged, and each link says what a cancellation upstream
//! does. Everything here is derived from the saved tasks, so restarts and
//! upgrades need no handoff.

use serde::{Deserialize, Serialize};

use super::{now, Phase, PrStatus, Task, TaskId};

/// At most this many dependencies per task.
pub const MAX_DEPENDENCIES: usize = 32;

/// What a cancellation of the task depended on does to the dependent.
#[derive(
    Serialize,
    Deserialize,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Debug,
    Default,
    clap::ValueEnum,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum OnCancel {
    /// The dependency counts as satisfied: the dependent starts anyway.
    Unblock,
    /// The dependent is canceled too.
    #[default]
    Cancel,
}

/// A task this one starts after, once its pull request is merged.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, schemars::JsonSchema)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// The task's number.
    #[cfg_attr(test, ts(type = "number"))]
    pub task: TaskId,
    /// Cancel (default) or unblock this task if that one is canceled, ends
    /// without a merge, or is deleted.
    #[serde(default)]
    pub on_cancel: OnCancel,
}

/// A start that waited for its dependencies, for the timeline.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Blocked {
    /// The tasks it waited for: unmerged when it started, or added while
    /// blocked. Kept when links change or their tasks are deleted.
    #[cfg_attr(test, ts(type = "number[]"))]
    pub after: Vec<TaskId>,
    /// Unix seconds when its dependencies were met; `None` while blocked,
    /// or if it was canceled blocked.
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub until: Option<u64>,
}

/// Adds the dependencies of a blocked `task` still waiting to what it waited for.
pub fn note_waiting(task: &mut Task, tasks: &[Task]) {
    if task.phase != Phase::Blocked {
        return;
    }
    let waiting: Vec<TaskId> = task
        .dependencies
        .iter()
        .filter(|d| link(d, tasks) == Link::Waiting)
        .map(|d| d.task)
        .collect();
    let blocked = task.blocked.get_or_insert_with(Blocked::default);
    for id in waiting {
        if !blocked.after.contains(&id) {
            blocked.after.push(id);
        }
    }
}

/// How a task depended on stands.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Upstream {
    Pending,
    /// Its change landed.
    Merged,
    /// It ended without a merge.
    Canceled,
    Deleted,
}

pub fn upstream(task: Option<&Task>) -> Upstream {
    let Some(task) = task else {
        return Upstream::Deleted;
    };
    let merged = task
        .pr
        .as_ref()
        .is_some_and(|pr| pr.status == PrStatus::Merged);
    match task.phase {
        Phase::Merged => Upstream::Merged,
        Phase::Done | Phase::Canceled if merged => Upstream::Merged,
        // Cleaned up without a merge: its change never landed.
        Phase::Done | Phase::Canceled => Upstream::Canceled,
        _ => Upstream::Pending,
    }
}

/// How a dependency stands.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Link {
    Met,
    Waiting,
    /// Canceled upstream, which cancels the dependent.
    Dead(Upstream),
}

pub fn link(dependency: &Dependency, tasks: &[Task]) -> Link {
    match upstream(tasks.iter().find(|t| t.id == dependency.task)) {
        Upstream::Merged => Link::Met,
        Upstream::Pending => Link::Waiting,
        ended => match dependency.on_cancel {
            OnCancel::Unblock => Link::Met,
            OnCancel::Cancel => Link::Dead(ended),
        },
    }
}

/// Why a dead link stops its dependent.
pub fn dead_reason(id: TaskId, upstream: Upstream) -> String {
    match upstream {
        Upstream::Deleted => format!("#{id} was deleted"),
        Upstream::Canceled => format!("#{id} was canceled"),
        _ => format!("#{id} can't finish"),
    }
}

/// The first dependency of `task` that cancels it, if any.
pub fn dead(task: &Task, tasks: &[Task]) -> Option<String> {
    task.dependencies.iter().find_map(|d| match link(d, tasks) {
        Link::Dead(upstream) => Some(dead_reason(d.task, upstream)),
        _ => None,
    })
}

/// Whether every dependency of `task` is met.
pub fn met(task: &Task, tasks: &[Task]) -> bool {
    task.dependencies
        .iter()
        .all(|d| link(d, tasks) == Link::Met)
}

/// Checks the dependencies `dependencies` for task `id`, which has `old`
/// now, against every task: links it already has may stay as they are,
/// though their task was since deleted or canceled.
pub fn check(
    id: TaskId,
    dependencies: &[Dependency],
    old: &[Dependency],
    tasks: &[Task],
) -> Result<Vec<Dependency>, String> {
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(format!("At most {MAX_DEPENDENCIES} dependencies"));
    }
    for (index, dependency) in dependencies.iter().enumerate() {
        let other = dependency.task;
        if other == id {
            return Err("A task can't depend on itself".into());
        }
        if dependencies[..index].iter().any(|d| d.task == other) {
            return Err(format!("#{other} is listed twice"));
        }
        // A link it has may stay, or switch to unblock, whatever became of its task.
        let kept = old.iter().any(|d| {
            d.task == other
                && (d.on_cancel == dependency.on_cancel
                    || dependency.on_cancel == OnCancel::Unblock)
        });
        if kept {
            continue;
        }
        let Some(found) = tasks.iter().find(|t| t.id == other) else {
            return Err(format!("No task #{other}"));
        };
        if dependency.on_cancel == OnCancel::Cancel && upstream(Some(found)) == Upstream::Canceled {
            return Err(format!(
                "#{other} was canceled, so this task would be canceled too: depend on it with \
unblock, or not at all"
            ));
        }
    }
    if let Some(cycle) = cycle(id, dependencies, tasks) {
        let path = cycle
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(" → ");
        return Err(format!("Dependencies can't form a cycle: {path}"));
    }
    Ok(dependencies.to_vec())
}

/// A path from `id` back to itself if it had `dependencies`.
fn cycle(id: TaskId, dependencies: &[Dependency], tasks: &[Task]) -> Option<Vec<TaskId>> {
    let edges = |of: TaskId| -> Vec<TaskId> {
        if of == id {
            return dependencies.iter().map(|d| d.task).collect();
        }
        tasks
            .iter()
            .find(|t| t.id == of)
            .map(|t| t.dependencies.iter().map(|d| d.task).collect())
            .unwrap_or_default()
    };
    // Depth first, with the path to each task on the stack.
    let mut seen = std::collections::HashSet::new();
    let mut path = vec![id];
    let mut stack = vec![edges(id).into_iter()];
    while let Some(next) = stack.last_mut() {
        let Some(task) = next.next() else {
            stack.pop();
            path.pop();
            continue;
        };
        if task == id {
            path.push(id);
            return Some(path);
        }
        if seen.insert(task) {
            path.push(task);
            stack.push(edges(task).into_iter());
        }
    }
    None
}

/// Unblocks blocked tasks whose dependencies are met, and cancels those
/// with a dead one, until nothing changes, so cancellations carry along
/// chains. Drafts stay as they are. Returns whether anything changed.
pub fn settle(tasks: &mut [Task]) -> bool {
    let mut changed = false;
    loop {
        let mut moved = false;
        for index in 0..tasks.len() {
            if tasks[index].phase != Phase::Blocked {
                continue;
            }
            if let Some(reason) = dead(&tasks[index], tasks) {
                let task = &mut tasks[index];
                task.phase = Phase::Canceled;
                task.finished_at = Some(now());
                task.cancel_reason = Some(format!("Canceled because {reason}"));
                task.request = None;
                moved = true;
            } else if met(&tasks[index], tasks) {
                let task = &mut tasks[index];
                task.phase = Phase::Setup;
                task.blocked.get_or_insert_with(Blocked::default).until = Some(now());
                task.request = None;
                moved = true;
            }
        }
        if !moved {
            return changed;
        }
        changed = true;
    }
}

/// Before task `id` is deleted: links that would count as met drop, while
/// `cancel` links to a task that never landed stay, dead.
pub fn forget(id: TaskId, tasks: &mut [Task]) {
    let merged = upstream(tasks.iter().find(|t| t.id == id)) == Upstream::Merged;
    for task in tasks.iter_mut() {
        task.dependencies
            .retain(|d| d.task != id || (!merged && d.on_cancel == OnCancel::Cancel));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: TaskId, phase: Phase, deps: &[(TaskId, OnCancel)]) -> Task {
        let mut task = super::super::checked(
            super::super::tests::spec(),
            &crate::config::TasksConfig::default(),
        )
        .unwrap();
        task.id = id;
        task.phase = phase;
        task.dependencies = deps
            .iter()
            .map(|&(task, on_cancel)| Dependency { task, on_cancel })
            .collect();
        task
    }

    fn dep(task: TaskId) -> Dependency {
        Dependency {
            task,
            on_cancel: OnCancel::Cancel,
        }
    }

    fn merged(id: TaskId, phase: Phase) -> Task {
        let mut task = task(id, phase, &[]);
        task.pr = Some(super::super::TaskPr {
            forge: Default::default(),
            number: 1,
            url: String::new(),
            status: PrStatus::Merged,
            checks: None,
            failed: Vec::new(),
            head: None,
            auto_merge: false,
            conflicts: false,
            base: None,
            checks_done: 0,
            checks_total: 0,
        });
        task
    }

    /// Records what blocked tasks wait for, as starting them does.
    fn noted(mut tasks: Vec<Task>) -> Vec<Task> {
        for index in 0..tasks.len() {
            let mut task = tasks[index].clone();
            note_waiting(&mut task, &tasks);
            tasks[index] = task;
        }
        tasks
    }

    fn blocked(tasks: &[Task], id: TaskId) -> Option<Blocked> {
        tasks.iter().find(|t| t.id == id).unwrap().blocked.clone()
    }

    fn waited(after: &[TaskId], until: bool) -> impl Fn(Option<Blocked>) -> bool + '_ {
        move |b| b.is_some_and(|b| b.after == after && b.until.is_some() == until)
    }

    fn phase(tasks: &[Task], id: TaskId) -> Phase {
        tasks.iter().find(|t| t.id == id).unwrap().phase
    }

    #[test]
    fn refuses_cycles_naming_them() {
        let tasks = vec![
            task(3, Phase::Draft, &[(5, OnCancel::Cancel)]),
            task(5, Phase::Draft, &[(7, OnCancel::Unblock)]),
            task(7, Phase::Draft, &[]),
        ];
        let error = check(7, &[dep(3)], &[], &tasks).unwrap_err();
        assert!(error.ends_with("#7 → #3 → #5 → #7"), "{error}");
        let error = check(5, &[dep(3)], &[], &tasks).unwrap_err();
        assert!(error.ends_with("#5 → #3 → #5"), "{error}");
        assert!(check(3, &[dep(3)], &[], &tasks).is_err());
        // Diamonds aren't cycles.
        assert!(check(3, &[dep(5), dep(7)], &[], &tasks).is_ok());
        assert!(check(3, &[dep(5), dep(5)], &[], &tasks).is_err());
        assert!(check(3, &[dep(9)], &[], &tasks).is_err());
    }

    #[test]
    fn refuses_new_cancel_links_to_canceled_tasks() {
        let tasks = vec![
            task(1, Phase::Canceled, &[]),
            task(2, Phase::Done, &[]),
            merged(3, Phase::Done),
            task(4, Phase::Draft, &[]),
        ];
        assert!(check(4, &[dep(1)], &[], &tasks).is_err());
        // Done without a merge counts as canceled.
        assert!(check(4, &[dep(2)], &[], &tasks).is_err());
        assert!(check(4, &[dep(3)], &[], &tasks).is_ok());
        let unblock = Dependency {
            task: 1,
            on_cancel: OnCancel::Unblock,
        };
        assert!(check(4, &[unblock], &[], &tasks).is_ok());
        // One it already has may stay, as may one to a deleted task, or
        // switch to unblock.
        assert!(check(4, &[dep(1), dep(8)], &[dep(1), dep(8)], &tasks).is_ok());
        let deleted = Dependency {
            task: 8,
            on_cancel: OnCancel::Unblock,
        };
        assert!(check(4, &[deleted], &[dep(8)], &tasks).is_ok());
        assert!(check(4, &[dep(8)], &[deleted], &tasks).is_err());
        let links: Vec<Link> = [dep(1), unblock, dep(2), dep(3), dep(8)]
            .iter()
            .map(|d| link(d, &tasks))
            .collect();
        assert_eq!(
            links,
            [
                Link::Dead(Upstream::Canceled),
                Link::Met,
                Link::Dead(Upstream::Canceled),
                Link::Met,
                Link::Dead(Upstream::Deleted),
            ]
        );
    }

    #[test]
    fn unblocks_once_merged_and_cancels_along_chains() {
        let mut tasks = noted(vec![
            task(1, Phase::Running, &[]),
            task(2, Phase::Blocked, &[(1, OnCancel::Cancel)]),
            task(3, Phase::Blocked, &[(2, OnCancel::Cancel)]),
            task(4, Phase::Blocked, &[(3, OnCancel::Unblock)]),
            task(5, Phase::Draft, &[(1, OnCancel::Cancel)]),
            task(
                6,
                Phase::Blocked,
                &[(1, OnCancel::Cancel), (5, OnCancel::Unblock)],
            ),
        ]);
        assert!(!settle(&mut tasks));
        tasks[0].phase = Phase::Canceled;
        assert!(settle(&mut tasks));
        assert_eq!(phase(&tasks, 2), Phase::Canceled);
        assert_eq!(phase(&tasks, 3), Phase::Canceled);
        assert_eq!(
            tasks[2].cancel_reason.as_deref(),
            Some("Canceled because #2 was canceled")
        );
        // Started anyway.
        assert_eq!(phase(&tasks, 4), Phase::Setup);
        assert!(waited(&[3], true)(blocked(&tasks, 4)));
        // Canceled ones waited until they finished.
        assert!(waited(&[1], false)(blocked(&tasks, 2)));
        assert!(waited(&[1, 5], false)(blocked(&tasks, 6)));
        // Drafts stay drafts, showing the dead link.
        assert_eq!(phase(&tasks, 5), Phase::Draft);
        assert!(dead(&tasks[4], &tasks).is_some());
        assert_eq!(phase(&tasks, 6), Phase::Canceled);

        let mut tasks = noted(vec![
            task(1, Phase::Ready, &[]),
            merged(3, Phase::Merged),
            task(
                2,
                Phase::Blocked,
                &[(1, OnCancel::Cancel), (3, OnCancel::Cancel)],
            ),
        ]);
        assert!(!settle(&mut tasks));
        // Only what was unmerged held it up.
        assert!(waited(&[1], false)(blocked(&tasks, 2)));
        tasks[0] = merged(1, Phase::Merged);
        assert!(settle(&mut tasks));
        assert_eq!(phase(&tasks, 2), Phase::Setup);
        assert!(waited(&[1], true)(blocked(&tasks, 2)));
        assert!(!settle(&mut tasks));
    }

    #[test]
    fn deleting_applies_each_links_cancel_rule() {
        let mut tasks = noted(vec![
            task(1, Phase::Draft, &[]),
            task(2, Phase::Blocked, &[(1, OnCancel::Cancel)]),
            task(3, Phase::Blocked, &[(1, OnCancel::Unblock)]),
            task(4, Phase::Draft, &[(1, OnCancel::Cancel)]),
            merged(5, Phase::Done),
            task(6, Phase::Draft, &[(5, OnCancel::Cancel)]),
        ]);
        forget(1, &mut tasks);
        forget(5, &mut tasks);
        tasks.retain(|t| t.id != 1 && t.id != 5);
        assert!(settle(&mut tasks));
        assert_eq!(phase(&tasks, 2), Phase::Canceled);
        assert_eq!(
            tasks[0].cancel_reason.as_deref(),
            Some("Canceled because #1 was deleted")
        );
        assert_eq!(phase(&tasks, 3), Phase::Setup);
        assert!(tasks[1].dependencies.is_empty());
        // What it waited for outlives the link.
        assert!(waited(&[1], true)(blocked(&tasks, 3)));
        assert!(waited(&[1], false)(blocked(&tasks, 2)));
        assert_eq!(phase(&tasks, 4), Phase::Draft);
        assert_eq!(tasks[2].dependencies, [dep(1)]);
        // A merged task's links were met.
        assert!(tasks[3].dependencies.is_empty());
    }
}
