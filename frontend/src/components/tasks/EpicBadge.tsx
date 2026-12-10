import { Badge } from '@astryxdesign/core/Badge';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import { useStore } from '../../state/store';
import { epicPath } from '../../lib/views';
import { RouterLink } from '../RouterLink';

/** A task's epic, which opens it in the Epics tab. */
export function EpicBadge({ epic }: { epic: number }) {
  const title = useStore((s) => s.epics.find((e) => e.id === epic)?.title);
  return (
    // A click on it isn't one on the row.
    <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()} className="flex">
      <Tooltip content={title ? `E${epic} ${title}` : `E${epic}`}>
        <RouterLink
          href={epicPath(epic)}
          aria-label={`Epic E${epic}`}
          data-task-epic-badge={epic}
          className="flex rounded-sm focus-visible:outline-2 focus-visible:outline-offset-1"
        >
          <Badge label={`E${epic}`} variant="info" />
        </RouterLink>
      </Tooltip>
    </span>
  );
}
