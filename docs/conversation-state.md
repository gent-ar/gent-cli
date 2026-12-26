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

# Provider usage

Clients negotiate `provider-usage-v1`. `readProviderUsage{requestId}` replies
`providerUsage{requestId, providers:[{provider, accountId?, updatedAtUnixMs,
limits:[{window, windowMinutes?, usedPercent?, resetsAt?, exhausted}]}]}`: the latest fact of each provider window, `resetsAt` in Unix
seconds. A window whose reset has passed is left out. Codex windows are `primary` and `secondary`
(`<limitId>:primary` for a separate model limit); Claude windows are its own `rateLimitType` names.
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
