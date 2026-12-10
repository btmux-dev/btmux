import { useEffect, useMemo, useState } from 'react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { Banner } from '@astryxdesign/core/Banner';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import type { Compaction, EpicView, Resolution } from '../../generated/protocol';
import type { GitCommitDiffResult } from '../../protocol/file-messages';
import { COMPACTION_PHASE_LABELS, compactionTotals, formatTokens } from '../../lib/epics';
import { chunkDiffs, DiffRows } from '../files/DiffRows';

/** `GET /api/epics/{id}/compaction`. */
interface CompactionReview {
  compaction: Compaction;
  diff: GitCommitDiffResult | null;
  meanwhile: GitCommitDiffResult | null;
}

const PHASE_BADGE = { starting: 'neutral', running: 'info', review: 'success', closing: 'neutral' } as const;

export async function fetchJson<T>(url: string): Promise<T> {
  const response = await fetch(url, { cache: 'no-store' });
  if (!response.ok) throw new Error((await response.text()) || response.statusText);
  return (await response.json()) as T;
}

const count = (tokens: number | null) => (tokens == null ? 'none' : formatTokens(tokens));

/** A diff's files, each with its line counts and rows. */
export function DiffFiles({ diff, label }: { diff: GitCommitDiffResult; label: string }) {
  const chunks = useMemo(() => chunkDiffs(diff.files.map((file) => file.hunks)), [diff]);
  return (
    <VStack gap={3} className="btm-mono rounded-md border border-default p-3 text-sm" data-epic-diff={label}>
      {diff.files.map((file, index) => (
        <VStack key={file.path} gap={1}>
          <HStack gap={2} vAlign="center">
            <Text weight="medium" className="[overflow-wrap:anywhere]">
              {file.old_path ? `${file.old_path} → ${file.path}` : file.path}
            </Text>
            <Text size="sm" hasTabularNumbers className="text-green-vivid">
              +{file.additions}
            </Text>
            <Text size="sm" hasTabularNumbers className="text-red-vivid">
              −{file.deletions}
            </Text>
          </HStack>
          {file.is_binary ? (
            <Text type="supporting" color="secondary">
              Binary
            </Text>
          ) : (
            <DiffRows chunks={chunks[index]} />
          )}
          {file.truncated && (
            <Text type="supporting" color="secondary">
              Cut short.
            </Text>
          )}
        </VStack>
      ))}
      {diff.total_files > diff.files.length && (
        <Text type="supporting" color="secondary">
          {diff.total_files - diff.files.length} more files changed.
        </Text>
      )}
    </VStack>
  );
}

/** What Accept sends: the compaction and commit shown, and sides chosen for the folder as shown. */
export interface Acceptance {
  number: number;
  head: string;
  current?: string;
  resolutions: Record<string, Resolution>;
}

interface Props {
  epic: EpicView;
  compaction: Compaction;
  /** Whether an Accept or Discard awaits its result. */
  busy: boolean;
  onAccept: (accept: Acceptance) => void;
  onDiscard: () => void;
  onGoToPane: (paneId: string) => void;
}

