import { useMemo } from 'react';
import { useStore } from '../state/store';
import { getAnimations } from '../state/configDefaults';
import { STAGES, taskMoving, taskStage, type TaskStage } from '../lib/tasks';

const DOTS_PER_ROW = 4;
const MAX_DOTS = 16;

const STAGE_PHRASES: Record<TaskStage, string> = {
  plan: 'planning',
  implement: 'implementing',
  review: 'in review',
  merge: 'at the pull request',
};

export interface TaskDot {
  id: number;
  stage: TaskStage;
  moving: boolean;
}

/** One dot per started, unfinished task, in pipeline order, and their summary ("" without any). */
export function useTaskDots(): { dots: TaskDot[]; summary: string } {
  const tasks = useStore((state) => state.tasks);
  return useMemo(() => {
    const dots: TaskDot[] = [];
    for (const task of tasks) {
      const stage = taskStage(task);
      if (stage) dots.push({ id: task.id, stage, moving: taskMoving(task) });
    }
    dots.sort((a, b) => STAGES.indexOf(a.stage) - STAGES.indexOf(b.stage) || a.id - b.id);
    const counts = STAGES.flatMap((stage) => {
      const count = dots.filter((dot) => dot.stage === stage).length;
      return count ? [`${count} ${STAGE_PHRASES[stage]}`] : [];
    });
    const summary = dots.length
      ? `${dots.length} task${dots.length === 1 ? '' : 's'} running: ${counts.join(', ')}`
      : '';
    return { dots, summary };
  }, [tasks]);
}

/** Rows of four dots colored by stage, pulsing while their task moves; the first 16. */
export function TaskDots({ dots }: { dots: TaskDot[] }) {
  const animate = useStore((state) => getAnimations(state.config)) || undefined;
  if (!dots.length) return null;
  const shown = dots.slice(0, MAX_DOTS);
  return (
    <div
      aria-hidden
      data-task-dots
      className="grid shrink-0 gap-0.5"
      style={{ gridTemplateColumns: `repeat(${Math.min(shown.length, DOTS_PER_ROW)}, auto)` }}
    >
      {shown.map((dot) => (
        // Keyed by stage so each stage change replays the entrance.
        <span
          key={`${dot.id}:${dot.stage}`}
          className="btm-task-dot size-1.5 rounded-full"
          data-task-dot={dot.id}
          data-task-stage={dot.stage}
          data-task-moving={dot.moving || undefined}
          data-animate={animate}
        />
      ))}
    </div>
  );
}
