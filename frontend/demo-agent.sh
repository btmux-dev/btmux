#!/bin/bash
# A scripted coding agent for docs-demos.ts.
#
#   exec -a <claude|codex|agy> /bin/bash demo-agent.sh <name>
#
# argv[0] makes btmux detect it as that agent; it reports its state through
# the pane's hook endpoint, like the real agents' hooks. BTMUX_DEMO picks the
# script (agents, latex, or tasks), and it marks its progress as files in
# BTMUX_DEMO_SYNC for the recorder to wait on. In the tasks demo, btmux starts
# it for a task step with the step's prompt as its last argument: it does what
# the step asks, committing for real, and ends with `btmux task report`.
set -u
name="$1"
shift

bold=$'\e[1m'
dim=$'\e[2m'
green=$'\e[32m'
yellow=$'\e[33m'
blue=$'\e[34m'
magenta=$'\e[35m'
reset=$'\e[0m'

pause() { sleep "$1"; }

hook() {
    curl --silent --output /dev/null --max-time 2 \
        --header "Authorization: Bearer $BTMUX_AUTH_TOKEN" \
        --header "Content-Type: application/json" \
        --header "X-Btmux-Agent-Pid: $$" \
        --data "$1" "$BTMUX_API_URL/api/panes/$BTMUX_PANE_ID/notify"
}

mark() { [[ -n "${BTMUX_DEMO_SYNC:-}" ]] && touch "$BTMUX_DEMO_SYNC/$name-$1"; }

# Lines, then a pause.
say() {
    local delay="$1"
    shift
    printf '%s\n' "$@"
    pause "$delay"
}

step() { say "${2:-1}" "${blue}●${reset} $1"; }

prompt() { printf '\n%s>%s ' "$bold" "$reset"; }

permission() {
    printf '\n  %sAllow %s: %s?%s (y/n) ' "$yellow" "$1" "$2" "$reset"
    hook "{\"hook_event_name\":\"PermissionRequest\",\"tool_name\":\"$1\",\"tool_input\":{\"command\":\"$2\"}}"
    mark blocked
    local key=""
    while [[ "$key" != y ]]; do read -rsn1 key; done
    printf 'y\n\n'
    hook '{"hook_event_name":"PostToolUse"}'
}

done_turn() {
    hook "{\"hook_event_name\":\"Stop\",\"last_assistant_message\":\"$1\"}"
    mark done
}

