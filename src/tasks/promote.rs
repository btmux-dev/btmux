//! Promotion: a standalone workspace becomes a task's. The task skips setup,
//! works on the workspace's branch from its base, and its first step goes
//! to the agent already there when it can take it, which keeps its context.

use std::path::Path;

use uuid::Uuid;

use super::{
    checked, AgentCli, AgentSpec, Interface, Permissions, Phase, StepKind, Task, TaskId,
    TaskRequest,
};
use crate::session::manager::SessionManager;
use crate::session::AgentState;
use crate::workspaces::{self, git, Workspace, WorkspaceId, WorkspacePhase};
use crate::AppState;

/// An agent in the workspace that can take the first step.
#[derive(Debug, PartialEq)]
pub(super) struct Adopted {
    pub pane: Uuid,
    pub agent: AgentSpec,
    pub interface: Interface,
}

/// The workspace's agent, if it's one a task runs (claude, codex, agy,
/// grok) and waiting for a prompt: the one it started with, else one in its
/// shell's pane.
pub(super) fn idle_agent(mgr: &SessionManager, ws: &Workspace) -> Option<Adopted> {
    let first = ws.agent.as_ref().and_then(|a| a.pane_id);
    let mut panes: Vec<Uuid> = first.into_iter().chain(ws.shell_pane).collect();
    panes.dedup();
    panes.into_iter().find_map(|pane| {
        mgr.find_pane(pane)?;
        let status = mgr.agent_status(pane)?;
        if !matches!(status.state, AgentState::Idle | AgentState::Done) {
            return None;
        }
        let cli = <AgentCli as clap::ValueEnum>::from_str(status.agent.as_deref()?, false).ok()?;
        // Its model and effort, if it's the one the workspace started.
        let started = ws
            .agent
            .as_ref()
            .filter(|a| a.pane_id == Some(pane) && a.cli == cli);
        Some(Adopted {
            pane,
            agent: AgentSpec {
                cli,
                model: started.and_then(|a| a.model.clone()),
                effort: started.and_then(|a| a.effort.clone()),
            },
            interface: match status.source.as_deref() {
                Some("chat") => Interface::Chat,
                _ => Interface::Tui,
            },
        })
    })
}

