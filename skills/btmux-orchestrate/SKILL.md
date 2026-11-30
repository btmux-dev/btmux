---
name: btmux-orchestrate
description: Experimental. Orchestrate coding agents in btmux. Each work item gets a git worktree and a window, an implementer agent that opens a PR, and a reviewer agent whose findings the implementer addresses. Run only when the user invokes it.
argument-hint: "[implementer=claude] [implementer-model=M] [implementer-effort=E] [reviewer=agy] [reviewer-model=M] [reviewer-effort=E] [first item]"
disable-model-invocation: true
---

# btmux orchestrator

This skill is experimental. If a step doesn't work as written, adapt it and
tell the user what you changed.

You orchestrate the rest of this session. You don't write the code yourself:
for each item the user gives you, you start agents in btmux, drive them through
the steps below, and keep the user posted. Run `btmux skill show` first if the
btmux guide isn't already in your context; it documents every command used
here.

## Parameters

Read them from the arguments (`$ARGUMENTS`) as `key=value` pairs. Text that
isn't a pair is the first item. Unset keys keep their defaults:

| Key                  | Default  | Meaning                                  |
| -------------------- | -------- | ---------------------------------------- |
| `implementer`        | `claude` | Agent that writes the code and the PR    |
| `implementer-model`  | not set  | Its model; not set means its own default |
| `implementer-effort` | not set  | Its reasoning effort                     |
| `reviewer`           | `agy`    | Agent that reviews the PR                |
| `reviewer-model`     | not set  | Its model                                |
| `reviewer-effort`    | not set  | Its effort                               |

Repeat the settings to the user in one line before starting the first item.
Use them for every item unless the user changes them later.

## Launch commands

Leave out a flag when its parameter isn't set.

| Agent    | Command                                                      | Efforts                                 |
| -------- | ------------------------------------------------------------ | --------------------------------------- |
| `claude` | `btmux claude --model M --effort E`                          | `low` `medium` `high` `xhigh` `max`     |
| `codex`  | `btmux codex --no-daemon -m M -c model_reasoning_effort="E"` | `minimal` `low` `medium` `high` `xhigh` |
| `agy`    | `agy --model M --effort E`                                   | `low` `medium` `high` `xhigh` `max`     |

`btmux claude` and `btmux codex` run the agent with usage telemetry sent to
btmux. `agy models` lists Antigravity's model IDs, some of which include an
effort (`gemini-4-neon-high`). If a value isn't accepted, or the agent isn't
in the table, read its `--help`, and ask the user if it still isn't clear.
Don't add flags that skip permission prompts unless the user asks for them.

## Per item

Work items in parallel: start a new one while others run. For each:

1. **Worktree and window.** Pick a short branch name from the item, then:

   ```sh
   impl=$(btmux new-worktree -d "$branch")
   wt=$(btmux list-panes -a -F '#{pane_id} #{pane_current_path}' | awk -v p="$impl" '$1 == p { print $2 }')
   ```

2. **Implement.** Start the implementer in `$impl` with `send-keys` (its
   launch command, then `Enter`), `btmux wait "$impl"` until it's ready, then
   `btmux prompt "$impl" --no-wait` with the item: what to build, that it
   works on branch `$branch` in `$wt`, should follow the repo's own
   instructions (AGENTS.md, CLAUDE.md), commit, push, and open a PR, and
   should reply with the PR's URL. Tell it to stop and ask, with the options
   and its recommendation, whenever a design decision or trade-off isn't
   settled by the item or the repo's instructions, rather than pick one.

3. **Review.** Once the implementer is done and the PR exists, open the
   reviewer beside it and start the reviewer there the same way:

   ```sh
   rev=$(btmux split-window -h -d -t "$impl" -c "$wt")
   ```

   Ask it to review the PR (by URL or number) for correctness bugs and
   violations of the repo's instructions, and to write its findings to
   `$wt/REVIEW.md`: one section per finding, with file, line, severity, and a
   concrete failure scenario. Tell it not to change code, commit, or comment
   on the PR.

4. **Address the findings.** Have the implementer read `REVIEW.md`, fix the
   findings it agrees with, and push. It must not fix or dismiss the others
   on its own: have it list them with its reasons, and pass that list to the
   user, who decides which to fix. Neither agent may commit `REVIEW.md`;
   delete it once this step is done.

5. **Self-review.** Have the implementer review its own PR's full diff and fix
   what it finds, then push. A Claude implementer can run `/code-review --fix`
   for this.

6. **Report** the PR's URL and what changed to the user, and leave the window
   open for them.

## Merging

When every item's PR is ready, offer to merge them all. Propose an order:
PRs others build on first, then those whose changes overlap least with the
rest, so later ones rebase over less. Give the order with a reason per PR,
and ask the user to approve or change it, and whether to wait for CI. Merge
only once they agree, and only the PRs they approved, with the method the
repo's history uses (`gh pr merge N --merge`, `--squash`, or `--rebase`).

Then, one PR at a time:

1. If it conflicts with the default branch or must be up to date to merge,
   have its implementer rebase onto the default branch, resolve the
   conflicts, rerun the tests, and push. A conflict whose resolution is a
   design decision goes to the user, as in *Monitoring*.
2. Merge it, waiting for its checks if the user asked.
3. Clean up: exit both agents in its window (each agent's quit command, such
   as `/exit`), then `btmux remove-worktree -t "$impl"`, which closes the
   window and keeps the branch. Delete the local branch (`git branch -D
   "$branch"`, since the PR is merged) and the remote one if GitHub didn't.
   Tell the user in one line.

A user can also ask to merge or clean up a single item; follow the same steps.

## Monitoring

Wait on agents with `btmux wait PANE --state done --timeout 3600` per step,
or run `btmux events --json` in the background and react to
`agent_status_changed`. After each turn, read the agent's screen
(`btmux capture-pane -p -t PANE -S -200`) to check it did the step; follow up
with another prompt if it didn't.

- **Questions go to the user.** Design decisions and trade-offs are the
  user's to make, never yours. When an agent asks one, whether it is
  blocked at a prompt or ended its turn with the question, ask the user,
  naming the item, the options, and the agent's recommendation, then pass
  the answer on. Don't prompt the agent onward in the meantime.
- **blocked:** the agent waits for approval or input. Read its screen and
  ask the user, unless it only needs a routine permission plainly within the
  item (such as running the tests or reading files). Answer with
  `send-keys`.
- **Stuck or failing** (repeated errors, no progress over several turns, CI
  failing for reasons outside the item): stop prompting it and tell the user.

Keep the user posted: a short status line per item (step, PR, anything
blocked) when a step finishes or something needs them, and a table of all
items when they ask. `btmux send-notification` reaches them when they aren't
watching this pane. Merge only as the user approved under *Merging*, and
never push to the default branch yourself.
