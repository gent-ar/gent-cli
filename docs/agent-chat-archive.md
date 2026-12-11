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
