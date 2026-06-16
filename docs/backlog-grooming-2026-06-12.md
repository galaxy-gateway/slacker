# Backlog grooming — 2026-06-12

Full grooming pass over all 60 open issues on `galaxy-gateway/slacker` at v0.51.0, run as a
multi-agent workflow: 7 auditors checked every issue against repo reality (git log + code), 3
product-vision agents proposed what is missing for a full product, one synthesizer merged the
results, and applier agents pushed the changes to GitHub.

## Headline finding

The codebase galloped ahead of the tracker during the v0.36–v0.51 shipping wave. The backlog
materially overstated remaining work: 23 open issues were already implemented, and several
`status:blocked` labels pointed at blockers that had shipped.

## Closures (28 total)

**Closed as completed (24)** — feature exists in code, each closing comment cites commits/files:

- Phase epics: #1, #2, #4, #7, #10, #12
- Phase-1 read tools: #14, #15, #16, #17, #21, #24
- Protocol versioning #46, search_slack #48
- v0.40–0.41 extension UX batch: #72, #74, #75, #76, #77, #78
- Agent decision log #84, approval queue #89 (v0.50.0), per-tool write tiers #90 (v0.51.0)

**Closed as not planned (4):**

- #37 OCR — perpetually-blocked heavy-dependency stretch goal
- #70 token-based Slack API path — contradicts the token-free thesis in CLAUDE.md
- #50 — superseded, folded into the #61 UX epic
- (plus 4 duplicate issues created in error during the apply phase — see Corrections below)

## Label hygiene (29 updates)

- Cleared stale `status:blocked` → `status:ready` on #85, #86, #91, #92, #20 (their blockers —
  goals table, triage tables, write tiers, control channel — all shipped).
- Cleared stale `status:ready` from epics #3, #5, #8.
- Raised #92 and #49 to `priority:p1`; demoted #44 (conditional offscreen-WS) to `priority:p3`.
- Rework comments narrowing stale issues to verified residuals: #85 (only the `list_threads`
  triage filter is missing, confirmed at db.rs:572), #66, #19, #61, #38/#39/#41.

## New issues (10 surviving)

Product thesis from the vision pass: the project has crossed from a read pipeline with a write
gate into an accountable autonomous loop. The marginal next dollar is **operability** and the
**autonomy feedback loop**, not new capability.

Prototype-to-product cluster:

- #104 Install daemon as a managed service (launchd/systemd + make install/uninstall)
- #105 Upgrade safety: pre-migration DB backup, downgrade guard, version-skew detection
- #107 `slacker doctor` — one-shot end-to-end pipeline health-check CLI
- #109 Continuous DB backup + startup integrity check + recovery runbook
- #111 Release pipeline: tagged Releases with prebuilt binaries, packed extension, CI

Autonomy-loop cluster:

- #108 Write-outcome feedback: surface queue approvals/rejections to the agent at wake-up
- #110 Human triage corrections: popup review surface + corrections feed
- #112 Cross-session agent memory: entity notes for people/channels/threads
- #113 Trust ledger: outcome tracking + get_accuracy_report for the autonomy ramp
- #114 Escalation engine: urgency-tiered interrupt-the-human policy + desktop delivery

## Groomed top-15 priority order

1. #92 Scheduled autonomous runs — capstone; all deps shipped
2. #93 Authenticate WS + control socket — do-first hardening
3. #104 Install daemon as managed service
4. #85 Triage-aware reads residual (`list_threads` filter)
5. #95 Ingest staleness watchdog + selector heartbeat
6. #108 Write-outcome feedback at wake-up
7. #49 Navigate+verify target before writes — live wrong-channel misdelivery gap
8. #94 Threat model doc: prompt injection containment
9. #107 `slacker doctor`
10. #105 Upgrade safety
11. #110 Human triage corrections
12. #45 Per-phase + server unit tests (FTS, safety edge cases)
13. #98 Safety-gate e2e smoke + selector DOM fixtures
14. #86 Goal-scoped alert rules (unblocked)
15. #91 Undo path: retract_message (unblocked by #90)

## Corrections

The apply phase created 4 erroneous issues, closed immediately as duplicates:

- #101 (dup of #92), #102 (dup of #94)
- #103, #106 — titles duplicated #93/#95 with bodies cross-wired from #108/#110

## Result

60 open issues → 44, with accurate status/priority labels and 10 new product-direction issues.
