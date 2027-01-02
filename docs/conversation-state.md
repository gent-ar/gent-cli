# Conversation state

Clients negotiate `agent-chat-conversation-state-v1`. Every frame is `{"type", "body"}`.

`changeConversationState{requestId, receiptId, conversationId, change}` replies
`conversationStateChanged{requestId, receipt, conversationId, state}`. `change` is tagged by
`action`: `pin`, `unpin`, `archive`, `unarchive`, `settle`, `unsettle`, `snooze{untilUnixMs}`,
`unsnooze`, `markUnread`, `resumeAtReset{enabled}`. Retrying a receipt with the same change returns
the original receipt; with another change it is refused. A snooze time that is not in the future is
rejected with `snoozeTimePassed`, an unknown or deleted conversation with `conversationNotFound`.

The conversation summary carries `state{pinnedAtUnixMs?, archivedAtUnixMs?, settledAtUnixMs?,
snoozedUntilUnixMs?, unread, resumeAtReset, usageLimitResume?{resumeAtUnixMs, attempt,
maxAttempts}}`. Any visible change appends one `summary` projection event, so `followConversation`
and `followSummaries` deliver it to every client. These events do not change `updatedAtUnixMs`.

- `archive` keeps the conversation listed with `archivedAtUnixMs`; new prompts are rejected with
  `conversationArchived` until `unarchive`. `archiveConversation` (`agent-chat-archive.md`) remains
  the permanent removal from lists.
- Settle and snooze replace each other; archive clears both. A user message, a permission or
  question request, or a failed turn clears both. A completed turn only marks the conversation
  unread.
- An expired snooze is never reported and is cleared by the conversation clock.

`visitConversation{requestId, conversationId, throughCursor, opened}` replies
`conversationVisited{requestId, conversationId, state}`. A client sends it only while the
conversation is visible, with the projection cursor it has rendered. It needs no receipt: the
watermark only moves forward and is written only when it changes `unread`. `opened: true` reports a
navigation to the conversation and clears `markUnread`; `opened: false` reports continued visibility
and does not. A completed or failed turn makes the conversation unread; an interrupted or cancelled
one does not.

# Live turn

The summary's `liveTurn` is `null` while no turn runs, otherwise `{runId, turnId, state}` with
`state` one of `running`, `waitingPermission`, `waitingQuestion` or `compacting`. A pending request
of the current host epoch decides the waiting states; `turns.phase` never does. Database triggers
(`fresh_schema_summary_states.sql`) append a `summary:state:` row in the transaction of every write
that can change it and of every conversation creation or fork, and the epoch fence appends one for
each turn a restart ended, so `followSummaries` reports the live turn of every conversation. A
summary is read when it is sent, so quick changes coalesce into the latest state. `followSummaries` reads only the summary rows after
its cursor (`agent_chat_projection_events_summaries`, created on open for an existing ledger), so a
commit that changes no summary does not wake its follower. A background child's
request can outlive its turn; `liveTurn` is then `null` unless another turn runs.

# Work that runs in the background

With `conversation-background-work-v1` the summary carries `backgroundWork{commands?, subAgents?}`: how
many commands and sub-agents of the conversation run now, during a turn or after it. A count of 0 is
omitted and so is the object when both are 0, so with the capability an absent field means that nothing
runs in the background. A foreground command of a running turn is not counted; `liveTurn` covers it.

The same capability tells Gentd that the client knows the values added after 0.7.20. Without it, a
`summary` or `detail` read leaves out `carriedTo`, `carriedFrom`, `asksUser`, `lastTurnCause`,
`lastTurnEnded`, `backgroundWork` and `goal.waitsForCommand`, and every goal and activity read names
the nearest older value (`setAside` is `paused`, `userCompleted` is `modelCompleted`, the causes
`storageFull` and `providerInterrupted` are absent), because the 0.7.20 command line refuses fields and
values it does not know. Projection frames always carry the new values: only the app reads them, and it
ignores what it does not know.

- `commands` counts background commands (`docs/background-commands.md`) and the user's own running `!`
  commands.
- `subAgents` counts sub-agents that started and have not ended, also after the turn that started them. A
  sub-agent the provider shows as its own background tool row (Gent local) counts once, never as a command.

Only work of the current host epoch counts, so nothing an earlier Gentd or an older version left open
does. Gentd closes the rows of work that cannot run any more when the provider process exits, is
released or fails, when Stop ends the run, and, for Claude, when its session reports idle while a
sub-agent never reported its end: a command ends `failed` or `interrupted`, a sub-agent `workPhase`
`interrupted` with its own open tools. Every start and end appends a `summary:state:` row, and the
epoch fence appends one for each conversation that started such work since the previous start.
`goal.waitsForCommand` reads the same open commands, and a goal waits for the same open sub-agents.

