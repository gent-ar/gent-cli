# Architecture and integration boundary

This workspace implements the runtime-first portion of the Gent platform
contract. `gentd` is the only future writer for the Gent ledger and `gent` is
a protocol client: it must never link the store or spawn a provider directly.

The public crate dependency rules are encoded in the workspace layout:

| Crate | Role |
| --- | --- |
| `gent-types` | Stable value types and error taxonomy |
| `gent-ports` | Provider and external bridge boundaries |
| `gent-core` | Receipt, epoch and reducer rules; no I/O |
| `gent-protocol` | Versioned wire DTOs and negotiation |
| `gent-store` | SQLite persistence |
| `gent-runtime` | Coordinator implementation |
| `gentd` | Composition and local IPC server |
| `gent-cli` | Protocol-only command-line client |

Driver-to-runtime conversion is composed only at the `gentd` edge. `gent-runtime` receives
protocol, type, and port values rather than importing another product domain.

Permission evaluation is a pure `gent-core` function over a typed request and an immutable policy
revision. The `permission-policy-v1` local IPC extension only reads or appends those secret-free
settings. It never launches a provider; Plan permits reads only. One explicit terminal and daemon
confirmation persists Bypass without a launch flag; Autonomous/Bypass fail closed without OS containment.
A policy revision may also carry command grants (`allowedCommands`: a tool name, literal leading
words and whether further arguments are allowed), appended by an `approveCommandPattern` decision
under `agent-chat-permission-command-grants-v1`; a compound or expanding shell command never
matches a grant. The schema name stays v38, so 0.7.20 may open a ledger this version wrote: a stored
activity fact or goal keeps a cause, status and reason 0.7.20 can read, with the real one beside it (`current`,
`conversation_goal_records`; `gent-store` `stored_activity.rs`), and a read restores it.
`tools/check-release-downgrade.py` proves it on a large synthetic ledger. The ledger schema is `gent-fresh-schema-v38`; opening a v37 ledger adds the
superseded-partial trigger, the provider account tables (`docs/provider-accounts.md`) and a
`stream_fragment_purge` row that gentd works off in the background,
and opening a v36 ledger also adds
`turns.host_epoch` and `host_state.epoch_floor` without rewriting history, and opening an older ledger adds the
missing pieces (`policies.allowed_commands`, `agent_chat_side_questions.failure_code` with
`providerFailed` for earlier failures, `agent_chat_transcript_events.recorded_at_unix_ms`,
the status indexes, the `agent_chat_projection_turns` turn-boundary index and its backfill) in
the same upgrade transaction. Every open also creates any missing status index, including the
activity lookups by turn and type, by run and type, by tool and by prompt message that recording a
tool phase, settling a turn and admitting a prompt read, so a long turn or conversation never
rescans its activity. The indexes those replace are dropped at the same open. Neighbouring facts of one provider poll,
streamed or finished, are recorded in one transaction, in order, on every provider
(`public_driver_runtime/session.rs` `record_session_facts`); any other effect, such as a permission
request or a settled turn, ends the group first, and a rejected fact or a full disk records none of it.
Neighbouring reply text, thinking text or output of one tool becomes one fact of at most 64 KiB, so
recording a poll costs the same however many pieces the provider wrote since the last one.
A group of streamed text alone does not wait for the disk: the next commit of any other fact makes it durable, so a
power cut can lose the last streamed text and nothing else. No commit copies the write-ahead log
into the database either: a thread of its own does, after every 64 writes (`log_checkpoints.rs`).

On Windows a provider process tree ends when Gentd closes the job that holds it
(`gent-drivers` `process.rs`). The loop that ends an idle provider also records every running chat's
text, so it never waits for a helper process such as `taskkill`; only leftovers of an earlier Gentd
are stopped by process id.

