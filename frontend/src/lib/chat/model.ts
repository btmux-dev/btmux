// A chat's transcript as rows to render, built from its events. Rows are
// mutable objects with a revision, so a streamed delta re-renders only its row.
import type {
  BackgroundKind,
  BackgroundTask,
  ChatSnapshot,
  ChatState,
  ContextUsage,
  FileEdit,
  Location,
  PermissionOption,
  PlanEntry,
  Question,
  ResetKind,
  SeqEvent,
  SessionInfo,
  ToolKind,
  ToolStatus,
  TurnEnd,
  TurnUsage,
} from '../../generated/protocol';

/** Rows kept; older ones are dropped, so the DOM stays bounded. */
export const MAX_ROWS = 400;

interface Base {
  key: string;
  rev: number;
}
export type Row = Base &
  (
    | { kind: 'user'; text: string; images: number; queued: boolean; now: boolean; at: number }
    | { kind: 'assistant'; id: string; text: string; streaming: boolean }
    | { kind: 'thinking'; id: string; text: string; streaming: boolean }
    | {
        kind: 'tool';
        id: string;
        tool: ToolKind;
        title: string;
        input: unknown;
        locations: Location[];
        edits: FileEdit[];
        status: ToolStatus;
        output: string | null;
      }
    | {
        kind: 'permission';
        requestId: string;
        title: string;
        detail: string | null;
        toolCallId: string | null;
        options: PermissionOption[];
        /** Set once answered or withdrawn. */
        outcome: string | null;
        done: boolean;
        /** Done before its outcome was known, which may still come. */
        provisional?: boolean;
      }
    | {
        kind: 'question';
        requestId: string;
        questions: Question[];
        outcome: string | null;
        done: boolean;
        provisional?: boolean;
      }
    | { kind: 'turn'; reason: TurnEnd; usage: TurnUsage | null; message: string | null }
    | { kind: 'error'; message: string }
    /** The agent no longer sees the rows before it. */
    | { kind: 'reset'; reset: ResetKind; trigger: string | null }
  );

export interface Totals {
  input: number;
  output: number;
  cost: number;
}

export interface ChatView {
  id: string;
  agent: ChatSnapshot['agent'];
  sessionId: string | null;
  live: boolean;
  running: boolean;
  info: SessionInfo;
  rows: Row[];
  /** Rows dropped from the start. */
  hidden: number;
  plan: PlanEntry[] | null;
  /** Requests waiting for an answer, oldest first. */
  pending: Row[];
  lastTurn: ChatState['last_turn'];
  totals: Totals;
  /** How full the context window is, once the agent says. */
  context: ContextUsage | null;
  /** The agent's guess at the next prompt, while it is current. */
  suggestion: string | null;
  /** This tab sent a prompt whose echo hasn't come: suggestions are from before it. */
  prompted: boolean;
  /** Work the agent started that resumes it once it ends. */
  background: BackgroundTask[];
  lastSeq: number;
  /** Bumped on every change. */
  version: number;
}

const EMPTY_INFO: SessionInfo = {
  session_id: null,
  model: null,
  mode: null,
  modes: [],
  commands: [],
  effort: null,
  efforts: null,
};

export function emptyView(snapshot: ChatSnapshot): ChatView {
  return {
    id: snapshot.id,
    agent: snapshot.agent,
    sessionId: snapshot.session_id,
    live: snapshot.live,
    running: false,
    info: EMPTY_INFO,
    rows: [],
    hidden: 0,
    plan: null,
    pending: [],
    lastTurn: null,
    totals: { input: 0, output: 0, cost: 0 },
    context: null,
    suggestion: null,
    prompted: false,
    background: [],
    lastSeq: 0,
    version: 0,
  };
}

/** Rows by the id streamed deltas and updates name. */
type Index = Map<string, Row>;
const indexes = new WeakMap<ChatView, Index>();
const indexOf = (view: ChatView): Index => {
  let index = indexes.get(view);
  if (!index) {
    index = new Map();
    for (const row of view.rows) {
      const key = rowId(row);
      if (key) index.set(key, row);
    }
    indexes.set(view, index);
  }
  return index;
};