# A question for the user

The summary's `asksUser` is `true`, and otherwise absent, when the last visible turn completed and
the last line of its final assistant message ends in a question mark of any script. The rule is
textual (`gent-core` `question.rs`): code blocks, quotes, trailing markdown, brackets and emoji are
ignored, and at most ten list options may follow the question. It is absent while a turn is open or a
prompt waits, after an interrupted or failed turn, when a user prompt follows the message, and while
an `active` goal continues on its own. A read seeks the last turn of each run and the last message of
that one turn by index, so its cost does not grow with the transcript.

# How and why the last turn ended

`lastTurnEnded` is `interrupted` or `failed` for the same last visible turn `lastTurnCause` describes,
and absent after a completed turn, while a turn is open or a prompt waits, and when there is no turn.
It is read from the stored turn, so it also covers the user's own Stop, a turn a restart cut short and
turns older versions recorded. Together the two fields name the user's Stop: `interrupted` without a
cause, which an interruption an older version recorded shares.

`lastTurnCause` is the terminal `cause` of the last visible turn, in the values of the `terminal`
activity, and is absent while a turn is open or a prompt waits, after a completed turn, and when the
turn recorded no cause. Interrupted turns end with `steered` (Send now), `gentdRestarted`,
`storageFull`, or `providerInterrupted`: the provider ended the turn itself, a permission answer could
not be written, or a Claurst compaction ended without a result. Failed turns end with
`deliveryUnprovable` or `providerSessionUnavailable`. A turn the user stopped has no cause, and
neither has an interruption an older version recorded.

# An active goal that waits

A stalled goal, a goal the user stopped, one cut short by a restart and one that failed leave
`active` (`docs/goals.md`), so `goal.status` covers them. The one `active` goal without
a next continuation is the one whose agent only waits for a running background command. Its summary
carries `goal.waitsForCommand: true`; the field is absent otherwise. It continues when a command ends,
which a server may never do.

# Carrying open tasks over

Clients negotiate `agent-chat-carry-over-v1` and send
`carryOverOpenTasks{requestId, receiptId, sourceConversationId}`. The reply is
`openTasksCarriedOver{requestId, receipt, sourceConversationId, conversationId, runId}`. One
transaction creates the target with the source's workspace, worktree, selection, account and
configuration, saves its first prompt and records the carry-over, so all of it happens or none of
it. It carries only the tasks no earlier carry-over holds. A source whose open tasks are all carried
returns its latest target, also while it runs, so repeated and concurrent requests agree; a repeated
receipt returns the target it created. Otherwise a source with an open turn, or waiting for a
sub-agent, is refused with `carryOverSourceRunning`, one without open tasks with
`carryOverNoOpenTasks`, and an unknown, deleted or temporary one with `conversationNotFound`.

The source's summary carries `carriedTo{conversationId, title?}` and the target's
`carriedFrom{conversationId, title?}`. Both are read from `agent_chat_carry_overs`, which is not a
conversation link: it takes no part in link depth, wakes, waits, Stop, archive or delete. A carry-over
is in force until its target is deleted or its first prompt is withdrawn or restored away; then the
source's tasks count as open again. Undoing that restore puts it back in force. The reversible
`archive` changes nothing.

`carriedTo.moved` is `true`, and otherwise absent, while no visible turn started on the source after
the carry-over `carriedTo` follows: the source's last turn has a lower row than that carry-over's first
prompt. A withdrawn or restored-away turn does not count.

`carriedTo` names the latest target that still holds tasks. When a middle conversation B of A, B, C is
deleted, or its first prompt is withdrawn, the tasks it passed on to C (matched by subject) stay
carried: `carriedTo` of A names C and, once B is deleted, `carriedFrom` of C names A. The tasks B did
not pass on reopen on A. A delta reaches every conversation above and below a changed one.

- Carried tasks leave the source's `openTasks` one by one. A `TaskCreate` task matches on its tool
  call and subject, an entry of a rewritten list (`TodoWrite`, `update_plan`) on its subject. A list
  entry that was finished or dropped is released, so it counts when it is planned again. A changed
  subject counts as a new task.
