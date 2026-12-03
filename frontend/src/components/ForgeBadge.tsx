import type { ComponentProps, ReactNode, SVGProps } from 'react';
import { LinkProvider } from '@astryxdesign/core/Link';
import { Token, type TokenProps } from '@astryxdesign/core/Token';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import { Icon, type IconType } from '@astryxdesign/core/Icon';
import { HStack } from '@astryxdesign/core/HStack';
import { VStack } from '@astryxdesign/core/VStack';
import { Text } from '@astryxdesign/core/Text';
import {
  Check,
  CircleDashed,
  GitBranch,
  GitMerge,
  GitPullRequest,
  GitPullRequestClosed,
  GitPullRequestDraft,
  X,
} from 'lucide-react';
import type { Checks, Forge, ForgeStatus, PrState, Review } from '../generated/protocol';

// The GitHub mark (github.com/logos), a trademark of GitHub; identifies the service.
function GithubGlyph(props: SVGProps<SVGSVGElement>) {
  return (
    <svg viewBox="0 0 98 96" fill="currentColor" {...props}>
      <path
        fillRule="evenodd"
        clipRule="evenodd"
        d="M48.854 0C21.839 0 0 22 0 49.217c0 21.756 13.993 40.172 33.405 46.69 2.427.49 3.316-1.059 3.316-2.362 0-1.141-.08-5.052-.08-9.127-13.59 2.934-16.42-5.867-16.42-5.867-2.184-5.704-5.42-7.17-5.42-7.17-4.448-3.015.324-3.015.324-3.015 4.934.326 7.523 5.052 7.523 5.052 4.367 7.496 11.404 5.378 14.235 4.074.404-3.178 1.699-5.378 3.074-6.6-10.839-1.141-22.243-5.378-22.243-24.283 0-5.378 1.94-9.778 5.014-13.2-.485-1.222-2.184-6.275.486-13.038 0 0 4.125-1.304 13.426 5.052a46.97 46.97 0 0 1 12.214-1.63c4.125 0 8.33.571 12.213 1.63 9.302-6.356 13.427-5.052 13.427-5.052 2.67 6.763.97 11.816.485 13.038 3.155 3.422 5.015 7.822 5.015 13.2 0 18.905-11.404 23.06-22.324 24.283 1.78 1.548 3.316 4.481 3.316 9.126 0 6.6-.08 11.897-.08 13.526 0 1.304.89 2.853 3.316 2.364 19.412-6.52 33.405-24.935 33.405-46.691C97.707 22 75.788 0 48.854 0z"
      />
    </svg>
  );
}

// The GitLab and Gitea marks from Simple Icons (CC0), trademarks of GitLab and Gitea; identify the service.
function GitlabGlyph(props: SVGProps<SVGSVGElement>) {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" {...props}>
      <path d="m23.6004 9.5927-.0337-.0862L20.3.9814a.851.851 0 0 0-.3362-.405.8748.8748 0 0 0-.9997.0539.8748.8748 0 0 0-.29.4399l-2.2055 6.748H7.5375l-2.2057-6.748a.8573.8573 0 0 0-.29-.4412.8748.8748 0 0 0-.9997-.0537.8585.8585 0 0 0-.3362.4049L.4332 9.5015l-.0325.0862a6.0657 6.0657 0 0 0 2.0119 7.0105l.0113.0087.03.0213 4.976 3.7264 2.462 1.8633 1.4995 1.1321a1.0085 1.0085 0 0 0 1.2197 0l1.4995-1.1321 2.4619-1.8633 5.006-3.7489.0125-.01a6.0682 6.0682 0 0 0 2.0094-7.003z" />
    </svg>
  );
}