Startup writes the epoch fence, `host_state.epoch` and `epoch_floor` (the last event cursor
of the previous epoch), and one `summary:state:` row for each conversation whose turn the fence ended or that started background
work since the previous start.
The same transaction settles one thing, the prompts written into a running
turn whose provider never reported them as taken up (`agent_chat_ledger/prompt_steer_cut.rs`):
each is recorded as steered into that turn and ends with it, or, when that turn had already ended,
they share one turn of their own that the restart cut. `gent-store` `liveness.rs` owns the rule
every reader and every dispatch step applies: work of an earlier epoch reads ended, an unlaunched
claim reads pending, and a prompt that was launched reads unprovable and is never sent again. Restore and window replies report the result as `liveness`, so startup and status
reads cost the same however long the history is.

The store's single shared connection guard notifies followers whenever a write changed rows, so none
polls. A follower names what it reads (`LedgerWake`): one conversation wakes it only when that
conversation gained a projection row, summaries only when a `summary` row was added, and `Commit` on
every write. A new host epoch wakes every follower. State a follower reads outside the projection must
therefore append a row when it changes, as `fresh_schema_summary_states.sql` does for `turns`. Conversation status is read from `turns.phase`
and the pending-permission row (`gent-store` `run_live_status.rs`), and every turn, including one
a provider starts on its own, becomes terminal through one settlement (`turn_terminal::settle`),
so a repeated settle records no second terminal or decision fact.

Liveness is derived when read, by one rule in `gent-store` `liveness.rs`. A turn is stamped with
the host epoch that began it (claim, steer claim or provider start). An open turn is running only
when that epoch is current or its prompt has not begun (held, provisioning, pending, or claimed in
an earlier epoch); otherwise it reads `interrupted`. An earlier epoch's `claimed` dispatch reads
`pending`. Its `launching` or `started` dispatch reads `unprovable`: `launching` is committed
before anything is written to the provider, so the message may have run and is never asked again.

Nothing keeps a prompt queued in an idle conversation. A provider lifecycle stays armed until a
claim returns nothing, a settled provider install releases every prompt held for it in queue order,
and each `promptQueued` ends with `promptReleased`, `promptSteered`, `promptCanceled` or
`promptWithdrawn` (`gentd` `queue_invariant_tests.rs`). Activity, lifecycle work and
background tools count only after `host_state.epoch_floor`, the last event cursor when the epoch
was fenced, and a pending permission counts only when its binding names the current epoch. Every
serving mode fences a reopened ledger at startup, except a runtime-update successor, which opens
its epoch after binding IPC.

The agent-chat domains are `gent-adapters`, `gent-drivers`, `gent-git`,
`gent-mcp`, the private external-provider bridge port, and the durable
conversation/session runtime. In the future authority profile, only `gentd`
composes them; callers, including a later Flutter integration, invoke `gent`
or the local protocol rather than launching Claude, Codex, Claurst, or MCP
processes directly.

Per-turn file checkpoints are daemon-owned (`agent-chat-checkpoint-v2`). Gentd never copies or scans a
workspace and writes nothing into the user's `.git`: it keeps only the files the model edits with its
file-editing tools, one row per file and checkpoint interval in `agent_chat_file_edits`. The row first
holds the file as it was before the edit. When the turn ends it becomes the edit's unified diff with a
SHA-256 of both sides, and the copy is dropped unless a side is not UTF-8 text. A second diff joins the
file's earlier rows, so the change since the conversation began is one row per file.

How the original is read before each edit (`gentd` `file_edit_capture.rs`):

| Provider | Source |
|---|---|
| Claude | `can_use_tool` precedes every `Edit`, `Write` and `NotebookEdit`; the file is read from disk before the allow is sent |
| Claurst | the permission request that precedes `Edit`, `Write`, `BatchEdit`, `ApplyPatch` and `NotebookEdit`, read the same way |
| Codex | the full diff or deleted content in the completed `fileChange` item, undone on the file as it is on disk; for an `add` over an existing file, the `turn/diff/updated` that follows it |

