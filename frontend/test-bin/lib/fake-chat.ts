// A fake headless agent for chat browser tests: `claude -p --input-format
// stream-json`, `codex app-server`, `agy acp`, and `grok agent stdio`. Each prompt runs a script
// picked by its words (see `script`); a task step's prompt runs the fake
// agent's own turn (`claude` with FAKE_TURN_ONLY) and replies with its output.
// "crash" exits, as an agent that died.
// Arguments and prompts are logged to $OODI_FAKE_AGENTS/chat-<agent>.log.
// With $OODI_FAKE_AGENTS/no-models, Codex lists no models.
// Claude with `--prompt-suggestions true` suggests a next prompt after a turn
// whose prompt says "suggest", once the result is out, as Claude Code does.
// Claude's "background work" starts a background shell that runs until
// $OODI_FAKE_AGENTS/background-done exists, then starts a turn by itself.
// Asked to compact an epic's docs, it rewrites each in its worktree to its
// first line and "Compacted.", and log.md to one summary entry.
import { appendFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { join } from 'node:path';

type Agent = 'claude' | 'codex' | 'agy' | 'grok';
const agent = process.argv[2] as Agent;
const args = process.argv.slice(3);
const dir = process.env.OODI_FAKE_AGENTS;

function log(entry: unknown) {
  if (!dir) return;
  mkdirSync(dir, { recursive: true });
  appendFileSync(join(dir, `chat-${agent}.log`), `${JSON.stringify(entry)}\n`);
}
log({ args });

function send(message: unknown) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

type Step =
  | { kind: 'think'; text: string }
  | { kind: 'say'; text: string }
  | { kind: 'tool'; command: string; output: string; ask: boolean }
  | { kind: 'edit'; path: string; before: string; after: string }
  | { kind: 'plan'; entries: { content: string; status: 'pending' | 'in_progress' | 'completed' }[] }
  | { kind: 'question'; question: string; options: string[] }
  | { kind: 'wait' }
  | { kind: 'background' }
  | { kind: 'fail'; message: string };

/** What a prompt makes the agent do. */
function script(text: string): Step[] {
  const words = text.toLowerCase();
  if (/oodi task \d+/.test(text)) return [{ kind: 'think', text: 'A task step.' }];
  if (text.includes('You are compacting the docs of oodi epic')) {
    const docs = (text.split('Make these docs shorter:\n')[1] ?? '')
      .split('\n\n')[0]
      .split('\n')
      .map((line) => line.replace(/^- /, ''));
    for (const doc of docs) compactDoc(doc);
    return [{ kind: 'say', text: `Compacted ${docs.join(', ')}.` }];
  }
  // The agent dies: its host ends without saying bye.
  if (words.includes('crash')) process.exit(3);
  if (words.includes('permission'))
    return [
      { kind: 'think', text: 'I need to list the files.' },
      { kind: 'tool', command: 'ls', output: 'hello.txt', ask: true },
      { kind: 'say', text: 'There is **hello.txt**.' },
    ];
  if (words.includes('question'))
    return [{ kind: 'question', question: 'Which color?', options: ['Red', 'Blue'] }];
  if (words.includes('plan'))
    return [
      {
        kind: 'plan',
        entries: [
          { content: 'Read the code', status: 'completed' },
          { content: 'Write the fix', status: 'in_progress' },
          { content: 'Run the tests', status: 'pending' },
        ],
      },
      { kind: 'say', text: 'Working through the plan.' },
    ];
  if (words.includes('edit'))
    return [
      { kind: 'edit', path: `${process.cwd()}/hello.txt`, before: 'Hello.\n', after: 'Hello, world.\n' },
      { kind: 'say', text: 'Edited hello.txt.' },
    ];
  // Streams for a few seconds.
  if (words.includes('long reply'))
    return [{ kind: 'say', text: Array.from({ length: 60 }, (_, i) => `Line ${i} of a long reply.`).join('\n\n') }];
  if (words.includes('background work')) return [{ kind: 'background' }, { kind: 'say', text: 'Waiting for the background job.' }];
  if (words.includes('slow')) return [{ kind: 'say', text: 'Starting a long job…' }, { kind: 'wait' }];
  if (words.includes('fail')) return [{ kind: 'fail', message: 'The fake agent failed.' }];
  if (words.includes('markdown'))
    return [
      {
        kind: 'say',
        text: [
          '# Heading',
          '',
          'Some *emphasis*, `code`, and a [link](https://example.com).',
          '',
          '```rust',
          'fn main() {}',
          '```',
          '',
          '![remote](https://example.com/pixel.png)',
          '',
          'Euler: $e^{i\\pi} + 1 = 0$',
          '',
          `Wide: $\\underbrace{${Array.from({ length: 31 }, (_, i) => `a_{${i}}`).join(' + ')}}_{n}$`,
          '',
          '$$',
          '\\int_0^1 x \\, dx',
          '$$',
          '',
          '<img src="x" onerror="window.__chatXss = 1"><b>raw</b>',
        ].join('\n'),
      },
    ];
  return [
    { kind: 'think', text: 'Thinking about it.' },
    { kind: 'say', text: `You said: ${text}` },
  ];
}

/** A doc in the working directory, shortened. */
function compactDoc(doc: string) {
  const path = join(process.cwd(), doc);
  const text = readFileSync(path, 'utf8');
  const tasks = [...text.matchAll(/^## (#\d+)/gm)].map((m) => m[1]);
  const first = text.split('\n').find((line) => line.trim()) ?? doc;
  writeFileSync(path, doc === 'log.md' ? `## Summary of ${tasks.join(', ')}\n\nCompacted.\n` : `${first}\n\nCompacted.\n`);
}

// Tokens in context each turn reports: 42k, then 2k more a turn; "full context" fills 85%.
const CONTEXT_WINDOW = 1_000_000;
let context = 40_000;
const nextContext = (text: string) => (context = /full context/i.test(text) ? 850_000 : context + 2_000);

// The task of the chat's first step; follow-ups name only `oodi task report`.
let task: string | undefined;
const taskStep = (text: string) => {
  task ??= /oodi task (\d+)/.exec(text)?.[1];
  return task !== undefined && /oodi task report/.test(text);
};

// The task turn running, which an interrupt ends, as Claude Code kills its tools.
let turnProc: ReturnType<typeof Bun.spawn> | null = null;

/** A task step: the fake agent's turn, as for a TUI. */
async function taskTurn(text: string): Promise<string> {
  const proc = (turnProc = Bun.spawn([join(import.meta.dir, '..', 'claude'), text], {
    env: {
      ...process.env,
      FAKE_TURN_ONLY: '1',
      FAKE_TASK: task,
      FAKE_AGENT_NAME: agent === 'agy' ? 'agy' : agent,
    },
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  }));
  const output = await new Response(proc.stdout).text();
  await proc.exited;
  turnProc = null;
  return output.trim() || 'Done.';
}

// Shared turn state.
let interrupted = false;
let wake: (() => void) | null = null;
function interrupt() {
  interrupted = true;
  turnProc?.kill('SIGKILL');
  wake?.();
}
async function waitInterrupt() {
  while (!interrupted) await new Promise<void>((resolve) => (wake = resolve));
}
const answers = new Map<string, (answer: unknown) => void>();
function ask(id: string): Promise<unknown> {
  return new Promise((resolve) => answers.set(id, resolve));
}
let nextId = 0;
const id = (prefix: string) => `${prefix}${++nextId}`;

// ---- Claude Code: stream-json ----
async function claude() {
  const flag = (name: string) => {
    const at = args.indexOf(name);
    return at >= 0 ? args[at + 1] : undefined;
  };
  let session = flag('--session-id') ?? flag('--resume') ?? crypto.randomUUID();
  let model = flag('--model') ?? 'fake-opus';
  let effort = flag('--effort') ?? 'max';
  const mode = flag('--permission-mode') ?? 'default';
  const suggests = flag('--prompt-suggestions') === 'true';
  const replays = args.includes('--replay-user-messages');
  let initialized = false;
  const queue: string[] = [];
  let running = false;
  // A prompt sent with `priority: "now"` ends the turn, as Claude Code does.
  let superseded = false;
  const init = () => {
    if (initialized) return;
    initialized = true;
    send({ type: 'system', subtype: 'init', session_id: session, model, permissionMode: mode, slash_commands: ['review', 'compact'] });
  };
  const stream = (event: unknown) => send({ type: 'stream_event', event, session_id: session });
  const result = (subtype: string, isError: boolean, text?: string, terminal = 'completed') =>
    send({
      type: 'result',
      subtype,
      terminal_reason: terminal,
      is_error: isError,
      result: text ?? '',
      session_id: session,
      total_cost_usd: 0.0123,
      usage: { input_tokens: 1200, output_tokens: 340, cache_read_input_tokens: 800 },
      model_usage_since_last_result: { [model]: { contextWindow: CONTEXT_WINDOW } },
    });
  async function run(text: string) {
    running = true;
    interrupted = false;
    init();
    // As Claude Code, which takes prompts sent during a turn into it, or the
    // next, and replays each as it does, but not slash commands.
    if (replays && !text.startsWith('/'))
      send({ type: 'user', message: { role: 'user', content: [{ type: 'text', text }] }, session_id: session, parent_tool_use_id: null, isReplay: true });
    // As Claude Code: `/clear` starts a new session, `/compact` keeps it.
    const command = text.trim();
    if (command === '/clear' || command === '/compact') {
      if (command === '/clear') {
        const old = session;
        session = crypto.randomUUID();
        send({ type: 'conversation_reset', new_conversation_id: crypto.randomUUID(), trigger: 'clear', session_id: old });
        send({ type: 'system', subtype: 'init', session_id: session, model, permissionMode: mode, slash_commands: ['review', 'compact'] });
      } else {
        send({ type: 'system', subtype: 'compact_boundary', session_id: session, compact_metadata: { trigger: 'manual', pre_tokens: 2000, post_tokens: 500 } });
      }
      running = false;
      send({ type: 'result', subtype: 'success', is_error: false, num_turns: 0, result: '', session_id: session, total_cost_usd: 0, usage: { input_tokens: 0, output_tokens: 0 } });
      return next();
    }
    const used = nextContext(text);
    const usage = { input_tokens: 2, cache_creation_input_tokens: 1_000, cache_read_input_tokens: used - 1_002, output_tokens: 5 };
    const message = id('msg_');
    stream({ type: 'message_start', message: { id: message, model } });
    let index = 0;
    const block = async (type: 'text' | 'thinking', body: string) => {
      stream({ type: 'content_block_start', index, content_block: { type, [type]: '' } });
      for (const piece of body.match(/.{1,12}/gs) ?? []) {
        stream({ type: 'content_block_delta', index, delta: type === 'text' ? { type: 'text_delta', text: piece } : { type: 'thinking_delta', thinking: piece } });
        await sleep(15);
      }
      send({ type: 'assistant', message: { id: message, model, content: [{ type, [type]: body }], usage }, session_id: session });
      stream({ type: 'content_block_stop', index });
      index++;
    };
    const steps = script(text);
    if (taskStep(text)) steps.push({ kind: 'say', text: await taskTurn(text) });
    for (const step of steps) {
      if (interrupted) break;
      switch (step.kind) {
        case 'think':
          await block('thinking', step.text);
          break;
        case 'say':
          await block('text', step.text);
          break;
        case 'tool': {
          const tool = id('toolu_');
          const input = { command: step.command, description: 'List files' };
          send({ type: 'assistant', message: { id: message, model, content: [{ type: 'tool_use', id: tool, name: 'Bash', input }] }, session_id: session });
          let allowed = true;
          if (step.ask) {
            const request = id('req-');
            send({ type: 'control_request', request_id: request, request: { subtype: 'can_use_tool', tool_name: 'Bash', input, tool_use_id: tool, permission_suggestions: [{ type: 'addRules', rules: [{ toolName: 'Bash', ruleContent: 'ls' }], behavior: 'allow', destination: 'session' }] } });
            const reply = (await ask(request)) as { behavior?: string } | undefined;
            allowed = reply?.behavior === 'allow';
          }
          if (interrupted) break;
          send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: allowed ? step.output : 'The user denied this.', is_error: !allowed }] }, session_id: session });
          if (!allowed) {
            await block('text', 'Okay, I won’t.');
            return finish();
          }
          break;
        }
        case 'edit': {
          const tool = id('toolu_');
          send({ type: 'assistant', message: { id: message, model, content: [{ type: 'tool_use', id: tool, name: 'Edit', input: { file_path: step.path, old_string: step.before, new_string: step.after } }] }, session_id: session });
          send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: 'Edited.' }] }, session_id: session });
          break;
        }
        case 'plan': {
          const tool = id('toolu_');
          send({ type: 'assistant', message: { id: message, model, content: [{ type: 'tool_use', id: tool, name: 'TodoWrite', input: { todos: step.entries.map((e) => ({ ...e, activeForm: e.content })) } }] }, session_id: session });
          send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: 'Todos updated.' }] }, session_id: session });
          break;
        }
        case 'question': {
          const tool = id('toolu_');
          const input = { questions: [{ question: step.question, header: 'Color', multiSelect: false, options: step.options.map((label) => ({ label, description: `The color ${label.toLowerCase()}` })) }] };
          send({ type: 'assistant', message: { id: message, model, content: [{ type: 'tool_use', id: tool, name: 'AskUserQuestion', input }] }, session_id: session });
          const request = id('req-');
          send({ type: 'control_request', request_id: request, request: { subtype: 'can_use_tool', tool_name: 'AskUserQuestion', input, tool_use_id: tool } });
          const reply = (await ask(request)) as { updatedInput?: { answers?: Record<string, string> } } | undefined;
          if (interrupted) break;
          const picked = reply?.updatedInput?.answers?.[step.question] ?? 'nothing';
          send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: `Answered: ${picked}` }] }, session_id: session });
          await block('text', `You picked ${picked}.`);
          break;
        }
        case 'wait':
          await waitInterrupt();
          break;
        case 'background': {
          const tool = id('toolu_');
          const input = { command: 'sleep 1000', description: 'Sleep until told', run_in_background: true };
          send({ type: 'assistant', message: { id: message, model, content: [{ type: 'tool_use', id: tool, name: 'Bash', input }] }, session_id: session });
          const task = id('bg');
          const tasks = [{ task_id: task, task_type: 'local_bash', description: input.description, start_time: Date.now() }];
          send({ type: 'system', subtype: 'background_tasks_changed', tasks, session_id: session });
          send({ type: 'system', subtype: 'task_started', task_id: task, tool_use_id: tool, task_type: 'local_bash', is_backgrounded: true, session_id: session });
          send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: `Command running in background with ID: ${task}.` }] }, session_id: session });
          void backgroundEnds();
          break;
        }
        case 'fail':
          running = false;
          result('error_during_execution', true, step.message);
          return next();
      }
    }
    finish(text);
  }
  /** As Claude Code: the set empties, then a turn with no prompt starts. */
  async function backgroundEnds() {
    const done = join(dir ?? '.', 'background-done');
    while (!existsSync(done) || running) await sleep(100);
    rmSync(done, { force: true });
    send({ type: 'system', subtype: 'background_tasks_changed', tasks: [], session_id: session });
    await sleep(50);
    running = true;
    send({ type: 'system', subtype: 'init', session_id: session, model, permissionMode: mode, slash_commands: ['review', 'compact'] });
    const message = id('msg_');
    const text = 'The background job finished.';
    stream({ type: 'message_start', message: { id: message, model } });
    stream({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
    stream({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } });
    send({ type: 'assistant', message: { id: message, model, content: [{ type: 'text', text }] }, session_id: session });
    stream({ type: 'content_block_stop', index: 0 });
    running = false;
    send({ type: 'result', subtype: 'success', is_error: false, result: text, origin: { kind: 'task-notification' }, session_id: session, total_cost_usd: 0.001, usage: { input_tokens: 10, output_tokens: 5 } });
    next();
  }
  function finish(text?: string) {
    running = false;
    if (superseded) {
      superseded = false;
      result('success', false, '', 'aborted_tools');
      return next();
    }
    if (interrupted) result('error_during_execution', true);
    else result('success', false, 'Done.');
    if (!interrupted && suggests && text && /suggest/i.test(text))
      setTimeout(() => {
        const suggestion = /suggest long/i.test(text) ? `run ${'the slow tests and '.repeat(30)}report back` : 'run the tests';
        send({ type: 'prompt_suggestion', suggestion, uuid: crypto.randomUUID(), session_id: session });
      }, 50);
    next();
  }
  function next() {
    const text = queue.shift();
    if (text !== undefined) void run(text);
  }
  for await (const line of createInterface({ input: process.stdin })) {
    const message = JSON.parse(line);
    if (message.type === 'control_request') {
      const request = message.request;
      log({ control: request });
      if (request.subtype === 'interrupt') {
        if (request.cancel_queued) queue.length = 0;
        interrupt();
      }
      if (request.subtype === 'set_model') model = request.model;
      // As Claude Code, which applies a level only on a model that takes it.
      const level = request.settings?.effortLevel;
      if (request.subtype === 'apply_flag_settings' && !model.startsWith('fake-haiku') && ['low', 'max'].includes(level)) effort = level;
      const response =
        request.subtype === 'initialize'
          ? {
              commands: [{ name: 'review', description: 'Review the changes' }, { name: 'compact', description: 'Compact the conversation' }],
              // As test-bin/claude lists them.
              models: [
                { value: 'default', resolvedModel: 'fake-opus-1', supportsEffort: true, supportedEffortLevels: ['low', 'max'] },
                { value: 'fake-opus', resolvedModel: 'fake-opus-1', supportsEffort: true, supportedEffortLevels: ['low', 'max'] },
                { value: 'fake-haiku', resolvedModel: 'fake-haiku-1' },
              ],
            }
          : request.subtype === 'get_settings'
            ? { applied: { model, effort: model.startsWith('fake-haiku') ? null : effort } }
            : {};
      send({ type: 'control_response', response: { subtype: 'success', request_id: message.request_id, response } });
      if (request.subtype === 'initialize') init();
    } else if (message.type === 'control_response') {
      const reply = message.response;
      answers.get(reply.request_id)?.(reply.response);
      answers.delete(reply.request_id);
    } else if (message.type === 'user') {
      const content = message.message.content;
      const text = typeof content === 'string' ? content : content.filter((c: { type: string }) => c.type === 'text').map((c: { text: string }) => c.text).join('');
      const images = typeof content === 'string' ? 0 : content.filter((c: { type: string }) => c.type === 'image').length;
      log({ prompt: text, images, ...(message.priority ? { priority: message.priority } : {}) });
      if (running && message.priority === 'now') {
        queue.unshift(text);
        superseded = true;
        interrupt();
      } else if (running) queue.push(text);
      else void run(text);
    }
  }
}

