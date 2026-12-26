# Conversation orchestration

A Gent conversation can create other conversations, address them, and wait on them. Gentd owns
creation, linkage, delivery and waiting. Nothing here is a second agent framework, a background
job, or a sub-agent: every conversation a conversation creates is an ordinary durable conversation
the user can open, with its own transcript, run, selection and provider process.

## What a linked conversation is

A link is one durable row in `agent_chat_conversation_links`
(`crates/gent-store/src/sqlite/conversation_link_ledger.rs`):

| Column | Meaning |
| --- | --- |
| `child_conversation_id` | Primary key: a conversation has at most one parent, forever |
| `parent_conversation_id` | The conversation that created it |
| `label` | The short, user-facing name the creator gave the child |
| `created_run_id` / `created_turn_id` | The parent turn that created it |
| `created_at_unix_seconds` | Creation order within a thread |

A child is never reparented. Recording the same link twice is idempotent; recording a different
parent for an existing child is a typed invariant failure. Nothing else about a linked conversation
differs from a root conversation, so every existing restore, projection, permission, selection and
provider path applies to it unchanged.

A child inherits its parent's workspace, provider and mode unless the caller names `workspacePath` or
`provider`. A named model always wins. Without one the child runs on the user's sub-agent model of
that provider (`docs/model-catalog.md`) and its effort; where none is set, on the parent's model, or
on the provider's default model when the provider differs. Otherwise the effort is the parent's, and
the catalog fit moves it to the nearest one the model offers. The choice is checked against the same model catalog
`gent models list` reads (`crates/gentd/src/runtime_facade_conversation_links_selection.rs`) before
anything is created, and it is the child's selection from its first turn, because a selection
cannot change while a turn runs. A conversation may address conversations in its own workspace, its
parent and its children.

`isolation: worktree` gives the child its own worktree on a new `gent/<label>-<id>` branch, made by
the same path as `createWorktreeConversation` from the workspace's last commit. `shared`, the
default, works in the parent's files.

A child never holds more authority than its parent
(`crates/gentd/src/runtime_facade_conversation_links_authority.rs`). It copies the parent's mode,
containment and disallowed tools. A workspace whose permission policy is broader than the parent's,
or a provider that cannot enforce the parent's disallowed tools, is refused with
`conversationPermissionExceeded`, and so is a message to a child that has since become broader.

The label is also the child's title from the moment it exists. At creation Gentd writes it as the
child's ordinary completed title artifact — the same durable record and the same
`ConversationArtifactLedger` write the LLM summarizer uses — so every client reads it through the
`title` it already reads, with no client-side rule about link notices. Only the child is titled, and
only then; the parent's own title is never touched. The existing title precedence applies unchanged:
`scheduled_requests` asks for a title only while a conversation has no completed title artifact, so
a labelled child is never later retitled from its content, exactly as a summarized conversation is
never retitled once its first title lands.

## The facts

Link activity is published as ordinary `ConversationActivityFact` variants
(`crates/gent-types/src/conversation_activity.rs`) through the same append-only activity ledger
and the same projection stream as every other fact, so a client folds them with the reducer it
already has and a client that does not know these kinds still restores the conversation from the
same pages.