A file over 4 MiB, one that is not a regular file, and a file Codex wrote over whose turn diff does not
hold it (it was not UTF-8 text, or an earlier patch of the turn was not tracked) have no known original.
They are listed with `originalUnknown: true`, their diff shows only what was written, under the line
`original content unknown`, and a restore reports them as unrestored. Git is never used as a source: a
committed version does not prove what the file held when it was written over. Changes made by shell
commands are not recorded; `commandsRanSince` on a checkpoint and on a restore's reply says that a shell
tool was called after it, read from the tool activity facts. Paths outside the workspace are not recorded.

A checkpoint is a row in `agent_chat_file_checkpoints` with the boundary, message ordinal, the newest
edit and event at that moment (`edit_position`, `event_position`) and the files changed since the previous checkpoint. It is written
in the launch itself, before the prompt is handed to its provider, and again when the turn settles; the
work is bounded by the files the turn edited, so no launch waits for it. A message that joins a
running turn has its own `turnStart`; when that turn ends without taking it, the row is written again at
its own launch. A launch also ends the turn before it when that turn has no end checkpoint yet. Each
conversation keeps its newest 50, beside every `beforeRestore` checkpoint; an edit older than all of them
is deleted once a later edit of the same file is too, and removing the conversation deletes all of
its edits. A checkpoint written before `edit_position` existed answers `filesAvailable: false`. On
Windows every Git command Gentd runs sets `core.createObject=link`, so writing an object another process
has just written succeeds; Git's default there, a rename, is refused with `Permission denied`.

A restore is refused while a turn is open in its conversation
(`checkpointRestoreBlockedByActiveTurn`), and a file restore also while any other conversation whose
folder contains, equals or lies inside the workspace has an open turn
(`checkpointRestoreBlockedByWorkspaceTurn`, whose `checkpoint.blockingConversationId` names it). Prompts for those folders, sent or created by Gentd,
wait until the restore ends; the provider lifecycles skip their runs meanwhile, so other
conversations keep working. Gentd then lists a `beforeRestore` checkpoint and, for each file edited after
the chosen checkpoint, walks its rows back from the bytes on disk. Every step must match the recorded
SHA-256; a file changed since by a person or a command, one with no known original, and one now behind
a link are left alone and reported. A restored file is written beside its target and renamed into
place, and is itself recorded as an edit, so restoring the `beforeRestore` checkpoint undoes it. Only
then is the conversation rewound.
When a file could not be restored the conversation is not rewound and the reply is
`restoreIncomplete{restoredFiles, unrestoredFiles, recoveryCheckpointId}`. A retried request gets
its first reply and touches no file. The workspace need not be a Git repository.

The turns a restore hid are the rows of `agent_chat_hidden_turns`. The projection, its window and
tail, reviewed plans, the transcript, the history tool, summaries, forks and run context all read that table, and
followers receive the same set as the `checkpointRestored{checkpointId, recoveryCheckpointId?,
visibleThroughOrdinal, hiddenTurnIds}` activity. Each fact replaces the previous set. Every
checkpoint records the set it was taken under, so restoring a `beforeRestore` checkpoint brings its
turns back. A restore also forgets the delegated-conversation wakes its hidden turns asked for;
undoing it does not ask for them again.

Device pairing and application-specific UI automations are explicitly
Flutter-app-owned. They are outside this workspace: they are not `gentd` APIs
and have no CLI, persistence, or daemon composition path here. A later
agent-chat `gent-automations` domain remains distinct, port-bound, and cannot
obtain authority over those app-owned concerns.

This is the standalone repository's current product-scope decision. It narrows
older planning material that provisionally grouped pairing and automations with
daemon-owned domains; it does not change that source material in the Flutter
application repository.

## Planned multi-agent orchestration boundary

The future multi-agent domain is a Gent-owned typed task graph, not client-side
prompt macros or a second agent framework. Its profile catalog, graph/review
reducers, graph/worktree/runner ports, SQLite ledger, IPC, and scheduling
composition follow the same `gent-types` → `gent-ports`/`gent-core` →
`gent-runtime` → `gentd` direction. `/fanout` and `/cross-review` are bounded,
receipt- and cursor-fenced protocol commands. They create isolated, leased
worktree attempts and immutable cross-vendor findings only after their separate
authority gates; no client launches a worker or chooses a provider command.
Goals and policy revisions are rechecked for every node dispatch, and
Autonomous does not bypass those checks. The complete planned contract is in
`docs/multi-agent-orchestration-plan.md`; the observer daemon advertises none
of it.

