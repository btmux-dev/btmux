import { useMemo } from 'react';
import { useStore } from '../state/store';
import { getAnimations } from '../state/configDefaults';
import { taskDots, type TaskDot } from '../lib/tasks';

const DOTS_PER_ROW = 4;
const MAX_DOTS = 16;

/** One dot per started, unfinished task, and their summary ("" without any). */
export function useTaskDots(): { dots: TaskDot[]; summary: string } {
  const tasks = useStore((state) => state.tasks);
  return useMemo(() => taskDots(tasks), [tasks]);
}

/** Rows of four dots colored by stage, pulsing while their task moves, hollow while blocked; the first 16. */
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
        // Keyed by stage and blocking so each change, unblocking included, replays the entrance.
        <span
          key={`${dot.id}:${dot.stage}:${dot.blocked}`}
          className="btm-task-dot size-1 rounded-full"
          data-task-dot={dot.id}
          data-task-stage={dot.stage}
          data-task-moving={dot.moving || undefined}
          data-task-blocked={dot.blocked || undefined}
          data-animate={animate}
        />
      ))}
    </div>
  );
}
