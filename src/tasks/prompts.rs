//! What agents are told at each step. They end every step with
//! `oodi task report`, which is how the runner knows a step is done.

use super::{trimmed, Placed, Questions, Reviser, Step, StepKind};
pub use crate::epics::context::Context;
use crate::forge::Forge;

/// The current step's number, so a late report can't end a later one.
fn report_done(task: &Placed) -> String {
    let step = task.steps.len();
    format!("oodi task report done --step {step} <<'EOF'\n<summary>\nEOF")
}

fn report_findings(task: &Placed) -> String {
    let step = task.steps.len();
    format!("oodi task report findings --step {step} <<'EOF'\n<findings>\nEOF")
}

fn header(task: &Placed, role: &str, epic: &Context) -> String {
    let mut text = format!(
        "You are the {role} for oodi task {}: {}\n\n",
        task.id, task.title
    );
    if task.body.is_empty() {
        text.push_str("The task has no further description.\n");
    } else {
        text.push_str("The task:\n\n");
        text.push_str(&task.body);
        text.push('\n');
    }
    if let Some(block) = &epic.block {
        text.push('\n');
        text.push_str(block);
    }
    text
}

/// A follow-up's text, after the epic's context for an agent that hasn't
/// seen it, or what changed in it since the agent's last prompt.
fn with_epic(epic: &Context, text: String) -> String {
    match (&epic.block, &epic.changes) {
        (Some(block), _) => format!("{block}\n{text}"),
        (None, Some(changes)) => format!("{changes}\n\n{text}"),
        (None, None) => text,
    }
}

fn place(task: &Placed, step: &Step) -> String {
    let mut text = format!(
        "You work in the Git worktree {}, on branch {}, which started from {} ({}).",
        task.worktree().unwrap_or("?"),
        task.branch().unwrap_or("?"),
        task.base().unwrap_or("?"),
        short(task.base_commit()),
    );
    if step.restarted && step.kind.plans() {
        text.push_str(
            " An earlier agent started this step and was stopped before it finished: start it \
over.",
        );
    } else if step.restarted {
        text.push_str(
            " An earlier agent started this step and was stopped before it finished: check \
`git status` and `git log` for what it did, and carry on from there.",
        );
    }
    text
}

fn short(commit: Option<&str>) -> &str {
    commit.map(|c| &c[..c.len().min(12)]).unwrap_or("?")
}

const ASK: &str = "If something is unclear, or a decision belongs to the user, ask the user \
and wait for the answer rather than guessing. Ask before you report, not in the report: the \
task moves on without an answer.";

const DECIDE: &str = "Don't ask the user questions: where something is unclear, decide it \
yourself, carry on, and list those decisions in your summary. Stop to ask only if you can't go \
on without the user, such as for missing access.";

const PASS_ON: &str = "Don't ask the user questions: put them in your findings, for the \
implementer to settle. Stop to ask only if you can't go on without the user, such as for \
missing access.";

const PASS_ON_PLAN: &str = "Don't ask the user questions: put them in your findings, for the \
planner to settle. Stop to ask only if you can't go on without the user, such as for missing \
access.";

/// What the step's agent is told to do with questions.
fn questions(task: &Placed, step: &Step) -> &'static str {
    match task.questions(step) {
        Questions::Ask => ASK,
        Questions::Decide if step.kind == StepKind::PlanReview && reports_findings(task, step) => {
            PASS_ON_PLAN
        }
        Questions::Decide if reports_findings(task, step) => PASS_ON,
        Questions::Decide => DECIDE,
    }
}

/// Whether the step is a review whose findings another agent fixes.
fn reports_findings(task: &Placed, step: &Step) -> bool {
    task.reports_findings(step)
}

/// Bound quoted reports in command-line arguments and pasted prompts.
const MAX_PLAN: usize = 32 * 1024;
const MAX_PLAN_FINDINGS: usize = 16 * 1024;

fn plan_report_block(task: &Placed, tag: &str, text: &str, max: usize) -> String {
    let excerpt = trimmed(text, max);
    let mut block = format!("<{tag}>\n{excerpt}\n</{tag}>");
    if text.trim().len() > max {
        block.push_str(&format!(
            "\nRead the full {tag} with `oodi task show {}`.",
            task.id
        ));
    }
    block
}

fn plan_block(task: &Placed) -> Option<String> {
    Some(plan_report_block(task, "plan", task.plan_text()?, MAX_PLAN))
}

/// The implementer's summary is cut to this in review prompts.
const MAX_SUMMARY: usize = 8 * 1024;

/// What the implementer reported, for reviewers.
fn summary(task: &Placed) -> Option<String> {
    task.steps
        .iter()
        .find(|s| s.kind == StepKind::Implement)
        .and_then(|s| s.report.as_ref())
        .filter(|r| !r.by_user)
        .map(|r| trimmed(&r.summary, MAX_SUMMARY))
}

const CRITERIA: &str = "whether it does what the task asks, correctness, edge cases, error \
handling, tests, and code quality. Verify your findings rather than guessing.";