## Future lifecycle and runtime-update boundary

When authority is separately approved, `gentd` will be the sole writer of
cursor-ordered `ConversationActivity` facts for agent-chat conversations.
Those facts carry the revision-bound thinking, command, subagent, decision,
interruption, and terminal states derived only from durable records. Every
client rebuilds its view by reading bounded durable pages and then consuming
facts strictly after its cursor. Snapshot, recovery-snapshot, recovery-cache,
mirrored-state, and state-replacement layers are prohibited. Derived in-memory
views are optional, disposable, and non-authoritative: they must never be
serialized, transmitted as truth, or used to recover/reconnect. On an epoch or
cursor mismatch, reload immutable bounded pages (from zero when the cursor is
not accepted), then replay facts strictly after the accepted cursor. A client
may show transport staleness, but it must not infer lifecycle from provider
text or timers.

The observer daemon does not advertise runtime-update work. An explicit
`--runtime-update-check-authority` profile may advertise only the metadata-only
check contract after it loads a locally cached, signed release with a trusted
public key; the cache is revalidated on every request. It never fetches a tag,
writes a ledger checkpoint, downloads an archive, or activates a runtime.
Separately, `gent update apply` requires a tag, exact target digest, and
`--consent`. Its client verifies a tag-bound signed bootstrap; the installer
independently verifies the archive/manifest, stages `gent`/`gentd` together,
and takes the daemon host lock during the atomic pointer switch. A signed
external Unix supervisor health-checks a staged pair, waits for idle, and rolls
back on successor-health failure. It never replaces a live daemon in process.

The installed pair also contains a signed external updater. Default
`gent update auto` registers a user LaunchAgent, systemd-user timer, or Windows
Scheduled Task. GitHub
`latest` is untrusted discovery only; every selected tag repeats bootstrap and
archive verification and uses the same idle-only supervisor path. The helper
serializes runs and records bounded retry backoff. This is distribution, not daemon-update authority:
observer `gentd` never fetches, schedules, stages, or activates itself.

The native app may supply a bundled Node runtime to the installed Gent pair,
but provider CLIs remain Gent-managed dependencies. A future approved prompt
path uses that runtime's locked `npm` to install only signed-policy Claude
Code/Codex package versions into a private Gent prefix, then re-discovers and
locks the executable. The app neither bundles nor updates those CLIs and has no
direct-provider fallback. This provisioning is a separate receipt-backed
authority from Gent pair auto-update and remains unreachable in observer mode.

A future live daemon-update authority must still validate protocol/schema/app
compatibility, retain rollback, and leave ingress closed on incompatible or
unhealthy successors. It needs its own authority and update-under-load evidence.

After an external supervisor has staged and started the paired successor, its
explicit `gentd --runtime-update-recover-authority` profile can revalidate the
signed cached release, durable receipt, release identity, and closed old epoch.
Only then does it confirm the durable handoff. It binds local IPC while ingress
remains closed, then atomically fences/opens the new epoch. It does not fetch,
stage, launch, or replace a process; the default daemon never enables this profile.

Device pairing, LAN transport, relay hosting, and application-specific UI
automations stay Flutter-app-owned. They do not grant a second coordinator or
become `gentd` APIs; any future app transport consumes the same negotiated
durable-page and receipt/cursor protocol rather than duplicating lifecycle
inference. A future `gent-automations` agent domain is separate from that app
scope and must establish its own port, receipt, evidence, and authority gates.

## Verification scope

The 90% line-coverage gate applies to production library source. The `gentd`
and `gent` binaries are composition roots and `gent-testkit` is test support;
they are covered by full workspace tests, local-IPC smoke tests, and the
platform matrix rather than included as uninstrumented source in the library
coverage denominator.
