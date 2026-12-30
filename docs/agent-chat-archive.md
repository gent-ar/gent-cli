# Conversation archive

Clients negotiate `agent-chat-archive-v1` and send `archiveConversation` with `requestId`,
`receiptId` and `conversationId`. Gentd replies `conversationArchived` with `requestId`, the
settled `receipt` and `conversationId`. Retrying with the same receipt returns the original
receipt; a new receipt for an archived conversation also succeeds and changes nothing. An unknown
conversation is rejected with `conversationNotFound`; a client that did not negotiate the
capability gets `unsupportedCapability`.

Archiving appends one row to `archived_conversations` (schema v30) in the same transaction as the
receipt. Nothing is deleted: the ledger stays append-only and every committed cursor stays valid.
Conversation lists (`gent conversation list`) leave archived conversations out. Summary, detail,
transcript, activity and projection follow reads keep working. A new prompt is rejected with
`conversationArchived`.

`gent chat archive --conversation-id <id>` sends the intent.

# Selection summary deltas

A selection switch and a conversation configuration save, from any client, append a `summary`
projection event in the same transaction. `followConversation` turns it into a top-level delta
`{"type":"summary","body":{"cursor":{"value":N},"runId":"<current run>","summary":{...}}}` whose
summary is the conversation summary a detail read returns. A follow after that cursor never
replays it, so a client restored from a snapshot and following from its cursor applies it once.

# Conversation rename

Clients negotiate `agent-chat-rename-v1` and send `renameConversation` with `requestId`,
`receiptId`, `conversationId` and `title`. Gentd trims the title; `null`, an omitted title or one
that trims to nothing returns the conversation to its automatic title. A title longer than
`MAX_CONVERSATION_LABEL_BYTES` (120) or holding a control character is rejected with
`titleInvalid`, an unknown conversation with `conversationNotFound`. Gentd replies
`conversationRenamed` with `requestId`, the settled `receipt`, `conversationId` and the stored
`title` (`null` when cleared). Retrying with the same receipt and title returns the original
receipt; the same receipt with another conversation or title is refused. A rename is accepted
while a turn runs.

A chosen name is a completed `title` conversation artifact with provider `user`, written in the
receipt's transaction and superseding the conversation's latest title. Clearing supersedes a
chosen name with a pending `user` title, so the summary shows no title until the next completed
turn generates one; clearing a conversation that has no chosen name changes nothing. The
summarizer asks for a title only while no completed title exists, and every artifact must
supersede the latest artifact of its kind, so a title generated from a read taken before the
rename is refused and never replaces the chosen name. A rename that changes the title appends a
`summary` projection event in its transaction, so `followConversation` delivers the new title as a
`summary` delta and summary reads return it. Generated titles append no event. No schema change.

`gent chat rename --conversation-id <id> [--title <name>]` sends the intent.

# Temporary conversations

Clients negotiate `agent-chat-temporary-conversations-v1` to send `createConversation` with
`"temporary": true` and to send `discardConversation` with `requestId` and `conversationId`.
Gentd replies `conversationDiscarded` with the same `requestId` and `conversationId`. Without the
capability both are refused with `unsupportedCapability`; an omitted or `false` flag creates a
normal conversation.

A temporary conversation is one row in `agent_chat_temporary_conversations`, written in the
create transaction with the event cursor at creation. Turns, streaming, configuration, selection
switches and interrupt work as for any conversation, but the conversation index, summary changes
and workspace peers leave it out, so no client or paired device lists it.

Providers keep nothing on disk for it: Claude is launched with `--no-session-persistence` and
Codex threads start with `ephemeral: true` (both verified on the installed CLIs, Claude 2.1.358 and
Codex 0.170.0, and in the pinned Codex 0.180.0 schema). A respawn that cannot resume recovers the
way an unavailable session does, with a fresh session and the history Gentd holds. No title or
recap is generated.

A discard of a normal conversation is refused with `conversationNotTemporary`; a discard of a
conversation that no longer exists succeeds and changes nothing. Otherwise one transaction marks
it discarded, which refuses new prompts, and settles its queued dispatches. Under the lifecycle
router lock, the Claude and Codex warm pools then stop every process of the conversation, running
or idle, and the Claurst lifecycle drops its prompts and stops its runtime under its own lock; the
purge runs while both are held. One transaction deletes its runs, turns, messages, dispatches,
transcript, activity, projection, lifecycle facts, events recorded after its creation,
configuration, state, titles, goals, plans, checkpoints, file edits, side questions and links.
Receipts, which hold only a digest, stay.

Every startup fence purges each temporary conversation left from an earlier run, discarded or not,
in the fence transaction.
