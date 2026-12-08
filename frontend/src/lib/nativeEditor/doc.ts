import {
  ChangeSet,
  EditorSelection,
  EditorState,
  type Extension,
  Text,
  type Transaction,
  type TransactionSpec,
} from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import type { StateEffect } from '@codemirror/state';
import { collab, getSyncedVersion, receiveUpdates, sendableUpdates } from '@codemirror/collab';
import type { BufferInfo, DiskStatus, LineEnding, Update } from '../../generated/protocol';
import { useStore } from '../../state/store';
import { editorConnection, type BufferListener } from './connection';
import { rebase } from './rebase';
import { setGitBase, type GitBase } from './gitSigns';

/**
 * Which of `count` updates starting at `version` are new to an editor synced
 * to `synced`: the index of the first, or `gap` if some are missing.
 */
export function freshFrom(synced: number, version: number): number | 'gap' {
  return version > synced ? 'gap' : synced - version;
}

export interface DocStatus {
  /** The buffer is loaded and connected. */
  ready: boolean;
  error: string | null;
  dirty: boolean;
  disk: DiskStatus;
  lineEnding: LineEnding;
}

/** Confirmed updates kept for mapping language server positions. */
const HISTORY = 500;
/** At most this much replaced text (UTF-16 code units) kept alive by them. */
const HISTORY_TEXT = 1 << 20;

/** Text an update's earlier document keeps alive: what it deleted. */
function replaced(changes: ChangeSet) {
  let length = 0;
  changes.iterChangedRanges((fromA, toA) => (length += toA - fromA));
  return length;
}

/** Called after a doc takes confirmed updates. */
let confirmedListener: ((doc: Doc) => void) | null = null;

export function onConfirmed(listener: typeof confirmedListener) {
  confirmedListener = listener;
}

const randomId = () => Math.random().toString(36).slice(2, 12);

/** The doc each view shows. */
export const viewDocs = new WeakMap<EditorView, Doc>();

/**
 * One editor's copy of a server buffer, kept in sync through
 * `@codemirror/collab`. Its state lives in a view while shown, else here.
 */
export class Doc implements BufferListener {
  buffer: string | null = null;
  view: EditorView | null = null;
  languageId: string | null = null;
  uri: string | null = null;
  /** Language server ids, from the server. */
  servers: number[] = [];
  /** The file's Git index text, which git signs diff against. */
  git: GitBase | null = null;
  status: DocStatus = { ready: false, error: null, dirty: false, disk: 'same', lineEnding: 'lf' };
  private ownState: EditorState | null = null;
  /** The document at the synced version: what unconfirmed changes apply to. */
  private synced: Text | null = null;
  /** Recent confirmed updates: the document at `version` and the changes to the next. */
  private history: { version: number; doc: Text; changes: ChangeSet; replaced: number }[] = [];
  /** The replaced text `history` keeps alive. */
  private historyText = 0;
  /** Where the view was scrolled when this doc was last shown. */
  private scroll: StateEffect<unknown> | null = null;
  /** Updates already pushed; all unconfirmed ones go with each push, and the server skips repeats. */
  private sent = new WeakSet<object>();
  private readonly clientID = randomId();
  /** Echoes of this editor's own updates so far. */
  private ownConfirmed = 0;

  constructor(
    readonly path: string,
    private readonly extensions: (doc: Doc, text: string) => Extension,
    private readonly onStatus: () => void,
  ) {}

  get state(): EditorState | null {
    return this.view?.state ?? this.ownState;
  }

  /** Closed: no longer following its buffer. */
  closed = false;

  open() {
    this.closed = false;
    editorConnection.open(this);
  }

  close() {
    this.closed = true;
    editorConnection.close(this);
  }

  /** Show in `view`, or take the state back from it (`null`). Returns false if not loaded yet. */
  attach(view: EditorView | null): boolean {
    if (view === this.view) return true;
    if (this.view) {
      this.ownState = this.view.state;
      this.scroll = this.view.scrollSnapshot();
      if (viewDocs.get(this.view) === this) viewDocs.delete(this.view);
      this.view = null;
    }
    if (!view) return true;
    if (!this.ownState) return false;
    this.view = view;
    viewDocs.set(view, this);
    view.setState(this.ownState);
    this.ownState = null;
    if (this.scroll) view.dispatch({ effects: this.scroll });
    return true;
  }

  /** Change the state, shown or not, sending any edit. */
  update(spec: TransactionSpec) {
    const state = this.state;
    if (!state) return;
    this.apply(state.update(spec));
    this.push();
  }

  private setStatus(status: Partial<DocStatus>) {
    this.status = { ...this.status, ...status };
    this.onStatus();
  }

  resume() {
    const state = this.state;
    return this.buffer && state ? { buffer: this.buffer, version: getSyncedVersion(state) } : null;
  }