// ---- Codex: app-server JSON-RPC ----
async function codex() {
  let thread = `fake-thread-${process.pid}`;
  let chatting = false;
  // The thread's settings, with the sandbox Codex merges from the user's config.
  let settings: { approvalPolicy: unknown; approvalsReviewer: unknown; sandboxPolicy: unknown } | undefined;
  const opened = (params: { approvalPolicy?: string; approvalsReviewer?: string; sandbox?: string }) => {
    settings = {
      approvalPolicy: params.approvalPolicy ?? 'on-request',
      approvalsReviewer: params.approvalsReviewer ?? 'user',
      sandboxPolicy:
        params.sandbox === 'danger-full-access'
          ? { type: 'dangerFullAccess' }
          : { type: 'workspaceWrite', writableRoots: ['/fake-root'], networkAccess: true },
    };
    return { approvalPolicy: settings.approvalPolicy, approvalsReviewer: settings.approvalsReviewer, sandbox: settings.sandboxPolicy };
  };
  let turn = 0;
  let running = false;
  let serverId = 1000;
  const notify = (method: string, params: unknown) => send({ method, params });
  const request = (method: string, params: unknown) => {
    const requestId = ++serverId;
    send({ id: requestId, method, params });
    return ask(String(requestId));
  };
  async function run(text: string) {
    running = true;
    interrupted = false;
    const turnId = `turn-${++turn}`;
    notify('turn/started', { threadId: thread, turn: { id: turnId } });
    notify('thread/tokenUsage/updated', { threadId: thread, turnId, tokenUsage: { last: { totalTokens: nextContext(text) }, modelContextWindow: CONTEXT_WINDOW } });
    const say = async (body: string) => {
      const item = id('msg-');
      notify('item/started', { threadId: thread, turnId, item: { type: 'agentMessage', id: item, text: '' } });
      for (const piece of body.match(/.{1,12}/gs) ?? []) {
        notify('item/agentMessage/delta', { threadId: thread, turnId, itemId: item, delta: piece });
        await sleep(15);
      }
      notify('item/completed', { threadId: thread, turnId, item: { type: 'agentMessage', id: item, text: body } });
    };
    const steps = script(text);
    if (taskStep(text)) steps.push({ kind: 'say', text: await taskTurn(text) });
    let failed: string | undefined;
    for (const step of steps) {
      if (interrupted) break;
      switch (step.kind) {
        case 'think': {
          const item = id('rs-');
          notify('item/completed', { threadId: thread, turnId, item: { type: 'reasoning', id: item, summary: [step.text], content: [] } });
          break;
        }
        case 'say':
          await say(step.text);
          break;
        case 'tool': {
          const item = id('call-');
          const command = `/bin/zsh -lc '${step.command}'`;
          notify('item/started', { threadId: thread, turnId, item: { type: 'commandExecution', id: item, command, cwd: process.cwd(), status: 'inProgress', commandActions: [{ type: 'listFiles', command: step.command }] } });
          let decision = 'accept';
          if (step.ask) {
            const reply = (await request('item/commandExecution/requestApproval', { threadId: thread, turnId, itemId: item, command, reason: 'List the files' })) as { decision?: string } | undefined;
            decision = reply?.decision ?? 'decline';
          }
          if (interrupted) break;
          const allowed = decision.startsWith('accept');
          notify('item/completed', { threadId: thread, turnId, item: { type: 'commandExecution', id: item, command, status: allowed ? 'completed' : 'declined', aggregatedOutput: allowed ? step.output : '', exitCode: allowed ? 0 : null } });
          if (!allowed) {
            await say('Okay, I won’t.');
            return finish(turnId);
          }
          break;
        }
        case 'edit': {
          const item = id('patch-');
          const changes = [{ path: step.path, kind: { type: 'update' }, diff: `@@ -1 +1 @@\n-${step.before}+${step.after}` }];
          notify('item/started', { threadId: thread, turnId, item: { type: 'fileChange', id: item, changes, status: 'inProgress' } });
          notify('item/completed', { threadId: thread, turnId, item: { type: 'fileChange', id: item, changes, status: 'completed' } });
          break;
        }
        case 'plan':
          notify('turn/plan/updated', { threadId: thread, turnId, plan: step.entries.map((e) => ({ step: e.content, status: e.status === 'in_progress' ? 'inProgress' : e.status })) });
          break;
        case 'question': {
          const reply = (await request('item/tool/requestUserInput', { threadId: thread, turnId, itemId: id('ask-'), questions: [{ id: 'color', header: 'Color', question: step.question, options: step.options.map((label) => ({ label, description: `The color ${label.toLowerCase()}` })) }] })) as { answers?: Record<string, { answers: string[] }> } | undefined;
          if (interrupted) break;
          await say(`You picked ${reply?.answers?.color?.answers?.[0] ?? 'nothing'}.`);
          break;
        }
        case 'wait':
          await waitInterrupt();
          break;
        case 'fail':
          failed = step.message;
          break;
      }
      if (failed) break;
    }
    finish(turnId, failed);
  }
  function finish(turnId: string, error?: string) {
    running = false;
    notify('thread/tokenUsage/updated', { threadId: thread, turnId, tokenUsage: { total: { inputTokens: 1200, outputTokens: 340, cachedInputTokens: 800 } } });
    const status = interrupted ? 'interrupted' : error ? 'failed' : 'completed';
    notify('turn/completed', { threadId: thread, turn: { id: turnId, status, error: error ? { message: error } : null } });
  }
  for await (const line of createInterface({ input: process.stdin })) {
    const message = JSON.parse(line);
    if (message.method === undefined) {
      answers.get(String(message.id))?.(message.result);
      answers.delete(String(message.id));
      continue;
    }
    const reply = (result: unknown) => send({ id: message.id, result });
    const params = message.params ?? {};
    switch (message.method) {
      case 'initialize':
        reply({ userAgent: 'fake-codex/0.170.0' });
        break;
      case 'initialized':
        break;
      case 'model/list':
        if (dir && existsSync(join(dir, 'no-models'))) reply({ data: [] });
        else
          reply({ data: [{ id: 'fake-gpt', model: 'fake-gpt', displayName: 'Fake GPT', isDefault: true, defaultReasoningEffort: 'high', supportedReasoningEfforts: [{ reasoningEffort: 'low' }, { reasoningEffort: 'high' }] }, { id: 'fake-gpt-mini', model: 'fake-gpt-mini', displayName: 'Fake GPT Mini', defaultReasoningEffort: 'low', supportedReasoningEfforts: [{ reasoningEffort: 'low' }] }] });
        // A model listing alone, not a chat's.
        if (!chatting) process.exit(0);
        break;
      case 'thread/start':
        chatting = true;
        log({ thread: params });
        reply({ thread: { id: thread }, model: params.model ?? 'fake-gpt', ...opened(params) });
        break;
      case 'config/read':
        reply({ config: { sandbox_workspace_write: { writable_roots: ['/fake-root'], network_access: true } } });
        break;
      case 'thread/resume':
        chatting = true;
        log({ resume: params });
        thread = params.threadId;
        reply({ thread: { id: thread }, model: 'fake-gpt', ...opened(params) });
        break;
      case 'turn/start': {
        const text = (params.input ?? []).filter((i: { type: string }) => i.type === 'text').map((i: { text: string }) => i.text).join('');
        log({ prompt: text, effort: params.effort ?? null });
        if (params.approvalPolicy && settings) {
          const { approvalPolicy, approvalsReviewer, sandboxPolicy } = params;
          settings = { approvalPolicy, approvalsReviewer: approvalsReviewer ?? settings.approvalsReviewer, sandboxPolicy: sandboxPolicy ?? settings.sandboxPolicy };
          log({ mode: settings });
          notify('thread/settings/updated', { threadId: thread, threadSettings: settings });
        }
        reply({ turn: { id: `turn-${turn + 1}` } });
        void run(text);
        break;
      }
      case 'turn/steer': {
        const text = (params.input ?? []).map((i: { text?: string }) => i.text ?? '').join('');
        log({ steer: text });
        reply({ turnId: `turn-${turn}` });
        break;
      }
      case 'turn/interrupt':
        reply({});
        if (running) interrupt();
        break;
      default:
        // Plan limits: no answer, as without an account.
        process.exit(2);
    }
  }
}

