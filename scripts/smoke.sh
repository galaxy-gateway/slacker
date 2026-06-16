#!/usr/bin/env bash
# End-to-end smoke test: boot the daemon on a temp DB, push frames over WebSocket,
# assert ingest + alert + MCP read paths. Requires node (built-in WebSocket) and sqlite3.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SERVER="$ROOT/server"
DB="$(mktemp -t slacker-smoke.XXXXXX.db)"
CTRL="$(mktemp -u -t slacker-smoke-ctrl.XXXXXX.sock)"  # isolate the control socket from a real daemon
ADDR="127.0.0.1:8799"
DAEMON="$SERVER/target/debug/slacker-daemon"
MCP="$SERVER/target/debug/slacker-mcp"
# Auth (#93): pin a token for the run. The daemon uses it (env override), the WS clients send it in
# hello, and the MCP control calls read it (inherited env). A wrong/missing token must be rejected.
export SLACKER_TOKEN="smoke-test-token-$$"

[ -x "$DAEMON" ] || { echo "build first: make build"; exit 1; }
command -v node >/dev/null    || { echo "node required"; exit 1; }
command -v sqlite3 >/dev/null || { echo "sqlite3 required"; exit 1; }

rm -f "$DB" "$DB-wal" "$DB-shm" 2>/dev/null || true
SLACKER_DB="$DB" SLACKER_WS_ADDR="$ADDR" SLACKER_CONTROL="$CTRL" "$DAEMON" >/tmp/slacker-smoke.log 2>&1 &
DPID=$!
trap 'kill $DPID 2>/dev/null || true; rm -f "$DB" "$DB-wal" "$DB-shm" "$CTRL"' EXIT
# Wait until the daemon actually listens — startup (DB open + migrations) can exceed a fixed
# sleep, and a too-early client connect is refused and fails the whole run.
PORT="${ADDR##*:}"
for _ in $(seq 1 40); do
  if (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null; then exec 3>&- 3<&-; break; fi
  sleep 0.25
done

node - "$ADDR" <<'JS'
const addr = process.argv[2];
const ws = new WebSocket(`ws://${addr}`);
const send = (type, data) => ws.send(JSON.stringify({ type, data }));
ws.onopen = async () => {
  send('hello', { workspace: 'acme.slack.com', user: 'cody', token: process.env.SLACKER_TOKEN });
  send('set_rules', { rules: [{ kind: 'keyword', pattern: 'deploy', enabled: 1 }] });
  await new Promise(r => setTimeout(r, 150));
  send('message', { channel_id: 'C123', channel_name: 'general', ts: '1717600000.001', user: 'alice', text: 'hello world', reactions: [{ emoji: 'wave', count: 2 }] });
  send('message', { channel_id: 'C123', channel_name: 'general', ts: '1717600001.002', user: 'bob', text: 'we should deploy now', reactions: [] });
  send('thread', { channel_id: 'C123', channel_name: 'general', thread_ts: '1717600001.002', replies: [{ ts: '1717600002.003', user: 'carol', text: 'deploy approved', reactions: [] }] });
  // Threads-page frame: source marks it as scraped from the aggregated Threads view, which the
  // daemon must auto-subscribe (the page only shows followed threads).
  send('thread', { channel_id: 'C123', channel_name: 'general', thread_ts: '1717600010.004', source: 'threads_page', replies: [{ ts: '1717600010.004', user: 'dave', text: 'root msg', reactions: [] }, { ts: '1717600011.005', user: 'erin', text: 'a reply', reactions: [] }] });
};
let alerts = 0;
ws.onerror = e => console.error('WS ERROR:', (e && e.message) || e.type);
ws.onclose = e => console.error('WS CLOSE:', e.code, e.reason || '');
ws.onmessage = e => { const m = JSON.parse(e.data); if (m.type === 'alert') { alerts++; console.log('ALERT:', m.data.summary); } };
setTimeout(() => { console.log('alerts:', alerts); ws.close(); process.exit(alerts >= 2 ? 0 : 1); }, 1200);
JS

sleep 0.3
echo "--- db counts ---"
sqlite3 "$DB" "select 'messages',count(*) from messages; select 'alerts',count(*) from alerts;"

MSGS=$(sqlite3 "$DB" "select count(*) from messages;")
ALERTS=$(sqlite3 "$DB" "select count(*) from alerts;")
[ "$MSGS" -ge 3 ] || { echo "FAIL: expected >=3 messages, got $MSGS"; exit 1; }
[ "$ALERTS" -ge 2 ] || { echo "FAIL: expected >=2 alerts, got $ALERTS"; exit 1; }

SUBSCRIBED=$(sqlite3 "$DB" "select subscribed from threads where channel_id='C123' and root_ts='1717600010.004';")
[ "$SUBSCRIBED" = "1" ] || { echo "FAIL: threads_page frame not auto-subscribed (got '$SUBSCRIBED')"; exit 1; }

echo "--- auth: tokenless WS rejected (#93) ---"
# A connection whose hello carries a bad token must be closed (4001) and ingest nothing.
node - "$ADDR" <<'JS'
const addr = process.argv[2];
const ws = new WebSocket(`ws://${addr}`);
let code = 0;
ws.onopen = () => {
  ws.send(JSON.stringify({ type: 'hello', data: { workspace: 'x', token: 'WRONG-TOKEN' } }));
  ws.send(JSON.stringify({ type: 'message', data: { channel_id: 'C999', ts: '1.0', user: 'mallory', text: 'injected', reactions: [] } }));
};
ws.onclose = (e) => { code = e.code; console.log('closed code=' + e.code); process.exit(code === 4001 ? 0 : 1); };
setTimeout(() => { console.error('FAIL: bad-token connection was not closed'); process.exit(1); }, 2000);
JS
INJECTED=$(sqlite3 "$DB" "select count(*) from messages where channel_id='C999';")
[ "$INJECTED" = "0" ] || { echo "FAIL: tokenless client ingested $INJECTED message(s)"; exit 1; }
echo "tokenless WS rejected, nothing ingested"

echo "--- mcp read ---"
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_messages","arguments":{"query":"deploy"}}}' \
  | SLACKER_DB="$DB" "$MCP" 2>/dev/null \
  | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const r=JSON.parse(s);const env=r.result.structuredContent;const n=env&&env.count;if(!(n>=2)){console.error("FAIL: mcp search returned",JSON.stringify(env));process.exit(1)}console.log("mcp search_messages(deploy):",n,"hits, next_cursor="+env.next_cursor)})'

echo "--- triage round-trip (#83) ---"
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"triage_message","arguments":{"channel":"C123","ts":"1717600001.002","status":"handled","reason":"smoke"}}}' \
  | SLACKER_DB="$DB" SLACKER_CONTROL="$CTRL" SLACKER_AGENT_NAME=smoke-agent "$MCP" 2>/dev/null >/dev/null