const TAIL: &str = "Stay on the task's branch: don't create or switch to another. Write the task number without `#` in commits and reports (\"task 12\", not \
\"#12\"): forges link `#12` to issue or pull request 12. Run `oodi` as `\"$OODI_BIN\"` if \
it isn't on PATH. The report is how oodi knows you're finished, so always end with it, then \
stop.";

fn diff(task: &Placed) -> String {
    format!(
        "Review the changes since the base: `git diff {}...HEAD` and `git log {}..HEAD`.",
        short(task.base_commit()),
        short(task.base_commit()),
    )
}

/// The prompt that starts `step`'s agent, with `epic`'s block.
pub fn start(task: &Placed, step: &Step, epic: &Context) -> String {
    let none = &Context::default();
    match step.kind {
        StepKind::Plan => plan(task, step, epic),
        StepKind::PlanReview => plan_review(task, step, epic),
        StepKind::Revise => {
            let mut text = header(task, "planner", epic);
            text.push('\n');
            text.push_str(&place(task, step));
            text.push_str(" An earlier agent planned the task; you take over from it.");
            if let Some(plan) = plan_block(task) {
                text.push_str(&format!(" Its plan:\n\n{plan}"));
            }
            text.push_str("\n\n");
            text.push_str(&follow_up(task, step, none));
            text
        }
        StepKind::Implement => implement(task, step, epic),
        StepKind::Review => review(task, step, epic),
        StepKind::SelfReview | StepKind::Fix | StepKind::FixChecks | StepKind::ResolveConflicts => {
            let mut text = header(task, "implementer", epic);
            text.push('\n');
            text.push_str(&place(task, step));
            text.push_str(
                " An earlier agent implemented the task there; you take over from it.\n\n",
            );
            text.push_str(&follow_up(task, step, none));
            text
        }
    }
}

/// What a follow-up step sends the implementer (or planner), with the
/// epic's context or its changes.
pub fn follow_up(task: &Placed, step: &Step, epic: &Context) -> String {
    if step.adopted {
        return adopt(task, step, epic);
    }
    let text = match step.kind {
        StepKind::Implement => implement_planned(task, step),
        StepKind::Revise => revise(task, step),
        StepKind::SelfReview => self_review(task, step),
        StepKind::FixChecks => fix_checks(task, step),
        StepKind::ResolveConflicts => resolve_conflicts(task, step),
        _ => fix(task, step),
    };
    with_epic(epic, text)
}

/// Sent to the agent already in a promoted workspace, which knows the work
/// but not the task.
fn adopt(task: &Placed, step: &Step, epic: &Context) -> String {
    let workspace = task
        .workspace
        .as_ref()
        .map(|w| format!(" (workspace W{})", w.id))
        .unwrap_or_default();
    format!(
        "The work in this worktree{workspace} is now oodi task {}. Carry it on with what you \
know of it so far; what you did here already counts toward the task.\n\n{}",
        task.id,
        start(task, step, epic)
    )
}

/// Whether the implementer names the branch: only one oodi made and named,
/// such as `task-N` or a workspace's `ws-N`, not one the user asked for,
/// checked out, or named before promoting its workspace.
fn names_branch(task: &Placed) -> bool {
    let Some(ws) = &task.workspace else {
        return true;
    };
    ws.branch.is_none() || (ws.own_branch && ws.requested_branch.is_none())
}

/// At most this many failed checks are named.
const MAX_CHECKS: usize = 20;

/// Sent to the implementer when the pull request's checks fail.
fn fix_checks(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let (forge, number, url, failed) = match &task.pr {
        Some(pr) => (
            pr.forge,
            pr.number.to_string(),
            pr.url.as_str(),
            pr.failed.as_slice(),
        ),
        None => (Forge::Github, "?".into(), "?", &[][..]),
    };
    let mut list = String::new();
    for check in failed.iter().take(MAX_CHECKS) {
        list.push_str(&format!("- {}", check.name));
        if let Some(url) = &check.url {
            list.push_str(&format!(": {url}"));
        }
        list.push('\n');
    }
    if failed.len() > MAX_CHECKS {
        list.push_str(&format!("- and {} more\n", failed.len() - MAX_CHECKS));
    }
    if list.is_empty() {
        list.push_str("(oodi couldn't tell which ones)\n");
    }
    let (change, how) = match forge {
        Forge::Github => {
            // As `gh --repo` takes it; gh's own guess may be another repository.
            let repo = url.split("/pull/").next().unwrap_or(url);
            let repo = repo.strip_prefix("https://").unwrap_or(repo);
            (
                format!("pull request {number}"),
                format!(
                    "`gh pr checks {url}` lists them, and `gh run view <run id> --repo {repo} \
--log-failed` shows a failed GitHub Actions job's log"
                ),
            )
        }
        Forge::Gitlab => {
            let repo = url.split("/-/merge_requests/").next().unwrap_or(url);
            (
                format!("merge request !{number}"),
                format!(
                    "`glab ci get --merge-request {number} --repo {repo}` lists the pipeline's \
jobs, and `glab ci trace <job id> --repo {repo}` prints a job's log"
                ),
            )
        }
        Forge::Gitea => {
            let repo = url.split("/pulls/").next().unwrap_or(url);
            (
                format!("pull request {number}"),
                format!(
                    "`gt pr checks {url}` lists them, and `gt run view <run id> --repo {repo} \
--log-failed` shows a failed Actions job's log"
                ),
            )
        }
    };
    format!(
        "Checks failed on {change} for task {}:\n\n{list}\n\
Find out why: {how}. Reproduce the failure locally where you can.\n\n\
If the change caused it, fix it, commit with clear messages, and leave the working tree clean. \
Don't push: oodi does, and the checks run again. If the failure isn't caused by the change, \
such as a flaky test, an outage, or missing secrets, don't change anything, and say so in \
your summary. {ask}\n\n\
When you're finished, report what you found and fixed:\n\n{done}\n\n{TAIL}\n",
        task.id,
    )
}