// ---- Antigravity CLI and Grok Build: ACP ----
const ACP = {
  agy: {
    models: [
      { modelId: 'fake-gemini', name: 'Fake Gemini' },
      { modelId: 'fake-gemini-flash', name: 'Fake Gemini Flash' },
    ],
    modes: [
      { id: 'default', name: 'Default' },
      { id: 'accept-edits', name: 'Accept edits' },
      { id: 'auto', name: 'Auto' },
    ],
  },
  grok: {
    models: [
      { modelId: 'fake-grok', name: 'Fake Grok' },
      { modelId: 'fake-grok-fast', name: 'Fake Grok Fast' },
    ],
    modes: [
      { id: 'default', name: 'Agent' },
      { id: 'plan', name: 'Plan' },
      { id: 'ask', name: 'Ask' },
    ],
  },
};

async function acp(flavor: 'agy' | 'grok') {
  const { models, modes } = ACP[flavor];
  let session = `fake-${flavor}-${process.pid}`;
  let model = models[0].modelId;
  let serverId = 0;
  let cancelled = false;
  const update = (body: Record<string, unknown>) =>
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: session, update: body } });
  const opened = () => ({
    sessionId: session,
    models: { currentModelId: model, availableModels: models },
    modes: { currentModeId: 'default', availableModes: modes },
  });
  async function run(promptId: unknown, text: string) {
    interrupted = false;
    cancelled = false;
    update({ sessionUpdate: 'usage_update', used: nextContext(text), size: CONTEXT_WINDOW });
    const chunk = async (kind: string, body: string) => {
      for (const piece of body.match(/.{1,12}/gs) ?? []) {
        update({ sessionUpdate: kind, content: { type: 'text', text: piece } });
        await sleep(15);
      }
    };
    const steps = script(text);
    if (taskStep(text)) steps.push({ kind: 'say', text: await taskTurn(text) });
    let refused = false;
    for (const step of steps) {
      if (interrupted) break;
      switch (step.kind) {
        case 'think':
          await chunk('agent_thought_chunk', step.text);
          break;
        case 'say':
          await chunk('agent_message_chunk', step.text);
          break;
        case 'tool': {
          const toolCallId = id('tool-');
          update({ sessionUpdate: 'tool_call', toolCallId, title: `Run ${step.command}`, kind: 'execute', status: 'pending', rawInput: { command: step.command } });
          let allowed = true;
          if (step.ask) {
            const requestId = `perm-${++serverId}`;
            send({ jsonrpc: '2.0', id: requestId, method: 'session/request_permission', params: { sessionId: session, toolCall: { toolCallId, title: `Run ${step.command}` }, options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'always', name: 'Always allow', kind: 'allow_always' }, { optionId: 'reject', name: 'Reject', kind: 'reject_once' }] } });
            const reply = (await ask(requestId)) as { outcome?: { outcome: string; optionId?: string } } | undefined;
            allowed = reply?.outcome?.outcome === 'selected' && reply.outcome.optionId !== 'reject';
          }
          if (interrupted) break;
          update({ sessionUpdate: 'tool_call_update', toolCallId, status: allowed ? 'completed' : 'failed', content: [{ type: 'content', content: { type: 'text', text: allowed ? step.output : 'Rejected.' } }] });
          if (!allowed) {
            await chunk('agent_message_chunk', 'Okay, I won’t.');
            return finish(promptId);
          }
          break;
        }
        case 'edit': {
          const toolCallId = id('tool-');
          update({ sessionUpdate: 'tool_call', toolCallId, title: 'Edit hello.txt', kind: 'edit', status: 'completed', locations: [{ path: step.path }], content: [{ type: 'diff', path: step.path, oldText: step.before, newText: step.after }] });
          break;
        }
        case 'plan':
          update({ sessionUpdate: 'plan', entries: step.entries.map((e) => ({ content: e.content, status: e.status, priority: 'medium' })) });
          break;
        case 'question':
          await chunk('agent_message_chunk', `${step.question} ${step.options.join(' or ')}?`);
          break;
        case 'wait':
          await waitInterrupt();
          break;
        case 'fail':
          refused = true;
          break;
      }
      if (refused) break;
    }
    finish(promptId, refused);
  }
  function finish(promptId: unknown, refused = false) {
    const stopReason = cancelled || interrupted ? 'cancelled' : refused ? 'refusal' : 'end_turn';
    send({ jsonrpc: '2.0', id: promptId, result: { stopReason, usage: { inputTokens: 1200, outputTokens: 340, cachedReadTokens: 800 } } });
  }
  for await (const line of createInterface({ input: process.stdin })) {
    const message = JSON.parse(line);
    if (message.method === undefined) {
      answers.get(String(message.id))?.(message.result);
      answers.delete(String(message.id));
      continue;
    }
    const reply = (result: unknown) => send({ jsonrpc: '2.0', id: message.id, result });
    const params = message.params ?? {};
    switch (message.method) {
      case 'initialize':
        // As each CLI advertises them: Grok lists no additionalDirectories.
        reply({
          protocolVersion: 1,
          agentCapabilities: {
            loadSession: true,
            sessionCapabilities: flavor === 'agy' ? { resume: {}, additionalDirectories: {} } : { list: {}, resume: {}, close: {} },
          },
        });
        break;
      case 'session/new':
        log({ session: params });
        reply(opened());
        update({ sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'review', description: 'Review the changes' }] });
        break;
      case 'session/resume':
      case 'session/load':
        log({ resume: params });
        session = params.sessionId;
        reply(opened());
        break;
      case 'session/set_model':
        if (!models.some((m) => m.modelId === params.modelId)) {
          send({ jsonrpc: '2.0', id: message.id, error: { code: -32602, message: 'Unknown model ID' } });
        } else {
          model = params.modelId;
          reply({});
        }
        break;
      case 'session/set_mode':
      case 'session/set_config_option':
        log({ [message.method]: params });
        reply({});
        break;
      case 'session/prompt': {
        const text = (params.prompt ?? []).filter((p: { type: string }) => p.type === 'text').map((p: { text: string }) => p.text).join('');
        log({ prompt: text });
        void run(message.id, text);
        break;
      }
      case 'session/cancel':
        cancelled = true;
        interrupt();
        break;
      default:
        if (message.id !== undefined) send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'Method not found' } });
    }
  }
}

process.on('SIGTERM', () => process.exit(0));
const run: Record<Agent, () => Promise<void>> = { claude, codex, agy: () => acp('agy'), grok: () => acp('grok') };
await run[agent]();
