# Security Audit — slacker (2026-06-19)

**Scope:** `server/` (Rust: `slacker-daemon`, `slacker-mcp`) and `extension/` (Chrome MV3). ~11.4k LOC.
**Method:** fan-out audit across 11 security dimensions (62 raw findings) → 2-lens adversarial
verification per finding (correctness + exploitability skeptics) → 16 survived, 46 refuted.
**Trust model:** daemon bound to `127.0.0.1`; single local user, single machine; 32-byte shared
token gates the WS and the Unix control socket; **Slack message content is attacker-controllable**;
the agent is **semi-trusted** and meant to be contained by a default-deny write gate.

> Severity note: severities below are re-derived from the two independent verifier votes on each
> finding (the orchestration script had a severity-aggregation bug that mislabeled everything
> "critical"; that field is ignored here). Where the two reviewers diverged, both opinions are
> noted.

## 1. Executive summary

The core architecture is sound: loopback-only binding, token-authed WS + control socket, a
default-deny write gate (`safety::evaluate`), an append-only audit log, shadow-DOM-isolated in-page
UI, and a read-only MCP surface. Token file, main DB, and `control.sock` are correctly `0600`. All
genuinely attacker-controllable data (scraped Slack text) is rendered via `textContent`, so the
hostile path is not an XSS sink.

No remote or unauthenticated-RCE class issues were found. The real issues are **governance/containment
gaps** reachable by a same-user process (or by normal automated operation), not by a remote attacker.

**Two headline items (both confirmed real by both reviewers):**

1. **Write gate is authoritative by convention, not by protocol (HIGH).** The control-socket handler
   has a generic relay fallback that forwards arbitrary action strings — including the four write
   actions — straight to the extension, bypassing `safety::evaluate`, broadcast block, allowlist,
   rate limit, **and** the audit log. Caller-supplied `skip_confirm` is honored on that path,
   removing the human checkpoint too. The `CLAUDE.md` guarantee "the gate is authoritative in the
   daemon; MCP cannot bypass it" holds only for the stock MCP tool wrappers — not the protocol.
   *Caveat:* reachable only by a process holding the `0600` control token (same-user), and **not**
   through the fixed MCP tool vocabulary. So this is a same-user defense-in-depth / audit-integrity
   break, not a remote bypass — but it contradicts a documented invariant.

2. **Writes have no live target verification (HIGH).** The extension types into whatever channel/
   thread the live Slack tab currently shows; the intended channel is used only for the policy gate
   and the (skippable) confirm label, never compared to the open channel. With the rotator moving the
   tab and `skip_confirm` in auto mode, confidential content can be silently delivered to the wrong
   channel/DM. **No attacker required** — this misfires in normal autonomous operation. The scrape
   path already has the exact guard (`parseChannelId() !== channel_id` throws); the write paths omit it.

**Plus one notable confidentiality gap (MEDIUM, both reviewers agree, verified live):** the SQLite
`-wal`/`-shm` sidecars and the downloaded-`files/` dir are world-readable — a reviewer extracted real
cleartext Slack message bodies from `slacker.db-wal` with `strings`. The careful `0600` on the main
DB is defeated. Trivial fix: `0700` the data directory.

**Corrected severity counts (16 confirmed):**

| Severity | Count | Findings |
|----------|-------|----------|
| High     | 2     | F1 (write-gate bypass cluster), F4 (wrong-channel send) |
| Medium   | 3     | F2 (skip_confirm unsanitized), F5 (auto-mode confirm bypass), F8 (WAL/files perms) |
| Low      | 10    | F3, F6, F7, F9, F10, F11, F12, F13, F14, F15 |
| Info     | 1     | F16 (debug-log message bodies) |

46 candidate findings were refuted during adversarial verification.

## 2. Findings

### HIGH