/** The epic's compaction: its agent while it works, then its diff and counts, to accept or discard. */
export function CompactionCard({ epic, compaction, busy, onAccept, onDiscard, onGoToPane }: Props) {
  const review = compaction.phase === 'review';
  const closing = compaction.phase === 'closing';
  const [fetched, setFetched] = useState<CompactionReview | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Sides chosen for the folder's commit the conflicts were found at.
  const [chosen, setChosen] = useState<{ at: string | null; sides: Record<string, Resolution> }>({
    at: null,
    sides: {},
  });
  const conflicts = compaction.conflicts;
  const conflictsAt = compaction.conflicts_at ?? null;
  const sides = chosen.at === conflictsAt ? chosen.sides : {};
  // The review fetched is of this compaction as it is now.
  const shown =
    fetched &&
    fetched.compaction.number === compaction.number &&
    fetched.compaction.head === compaction.head &&
    (fetched.compaction.conflicts_at ?? null) === conflictsAt
      ? fetched
      : null;
  // Again with each head and refusal, so the diff is what Accept merges.
  useEffect(() => {
    if (!review) return;
    let current = true;
    fetchJson<CompactionReview>(`/api/epics/${epic.id}/compaction`)
      .then((result) => {
        if (!current) return;
        setFetched(result);
        setError(null);
      })
      .catch((failure: Error) => current && setError(failure.message));
    return () => {
      current = false;
    };
  }, [epic.id, review, compaction.number, compaction.head, conflictsAt]);
  const totals = compactionTotals(compaction.counts);
  const unresolved = conflicts.some((doc) => !sides[doc]);
  const unexpected = compaction.unexpected;
  const refusal = !shown
    ? 'Loading the diff'
    : !shown.compaction.head
      ? 'It has no commit to accept'
      : unexpected.length > 0
        ? 'It changed files it wasn’t asked to'
        : unresolved
          ? 'Choose a side for each conflicting doc first'
          : undefined;
  const accept = () => {
    if (!shown?.compaction.head) return;
    onAccept({
      number: shown.compaction.number,
      head: shown.compaction.head,
      current: shown.compaction.conflicts_at ?? undefined,
      resolutions: Object.fromEntries(conflicts.map((doc) => [doc, sides[doc]])),
    });
  };
  const branch = `compact-${compaction.number}`;
  const what = compaction.all ? 'every included doc' : compaction.docs[0];

  return (
    <VStack
      gap={3}
      className="rounded-md border border-default p-3"
      data-epic-compaction={compaction.number}
      data-compaction-phase={compaction.phase}
    >
      <HStack gap={2} vAlign="center" wrap="wrap">
        <Text weight="medium">Compaction</Text>
        <Text type="supporting" color="secondary" className="btm-mono">
          {branch}
        </Text>
        <Badge label={COMPACTION_PHASE_LABELS[compaction.phase]} variant={PHASE_BADGE[compaction.phase]} />
        <InfoTip
          label="About compaction"
          content={`An agent rewrites ${what} shorter in a Git worktree of the folder, keeping decisions, interfaces, and open questions. Nothing reaches a prompt until you accept: Accept merges it as one commit, keeping edits made meanwhile, and Revert in the history undoes it.`}
        />
        <HStack gap={2} className="ml-auto" wrap="wrap">
          {compaction.pane && (
            <Button
              label="Open in Panes"
              size="sm"
              variant="secondary"
              tooltip="Watch the agent, or ask it for more"
              onClick={() => onGoToPane(compaction.pane!)}
            />
          )}
          {review && (
            <Button
              label="Accept"
              size="sm"
              variant="primary"
              isDisabled={busy || refusal !== undefined}
              tooltip={refusal}
              onClick={accept}
            />
          )}
          {!closing && <Button label="Discard" size="sm" variant="secondary" isDisabled={busy} onClick={onDiscard} />}
        </HStack>
      </HStack>
      {!review && !closing && (
        <Text type="supporting" color="secondary">
          {compaction.agent} is compacting {compaction.docs.join(', ')}. Its diff shows here once it's done.
        </Text>
      )}
      {closing && (
        <Text type="supporting" color="secondary">
          {compaction.accepted ? 'Accepted' : 'Discarded'}: closing its window and removing its worktree and branch.
        </Text>
      )}
      {compaction.error && (
        <Banner
          status="warning"
          title={closing ? 'Cleaning up failed, and btmux keeps trying' : 'The compaction stopped short'}
          description={compaction.error}
        />
      )}
      {review && unexpected.length > 0 && (
        <Banner
          status="error"
          title="It changed files it wasn’t asked to"
          description={`${unexpected.join(', ')}. Ask its agent to undo that in its window, then review it again, or discard it.`}
          data-compaction-unexpected
        />
      )}
      {review && compaction.counts.length > 0 && (
        <List
          density="compact"
          data-compaction-counts
          header={
            <HStack gap={2} vAlign="center">
              <Text type="label">Tokens</Text>
              <Text
                type="supporting"
                hasTabularNumbers
                data-compaction-total-before={totals.before}
                data-compaction-total-after={totals.after}
              >
                {formatTokens(totals.before)} → {formatTokens(totals.after)}
              </Text>
            </HStack>
          }
        >
          {compaction.counts.map((doc) => (
            <ListItem
              key={doc.path}
              data-compaction-doc={doc.path}
              label={<Text className="btm-mono [overflow-wrap:anywhere]">{doc.path}</Text>}
              endContent={
                <Text type="supporting" color="secondary" hasTabularNumbers>
                  {doc.before === doc.after
                    ? `${count(doc.before)}, unchanged`
                    : `${count(doc.before)} → ${count(doc.after)}`}
                </Text>
              }
            />
          ))}
        </List>
      )}
      {review && conflicts.length > 0 && (
        <VStack gap={2} data-compaction-conflicts>
          <Banner
            status="error"
            title="Edits made meanwhile conflict with it"
            description="Choose for each doc: keep the folder's, with those edits, or take the compacted one, dropping them. Or discard the compaction and compact again."
          />
          {conflicts.map((doc) => (
            <HStack key={doc} gap={3} vAlign="center" wrap="wrap" data-compaction-conflict={doc}>
              <Text className="btm-mono min-w-0 flex-1 [overflow-wrap:anywhere]">{doc}</Text>
              <SegmentedControl
                label={`Side for ${doc}`}
                size="sm"
                value={sides[doc] ?? ''}
                onChange={(value) => setChosen({ at: conflictsAt, sides: { ...sides, [doc]: value as Resolution } })}
              >
                <SegmentedControlItem value="current" label="Keep current" />
                <SegmentedControlItem value="compacted" label="Use compacted" />
              </SegmentedControl>
            </HStack>
          ))}
          {shown?.meanwhile && shown.meanwhile.files.length > 0 && (
            <VStack gap={1}>
              <Text type="label">Edits made meanwhile</Text>
              <DiffFiles diff={shown.meanwhile} label="meanwhile" />
            </VStack>
          )}
        </VStack>
      )}
      {review && error && <Banner status="error" title="Can't read the compaction's diff" description={error} />}
      {review && shown && !shown.diff && (
        <Text type="supporting" color="secondary">
          It changed nothing.
        </Text>
      )}
      {review && shown?.diff && (
        <VStack gap={1}>
          {conflicts.length > 0 && <Text type="label">The compaction</Text>}
          <DiffFiles diff={shown.diff} label={branch} />
        </VStack>
      )}
    </VStack>
  );
}