- The target's `openTasks` are the carried tasks, all pending, until its agent creates its own list.
- Restoring the source keeps its carry-over. What it still matches is worked out again from the lists
  that are visible after the restore, so undoing a restore gives the tasks back to the target, and a
  task that was planned again stays open on the source.
- `gent_chat_list` reports `carriedFrom`, and `gent_chat_history` can read every conversation above it.

`gent chat carry-over --conversation-id <id>` sends the intent.

# Titles and recaps

Gentd writes the summary's `title` and `recap` with a model, for every provider. It considers a chat
only when a turn the user started completes: never on a timer, at startup, when a chat is opened, for
a goal continuation, for a turn the provider started, or for a prompt another agent sent. Temporary
and deleted conversations are skipped.

The decision reads the ledger and costs nothing (`gent-runtime` `conversation_summary_due.rs`).
Material is the text said since the last request, at most 4,000 bytes per message, plus 700 for each
file read or edited.

- A missing title is due with the first text, a missing recap with 3,000 of material or five new user
  turns.
- Later both are due together after `n` new user turns that also bring 600 times `n` of material. `n`
  is a third of the chat's turns at the last request, at least 6 and at most 30.

One call asks for the texts that are wanted and not for the others. It carries the current title and
recap and only the new messages, without tool output, in at most 6 KB; the latest user messages come
first when they do not all fit. A title is at most 60 bytes, a recap 200. A title the user chose, or a
chat was created with, is never asked for or replaced, also when it is chosen while the model writes.

The call runs on the provider and account of the completed turn with `haiku` or `gpt-6-luna`, and
never on another model. When it fails the texts stay, and the material waits for the next `n` turns.
A Claurst chat uses its own local model while it is loaded; a summary never loads one. It waits while
any Claurst turn runs, and a new message drops the request, which starts over afterwards. When the
model is not loaded or gives no usable answer, a missing title is the first request and a missing
recap the last three messages. The contained model of a sandboxed Claurst chat takes one request at a
time and cannot stop one early, so it is never asked and such a chat uses those simple texts.

A restore that undoes a turn the recap was written from removes the recap. The next completed user
turn can write one from what is left.

`conversation_summary_points` holds, per conversation, the transcript cursor the texts cover, the
cursor of the last request and the user turns until then. An upgrade starts every existing
conversation at its last message, so it becomes due only through new turns.

## Switches

Clients negotiate `conversation-summary-settings-v1`. `readConversationSummarySettings{requestId}`
and `changeConversationSummarySettings{requestId, titles?, recaps?}` both reply
`conversationSummarySettings{requestId, titles, recaps}`. Both switches start on and belong to the
Gentd that owns the conversations, so a paired device reads and changes the owner's. An omitted field
stays as it is, and repeating a change is harmless. Off means no model call for that text; a text
already written stays in the summary, and a client hides it if it should not show.

# Provider usage

Clients negotiate `provider-usage-v1`. `readProviderUsage{requestId}` replies
`providerUsage{requestId, providers:[{provider, accountId?, updatedAtUnixMs,
limits:[{window, windowMinutes?, usedPercent?, resetsAt?, exhausted}]}]}`: `resetsAt` in Unix seconds.
The read asks the provider for every account at once, waits at most about 10 seconds and replaces that
account's windows with the answer; an account whose provider did not answer keeps its stored windows, so
`updatedAtUnixMs` tells how old they are. Turns also record the windows their provider reports. A window whose reset has passed is left out. Codex windows are `primary` and `secondary`
(`<limitId>:primary` for a separate model limit); Claude windows are its own `rateLimitType` names, and
`seven_day_<model>` for a weekly limit of one model.
`usedPercent` is absent when the provider did not report it. A row with `accountId` belongs to an added
account (`docs/provider-accounts.md`); a row without it belongs to the default account.

# Resume at reset

With `resumeAtReset` enabled (default off), a turn that fails with `providerRateLimited` and a known
`resetsAt` schedules `usageLimitResume` at the reset plus 5 to 35 seconds. If the provider is still
limited, Gentd tries again 2, 5 and 15 minutes later, never before a later reset, and then stops. A
usage-limited goal is resumed through its own `Resume` control; any other turn receives one
continuation prompt with origin `{"kind":"usageLimitResume","resumesTurnId"}`. A user
prompt, Stop, archive or opting out cancels the wait, and so does a Stop that arrives after the
limited turn has ended or before its wait is scheduled. A due wait on a goal that is already active
is dropped. The clock compares wall time after each relevant commit and at most every 60 seconds
while a deadline is pending, so host sleep delays a resume until the host wakes but never makes it
early or loses it.