/// How long Claude gets to confirm a new approval mode.
const MODE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the agent's chat is in approval mode `permissions`, switching it
/// if not: Claude confirms the switch, and Codex sends it with the step's
/// own turn, so it can't run in another. A terminal's mode is unknown, as
/// is agy's and Grok's in a chat, so those agents aren't borrowed.
async fn agrees(state: &AppState, adopted: &Adopted, permissions: Permissions) -> bool {
    let cli = adopted.agent.cli;
    let Some(mode) = crate::chat::drivers::mode_id(cli, permissions) else {
        return false;
    };
    if adopted.interface != Interface::Chat {
        return false;
    }
    let current = || async {
        let mgr = state.read().await;
        mgr.chats
            .state(adopted.pane)
            .and_then(|chat| chat.info.mode)
    };
    if current().await.as_deref() == Some(mode) {
        return true;
    }
    let set = crate::chat::event::HostCommand::SetMode { mode: mode.into() };
    if state
        .read()
        .await
        .chats
        .send(adopted.pane, set, true)
        .is_err()
    {
        return false;
    }
    if cli == AgentCli::Codex {
        return true;
    }
    let deadline = tokio::time::Instant::now() + MODE_WAIT;
    while tokio::time::Instant::now() < deadline {
        if current().await.as_deref() == Some(mode) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

/// Where a promoted task starts: the branch checked out, the base it goes
/// to, and the commit reviews diff against.
#[derive(Debug)]
struct Start {
    branch: String,
    own_branch: bool,
    /// The user named the branch, not btmux: it keeps its name.
    named: bool,
    base: String,
    base_commit: String,
}

/// Checks the worktree is on a branch of its own, and finds the base. A
/// workspace that started detached, from a ref such as a tag, takes
/// `requested` (else the remote's default branch) as the base its pull
/// request goes to, while reviews still cover what was done since that ref,
/// which its branch must contain.
async fn start(ws: &Workspace, requested: Option<&str>) -> Result<Start, String> {
    let id = ws.id;
    let worktree = ws
        .worktree
        .as_deref()
        .map(Path::new)
        .filter(|w| w.is_dir())
        .ok_or_else(|| format!("W{id}'s worktree is gone"))?;
    let root = Path::new(
        ws.repo_root
            .as_deref()
            .ok_or_else(|| format!("W{id} has no repository"))?,
    );
    let branch = git::head_branch(worktree).await?.ok_or_else(|| {
        format!(
            "W{id} is a detached checkout: switch its worktree to a branch (`git switch -c \
NAME`), then promote it"
        )
    })?;
    let (base, base_commit) = match (&ws.base, &ws.base_commit, ws.detached) {
        (Some(base), Some(commit), false) => (base.clone(), commit.clone()),
        (_, started, _) => {
            let base = match requested {
                Some(base) => base.to_owned(),
                None => git::default_branch(root).await?,
            };
            let commit = match started {
                Some(commit) => {
                    let contains = ["merge-base", "--is-ancestor", commit.as_str(), "HEAD"];
                    if git::git(worktree, &contains).await.is_err() {
                        let short = &commit[..commit.len().min(12)];
                        return Err(format!(
                            "{branch} no longer contains {short}, the commit W{id} started from, \
so reviews couldn't tell its changes apart: bring it back onto that commit, then promote it"
                        ));
                    }
                    commit.clone()
                }
                None => {
                    let from = git::start_point(root, &base, false).await?;
                    git::git(worktree, &["merge-base", &from, "HEAD"])
                        .await
                        .map_err(|_| format!("{branch} has no history in common with {base}"))?
                }
            };
            (base, commit)
        }
    };
    if branch == base {
        return Err(format!(
            "W{id}'s worktree is on {base}, the branch a task merges into: switch it to a \
branch of its own, then promote it"
        ));
    }
    let own_branch = workspaces::owns_branch(root, ws, &branch, true).await;
    // btmux's name, as setup made it, unless the user switched or renamed.
    let named = ws.detached
        || ws.requested_branch.is_some()
        || ws.branch.as_deref() != Some(branch.as_str());
    Ok(Start {
        branch,
        own_branch,
        named,
        base,
        base_commit,
    })
}

/// Makes standalone workspace `id` task `request`'s, which takes its
/// repository, branch, and base (the base only of one that started
/// detached), and its title unless the request gives one. Returns the task.
pub async fn promote(
    state: &AppState,
    id: WorkspaceId,
    request: TaskRequest,
) -> Result<TaskId, String> {
    let workspaces = state.read().await.workspaces.clone();
    // Not during its setup, a cleanup, or another promotion.
    let _busy = workspaces
        .claim(id)
        .ok_or_else(|| format!("W{id} is busy"))?;
    let ws = workspaces
        .get(id)
        .ok_or_else(|| format!("No workspace W{id}"))?;
    usable(&ws)?;
    let mut spec = {
        let mgr = state.read().await;
        request.resolve(&mgr.tasks.profiles)?
    };
    let requested = super::check_base(spec.base.as_deref())?;
    let start = start(&ws, requested.as_deref()).await?;
    spec.repo = ws
        .repo_root
        .clone()
        .ok_or_else(|| format!("W{id} has no repository"))?;
    spec.base = Some(start.base.clone());
    if spec.title.trim().is_empty() {
        spec.title = ws.title.clone();
    }
    let (task, adopted) = {
        let mgr = state.read().await;
        (checked(spec, mgr.tasks_config())?, idle_agent(&mgr, &ws))
    };
    // Only as the task's agents run, and in its approval mode.
    let adopted = match adopted {
        Some(adopted)
            if adopted.interface == task.interface
                && agrees(state, &adopted, task.permissions).await =>
        {
            Some(adopted)
        }
        _ => None,
    };
    let mgr = state.read().await;
    let created = mgr.tasks.adopt(
        id,
        |task_id| first(task_id, task, adopted),
        |w| {
            if start.named && w.requested_branch.is_none() {
                w.requested_branch = Some(start.branch.clone());
            }
            w.branch = Some(start.branch.clone());
            w.own_branch = start.own_branch;
            w.detached = false;
            w.base = Some(start.base.clone());
            w.base_commit = Some(start.base_commit.clone());
            w.quiet_since = None;
            w.git = None;
        },
    )?;
    // The window shows its branch, as tasks' do.
    drop(mgr);
    let mut mgr = state.write().await;
    if let Some(window) = ws.window_id {
        if ws.branch.as_deref() != Some(start.branch.as_str()) {
            mgr.rename_window_by_id(window, crate::git::sanitize_name(&start.branch));
            crate::ws::control::broadcast_state(&mgr);
        }
    }
    Ok(created)
}

impl super::Tasks {
    /// Adds the task `make` returns, given its number, as the owner of
    /// workspace `ws`, which must still be `usable`, changed by `place`.
    /// The two change
    /// under one lock. tasks.json is written first: until workspaces.json
    /// is, `load` gives the workspace to the task naming it, and a task
    /// that never reached the disk leaves the workspace standalone, as one
    /// whose save failed is undone and refused.
    fn adopt(
        &self,
        ws: WorkspaceId,
        make: impl FnOnce(TaskId) -> Task,
        place: impl FnOnce(&mut Workspace),
    ) -> Result<TaskId, String> {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.saved.next_id.max(1);
        let workspace = self
            .workspaces
            .get(ws)
            .ok_or_else(|| format!("No workspace W{ws}"))?;
        usable(&workspace)?;
        let task = Task {
            workspace: Some(ws),
            ..make(id)
        };
        let next_id = inner.saved.next_id;
        inner.saved.next_id = id + 1;
        inner.saved.tasks.push(task);
        if let Err(error) = self.try_save(&mut inner) {
            inner.saved.tasks.pop();
            inner.saved.next_id = next_id;
            return Err(format!("W{ws} wasn't made a task: {error}"));
        }
        self.workspaces.update(ws, |w| {
            place(w);
            w.owner = Some(workspaces::Owner::Task(id));
        });
        drop(inner);
        self.publish();
        self.wake();
        Ok(id)
    }
}

/// Whether workspace `ws` can be promoted, as far as its record tells.
fn usable(ws: &Workspace) -> Result<(), String> {
    let id = ws.id;
    if let Some(owner) = ws.owner {
        return Err(format!("W{id} already belongs to {}", owner.describe()));
    }
    match ws.phase {
        WorkspacePhase::Active if ws.missing => Err(format!("W{id}'s worktree is gone")),
        WorkspacePhase::Active => Ok(()),
        WorkspacePhase::CleanedUp => Err(format!("W{id} was cleaned up")),
        WorkspacePhase::Setup | WorkspacePhase::Error => Err(format!("W{id} isn't set up")),
    }
}

/// Task `task` numbered `id`, running its first step: by `adopted`, the
/// workspace's agent, if it can take it.
fn first(id: TaskId, task: Task, adopted: Option<Adopted>) -> Task {
    let mut task = Task {
        id,
        phase: Phase::Running,
        promoted: true,
        ..task
    };
    let mut step = task.first_step();
    if let Some(adopted) = adopted {
        step.adopted = true;
        step.agent = adopted.agent.clone();
        // btmux talks to it as it runs.
        task.interface = adopted.interface;
        match step.kind {
            StepKind::Plan => {
                task.planner_pane = Some(adopted.pane);
                if let Some(plan) = &mut task.plan {
                    plan.planner = adopted.agent.clone();
                }
                if task.planner_implements {
                    task.implementer = adopted.agent;
                    task.implementer_pane = Some(adopted.pane);
                }
            }
            _ => {
                task.implementer = adopted.agent;
                task.implementer_pane = Some(adopted.pane);
            }
        }
    }
    task.steps = vec![step];
    task
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::{PlanStage, TaskSpec};

    fn agent(cli: AgentCli) -> AgentSpec {
        AgentSpec {
            cli,
            model: None,
            effort: None,
        }
    }

    fn task(plan: bool, implementer: bool) -> Task {
        let spec = TaskSpec {
            plan: plan.then(|| PlanStage {
                planner: agent(AgentCli::Codex),
                review: None,
            }),
            implementer: implementer.then(|| agent(AgentCli::Codex)),
            ..super::super::tests::spec()
        };
        checked(spec, &crate::config::TasksConfig::default()).unwrap()
    }

    #[test]
    fn the_workspaces_agent_takes_the_first_step() {
        let pane = Uuid::new_v4();
        let adopted = || Adopted {
            pane,
            agent: AgentSpec {
                cli: AgentCli::Claude,
                model: Some("m".into()),
                effort: None,
            },
            interface: Interface::Tui,
        };
        let implementing = first(3, task(false, true), Some(adopted()));
        assert_eq!(implementing.phase, Phase::Running);
        let step = &implementing.steps[0];
        assert!(step.adopted && implementing.follows_up(step));
        assert_eq!(step.kind, StepKind::Implement);
        assert_eq!(step.agent.cli, AgentCli::Claude);
        assert_eq!(implementing.implementer.model.as_deref(), Some("m"));
        assert_eq!(implementing.implementer_pane, Some(pane));
        assert_eq!(implementing.interface, Interface::Tui);
        assert_eq!(implementing.follow_up_pane(step), Some(pane));

        // A planner that implements keeps both roles.
        let planning = first(3, task(true, false), Some(adopted()));
        let step = &planning.steps[0];
        assert_eq!(step.kind, StepKind::Plan);
        assert_eq!(planning.follow_up_pane(step), Some(pane));
        assert_eq!(planning.implementer_pane, Some(pane));
        // Else the implementer is the one asked for.
        let planning = first(3, task(true, true), Some(adopted()));
        assert_eq!(planning.implementer_pane, None);
        assert_eq!(planning.implementer.cli, AgentCli::Codex);

        // Without one, a new agent does, as asked.
        let fresh = first(3, task(false, true), None);
        assert!(!fresh.steps[0].adopted);
        assert_eq!(fresh.steps[0].agent.cli, AgentCli::Codex);
        assert!(!fresh.follows_up(&fresh.steps[0]));
    }
}
