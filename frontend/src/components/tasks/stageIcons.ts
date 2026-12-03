import { Code, GitPullRequest, Lightbulb, SearchCheck, type LucideIcon } from 'lucide-react';
import type { TaskStage } from '../../lib/tasks';

export const STAGE_ICONS: Record<TaskStage, LucideIcon> = {
  plan: Lightbulb,
  implement: Code,
  review: SearchCheck,
  merge: GitPullRequest,
};