  opened(info: BufferInfo) {
    const old = this.state;
    const base = this.synced;
    // Changes the server never got (typed while disconnected): they go on
    // top of its text rather than being lost.
    const unconfirmed = old ? sendableUpdates(old) : [];
    const local =
      base && unconfirmed.length
        ? unconfirmed.reduce((set, u) => set.compose(u.changes), ChangeSet.empty(base.length))
        : null;
    const head = Math.min(old?.selection.main.head ?? 0, info.text.length);
    // Before the state: its extensions read them.
    this.buffer = info.id;
    this.languageId = info.language_id;
    this.uri = info.uri;
    this.servers = info.servers;
    const state = EditorState.create({
      doc: info.text,
      selection: EditorSelection.single(head),
      extensions: [this.extensions(this, info.text), collab({ startVersion: info.version, clientID: this.clientID })],
    });
    this.synced = state.doc;
    this.history = [];
    this.historyText = 0;
    this.sent = new WeakSet();
    if (this.view) {
      const view = this.view;
      // A panel with focus (vim's `:` line, search) goes with the old state.
      const focused = view.dom.contains(document.activeElement);
      view.setState(state);
      if (focused && !view.dom.contains(document.activeElement)) view.focus();
    } else this.ownState = state;
    this.setStatus({ ready: true, error: null, dirty: info.dirty, disk: info.disk, lineEnding: info.line_ending });
    // Already there: the server applied them before the connection dropped.
    if (!old || !base || !local || old.doc.eq(state.doc)) return;
    const merged = rebase(base, local, state.doc);
    this.update({
      changes: merged.changes,
      selection: EditorSelection.single(merged.after.mapPos(old.selection.main.head)),
      userEvent: 'input',
    });
    if (!merged.exact)
      useStore.getState().showToast('Merged edits made while disconnected', 'attention', {
        body: `${this.path} changed meanwhile; check the result.`,
      });
  }

  resumed() {
    this.sent = new WeakSet();
    this.setStatus({ ready: true, error: null });
    this.push();
  }

  updates(version: number, updates: Update[]) {
    const state = this.state;
    if (!state) return;
    const from = freshFrom(getSyncedVersion(state), version);
    if (from === 'gap') {
      editorConnection.reopen(this);
      return;
    }
    const fresh = updates.slice(from).map((u) => ({ changes: ChangeSet.fromJSON(u.changes), clientID: u.client_id }));
    if (fresh.length) {
      this.ownConfirmed += fresh.filter((u) => u.clientID === this.clientID).length;
      let synced = this.synced;
      let at = getSyncedVersion(state);
      // Only language servers' positions need it.
      const keep = this.servers.length > 0;
      if (synced)
        for (const u of fresh) {
          if (keep) {
            const entry = { version: at, doc: synced, changes: u.changes, replaced: replaced(u.changes) };
            this.history.push(entry);
            this.historyText += entry.replaced;
          }
          at++;
          synced = u.changes.apply(synced);
        }
      this.synced = synced;
      let drop = 0;
      while (drop < this.history.length && (this.history.length - drop > HISTORY || this.historyText > HISTORY_TEXT))
        this.historyText -= this.history[drop++].replaced;
      if (drop) this.history.splice(0, drop);
      this.apply(receiveUpdates(state, fresh));
      confirmedListener?.(this);
    }
    // Others' changes rebase ours, which then go again.
    this.push();
  }

  private apply(tr: Transaction) {
    if (this.view) this.view.dispatch(tr);
    else this.ownState = tr.state;
  }

  bufferState(dirty: boolean, disk: DiskStatus) {
    this.setStatus({ dirty, disk });
  }

  gitBase(generation: number, text: string | null, untracked: boolean) {
    if (text === null && this.git === null) return;
    this.git = text === null ? null : { generation, text: Text.of(text.split('\n')), untracked };
    const state = this.state;
    if (state) this.apply(state.update({ effects: setGitBase.of(this.git) }));
    this.onStatus();
  }

  failed(error: string) {
    this.setStatus({ error, ready: false });
  }

  /** Edits go on meanwhile; a resume or a reopen (`opened`) sends them. */
  disconnected() {
    this.setStatus({ ready: false });
  }

  /** Send local changes not sent yet, with the unconfirmed ones before them. */
  push() {
    const state = this.state;
    if (!this.buffer || !state || !this.status.ready) return;
    const sendable = sendableUpdates(state);
    if (sendable.every((u) => this.sent.has(u))) return;
    const updates = sendable.map((u) => ({ client_id: u.clientID, changes: u.changes.toJSON() }));
    if (editorConnection.push(this.buffer, getSyncedVersion(state), updates))
      for (const u of sendable) this.sent.add(u);
  }

  /**
   * Taken right before a save: `null` if some local change hasn't been sent
   * (disconnected or reopening), else what `confirmed` checks after its reply.
   */
  saveMark(): number | null {
    const state = this.state;
    if (!state) return null;
    const pending = sendableUpdates(state);
    if (pending.some((u) => !this.sent.has(u))) return null;
    return this.ownConfirmed + pending.length;
  }

  /**
   * The server applied every change sent before `mark`. Their echoes come
   * before a later reply on the socket; a push it dropped as stale has none.
   */
  confirmed(mark: number): boolean {
    return this.ownConfirmed >= mark;
  }

  /**
   * The document at the server's `version` and the changes from it to the
   * current one, for positions a language server gave at that version:
   * `ahead` if this editor hasn't got that version yet, null if it no
   * longer has it (or never did: it opened later).
   */
  since(version: number): { doc: Text; changes: ChangeSet } | 'ahead' | null {
    const state = this.state;
    const synced = this.synced;
    if (!state || !synced) return null;
    const at = getSyncedVersion(state);
    if (version > at) return 'ahead';
    let doc = synced;
    let changes = ChangeSet.empty(synced.length);
    if (version < at) {
      const start = this.history.findIndex((h) => h.version === version);
      if (start < 0) return null;
      doc = this.history[start].doc;
      changes = ChangeSet.empty(doc.length);
      for (const h of this.history.slice(start)) changes = changes.compose(h.changes);
    }
    for (const u of sendableUpdates(state)) changes = changes.compose(u.changes);
    return { doc, changes };
  }

  /** The server's version once it has every change pushed: what language server positions refer to. */
  version(): number | null {
    const state = this.state;
    return state ? getSyncedVersion(state) + sendableUpdates(state).length : null;
  }
}