**F1 — Write-safety gate bypassable via control-socket generic relay** (cluster: gate + `skip_confirm` + audit)
`server/src/bin/daemon.rs:1362-1363` (`_ => st.dispatch_command(&action, args)`), `extension/src/content/actions.js` HANDLERS + `confirmAction`.
The catch-all relay forwards any unrecognized action string verbatim. `send_message`/`reply_in_thread`/
`add_reaction`/`mark_read` are live extension handlers, so a control client sending the raw action
(instead of wrapping as `write`) reaches the DOM write with **no** `safety::evaluate`, no audit row,
and — with caller-supplied `skip_confirm:true` — no in-page confirm. Verifiers: real (high) / real (low).
Low-dissent rationale: only reachable by a same-user holder of the `0600` control token, and the
stock MCP tools all wrap as `write`, so prompt injection can't reach it. Still nullifies #22 against a
compromised-agent / out-of-band caller with no trace. **Fix:** reject the write-action set on the
generic arm (force through `execute_write`); strip caller `skip_confirm` at the control boundary.

**F4 — `send_message`/`reply_in_thread` never verify the live tab shows the target channel**
`extension/src/content/actions.js:65-79, 124-135`.
`sendMessage` submits into `document.querySelector(S.composeBox)` — whatever channel is on screen.
`replyInThread` posts into any already-open thread pane without checking it belongs to the target.
`execute_write` relays without navigating. The gate validates the *intended* channel's allowlist; the
DOM target is never asserted. With `orderedSlackTabs` preferring the background rotator tab and
`skip_confirm` set in auto mode, a reply for `#incidents` can land in a DM. Verifiers: real (high) /
real (medium). **Fix:** assert `T.parseChannelId() === target` (and pane channel/thread match) before
typing — mirror the scrape guard at `actions.js:249`; better, navigate-then-reverify in `execute_write`.

### MEDIUM

**F2 — Caller-controlled `skip_confirm` not sanitized on the relay path**
`daemon.rs:1010-1013` (gated path overwrites it) vs `:1362-1363` (generic path forwards as-is).
Parasitic on F1: the daemon never strips an inbound `skip_confirm`, so the raw-relay path lets the
caller suppress the human confirm. Verifiers: real (medium) / real (low). **Fix:** delete
`skip_confirm` from inbound args at the boundary; only `execute_write` may set it.