function rowId(row: Row): string | null {
  switch (row.kind) {
    case 'assistant':
      return `a:${row.id}`;
    case 'thinking':
      return `t:${row.id}`;
    case 'tool':
      return `c:${row.id}`;
    case 'permission':
    case 'question':
      return `r:${row.requestId}`;
    default:
      return null;
  }
}

/** A new view from a snapshot. */
export function fromSnapshot(snapshot: ChatSnapshot): ChatView {
  const view = emptyView(snapshot);
  applySnapshot(view, snapshot);
  return view;
}

/** Reconciles state even when only the latest events were sent. */
export function applySnapshot(view: ChatView, snapshot: ChatSnapshot) {
  apply(view, snapshot.events);
  // The server's state is the truth for what the events don't reach back to.
  view.live = snapshot.live;
  view.info = snapshot.state.info;
  view.sessionId = snapshot.session_id;
  view.running = snapshot.state.running;
  view.lastTurn = snapshot.state.last_turn;
  view.context = snapshot.state.context;
  view.suggestion = snapshot.state.suggestion;
  // Not echoed by now, a prompt sent before a reconnect was lost.
  view.prompted = false;
  view.background = snapshot.state.background;
  const pending = new Set(snapshot.state.pending.map((event) => requestOf(event)));
  for (const row of view.rows) {
    if (row.kind !== 'permission' && row.kind !== 'question') continue;
    const done = !pending.has(row.requestId);
    if (row.done !== done) {
      row.done = done;
      if (!done) row.outcome = null;
      row.rev++;
    }
  }
  // Pending requests older than the events sent.
  for (const event of snapshot.state.pending) {
    if (!indexOf(view).has(`r:${requestOf(event)}`)) push(view, event);
  }
  view.pending = view.rows.filter((row) => (row.kind === 'permission' || row.kind === 'question') && !row.done);
  view.lastSeq = snapshot.last_seq;
  view.version++;
}

function requestOf(event: SeqEvent): string | null {
  return event.type === 'permission' || event.type === 'question' ? event.request_id : null;
}

/** Applies events after the view's last; returns whether anything changed. */
export function apply(view: ChatView, events: SeqEvent[]): boolean {
  let changed = false;
  for (const event of events) {
    if (event.seq <= view.lastSeq) continue;
    view.lastSeq = event.seq;
    push(view, event);
    changed = true;
  }
  if (changed) {
    trim(view);
    view.pending = view.rows.filter((row) => (row.kind === 'permission' || row.kind === 'question') && !row.done);
    view.version++;
  }
  return changed;
}

function add(view: ChatView, row: Row) {
  view.rows.push(row);
  const id = rowId(row);
  if (id) indexOf(view).set(id, row);
}

function trim(view: ChatView) {
  let extra = view.rows.length - MAX_ROWS;
  if (extra <= 0) return;
  const index = indexOf(view);
  view.rows = view.rows.filter((row) => {
    if (!extra || ((row.kind === 'permission' || row.kind === 'question') && !row.done)) return true;
    const id = rowId(row);
    if (id && index.get(id) === row) index.delete(id);
    extra--;
    view.hidden++;
    return false;
  });
}