case "$name" in
claude) color="$magenta" ;;
codex) color="$green" ;;
*) color="$blue" ;;
esac
# A task step's screen is the agent's, as a real agent's would be.
[[ "${BTMUX_DEMO:-}" == tasks && $# -gt 0 ]] && printf '\e[H\e[2J\e[3J'
printf '%s%s%s %s(btmux demo agent)%s\n' "$bold$color" "$name" "$reset" "$dim" "$reset"
printf '%s~%s%s\n' "$dim" "${PWD#"$HOME"}" "$reset"
hook '{"hook_event_name":"SessionStart"}'

# A task step: the prompt names the role, the step, and the task.
if [[ "${BTMUX_DEMO:-}" == tasks && $# -gt 0 ]]; then
    task_prompt="${*: -1}"
    task_step=$(sed -n 's/.*btmux task report [a-z]* --step \([0-9][0-9]*\).*/\1/p' <<<"$task_prompt" | head -n 1)
    task_id=$(sed -n 's/.*btmux task \([0-9][0-9]*\).*/\1/p' <<<"$task_prompt" | head -n 1)
    printf '\n%s>%s %s\n\n' "$bold" "$reset" "$(head -n 1 <<<"$task_prompt")"
    hook '{"hook_event_name":"UserPromptSubmit"}'
    pause 1

    # Marked first: btmux may close the pane once it has the report.
    report() {
        step "Bash btmux task report $1 --step $task_step" 0.5
        mark "step-$task_step"
        "${BTMUX_BIN:-btmux}" task report "$1" --step "$task_step" "$2" >/dev/null
        hook "{\"hook_event_name\":\"Stop\",\"last_assistant_message\":\"$3\"}"
    }

    # Runs the tests, printing their counts.
    run_tests() {
        step "$1 bun test" 0.3
        local out
        out=$(PORT=0 bun test 2>&1)
        local pass fail
        pass=$(sed -n 's/^ *\([0-9][0-9]*\) pass$/\1/p' <<<"$out")
        fail=$(sed -n 's/^ *\([0-9][0-9]*\) fail$/\1/p' <<<"$out")
        if [[ -n "$pass" ]]; then
            say 0.8 "  ${dim}$pass pass, ${fail:-0} fail${reset}"
        else
            say 0.8 "  ${dim}$(tail -n 1 <<<"$out")${reset}"
        fi
    }

    # An edit's step, with the lines it changed.
    edited() {
        local added removed
        read -r added removed _ < <(git diff --numstat HEAD -- "$2")
        local text="$1 $2 ${green}+${added:-0}${reset}"
        [[ "${removed:-0}" != 0 ]] && text+=" ${dim}-$removed${reset}"
        step "$text" "$3"
    }

    commit() {
        git add -A
        git commit -qm "$1"
        step "Bash git commit -m \"$1\"" 0.8
    }

    case "$task_prompt" in
    *"You are the planner"*)
        step "Read src/routes/orders.ts" 1
        step "Read src/server.ts" 0.8
        step "Read tests/server.test.ts" 0.8
        step "Search \"orders\" in src" 1.2
        say 0.4 "" "${bold}Plan${reset}"
        say 0.5 "  1. GET /orders lists orders, oldest first, from the order store."
        say 0.5 "  2. ?limit= sets the page size: 20 by default, at most 100."
        say 0.5 "  3. ?cursor= starts after that order's id; the reply's next_cursor"
        say 0.5 "     names the last one, null on the last page."
        say 1 "  4. Test the first, a middle, and the last page in tests/orders.test.ts." ""
        report done "1. GET /orders lists orders, oldest first.
2. ?limit= sets the page size: 20 by default, at most 100.
3. ?cursor= starts after that order's id; next_cursor names the last one, null on the last page.
4. Test the first, a middle, and the last page in tests/orders.test.ts." "Planned GET /orders pagination."
        ;;
    *"You are the implementer"*)
        git branch -m "$task_id-paginate-orders"
        step "Bash git branch -m $task_id-paginate-orders" 0.8
        step "Read src/routes/orders.ts" 1
        step "Read tests/server.test.ts" 1
        question="Should ?limit= above 100 be capped at 100, or rejected with a 400?"
        say 0.3 "" "  ${yellow}?${reset} ${bold}$question${reset}" ""
        printf '%s>%s ' "$bold" "$reset"
        asked="\"tool_name\":\"AskUserQuestion\",\"tool_input\":{\"description\":\"$question\"}"
        hook "{\"hook_event_name\":\"PermissionRequest\",$asked}"
        read -r _
        # Naming the question, which ends the block.
        hook "{\"hook_event_name\":\"PostToolUse\",$asked}"
        echo
        cat >src/routes/orders.ts <<'TS'
type Order = { id: string; [field: string]: unknown };

const store: Order[] = [];
const MAX_LIMIT = 100;

/** A page of orders, oldest first, after the `cursor` order's id. */
export function page(cursor: string | null, limit: number) {
  const start = cursor ? store.findIndex((order) => order.id === cursor) + 1 : 0;
  const items = store.slice(start, start + Math.min(limit, MAX_LIMIT));
  const last = start + items.length >= store.length;
  return { items, next_cursor: last ? null : (items.at(-1)?.id ?? null) };
}

export const orders = {
  pattern: /^\/orders$/,
  handler: async (request: Request) => {
    if (request.method === 'GET') {
      const params = new URL(request.url).searchParams;
      return Response.json(page(params.get('cursor'), Number(params.get('limit') ?? 20)));
    }
    const order = { id: crypto.randomUUID(), ...(await request.json()) };
    store.push(order);
    return Response.json(order, { status: 201 });
  },
};
TS
        edited Edit src/routes/orders.ts 1.5
        cat >tests/orders.test.ts <<'TS'
import { expect, test } from 'bun:test';
import { handle } from '../src/server';

const get = async (query: string) => (await handle(new Request(`http://x/orders${query}`))).json();

test('pages through orders', async () => {
  for (let i = 0; i < 45; i++)
    await handle(new Request('http://x/orders', { method: 'POST', body: JSON.stringify({ i }) }));
  const first = await get('');
  expect(first.items).toHaveLength(20);
  const last = await get(`?cursor=${first.next_cursor}&limit=100`);
  expect(last.items).toHaveLength(25);
  expect(last.next_cursor).toBeNull();
});
TS
        edited Write tests/orders.test.ts 1.2
        run_tests Bash
        commit "Paginate GET /orders"
        say 1 "" "${bold}GET /orders${reset} now pages with ${bold}?limit=${reset} (capped at 100) and ${bold}?cursor=${reset}." ""
        report done "Paginates GET /orders: ?limit= sets the page size (20 by default, capped at 100, as asked), and ?cursor= continues after an order's id. Replies carry next_cursor, null on the last page. Tests cover the first and last pages." "Paginated GET /orders."
        ;;
    *"You are the reviewer"*)
        step "Ran git diff main...HEAD" 1.2
        step "Explored src/routes/orders.ts" 1.5
        step "Explored tests/orders.test.ts" 1.2
        say 1 "" "  ${yellow}Finding:${reset} ?limit=0 or a negative limit returns an empty page" \
            "  whose next_cursor never moves on." ""
        sed -i.bak 's/Math.min(limit, MAX_LIMIT)/Math.max(1, Math.min(limit, MAX_LIMIT) || 20)/' src/routes/orders.ts
        rm -f src/routes/orders.ts.bak
        edited Edited src/routes/orders.ts 1
        cat >>tests/orders.test.ts <<'TS'

test('keeps page sizes of at least 1', async () => {
  expect((await get('?limit=0')).items).toHaveLength(20);
  expect((await get('?limit=-5')).items).toHaveLength(1);
});
TS
        edited Edited tests/orders.test.ts 1
        run_tests Ran
        commit "Keep page sizes of at least 1"
        say 1 "" "Fixed the one problem I found; the rest reads well." ""
        report done "Found and fixed: ?limit=0 or a negative limit gave an empty page whose cursor never moved on; page sizes are now at least 1, with a test. Checked the cursor handling, the last page, and the tests." "Reviewed and fixed the page size."
        ;;
    *)
        report done "Done." "Done."
        ;;
    esac
    while :; do
        prompt
        read -r _ || exit 0
    done
