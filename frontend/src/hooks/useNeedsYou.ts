import { useStore } from '../state/store';
import { agentGroup } from '../lib/agentGroups';
import { taskGroup } from '../lib/tasks';

/** Agents waiting on the user and tasks needing them; a task's own blocked agent counts once, as the task. */
export function useNeedsYou(): number {
  return useStore((state) => {
    const attention = state.tasks.filter((task) => taskGroup(task) === 'attention');
    const taskPanes = new Set(
      attention.flatMap((task) => [
        ...task.steps.map((step) => step.pane_id),
        task.attention?.pane_id,
        task.planner_pane,
        task.implementer_pane,
      ]),
    );
    let blocked = 0;
    for (const session of state.allSessions)
      for (const win of session.windows)
        for (const pane of win.panes)
          if (
            state.agentPanes.has(pane.id) &&
            agentGroup(pane.agent_status.state) === 'blocked' &&
            !taskPanes.has(pane.id)
          )
            blocked++;
    return attention.length + blocked;
  });
}