function GiteaGlyph(props: SVGProps<SVGSVGElement>) {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" {...props}>
      <path d="M4.209 4.603c-.247 0-.525.02-.84.088-.333.07-1.28.283-2.054 1.027C-.403 7.25.035 9.685.089 10.052c.065.446.263 1.687 1.21 2.768 1.749 2.141 5.513 2.092 5.513 2.092s.462 1.103 1.168 2.119c.955 1.263 1.936 2.248 2.89 2.367 2.406 0 7.212-.004 7.212-.004s.458.004 1.08-.394c.535-.324 1.013-.893 1.013-.893s.492-.527 1.18-1.73c.21-.37.385-.729.538-1.068 0 0 2.107-4.471 2.107-8.823-.042-1.318-.367-1.55-.443-1.627-.156-.156-.366-.153-.366-.153s-4.475.252-6.792.306c-.508.011-1.012.023-1.512.027v4.474l-.634-.301c0-1.39-.004-4.17-.004-4.17-1.107.016-3.405-.084-3.405-.084s-5.399-.27-5.987-.324c-.187-.011-.401-.032-.648-.032zm.354 1.832h.111s.271 2.269.6 3.597C5.549 11.147 6.22 13 6.22 13s-.996-.119-1.641-.348c-.99-.324-1.409-.714-1.409-.714s-.73-.511-1.096-1.52C1.444 8.73 2.021 7.7 2.021 7.7s.32-.859 1.47-1.145c.395-.106.863-.12 1.072-.12zm8.33 2.554c.26.003.509.127.509.127l.868.422-.529 1.075a.686.686 0 0 0-.614.359.685.685 0 0 0 .072.756l-.939 1.924a.69.69 0 0 0-.66.527.687.687 0 0 0 .347.763.686.686 0 0 0 .867-.206.688.688 0 0 0-.069-.882l.916-1.874a.667.667 0 0 0 .237-.02.657.657 0 0 0 .271-.137 8.826 8.826 0 0 1 1.016.512.761.761 0 0 1 .286.282c.073.21-.073.569-.073.569-.087.29-.702 1.55-.702 1.55a.692.692 0 0 0-.676.477.681.681 0 1 0 1.157-.252c.073-.141.141-.282.214-.431.19-.397.515-1.16.515-1.16.035-.066.218-.394.103-.814-.095-.435-.48-.638-.48-.638-.467-.301-1.116-.58-1.116-.58s0-.156-.042-.27a.688.688 0 0 0-.148-.241l.516-1.062 2.89 1.401s.48.218.583.619c.073.282-.019.534-.069.657-.24.587-2.1 4.317-2.1 4.317s-.232.554-.748.588a1.065 1.065 0 0 1-.393-.045l-.202-.08-4.31-2.1s-.417-.218-.49-.596c-.083-.31.104-.691.104-.691l2.073-4.272s.183-.37.466-.497a.855.855 0 0 1 .35-.077z" />
    </svg>
  );
}

/** Each forge's mark and its words for a pull request and checks. */
export const FORGES: Record<Forge, { name: string; glyph: IconType; change: string; prefix: string; checks: string }> =
  {
    github: { name: 'GitHub', glyph: GithubGlyph, change: 'pull request', prefix: '#', checks: 'checks' },
    gitlab: { name: 'GitLab', glyph: GitlabGlyph, change: 'merge request', prefix: '!', checks: 'jobs' },
    gitea: { name: 'Gitea', glyph: GiteaGlyph, change: 'pull request', prefix: '#', checks: 'checks' },
  };

/** `#12`, or `!12` for a GitLab merge request. */
export function changeRef(forge: Forge, number: number): string {
  return `${FORGES[forge].prefix}${number}`;
}

const PR_ICONS: Record<PrState, IconType> = {
  open: GitPullRequest,
  draft: GitPullRequestDraft,
  merged: GitMerge,
  closed: GitPullRequestClosed,
};

const PR_STATES: Record<PrState, string> = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' };

const REVIEWS: Record<Review, string> = {
  approved: 'approved',
  changes_requested: 'changes requested',
  required: 'review required',
};

const CHECK_COLORS: Record<Checks['state'], TokenProps['color']> = {
  success: 'green',
  failure: 'red',
  pending: 'yellow',
};

/** Merged and closed PRs are done, whatever their checks. */
function color(status: ForgeStatus): TokenProps['color'] {
  const state = status.pr?.state;
  if (state === 'merged') return 'purple';
  if (state === 'closed') return 'gray';
  if (status.checks) return CHECK_COLORS[status.checks.state];
  return state === 'open' ? 'blue' : 'gray';
}