function push(view: ChatView, event: SeqEvent) {
  const index = indexOf(view);
  const key = `${event.seq}`;
  switch (event.type) {
    case 'user_message':
      view.suggestion = null;
      view.prompted = false;
      add(view, {
        key,
        rev: 0,
        kind: 'user',
        text: event.text,
        images: event.images,
        queued: event.queued,
        now: event.now,
        at: event.at,
      });
      break;
    case 'assistant_delta':
    case 'thinking_delta': {
      const kind = event.type === 'assistant_delta' ? 'assistant' : 'thinking';
      const row = index.get(`${kind[0]}:${event.id}`);
      if (row && (row.kind === 'assistant' || row.kind === 'thinking')) {
        row.text += event.text;
        row.rev++;
      } else {
        add(view, { key, rev: 0, kind, id: event.id, text: event.text, streaming: true });
      }
      break;
    }
    case 'assistant_message':
    case 'thinking': {
      const kind = event.type === 'assistant_message' ? 'assistant' : 'thinking';
      const row = index.get(`${kind[0]}:${event.id}`);
      if (row && (row.kind === 'assistant' || row.kind === 'thinking')) {
        row.text = event.text;
        row.streaming = false;
        row.rev++;
      } else {
        add(view, { key, rev: 0, kind, id: event.id, text: event.text, streaming: false });
      }
      break;
    }
    case 'tool_call': {
      const row = index.get(`c:${event.id}`);
      if (row?.kind === 'tool') {
        Object.assign(row, { tool: event.kind, title: event.title, input: event.input, locations: event.locations });
        if (event.edits.length) row.edits = event.edits;
        row.rev++;
      } else {
        add(view, {
          key,
          rev: 0,
          kind: 'tool',
          id: event.id,
          tool: event.kind,
          title: event.title,
          input: event.input,
          locations: event.locations,
          edits: event.edits,
          status: 'running',
          output: null,
        });
      }
      break;
    }
    case 'tool_update': {
      const row = index.get(`c:${event.id}`);
      if (row?.kind !== 'tool') break;
      row.status = event.status;
      if (event.title) row.title = event.title;
      if (event.output !== null) row.output = event.output;
      if (event.edits.length) row.edits = event.edits;
      row.rev++;
      break;
    }
    case 'plan':
      view.plan = event.entries;
      break;
    case 'permission':
      add(view, {
        key,
        rev: 0,
        kind: 'permission',
        requestId: event.request_id,
        title: event.title,
        detail: event.detail,
        toolCallId: event.tool_call_id,
        options: event.options,
        outcome: null,
        done: false,
      });
      break;
    case 'question':
      add(view, {
        key,
        rev: 0,
        kind: 'question',
        requestId: event.request_id,
        questions: event.questions,
        outcome: null,
        done: false,
      });
      break;
    case 'request_done':
      settle(view, event.request_id, event.outcome);
      break;
    case 'turn_started':
      view.running = true;
      view.suggestion = null;
      view.plan = null;
      // A restarted CLI can reuse its message and tool IDs.
      index.clear();
      for (const row of view.rows) {
        if ((row.kind === 'permission' || row.kind === 'question') && !row.done) {
          index.set(`r:${row.requestId}`, row);
        }
      }
      break;
    case 'turn_ended': {
      view.running = false;
      view.lastTurn = { reason: event.reason, message: event.message, seq: event.seq };
      for (const row of view.rows) {
        if ((row.kind === 'permission' || row.kind === 'question') && !row.done) {
          row.done = true;
          row.rev++;
        }
        if ((row.kind === 'assistant' || row.kind === 'thinking') && row.streaming) {
          row.streaming = false;
          row.rev++;
        }
        if (row.kind === 'tool' && (row.status === 'running' || row.status === 'pending')) {
          row.status = event.reason === 'done' ? 'completed' : 'failed';
          row.rev++;
        }
      }
      if (event.usage) {
        view.totals.input += event.usage.input_tokens ?? 0;
        view.totals.output += event.usage.output_tokens ?? 0;
        view.totals.cost += event.usage.cost_usd ?? 0;
      }
      add(view, { key, rev: 0, kind: 'turn', reason: event.reason, usage: event.usage, message: event.message });
      break;
    }
    case 'context':
      view.context = { used: event.used, size: event.size };
      break;
    case 'session_info':
      view.info = event.info;
      if (event.info.session_id) view.sessionId = event.info.session_id;
      break;
    case 'error':
      add(view, { key, rev: 0, kind: 'error', message: event.message });
      break;
    case 'prompt_suggestion':
      // One for an earlier turn that came late.
      if (!view.running && !view.prompted) view.suggestion = event.text.trimEnd() || null;
      break;
    case 'background':
      view.background = event.tasks;
      break;
    case 'context_reset':
      view.suggestion = null;
      add(view, { key, rev: 0, kind: 'reset', reset: event.kind, trigger: event.trigger });
      break;
  }
}