**F5 — Server `skip_confirm` removes the only target sanity check in auto mode**
`extension/src/content/actions.js:17-34, 329`; `daemon.rs:1010-1012, 1124`.
In auto mode the in-page confirm (the one place a human would notice the wrong channel) is skipped,
and the confirm text only shows the *intended* label `send to #${a.channel}` — it can't catch a
mismatch even when shown. Compounds F4. Verifiers: real (medium) / not-real (low, "auto mode is opt-in,
off by default"). **Fix:** confirm must display the *actual* open channel and compare; keep a
non-skippable target-equality assertion independent of `skip_confirm`.

**F8 — SQLite WAL/SHM sidecars and `files/` dir are world-readable (cleartext Slack data)**
`daemon.rs:1281-1282` (only token + main DB get `enforce_owner_only`), `db.rs:74-86`, `lib.rs:32-40`,
`daemon.rs:244-247` (`download_file`).
WAL mode recreates `slacker.db-wal`/`-shm` under the process umask (`0644`); they hold un-checkpointed
messages in cleartext. Downloaded attachments under `files/<channel>/` likewise `0644`. Confirmed live:
`-rw-r--r-- slacker.db-wal (4.1MB)`, message bodies extracted via `strings`. Defeats the deliberate
`0600` on the main DB. Both verifiers: real (medium for WAL; low for files). **Fix:** create the data
root `0700` at startup (covers DB, WAL, SHM, token, sock, files in one shot); also chmod the sidecars
and downloaded files after write.

### LOW

- **F3 — Audit log missed on the F1 bypass path** (`daemon.rs` `dispatch_command` writes no
  `outbound_actions` row). Latent: a future write-capable action added to the generic relay silently
  loses auditing. Fix folds into F1.
- **F6 — WS pre-auth loop has no read timeout / frame-count cap / size limit** (`daemon.rs:1474-1517`;
  `accept_async` with default 64 MiB max message). Local pre-auth DoS; out of the single-user model.
  Fix: `WebSocketConfig` with small `max_message_size`, handshake timeout, break on malformed frame.
- **F7 — `cancel_queued` authz uses client-supplied identity** (`daemon.rs:1144-1166`, `control.rs`).
  `agent`/`session_id` are client-set; forgeable within the token boundary to cancel another agent's
  queued write. Cancel-only blast radius. Fix: daemon-vouched per-session identity, or document as
  trust-only.
- **F9 — `submitText` blind-Enter fallback + unconditional `submitted:true`** (`actions.js:65-75`).
  Records false `"sent"` (audit + rate-miscount) when the send button is disabled. Fix: fail explicitly;
  read back that the message posted.
- **F10 — Navigation/send race** (`actions.js:37-75`). No lock; rotator can move the tab mid-send
  (~260ms window vs ~8s dwell). Compounds F4. Fix: per-tab write lock + re-verify before final click.
- **F11 — Token file write-then-chmod TOCTOU** (`auth.rs:52-54`). Microsecond `0644` window on
  first-run only; `enforce_owner_only` self-heals durable state. Fix: `OpenOptions.create_new(true).mode(0o600)`.
- **F12 — Rate-limit TOCTOU** (`daemon.rs:165-174, 1019-1033`). Check-then-act; concurrent writes can
  exceed `rate_per_min`; confirm path widens window to 180s. Throttle accuracy, not a gate bypass.
  Fix: reserve a `proposed` row atomically before relay.
- **F13 — Goal registry is agent-writable** (`mcp.rs:1344-1370`). `add_goal`/`update_goal`/`delete_goal`
  let an injected agent mutate its own "trusted intent," contradicting the autonomy.md containment
  premise. Write gate still bounds resulting sends. Fix: make goal writes human-only like
  `resolve_queued`, or document goals as non-trust-anchor.
- **F14 — Alert-rule pattern rendered via `innerHTML`** (`popup.js:261`). Stored *self*-XSS over the
  user's own rule input (no daemon/remote injection path; `set_rules` is one-way). Privileged origin +
  per-page iframe amplify it. Fix: use `textContent`/`createTextNode`.
- **F15 — `files/` dir perms** — folded into F8.

### INFO

- **F16 — Full message text logged at `RUST_LOG=slacker=debug/trace`** (`daemon.rs:1557-1569`).
  Opt-in, non-default; same data already in the (same-user) DB; token is *not* logged. Fix: gate body
  logging behind an explicit flag or redact `text`.

## 3. Containment that works (verified)

- Loopback-only WS; non-loopback needs an explicit, warned override.
- Shared token gates WS-post-`hello` and control socket; it *is* the real same-user trust boundary —
  every write-path weakness (F1/F2/F3/F7) requires holding it.
- Token, DB, `control.sock` correctly `0600`; `enforce_owner_only` re-tightens pre-existing token on
  every startup.
- MCP is read-only with a fixed Rust tool vocabulary; prompt injection cannot expand it, and stock
  write tools all route through the gated `write` action — which is why F1/F2/F3 are not reachable
  through MCP itself.
- Write gate semantics on the `write` path are genuinely authoritative (default-deny, dry-run,
  broadcast block, allowlist, rate limit, audit-every-branch).
- Attacker-controllable scraped content is rendered via `textContent`, not `innerHTML`.

**Theme:** controls documented as *boundaries* are implemented as *conventions* (gate authoritative
by convention not by name; extension trusts the intended-channel label; `0600` doesn't extend to
sidecars; goals/queue-ownership are mutable within the token boundary).

## 4. Prioritized remediation

1. **[F1/F2/F3] Make the write set authoritative by name in the daemon.** Reject
   `{send_message, reply_in_thread, add_reaction, mark_read}` on the generic relay arm (force through
   `execute_write`); strip caller `skip_confirm` at the control boundary. Restores gate + audit +
   confirm in one place.
2. **[F4/F5/F10] Enforce DOM target verification before every write.** Assert open channel/thread ==
   target (mirror `actions.js:249`); confirm shows the *actual* open channel; per-tab write lock
   pausing the rotator; ideally navigate-then-reverify in `execute_write`.
3. **[F8/F15] `0700` the data root at startup** (+ chmod sidecars and downloaded files).
4. **[F9] Verify sends posted** (no false `"sent"`).
5. **[F12] Atomic rate-limit reservation.**
6. **[F11] Atomic token-file creation** (`create_new(true).mode(0o600)`).
7. **[F13] Resolve the goal-write trust contradiction** (human-only or document).
8. **[F7] Stop using client identity for authz; [F14] textContent for rule rows; [F6] WS handshake limits; [F16] gate debug body logging.**