/// The pull request's base branch: the one it has now, which may have been
/// changed since the task began, else the task's.
pub fn pr_base(task: &Placed) -> Option<&str> {
    let current = task.pr.as_ref().and_then(|pr| pr.base.as_deref());
    current.or(task.base())
}

/// Sent to the implementer when the pull request conflicts with its base.
fn resolve_conflicts(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let (change, forge) = match &task.pr {
        Some(pr) if pr.forge == Forge::Gitlab => {
            (format!("Merge request !{}", pr.number), pr.forge)
        }
        Some(pr) => (format!("Pull request {}", pr.number), pr.forge),
        None => ("Pull request ?".into(), Forge::Github),
    };
    let forge = forge.name();
    let base = pr_base(task).unwrap_or("main");
    format!(
        "{change} for task {} conflicts with its base branch `{base}`, so {forge} \
can't merge it.\n\n\
Run `git fetch origin refs/heads/{base}` and `git merge FETCH_HEAD`, then resolve each conflict \
so that both the task's changes and those made on `{base}` keep working. Run the tests where the \
project has them, commit the merge, and leave the working tree clean. Don't rebase or amend \
commits already pushed: oodi pushes without force. Don't push either: oodi does, and the \
checks run again. {ask}\n\n\
When you're finished, report how you resolved the conflicts:\n\n{done}\n\n{TAIL}\n",
        task.id,
    )
}

fn implement(task: &Placed, step: &Step, epic: &Context) -> String {
    let mut text = header(task, "implementer", epic);
    text.push('\n');
    text.push_str(&place(task, step));
    if let Some(plan) = plan_block(task) {
        text.push_str(&format!(
            "\n\nFollow the recorded plan, departing from it only \
where the code calls for it, and say where you did in your summary:\n\n{plan}"
        ));
    }
    text.push_str("\n\n");
    text.push_str(&implement_steps(task, step));
    text
}

/// Sent to the planner to implement its plan.
fn implement_planned(task: &Placed, step: &Step) -> String {
    let mut text = format!("Now implement your plan for task {}.", task.id);
    match plan_block(task) {
        Some(plan) => text.push_str(&format!(
            " Follow the recorded plan, departing from it only where \
the code calls for it, and say where you did in your summary:\n\n{plan}\n\n"
        )),
        None => text.push_str("\n\n"),
    }
    text.push_str(&implement_steps(task, step));
    text
}

/// How to carry out and report the implementation.
fn implement_steps(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let next = if task.stages.is_empty() {
        ""
    } else {
        " Reviewers will check your work next, and you may be asked to fix what they find."
    };
    let branch = if names_branch(task) {
        format!(
            "First rename the branch to a short descriptive name that starts with the task \
number, for example `git branch -m {}-fix-login-timeout`.",
            task.id
        )
    } else {
        format!(
            "Keep the branch's name, {}.",
            task.branch().unwrap_or("as it is")
        )
    };
    format!(
        "{branch}\n\n\
Implement the task completely, with tests where the project has them. Commit your work with \
clear messages and leave the working tree clean. Don't push or open a pull request: oodi \
does that, using your summary as the pull request's description.\n\n{ask}\n\n\
When you're finished, report a summary of what you changed and why, written as a pull \
request description:\n\n{done}\n\n{TAIL}{next}\n"
    )
}

const PLAN_CRITERIA: &str = "the approach and where the changes go, in what order, how it \
will be tested, and what could go wrong";

fn plan(task: &Placed, step: &Step, epic: &Context) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let review = task.plan.as_ref().and_then(|p| p.review.as_ref());
    let mut next = match review.map(|r| r.reviser) {
        Some(Reviser::Reviewer) => "A reviewer checks and revises the plan next. ".to_string(),
        Some(Reviser::Planner) => {
            "A reviewer checks the plan next, and you may be asked to revise it. ".to_string()
        }
        None => String::new(),
    };
    next.push_str(if task.planner_implements {
        "Then you implement it yourself."
    } else {
        "Then an implementer follows it, knowing only the task and the plan, so make it \
complete and self-contained."
    });
    let mut text = header(task, "planner", epic);
    text.push('\n');
    text.push_str(&place(task, step));
    text.push_str(&format!(
        "\n\nPlan the task before it's implemented. Explore the code it touches, then work out \
{PLAN_CRITERIA}. Don't change any files, commit, or rename the branch: this step only \
plans.\n\n{ask}\n\n\
When you're finished, report the plan as your summary:\n\n{done}\n\n{next} {TAIL}\n"
    ));
    text
}