TR=$(sqlite3 "$DB" "select status||'/'||reason from message_triage where channel_id='C123' and ts='1717600001.002';")
[ "$TR" = "handled/smoke" ] || { echo "FAIL: triage expected handled/smoke, got '$TR'"; exit 1; }
echo "triage round-trip: $TR"

echo "--- decision log auto-insert (#84) ---"
DEC=$(sqlite3 "$DB" "select action from agent_decisions where channel_id='C123' and ts='1717600001.002';")
[ "$DEC" = "triaged_handled" ] || { echo "FAIL: expected decision triaged_handled, got '$DEC'"; exit 1; }
DLN=$(printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_decisions","arguments":{"channel":"C123","ts":"1717600001.002"}}}' \
  | SLACKER_DB="$DB" SLACKER_CONTROL="$CTRL" "$MCP" 2>/dev/null \
  | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const r=JSON.parse(s).result.structuredContent;console.log(r.decisions.length)})')
[ "$DLN" = "1" ] || { echo "FAIL: list_decisions expected 1, got '$DLN'"; exit 1; }
echo "decision logged + list_decisions: $DEC ($DLN row)"

echo "--- attribution (#88) ---"
WHO=$(sqlite3 "$DB" "select decided_by from message_triage where channel_id='C123' and ts='1717600001.002';")
[ "$WHO" = "smoke-agent" ] || { echo "FAIL: decided_by expected smoke-agent, got '$WHO'"; exit 1; }
DA=$(sqlite3 "$DB" "select agent from data_actions where action='triage' and target='1717600001.002';")
[ "$DA" = "smoke-agent" ] || { echo "FAIL: data_actions.agent expected smoke-agent, got '$DA'"; exit 1; }
SID=$(sqlite3 "$DB" "select session_id from data_actions where action='triage' and target='1717600001.002';")
case "$SID" in mcp-*) ;; *) echo "FAIL: data_actions.session_id expected mcp-*, got '$SID'"; exit 1;; esac
echo "attributed: decided_by=$WHO data_actions agent=$DA session=$SID"

