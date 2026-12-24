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
matches a grant. The ledger schema is `gent-fresh-schema-v38`; opening a v37 ledger adds the
superseded-partial trigger, the provider account tables (`docs/provider-accounts.md`) and a
`stream_fragment_purge` row that gentd works off in the background,
and opening a v36 ledger also adds
`turns.host_epoch` and `host_state.epoch_floor` without rewriting history, and opening an older ledger adds the
missing pieces (`policies.allowed_commands`, `agent_chat_side_questions.failure_code` with
`providerFailed` for earlier failures, `agent_chat_transcript_events.recorded_at_unix_ms`,
the status indexes, the `agent_chat_projection_turns` turn-boundary index and its backfill) in
the same upgrade transaction. Every open also creates any missing status index, including the
activity lookups by turn, by tool and by prompt message that recording a tool phase and admitting
a prompt read, so a long conversation never rescans all of its activity.

Startup writes the epoch fence, `host_state.epoch` and `epoch_floor` (the last event cursor
of the previous epoch), and one `summary:state:` row for each conversation whose turn the fence ended.
The same transaction settles one thing, the prompts written into a running
turn whose provider never reported them as taken up (`agent_chat_ledger/prompt_steer_cut.rs`):
each is recorded as steered into that turn and ends with it, or, when that turn had already ended,
they share one turn of their own that the restart cut. `gent-store` `liveness.rs` owns the rule
every reader and every dispatch step applies: work of an earlier epoch reads ended, an unlaunched
claim reads pending, and a prompt that was launched reads unprovable and is never sent again. Restore and window replies report the result as `liveness`, so startup and status
reads cost the same however long the history is.

The store's single shared connection guard bumps a commit watch whenever a write changed rows,
and every follower wakes on it instead of polling. Conversation status is read from `turns.phase`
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

Per-turn file checkpoints are daemon-owned (`agent-chat-checkpoint-v2`). When a prompt is
admitted to an idle conversation or a queued prompt is launched, and again when each turn settles,
gentd snapshots the whole working tree through a scratch Git index into a commit kept under
`refs/gent/checkpoints/<checkpoint id>`, never touching the user's index, branch or worktree.
The ledger row in `agent_chat_file_checkpoints` holds the boundary, message ordinal, commit and the
files changed since the previous checkpoint; each conversation keeps its newest 50, beside every
`beforeRestore` checkpoint, and evicted references are deleted, as are all references of a
permanently removed conversation. Files flagged skip-worktree or assume-unchanged and files outside
a sparse checkout are captured as they are on disk; files behind a directory link are not captured
on Windows, where Git would follow it. A
message queued behind or into a running turn stays `pending` until its own snapshot is complete, so
the snapshot never holds an edit the message caused. The snapshot runs on its own thread: only that
message waits, never the lifecycle loop or another conversation; Stop or a restart meanwhile finds an
ordinary waiting prompt. Titles and recaps are written the same way beside the loop, one at a time
per provider; removing the conversation ends the run, and a title the user chose meanwhile wins
because an artifact must supersede the latest one. The snapshot
taken at a launch also ends the turn before it when that turn has no end checkpoint yet. A snapshot
that fails leaves `filesAvailable: false` and one `notice` in its turn. On Windows every Git command Gentd
runs sets `core.createObject=link`, so writing an object another process has just written succeeds;
Git's default there, a rename, is refused with `Permission denied`. Opening an older ledger adds
those columns and drops the former client-supplied snapshot table.

A restore is refused while a turn is open in its conversation
(`checkpointRestoreBlockedByActiveTurn`), and a file restore also while any other conversation whose
folder contains, equals or lies inside the workspace has an open turn
(`checkpointRestoreBlockedByWorkspaceTurn`, whose `checkpoint.blockingConversationId` names it). Prompts for those folders, sent or created by Gentd,
wait until the restore ends; the provider lifecycles skip their runs meanwhile, so other
conversations keep working. Gentd then keeps the current files as a listed
`beforeRestore` checkpoint, or changes nothing when it cannot; resets the workspace to the
checkpoint tree (rewriting, recreating and deleting files; nested repositories and files the
checkpoint's own `.gitignore` files ignored are left alone); and only then rewinds the conversation.
A path is changed only when its bytes on disk, read immediately before, equal the bytes Git writes
back from the `beforeRestore` checkpoint, and no directory above it is a link; any other path is left
alone and reported. Files whose line endings Git would not reproduce are also kept byte for byte in a
second tree, named by the last line of that commit's message. Files are staged inside the Git
directory and renamed into place.
When a file could not be restored the conversation is not rewound and the reply is
`restoreIncomplete{restoredFiles, unrestoredFiles, recoveryCheckpointId}`. A retried request gets
its first reply and touches no file. A workspace outside Git reports `fileRestore: unavailable`.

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