fi

prompt
read -r _
hook '{"hook_event_name":"UserPromptSubmit"}'
echo

case "${BTMUX_DEMO:-agents}:$name" in
agents:claude)
    step "Read src/routes/orders.ts" 1.2
    step "Read src/server.ts" 1
    step "Edit src/routes/orders.ts ${green}+38${reset} ${dim}-4${reset}" 1.5
    step "Write tests/orders.test.ts ${green}+27${reset}" 1.2
    permission Bash "bun test orders"
    step "Bash bun test orders" 2
    say 1 "  ${dim}4 pass, 0 fail${reset}" ""
    say 0 "${bold}GET /orders${reset} now takes ${bold}?cursor=${reset} and ${bold}?limit=${reset} and returns a next cursor."
    done_turn "Paginated GET /orders with a cursor; all 4 order tests pass."
    ;;
agents:codex)
    step "Explored tests/server.test.ts" 2
    step "Ran bun test --rerun-each 50" 3
    say 2 "  ${dim}3 of 50 runs failed: address in use${reset}"
    step "Explored src/server.ts" 2
    say 0 "" "The tests share port 3000 with a server another test starts. Passing" \
        "PORT=0 picks a free port, so the runs no longer collide."
    done_turn "The tests race for port 3000; PORT=0 makes them pick free ports."
    ;;
agents:agy)
    step "List src/routes" 2
    step "Read src/routes/*.ts" 4
    step "Search \"pattern\"" 4
    step "Read src/server.ts" 5
    say 0 "Each route is a pattern and a handler; handle() tries them in order."
    done_turn "Each route is a pattern and a handler; handle() tries them in order."
    ;;
latex:*)
    step "Thinking" 1.5
    say 0.6 "Square the integral and switch to polar coordinates. Let"
    say 0.6 "[" "I = \int_{-\infty}^{\infty} e^{-x^2}\,dx" "]"
    say 0.6 "Then"
    say 0.6 "[" "I^2 = \int_{-\infty}^{\infty}\int_{-\infty}^{\infty} e^{-(x^2+y^2)}\,dx\,dy" "]"
    say 0.6 "With \(x = r\cos\theta\), \(y = r\sin\theta\) and \(dx\,dy = r\,dr\,d\theta\):"
    say 0.6 "[" "I^2 = \int_0^{2\pi}\int_0^{\infty} e^{-r^2}\,r\,dr\,d\theta = 2\pi \cdot \frac{1}{2} = \pi" "]"
    say 0.6 "Since \(I > 0\),"
    say 0 "[" "\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}" "]"
    done_turn "The Gaussian integral is the square root of pi."
    ;;
esac

while :; do
    prompt
    read -r _ || exit 0
done