echo "--- triage hides from default reads (#85) ---"
hist_count() { # $1 = extra args json fragment
  printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"get_channel_history\",\"arguments\":{\"channel\":\"C123\"$1}}}" \
    | SLACKER_DB="$DB" SLACKER_CONTROL="$CTRL" "$MCP" 2>/dev/null \
    | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{console.log(JSON.parse(s).result.structuredContent.count)})'
}
H_DEF=$(hist_count "")
H_ALL=$(hist_count ',"include_triaged":true')
[ "$H_ALL" -gt "$H_DEF" ] || { echo "FAIL: include_triaged ($H_ALL) should exceed default ($H_DEF) after triaging one message"; exit 1; }
echo "channel_history default=$H_DEF include_triaged=$H_ALL"

echo "--- approval queue (#89) ---"
# One node process plays both human (WS popup frames) and extension (answers relayed commands):
# 1. set mode=queue; MCP send_message parks as queued (nothing relayed).
# 2. resolve_queued approve=true → daemon re-gates + relays; the fake extension acks; status sent.
# 3. second queued write rejected → never relayed, status rejected.
node - "$ADDR" "$MCP" "$DB" "$CTRL" <<'JS'
const [addr, MCP, DB, CTRL] = process.argv.slice(2);
const { execFileSync } = require('child_process');
const ws = new WebSocket(`ws://${addr}`);
const send = (type, data) => ws.send(JSON.stringify(data === undefined ? { type } : { type, data }));
const fail = (msg) => { console.error('FAIL:', msg); process.exit(1); };
const mcpWrite = (text) => {
  const req = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call',
    params: { name: 'send_message', arguments: { channel: 'C123', text } } });
  const out = execFileSync(MCP, [], {
    input: req + '\n',
    env: { ...process.env, SLACKER_DB: DB, SLACKER_CONTROL: CTRL, SLACKER_AGENT_NAME: 'smoke-agent' },
  }).toString();
  return JSON.parse(out.split('\n').find(l => l.trim())).result.structuredContent;
};
let relayed = [];
let phase = 'queue';
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.type === 'command') {
    relayed.push(m.data.action);
    send('command_result', { id: m.data.id, ok: true, data: { sent: true } });
  }
};
ws.onopen = async () => {
  send('hello', { workspace: 'acme.slack.com', user: 'cody', protocol_version: 8, token: process.env.SLACKER_TOKEN });
  send('set_write_config', { enabled: true, dry_run: false, mode: 'queue', allowlist: [], block_broadcast: true, rate_per_min: 10 });
  await new Promise(r => setTimeout(r, 300));

  const q1 = mcpWrite('queued then approved');
  if (!q1.queued || !q1.id) fail('expected queued result, got ' + JSON.stringify(q1));
  if (relayed.length) fail('queued write reached the extension before approval');
  console.log('queued id=' + q1.id + ', nothing relayed');

  send('resolve_queued', { id: q1.id, approve: true });
  await new Promise(r => setTimeout(r, 800));
  if (relayed.join() !== 'send_message') fail('approve should relay exactly one send_message, got [' + relayed + ']');
  console.log('approved -> relayed send_message');

  const q2 = mcpWrite('queued then rejected');
  if (!q2.queued) fail('second write should queue');
  send('resolve_queued', { id: q2.id, approve: false, reason: 'not now' });
  await new Promise(r => setTimeout(r, 500));
  if (relayed.length !== 1) fail('reject must not relay anything');
  console.log('rejected -> nothing relayed');
  process.exit(0);
};
setTimeout(() => fail('approval queue scenario timed out'), 8000);
JS

QSTATES=$(sqlite3 "$DB" "select status from outbound_actions where action='send_message' and status in ('sent','rejected') order by id;")
[ "$QSTATES" = "sent
rejected" ] || { echo "FAIL: expected statuses sent+rejected, got '$QSTATES'"; exit 1; }
QAGENT=$(sqlite3 "$DB" "select agent from outbound_actions where status='rejected';")
[ "$QAGENT" = "smoke-agent" ] || { echo "FAIL: queued row not attributed, got '$QAGENT'"; exit 1; }
echo "queue lifecycle: queued -> approved/sent + rejected, attributed to $QAGENT"

echo "PASS"