fn plan_review(task: &Placed, step: &Step, epic: &Context) -> String {
    let (done, findings) = (report_done(task), report_findings(task));
    let ask = questions(task, step);
    let mut text = header(task, "plan reviewer", epic);
    text.push('\n');
    text.push_str(&place(task, step));
    text.push_str(&format!(
        " A planner planned the task; nothing is implemented yet. Review its plan carefully and \
independently against the task and the code: whether it does what the task asks, whether it \
fits how the code works, and {PLAN_CRITERIA}. Verify your findings rather than guessing. \
Don't change any files.\n\n"
    ));
    match plan_block(task) {
        Some(plan) => text.push_str(&format!("The plan:\n\n{plan}\n\n")),
        None => text.push_str("oodi has no plan to show you: plan the task yourself.\n\n"),
    }
    if reports_findings(task, step) {
        text.push_str(&format!(
            "{ask}\n\n\
When you're finished, report your findings for the planner, numbered, each with the problem \
and a suggested change:\n\n{findings}\n\n\
If the plan needs no changes, report done instead, saying what you checked:\n\n\
{done}\n\n{TAIL}\n"
        ));
    } else {
        text.push_str(&format!(
            "Then revise the plan where it needs it. {ask}\n\n\
When you're finished, report the whole plan, revised, as your summary. The implementer gets \
only that, so make it complete and self-contained, and list what you changed at its \
end:\n\n{done}\n\n{TAIL}\n"
        ));
    }
    text
}

/// Sent to the planner with its plan review's findings.
fn revise(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let settle = match task.reviewer_questions {
        Questions::Ask => "",
        Questions::Decide => " Settle its questions, and answer them at the plan's end.",
    };
    let findings = task
        .steps
        .iter()
        .rev()
        .find(|s| s.kind == StepKind::PlanReview)
        .and_then(|s| s.report.as_ref())
        .and_then(|r| r.findings.as_deref())
        .map(|findings| plan_report_block(task, "findings", findings, MAX_PLAN_FINDINGS))
        .unwrap_or_else(|| "(none recorded)".into());
    format!(
        "The plan reviewer found these problems in your plan for task {}:\n\n\
{findings}\n\n\
Revise the plan where you agree. If you disagree with a finding, leave it, and say why at the \
plan's end.{settle} Don't change any files. {ask}\n\n\
When you're finished, report the whole plan, revised, as your summary:\n\n{done}\n\n{TAIL}\n",
        task.id,
    )
}

fn review(task: &Placed, step: &Step, epic: &Context) -> String {
    let (done, findings) = (report_done(task), report_findings(task));
    let stage = step.stage.unwrap_or(0);
    let ask = questions(task, step);
    let mut text = header(
        task,
        &format!("reviewer for stage {} of {}", stage + 1, task.stages.len()),
        epic,
    );
    text.push('\n');
    text.push_str(&place(task, step));
    text.push_str(&format!(
        " An implementer carried out the task{}. {}\n\n\
Review the work carefully and independently: {CRITERIA}\n\n",
        if stage > 0 {
            ", and earlier review stages checked and fixed it"
        } else {
            ""
        },
        diff(task),
    ));
    if let Some(summary) = summary(task) {
        text.push_str(&format!(
            "The implementer's summary of its work, to check rather than trust:\n\n\
<summary>\n{summary}\n</summary>\n\n"
        ));
    }
    if reports_findings(task, step) {
        text.push_str(&format!(
            "Don't change any files: the implementer fixes what you find. {ask}\n\n\
When you're finished, report your findings for the implementer, numbered, each with the \
file and line, the problem, and a suggested fix:\n\n{findings}\n\n\
If you found nothing worth fixing, report done instead, saying what you checked:\n\n\
{done}\n\n{TAIL}\n"
        ));
    } else {
        text.push_str(&format!(
            "Then fix what you found. Commit each fix with a clear message and leave the \
working tree clean. Don't push.\n\n{ask}\n\n\
When you're finished, report what you found and fixed:\n\n{done}\n\n{TAIL}\n"
        ));
    }
    text
}

/// Sent to the implementer to review its own work.
fn self_review(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    format!(
        "As its implementer, review the work on task {} (review stage {} of {}). {}\n\n\
Look at it afresh, carefully and critically: {CRITERIA}\n\n\
Then fix what you found. Commit each fix with a clear message and leave the working tree \
clean. Don't push.\n\n{ask}\n\n\
When you're finished, report what you found and fixed:\n\n{done}\n\n{TAIL}\n",
        task.id,
        step.stage.unwrap_or(0) + 1,
        task.stages.len(),
        diff(task),
    )
}