| Fact | Appended to | Carries |
| --- | --- | --- |
| `conversationCreated` | the **parent** | `childConversationId`, `label` (the child's), `workspacePath`, `selection`, `originToolUseId` |
| `createdByConversation` | the **child** | `parentConversationId`, `parentRunId`, `label` (the **parent's**) |
| `conversationMessageSent` | the **sender** | `targetConversationId`, `targetLabel`, `delivery`, `preview` |
| `conversationWaitSettled` | the **waiter** | `targets` (each `conversationId`, `label`, `phase`), `timedOut` |
| `linkedConversationState` | the **parent** | `childConversationId`, `phase`, `excerpt` (at most 200 bytes of the child's latest assistant text), `request` (the child's pending permission or question) |

`workspacePath` in `conversationCreated` is the folder the child was created from: the parent's folder
unless the request named one. For a worktree child it is still that folder, not the worktree.

`linkedConversationState` is appended when a child's turn starts or settles and its phase or excerpt
differs from the last one reported. It does not move the parent's recency or extend a parent turn's
window range, and a projection window carries the latest one for each of at most 256 children.

While `phase` is `waitingPermission` or `waitingQuestion`, `request` is the child's own
`PermissionDecisionRequest`. A viewer of the parent answers it with the permission frame
`respondLinked` (`agent-chat-linked-permissions-v1`), which names the parent and otherwise is
`respond`: Gentd checks the link and settles the child's real binding.

Every fact names the conversations it talks about **and their labels**, so a card renders without
resolving names from earlier facts. That matters when the activity window is trimmed and when a
conversation addresses a sibling it did not create. A label is resolved from the target's own link
row, falling back to its conversation title; `label`, `targetLabel` and a target's `label` are
omitted from the wire only when genuinely unknown, and every non-identifying field is tolerant on
read.

## The intents

`crates/gent-protocol/src/agent_chat_intent.rs`, gated on the `conversation-links-v1` capability
and validated by `validate_conversation_link_request`:

| Request | Reply | Typed refusals |
| --- | --- | --- |
| `createLinkedConversation{isolation?, waitSeconds?, wakeParent?}` | `linkedConversationCreated{awaited?}` | `conversationLabelInvalid`, `conversationMessageEmpty`, `conversationNotFound`, `selectionProviderUnavailable`, `selectionModelUnavailable`, `conversationDepthExceeded`, `conversationConcurrencyExceeded`, `conversationPermissionExceeded` |
| `sendToConversation` | `conversationMessageDelivered` | `conversationSelfTargeted`, `conversationMessageEmpty`, `conversationNotFound`, `conversationForeignWorkspace`, `conversationConcurrencyExceeded`, `conversationPermissionExceeded` |
| `waitForConversations` | `conversationWaitSettled` | `conversationSelfTargeted`, `conversationWaitTargetsInvalid`, `conversationNotFound`, `conversationForeignWorkspace` |
| `listLinkedConversations` | `conversationLinks` | `conversationNotFound` |
| `readConversationHistory` | `conversationHistory` | `conversationNotFound`, `conversationHistoryOutOfScope` |

`isolation` is `shared` (the default) or `worktree`. `waitSeconds` holds the reply until the child
settles or the bound below passes, and returns its result as `awaited`. `wakeParent` answers at once
and prompts the parent when the child settles; it has no effect beside `waitSeconds`. Both need a
`prompt`, or the request is refused with `conversationMessageEmpty`.

In `conversationLinks`, the parent and each child carry `worktree{path, branch}` when that
conversation runs in a worktree, its own or one it inherited, and omit it otherwise.

A chat's `name` is its title as a slug (`gent_types::conversation_names`): "Spanish storms and
weather videos" is `spanish-storms-weather-videos`. An untitled chat has none. `conversationLinks`
carries the listed chat's own `name`, one on `parent` and each of `children`, and `workspacePeers`:
up to 20 other unarchived chats of the workspace, most recent first, as
`{conversationId, name?, phase?, lastActivityUnixSeconds}`. Names shared within one reply each get
a suffix derived from the conversation id. Peers are informational and carry no authority. All of
these fields are optional on the wire.

A conversation may never address or await itself, and never a conversation it cannot name, so a
wait can never observe another workspace. `waitForConversations` is bounded by
`MAX_CONVERSATION_WAIT_SECONDS` (900) and runs off the transport thread. On timeout it returns
`Ok` with `timedOut: true` and one honest result per requested conversation — each target's real
phase and last reply — instead of an error.

A provider takes a queued message only between tool calls, so a wait would hold back every message
sent to the waiter, including the question the awaited chat needs answered. Both `waitForConversations`
and `waitSeconds` therefore end as soon as a message has been handed to the waiter's running turn,
with `messageWaiting: true` and the chats' real phases. The unfinished children stay owed to the
waiter and wake it when they settle. A message that starts the next turn instead (Claurst) does not
end the wait.

`tools/bench-orchestration.py <debug gentd>` times many streaming chats and opening a long one.

## The tools

The chat domain of Gent's internal MCP server (`gent mcp chat`) exposes six tools
(`crates/gent-cli/src/chat_mcp_tools.rs`), which are protocol clients like every other Gent CLI
surface:

- `gent_chat_create` — start a new chat with a label, an optional opening prompt, an optional
  workspace and an optional `provider` and `model`. Returns its `conversationId`. A provider name
  Gent does not know is refused by the tool itself with `selectionProviderUnknown`, naming
  `claude, codex, claurst`.
- `gent_chat_run` — run one to four sub-agent tasks in parallel on any provider and model and
  return each final answer (at most 16 KiB each). Each task is `createLinkedConversation` with
  `waitSeconds`; Gentd waits, and if the parent is stopped or its turn fails it interrupts the
  child. A child that fails or is interrupted yields `conversationRunFailed` or
  `conversationRunInterrupted`; a refused provider or model yields its selection code. On timeout
  (at most 900 seconds) the child keeps running. Codex is given a `tool_timeout_sec` above that
  bound. `mode: async` returns at once instead. Chats nest at most three levels below a root (`conversationDepthExceeded`), whichever tool
  creates them, and at most eight chats below one root run at once
  (`conversationConcurrencyExceeded`).
- `gent_chat_history` — read this chat, or one above it, a page at a time from the newest entry
  back (at most 32 KiB a page). It is how a provider reads what a frozen history excerpt left out.
- `gent_chat_send` — say something to a chat this one created or was created by.
- `gent_chat_wait` — block until named chats finish, a message arrives for the caller, or
  `timeoutSeconds` elapses.
  Both take a linked chat's name in place of its id and send the id to Gentd; a name several chats
  share is refused with `conversationNameAmbiguous`, an unlinked peer's with
  `conversationNotLinked`, and an unknown one with Gentd's `conversationNotFound`.
- `gent_chat_list` — recover the thread (parent and children with labels, names and phases) after a
  restart, and recognize the other recent chats of the workspace. It also returns `providers`: each provider's `availability`, its `defaultModel` and the
  `models` ids it offers, read from the model catalog, which are the values `gent_chat_create`
  accepts.

The server runs tool calls concurrently, so an open wait holds back no other call; each reply is one
line paired with its request by id. `notifications/cancelled` drops the named call without a reply,
and Gentd finishes what it already accepted. At the end of stdin the process answers the calls still
open and then exits.

Codex gets the tools' guidance as developer instructions, Claude as the MCP server's `initialize`
instructions, and Claurst, which ignores both, as the `gent` output style beside its settings.

The model never learns or states its own conversation id. Gentd launches the chat MCP server for a
provider process with `--conversation-id <that provider launch's conversation>`, and the tools
resolve the caller from that binding (`crates/gentd/src/conversation_scoped_mcp.rs`). Both
internal servers, `gent-chat` and `gent-goal`, are scoped this way (`docs/goals.md`). The app's
`gent-browser` and `gent-canvas` servers also get `--conversation-id`, so the browser tabs and
Canvas they open belong to that conversation's pane. Gentd injects only `gent-chat` and
`gent-goal`: `gent-automations`, `gent-forge` and every other server in the app's `--mcp-config`
reach the provider exactly as the app wrote them.

Each provider gets that scoping on its own launch path:

- **Claude** — every launch writes `<data dir>/conversation-mcp/<run id>.json`, containing the
  selected servers with `gent-chat` scoped, and passes it as `--mcp-config`. The global
  `standalone-mcp.json` is never handed to a provider. The per-run file is removed when the run
  exits or is released.
- **Codex** — gentd reads the configured servers, selects and scopes them, and hands the exact
  value to the launch as `CodexPromptStart.mcp_servers`. The driver no longer selects servers.
- **Claurst** — both the settings roster and the launch roster are scoped as named entries, and the
  conversation is part of the runtime's session identity, so a conversation gets its own Claurst
  agent rather than reusing one bound to another conversation.

### The Claurst runtime splits at the model/session seam

Claurst's MCP roster is per **process**, not per ACP session, so a conversation cannot simply be
given its own roster on `session/new`. That was verified rather than assumed. `session/new` accepts
an `mcpServers` list, but Claurst 0.1.7 discards it (`src-rust/crates/acp/src/server.rs`,
`on_new_session`: *"v1: ignore req.mcp_servers — agent uses settings.json MCP roster"*), building
one `McpManager` per runtime in `runtime.rs::build_mcp_manager`. Driving the real staged binary
confirms it: two `session/new` calls on one live agent, each naming a different `gent-chat` command
line, both succeed and both log `ACP: session-specific MCP servers are not yet routed (v1) — using
global config`. A per-session roster would scope nothing and silently leave every conversation
sharing the first one's chat server.

What a conversation switch does **not** need is a model reload. A Claurst runtime is two processes:
llama.cpp, which holds the model in RAM, and the Claurst ACP agent, which is cheap. The launch plan
(`crates/gentd/src/claurst_local_runtime.rs`) splits cleanly along that seam:

| Process | Determined by |
| --- | --- |
| llama.cpp argv | the model (path, `--ctx-size`), `effort` (`qwen3_reasoning_arguments`), and `effort`+`mode` (`--chat-template-kwargs`) |
| Claurst ACP | `claurst_home` and `LLAMA_CPP_HOST` — and its `settings.json` roster, which carries `--conversation-id` |

Workspace, permission mode, MCP digest, tool sources and conversation never reach a llama argument.
Mode only reaches llama.cpp through a model's chat template, so an ask turn and an agent turn on a
model without one need the same process. The launch plan, not the selection, therefore decides
whether a model is shared. `RuntimeIdentity`
(`crates/gentd/src/standalone_claurst_runtime_identity.rs`) decides only what happens to the agent:

- everything matches → reuse the running agent as is.
- anything else, without a sandbox binding on either side → start a new ACP agent, offering every
  loaded model to the owner.
- a sandbox binding on either side → relaunch both processes.

Each conversation owns its own Claurst ACP agent, keyed by conversation in
`StandaloneClaurstRuntimeFactory`, and every bridge call is routed by run id to that agent.
Conversations whose llama.cpp plan is byte-identical share one process: `ClaurstStandaloneModel`
is reference-counted, and the last agent to stop shuts the model down.
`ClaurstStandaloneOwner::start_with_mcp` is the only start path. It recomputes the plan, starts the
agent on the loaded model whose launch matches it, and otherwise stops every loaded model it was
offered that no other conversation still holds before llama.cpp starts again. A conversation that
still holds a model for another plan keeps it, so two plans can be resident at once. A model that fails to report its port or its health is stopped
before the start fails, and an agent that cannot join a loaded model fails its turn instead of
loading a second copy. Launches are serialized, so a second conversation waits for a loading model
and then shares it. Ordering matters and is pinned by tests: the
chat template is materialized before llama.cpp starts, because llama.cpp reads
`--chat-template-file` at launch, while `settings.json` is materialized just before the ACP agent
that reads it. Gent completes the agent's `initialize` handshake before any other agent is
launched. Claurst loads `settings.json` once, before it answers `initialize`, so a later
conversation's settings can never reach an earlier agent.

The Claurst lifecycle runs at most `CLAURST_CONVERSATION_CAPACITY` (3) conversations' turns at
once, one turn per conversation. A turn waiting on a permission or a question holds only its own
conversation. llama.cpp keeps `--parallel 1`, so concurrent turns queue on the model slot one
completion request at a time. That keeps every turn's full context window and the KV cache size
unchanged. At most three agents stay live. A new agent evicts the least recently used idle one,
and never one whose conversation has a turn in flight. A turn that ends in a failure or an
interrupt stops only its own conversation's agent.

This also fixes a cost that predates orchestration: switching permission mode, tool sources or
workspace used to reload the model too, and none of those change a single llama argument.

## Delivery rides the one queue

There is exactly one way to put a prompt into a conversation, and cross-conversation delivery uses
it (`crates/gentd/src/runtime_facade_conversation_links_delivery.rs`):

- target **idle** → `sendPrompt` → `delivery: "queued"`; the message starts the target's next turn.
- target **running** → `queuePrompt` → `delivery: "steered"`; the message is an ordinary queued
  prompt: Claude and Codex take it into the turn in flight, Claurst runs it as the next turn. It
  never interrupts the target the way Send now does.

No second ingress, no direct provider write, no bypass of admission, permissions, goals or
receipts. Whatever a user could send by hand, a conversation sends the same way, and every
durable consequence is identical.

## Async work wakes its parent

A child started with `mode: async`, or one whose blocking wait ended before it settled, is owed to its parent as
one row in `agent_chat_conversation_wakes`. When every such child of one parent turn has settled,
Gentd saves one prompt with the `linkedCompletion` origin in the parent: a queued prompt while a
turn runs, otherwise a new turn. Waiting on a child collects its answer and cancels its wake when the
wait returns, not before, so a restart during the wait still reports the child. A child with an open
turn, or one that still waits for children of its own, has not settled; a message it took into its
running turn does not end that turn. A chat's phase is that of its newest open turn, otherwise of its
newest turn, leaving out the turns of messages that joined another one (`liveness::latest_turn`), so a
chat that took a message reads as working until its turn ends and then as that turn ended.

When the parent is stopped or its turn fails, the rows of everything below it are removed and those
chats are interrupted, so a halted parent is never woken. Stop does the same for a parent that is
idle while its children work, and answers `interrupted` when it halted any of them. Send now is not a stop: the children keep
working. Stop cancels a queued wake instead of returning it to the composer.

## Restart guarantees

Everything above is durable before it is reported. The link row, the facts and the delivered
prompt are written in the ledger, so after a restart:

- `gent_chat_list` recovers a thread from the link rows alone; no in-memory state is consulted.
- Facts already appended keep their cursors and replay to any client from cursor zero.
- A delivered message is an ordinary durable prompt, so it is recovered by the ordinary prompt
  dispatch recovery.
- A wait does not survive a restart, because it is a read loop and never durable state. The caller
  simply waits again. While it is open, each poll asks the ledger only whether the wait is over; the
  phases and replies are read once, when it ends.
- An owed wake survives a restart. A child cut by the restart counts as settled, so its parent gets
  one prompt that names it. A turn the restart cut in the parent does not count as a Stop, and
  neither that turn's prompt nor a child's is sent again.