/** The rollup's state can count checks its contexts don't list, like a required one never reported. */
function checksSummary(checks: Checks, forge: Forge): string {
  const noun = FORGES[forge].checks;
  const Noun = noun[0].toUpperCase() + noun.slice(1);
  if (checks.state === 'failure')
    return checks.failed ? `${checks.failed} of ${checks.total} ${noun} failed` : `${Noun} failed`;
  if (checks.state === 'pending')
    return checks.pending ? `${checks.pending} of ${checks.total} ${noun} pending` : `Waiting for required ${noun}`;
  return `${checks.total} ${noun} passed`;
}

/** Counts cover every check, names only the first page. */
function names(list: string[], count: number): string {
  const more = count - list.length;
  if (more <= 0) return list.join(', ');
  return list.length ? `${list.join(', ')}, +${more}` : `${more} not listed`;
}

/** Short enough for the pane corner; the tooltip has the rest. Null without a PR. */
export function forgeLabel(status: ForgeStatus): string | null {
  if (!status.pr) return null;
  const parts = [changeRef(status.forge, status.pr.number)];
  const review = status.pr.review;
  if (review === 'approved' || review === 'changes_requested') parts.push(REVIEWS[review]);
  return parts.join(' · ');
}

function ChecksMark({ checks }: { checks: Checks }) {
  const [icon, count]: [IconType, number] =
    checks.state === 'failure'
      ? [X, checks.failed]
      : checks.state === 'pending'
        ? [CircleDashed, checks.pending]
        : [Check, 0];
  return (
    <HStack gap={0.5} vAlign="center">
      <Icon icon={icon} size="xsm" />
      {count > 0 && (
        <Text type="inherit" color="inherit" hasTabularNumbers>
          {count}
        </Text>
      )}
    </HStack>
  );
}

/** A line in the tooltip, which sets the text color. */
function Line({ children, isTitle = false }: { children: ReactNode; isTitle?: boolean }) {
  return (
    <Text type="inherit" color="inherit" display="block" weight={isTitle ? 'semibold' : undefined}>
      {children}
    </Text>
  );
}

function details(status: ForgeStatus): ReactNode {
  const { pr, checks, forge } = status;
  return (
    <VStack gap={1}>
      {pr ? (
        <>
          <Line isTitle>
            {changeRef(forge, pr.number)} {pr.title}
          </Line>
          <Line>{[PR_STATES[pr.state], pr.review && REVIEWS[pr.review]].filter(Boolean).join(' · ')}</Line>
        </>
      ) : (
        <Line>
          No {FORGES[forge].change} for {status.branch}
        </Line>
      )}
      {checks && <Line>{checksSummary(checks, forge)}</Line>}
      {checks && checks.failed > 0 && <Line>Failed: {names(checks.failed_names, checks.failed)}</Line>}
      {checks && checks.pending > 0 && <Line>Pending: {names(checks.pending_names, checks.pending)}</Line>}
    </VStack>
  );
}

/** Token has no `target`; the desktop app opens new windows in the default browser. */
function NewTabLink(props: ComponentProps<'a'>) {
  return <a {...props} target="_blank" rel="noopener noreferrer" />;
}

/** A pane branch on a forge, with its pull request and CI status; links to it. */
export function ForgeBadge({ status, size = 'md' }: { status: ForgeStatus; size?: TokenProps['size'] }) {
  const icon = status.pr ? PR_ICONS[status.pr.state] : GitBranch;
  const label = forgeLabel(status);
  const forge = FORGES[status.forge];
  // The link is the tooltip's first child, so focus shows it and describes the link.
  return (
    <LinkProvider component={NewTabLink}>
      <Tooltip content={details(status)}>
        <Token
          size={size}
          color={color(status)}
          icon={
            <HStack gap={0.5} vAlign="center">
              <Icon icon={forge.glyph} size="xsm" label={forge.name} />
              <Icon icon={icon} size="xsm" />
            </HStack>
          }
          label={label ?? `Branch ${status.branch}`}
          isLabelHidden={!label}
          description={[
            status.pr && PR_STATES[status.pr.state],
            status.checks && checksSummary(status.checks, status.forge),
          ]
            .filter(Boolean)
            .join(', ')}
          endContent={status.checks && <ChecksMark checks={status.checks} />}
          href={status.url}
          className="pointer-events-auto"
          onMouseDown={(e) => e.preventDefault()}
        />
      </Tooltip>
    </LinkProvider>
  );
}