/**
 * Marks a request answered (by anyone) or withdrawn. A `provisional` outcome
 * stands until the request's own event gives the real one.
 */
export function settle(view: ChatView, requestId: string, outcome: string | null, provisional = false): boolean {
  const row = indexOf(view).get(`r:${requestId}`);
  if (!row || (row.kind !== 'permission' && row.kind !== 'question')) return false;
  if (row.done && (provisional || !row.provisional)) return false;
  row.done = true;
  row.outcome = outcome;
  row.provisional = provisional;
  row.rev++;
  view.pending = view.pending.filter((pending) => pending !== row);
  view.version++;
  return true;
}

/** The text a tool's input shows: a command, a path, a query. */
export function toolTarget(row: Extract<Row, { kind: 'tool' }>): string | undefined {
  const input = row.input as Record<string, unknown> | null;
  const pick = (key: string) => (input && typeof input[key] === 'string' ? (input[key] as string) : undefined);
  return (
    row.locations[0]?.path ??
    pick('command') ??
    pick('file_path') ??
    pick('path') ??
    pick('pattern') ??
    pick('query') ??
    pick('url')
  );
}

/** Lines added and removed by a tool's edits. */
export function editStats(edits: FileEdit[]): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  const lines = (text: string | null) => (text ? text.replace(/\n$/, '').split('\n').length : 0);
  for (const edit of edits) {
    if (edit.diff !== null) {
      for (const line of edit.diff.split('\n')) {
        if (line.startsWith('+') && !line.startsWith('+++')) additions++;
        else if (line.startsWith('-') && !line.startsWith('---')) deletions++;
      }
    } else {
      additions += lines(edit.new_text);
      deletions += lines(edit.old_text);
    }
  }
  return { additions, deletions };
}

/** A unified diff of an edit, for showing. */
export function editDiff(edit: FileEdit): string {
  if (edit.diff !== null) return edit.diff;
  const before = edit.old_text ? edit.old_text.replace(/\n$/, '').split('\n') : [];
  const after = edit.new_text ? edit.new_text.replace(/\n$/, '').split('\n') : [];
  // Common lines at either end stay context.
  let start = 0;
  while (start < before.length && start < after.length && before[start] === after[start]) start++;
  let end = 0;
  while (
    end < before.length - start &&
    end < after.length - start &&
    before[before.length - 1 - end] === after[after.length - 1 - end]
  )
    end++;
  const context = (lines: string[]) => lines.map((line) => ` ${line}`);
  return [
    ...context(before.slice(Math.max(0, start - 2), start)),
    ...before.slice(start, before.length - end).map((line) => `-${line}`),
    ...after.slice(start, after.length - end).map((line) => `+${line}`),
    ...context(after.slice(after.length - end, after.length - end + 2)),
  ].join('\n');
}

const BACKGROUND_NOUNS: [BackgroundKind, string, string][] = [
  ['shell', 'shell', 'shells'],
  ['monitor', 'monitor', 'monitors'],
  ['agent', 'agent', 'agents'],
  ['other', 'task', 'tasks'],
];

/** Background work by kind, as the server sums it up: "2 shells, 1 monitor". */
export function backgroundSummary(tasks: BackgroundTask[]): string | null {
  const parts = BACKGROUND_NOUNS.flatMap(([kind, one, many]) => {
    const count = tasks.filter((task) => task.kind === kind).length;
    return count ? [`${count} ${count === 1 ? one : many}`] : [];
  });
  return parts.length ? parts.join(', ') : null;
}

/** A prompt went out from this tab: until its echo, no suggestion shows. */
export function prompted(view: ChatView) {
  view.prompted = true;
  view.suggestion = null;
  view.version++;
}