/// Sent to the implementer with a review stage's findings.
pub fn fix(task: &Placed, step: &Step) -> String {
    let done = report_done(task);
    let ask = questions(task, step);
    let settle = match task.reviewer_questions {
        Questions::Ask => "",
        Questions::Decide => " Settle its questions, and answer them in your summary.",
    };
    let stage = step.stage.unwrap_or(0);
    let findings = task
        .steps
        .iter()
        .rev()
        .find(|s| s.kind == StepKind::Review && s.stage == Some(stage))
        .and_then(|s| s.report.as_ref())
        .and_then(|r| r.findings.as_deref())
        .unwrap_or("(none recorded)");
    format!(
        "The reviewer of stage {} found these problems in your work on task {}:\n\n\
{findings}\n\n\
Fix the ones you agree with, commit with clear messages, and leave the working tree clean. \
Don't push. If you disagree with a finding, don't change it, and say why in your summary.\
{settle} {ask}\n\n\
When you're finished, report what you fixed and what you declined:\n\n{done}\n\n{TAIL}\n",
        stage + 1,
        task.id,
    )
}

/// Reminds an agent that stopped without reporting.
pub fn nudge(task: &Placed, step: &Step) -> String {
    let (done, findings) = (report_done(task), report_findings(task));
    let report = if reports_findings(task, step) {
        format!("`{findings}` with your findings, or `{done}` if there are none")
    } else {
        format!("`{done}`")
    };
    let waiting = match task.questions(step) {
        Questions::Ask => "If you're waiting for an answer, say what you need.",
        Questions::Decide => questions(task, step),
    };
    format!(
        "oodi is waiting for you to finish this step of task {}. If you're done, report \
with {report}. {waiting}",
        task.id
    )
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn start(task: &Placed, step: &Step) -> String {
        super::start(task, step, &Context::default())
    }

    fn follow_up(task: &Placed, step: &Step) -> String {
        super::follow_up(task, step, &Context::default())
    }

    #[test]
    fn epics_context_follows_the_body_and_follow_ups_carry_its_changes() {
        let task = task(Fixer::Implementer);
        let step = Step::new(StepKind::Implement, None, task.implementer.clone());
        let epic = Context {
            block: Some("This task is part of epic E3: Ship.\n".into()),
            changes: None,
        };
        let text = super::start(&task, &step, &epic);
        let body = text.find("Logins time out.").unwrap();
        let block = text.find("part of epic E3").unwrap();
        let place = text.find("You work in the Git worktree").unwrap();
        assert!(body < block && block < place, "{text}");
        let mut fix = Step::new(StepKind::Fix, Some(0), task.implementer.clone());
        fix.launched = false;
        // Only the changes, before the follow-up.
        let changes = Context {
            block: None,
            changes: Some("The epic's docs changed".into()),
        };
        let text = super::follow_up(&task, &fix, &changes);
        assert!(text.starts_with("The epic's docs changed\n\nThe reviewer of stage 1"));
        assert_eq!(
            super::follow_up(&task, &fix, &Context::default()),
            follow_up(&task, &fix)
        );
        // A new agent taking over gets the block once, not the changes.
        let text = super::start(&task, &fix, &epic);
        assert_eq!(text.matches("part of epic E3").count(), 1);
    }

    fn task(fixer: Fixer) -> Placed {
        let agent = AgentSpec {
            cli: AgentCli::Codex,
            model: None,
            effort: None,
        };
        let task = Task {
            id: 12,
            title: "Fix login".into(),
            body: "Logins time out.".into(),
            repo: "/r".into(),
            requested_base: Some("main".into()),
            plan: None,
            implementer: agent.clone(),
            planner_implements: false,
            stages: vec![ReviewStage {
                reviewer: Some(agent.clone()),
                fixer,
            }],
            merge: MergeMode::Manual,
            planner_questions: Questions::Ask,
            implementer_questions: Questions::Ask,
            reviewer_questions: Questions::Ask,
            interface: Interface::Tui,
            permissions: Permissions::Auto,
            created_at: 0,
            finished_at: None,
            blocked: None,
            phase: Phase::Running,
            steps: Vec::new(),
            workspace: Some(1),
            planner_pane: None,
            implementer_pane: None,
            pr: None,
            merge_requested_at: None,
            merge_duration: None,
            merge_armed: false,
            marked_ready: Some(false),
            merge_in_flight: false,
            attention: None,
            waits: Vec::new(),
            usage: None,
            check_rounds: Vec::new(),
            request: None,
            dependencies: Vec::new(),
            cancel_reason: None,
            released_workspace: None,
            promoted: false,
            epic: None,
            epic_logged: None,
            ready_notified: Vec::new(),
            merged_notified: false,
        };
        let workspace = crate::workspaces::Workspace {
            repo_root: Some("/r".into()),
            base: Some("main".into()),
            base_commit: Some("0123456789abcdef".into()),
            worktree: Some("/r-task-12".into()),
            branch: Some("task-12".into()),
            phase: crate::workspaces::WorkspacePhase::Active,
            ..crate::workspaces::Workspace::new(
                1,
                task.title.clone(),
                task.repo.clone(),
                Some(crate::workspaces::Owner::Task(12)),
            )
        };
        Placed {
            task,
            workspace: Some(workspace),
        }
    }

    #[test]
    fn implementer_learns_the_task_number_and_how_to_report() {
        let task = task(Fixer::Reviewer);
        let step = Step::new(StepKind::Implement, None, task.implementer.clone());
        let text = start(&task, &step);
        assert!(text.contains("task 12: Fix login"));
        assert!(text.contains("Logins time out."));
        assert!(text.contains("git branch -m 12-"));
        assert!(text.contains("oodi task report done"));
    }

    #[test]
    fn promoted_workspaces_agents_learn_the_task() {
        let mut task = task(Fixer::Reviewer);
        let ws = task.workspace.as_mut().unwrap();
        ws.id = 3;
        ws.branch = Some("ws-3".into());
        let mut step = Step::new(StepKind::Implement, None, task.implementer.clone());
        step.adopted = true;
        let text = follow_up(&task, &step);
        assert!(text.starts_with("The work in this worktree (workspace W3) is now oodi task 12."));
        assert!(text.contains("You are the implementer for oodi task 12"));
        // Named like a task's, as oodi named it.
        assert!(text.contains("git branch -m 12-"));
        // As is one oodi named around an existing `ws-3`.
        task.workspace.as_mut().unwrap().branch = Some("ws-3-2".into());
        assert!(start(&task, &step).contains("git branch -m 12-"));
        // A name the user asked for stays, even oodi's pattern.
        let ws = task.workspace.as_mut().unwrap();
        ws.branch = Some("ws-3".into());
        ws.requested_branch = Some("ws-3".into());
        let text = follow_up(&task, &step);
        assert!(!text.contains("git branch -m") && text.contains("Keep the branch's name, ws-3."));
        // As does a branch it checked out.
        let ws = task.workspace.as_mut().unwrap();
        ws.requested_branch = None;
        ws.own_branch = false;
        assert!(!start(&task, &step).contains("git branch -m"));
    }

    #[test]
    fn task_numbers_have_no_hash() {
        // GitHub would link `#12`, which agents copy into commits and summaries.
        for fixer in [Fixer::Reviewer, Fixer::Implementer] {
            let task = task(fixer);
            for kind in [
                StepKind::Implement,
                StepKind::Review,
                StepKind::SelfReview,
                StepKind::Fix,
            ] {
                let step = Step::new(kind, Some(0), task.implementer.clone());
                for text in [
                    start(&task, &step),
                    fix(&task, &step),
                    nudge(&task, &step),
                    fix_checks(&task, &step),
                    resolve_conflicts(&task, &step),
                ] {
                    // Apart from the instruction showing what not to write.
                    assert!(!text.replace(TAIL, "").contains("#12"), "{text}");
                }
            }
        }
    }

    #[test]
    fn reviewers_report_findings_only_when_the_implementer_fixes() {
        let step = Step::new(
            StepKind::Review,
            Some(0),
            task(Fixer::Reviewer).task.implementer,
        );
        let own = start(&task(Fixer::Reviewer), &step);
        assert!(own.contains("fix what you found") && !own.contains("report findings"));
        assert!(own.contains("git diff 0123456789ab...HEAD"));
        let theirs = start(&task(Fixer::Implementer), &step);
        assert!(theirs.contains("Don't change any files") && theirs.contains("report findings"));
    }

    #[test]
    fn implementers_review_and_fix_their_own_work() {
        let task = task(Fixer::Implementer);
        let step = Step::new(StepKind::SelfReview, Some(0), task.implementer.clone());
        let text = follow_up(&task, &step);
        assert!(text.contains("review the work on task 12 (review stage 1 of 1)"));
        assert!(text.contains("git diff 0123456789ab...HEAD"));
        assert!(text.contains("fix what you found") && !text.contains("report findings"));
        assert!(!nudge(&task, &step).contains("findings"));
        assert!(start(&task, &step).contains("you take over"));
    }

    #[test]
    fn check_fixes_name_the_failed_checks() {
        let mut task = task(Fixer::Reviewer);
        task.pr = Some(TaskPr {
            forge: crate::forge::Forge::Github,
            number: 7,
            url: "https://github.com/a/b/pull/7".into(),
            status: PrStatus::Open,
            checks: Some(ChecksStatus::Failure),
            failed: vec![FailedCheck {
                name: "CI / test".into(),
                url: Some("https://x/1".into()),
            }],
            head: None,
            auto_merge: false,
            conflicts: false,
            base: None,
            checks_done: 0,
            checks_total: 0,
        });
        let step = Step::new(StepKind::FixChecks, None, task.implementer.clone());
        let text = follow_up(&task, &step);
        assert!(text.contains("- CI / test: https://x/1"));
        assert!(text.contains("gh pr checks https://github.com/a/b/pull/7"));
        assert!(text.contains("--repo github.com/a/b --log-failed"));
        assert!(start(&task, &step).contains("you take over"));
        let pr = task.pr.as_mut().unwrap();
        pr.forge = Forge::Gitlab;
        pr.url = "https://gitlab.com/g/p/-/merge_requests/7".into();
        let text = follow_up(&task, &step);
        assert!(text.contains("Checks failed on merge request !7"));
        assert!(text.contains("glab ci get --merge-request 7 --repo https://gitlab.com/g/p`"));
        assert!(text.contains("glab ci trace <job id> --repo https://gitlab.com/g/p`"));
        assert!(!text.contains("ci view"), "interactive");
    }

    #[test]
    fn conflict_resolutions_merge_the_base() {
        let mut task = task(Fixer::Reviewer);
        task.workspace.as_mut().unwrap().base = Some("trunk".into());
        let step = Step::new(StepKind::ResolveConflicts, None, task.implementer.clone());
        let text = follow_up(&task, &step);
        // The fetched commit: `origin/trunk` may not be a tracked ref.
        assert!(text.contains("git fetch origin refs/heads/trunk"));
        assert!(text.contains("git merge FETCH_HEAD"));
        assert!(text.contains("Don't rebase"));
        // The pull request's base now, as it may have been changed.
        task.pr = Some(TaskPr {
            forge: crate::forge::Forge::Github,
            number: 7,
            url: "https://github.com/a/b/pull/7".into(),
            status: PrStatus::Open,
            checks: None,
            failed: Vec::new(),
            head: None,
            auto_merge: false,
            conflicts: true,
            base: Some("release".into()),
            checks_done: 0,
            checks_total: 0,
        });
        let text = follow_up(&task, &step);
        assert!(text.contains("git fetch origin refs/heads/release"));
        assert!(!text.contains("trunk"));
        assert!(start(&task, &step).contains("you take over"));
    }

    #[test]
    fn questions_go_where_the_task_says() {
        let mut task = task(Fixer::Implementer);
        let step = |kind| Step::new(kind, Some(0), task.implementer.clone());
        let kinds = [
            StepKind::Implement,
            StepKind::SelfReview,
            StepKind::Fix,
            StepKind::FixChecks,
            StepKind::ResolveConflicts,
        ];
        let own: Vec<Step> = kinds.into_iter().map(step).collect();
        let review = step(StepKind::Review);
        for step in own.iter().chain([&review]) {
            assert!(start(&task, step).contains(ASK));
        }
        assert!(nudge(&task, &review).contains("say what you need"));

        // Each setting is its own agents'.
        task.implementer_questions = Questions::Decide;
        assert!(start(&task, &review).contains(ASK));
        for step in &own {
            let text = start(&task, step);
            assert!(text.contains(DECIDE) && !text.contains(ASK));
            assert!(nudge(&task, step).contains(DECIDE));
        }
        task.reviewer_questions = Questions::Decide;
        assert!(start(&task, &review).contains(PASS_ON));
        assert!(nudge(&task, &review).contains(PASS_ON));
        assert!(fix(&task, &own[2]).contains("Settle its questions"));
        task.stages[0].fixer = Fixer::Reviewer;
        assert!(start(&task, &review).contains(DECIDE));
    }

    #[test]
    fn reports_name_the_current_step() {
        let mut task = task(Fixer::Implementer);
        let implement = Step::new(StepKind::Implement, None, task.implementer.clone());
        let review = Step::new(StepKind::Review, Some(0), task.implementer.clone());
        task.steps = vec![implement, review.clone()];
        for text in [start(&task, &review), nudge(&task, &review)] {
            assert!(text.contains("oodi task report done --step 2 <<"));
            assert!(text.contains("oodi task report findings --step 2 <<"));
        }
    }

    #[test]
    fn reviewers_get_the_implementers_summary() {
        let mut task = task(Fixer::Reviewer);
        let mut implement = Step::new(StepKind::Implement, None, task.implementer.clone());
        implement.report = Some(Report {
            kind: ReportKind::Done,
            summary: "Renews the token. ".repeat(1000),
            findings: None,
            by_user: false,
        });
        task.steps.push(implement);
        let step = Step::new(StepKind::Review, Some(0), task.implementer.clone());
        let text = start(&task, &step);
        assert!(text.contains("<summary>\nRenews the token."));
        assert!(text.len() < MAX_SUMMARY + 4096);
        task.steps[0].report.as_mut().unwrap().by_user = true;
        assert!(!start(&task, &step).contains("<summary>\nRenews"));
    }

    #[test]
    fn restarted_steps_carry_on() {
        let task = task(Fixer::Reviewer);
        let mut step = Step::new(StepKind::Implement, None, task.implementer.clone());
        assert!(!start(&task, &step).contains("was stopped"));
        step.restarted = true;
        assert!(start(&task, &step).contains("was stopped before it finished"));
    }

    fn planned(reviser: Option<Reviser>, planner_implements: bool) -> Placed {
        let mut task = task(Fixer::Reviewer);
        task.plan = Some(PlanStage {
            planner: task.implementer.clone(),
            review: reviser.map(|reviser| PlanReview {
                reviewer: task.implementer.clone(),
                reviser,
            }),
        });
        task.planner_implements = planner_implements;
        let mut plan = Step::new(StepKind::Plan, None, task.implementer.clone());
        plan.report = Some(Report {
            kind: ReportKind::Done,
            summary: "1. Raise the timeout.".into(),
            findings: None,
            by_user: false,
        });
        task.steps.push(plan);
        task
    }

    #[test]
    fn planners_plan_without_changing_files() {
        let mut task = planned(Some(Reviser::Planner), false);
        task.steps.clear();
        let step = Step::new(StepKind::Plan, None, task.implementer.clone());
        task.steps.push(step.clone());
        let text = start(&task, &step);
        assert!(text.contains("You are the planner for oodi task 12"));
        assert!(text.contains("Don't change any files"));
        assert!(text.contains("you may be asked to revise it"));
        assert!(text.contains("an implementer follows it"));
        assert!(text.contains("oodi task report done --step 1"));
        task.planner_implements = true;
        assert!(start(&task, &step).contains("you implement it yourself"));
    }

    #[test]
    fn plan_reviews_get_the_plan() {
        let mut task = planned(Some(Reviser::Planner), false);
        let step = Step::new(StepKind::PlanReview, None, task.implementer.clone());
        task.steps.push(step.clone());
        let text = start(&task, &step);
        assert!(text.contains("<plan>\n1. Raise the timeout.\n</plan>"));
        assert!(text.contains("findings for the planner") && text.contains("report findings"));
        task.reviewer_questions = Questions::Decide;
        assert!(start(&task, &step).contains(PASS_ON_PLAN));
        assert!(nudge(&task, &step).contains("report findings"));
        let revising = planned(Some(Reviser::Reviewer), false);
        let text = start(&revising, &step);
        assert!(text.contains("revise the plan") && !text.contains("report findings"));
    }

    #[test]
    fn planners_revise_with_the_findings() {
        let mut task = planned(Some(Reviser::Planner), false);
        let mut review = Step::new(StepKind::PlanReview, None, task.implementer.clone());
        review.report = Some(Report {
            kind: ReportKind::Findings,
            summary: "s".into(),
            findings: Some("1. Tests are missing.".into()),
            by_user: false,
        });
        task.steps.push(review);
        let step = Step::new(StepKind::Revise, None, task.implementer.clone());
        let text = follow_up(&task, &step);
        assert!(text.contains("1. Tests are missing.") && text.contains("Revise the plan"));
        let text = start(&task, &step);
        assert!(text.contains("you take over") && text.contains("1. Raise the timeout."));
        let findings = task.steps[1]
            .report
            .as_mut()
            .unwrap()
            .findings
            .as_mut()
            .unwrap();
        *findings = "é".repeat(crate::pty::MAX_INPUT / 2);
        let text = follow_up(&task, &step);
        assert!(text.len() + "\x1b[200~\x1b[201~".len() <= crate::pty::MAX_INPUT);
        assert!(text.contains("oodi task show 12"));
    }

    #[test]
    fn implementers_follow_the_plan() {
        let task = planned(Some(Reviser::Planner), false);
        let step = Step::new(StepKind::Implement, None, task.implementer.clone());
        let text = start(&task, &step);
        assert!(text.contains("Follow the recorded plan"));
        assert!(text.contains("<plan>\n1. Raise the timeout.\n</plan>"));
        assert!(text.contains("git branch -m 12-"));

        // Both entry points use the recorded plan, including revisions.
        let task = planned(None, true);
        let text = follow_up(&task, &step);
        assert!(text.starts_with("Now implement your plan for task 12."));
        assert!(text.contains("<plan>\n1. Raise the timeout.\n</plan>"));
        let mut task = planned(Some(Reviser::Reviewer), true);
        let mut review = Step::new(StepKind::PlanReview, None, task.implementer.clone());
        review.report = Some(Report {
            kind: ReportKind::Done,
            summary: "1. Raise it to 30 minutes.".into(),
            findings: None,
            by_user: false,
        });
        task.steps.push(review);
        let text = follow_up(&task, &step);
        assert!(text.contains("<plan>\n1. Raise it to 30 minutes.\n</plan>"));
        for kind in [
            StepKind::Plan,
            StepKind::PlanReview,
            StepKind::Revise,
            StepKind::Implement,
        ] {
            let step = Step::new(kind, None, task.implementer.clone());
            for text in [
                start(&task, &step),
                follow_up(&task, &step),
                nudge(&task, &step),
            ] {
                assert!(!text.replace(TAIL, "").contains("#12"), "{text}");
            }
        }
    }

    #[test]
    fn fixes_quote_the_findings() {
        let mut task = task(Fixer::Implementer);
        let mut review = Step::new(StepKind::Review, Some(0), task.implementer.clone());
        review.report = Some(Report {
            kind: ReportKind::Findings,
            summary: "s".into(),
            findings: Some("1. Off by one in a.rs:3".into()),
            by_user: false,
        });
        task.steps.push(review);
        let step = Step::new(StepKind::Fix, Some(0), task.implementer.clone());
        assert!(fix(&task, &step).contains("1. Off by one in a.rs:3"));
        assert!(start(&task, &step).contains("you take over"));
    }
}
