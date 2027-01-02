# Flutter consumer handoff: side questions, downloads and long conversations

This continues [flutter-handoff-v1.md](flutter-handoff-v1.md).

## Side questions and model downloads

A side question that settles appends one activity fact to its conversation's projection:
`{"type":"sideQuestionSettled","conversationId","runId","turnId","hostEpoch","cursor",
"sideQuestionId","askReceiptId","status":"answered|failed|cancelled","answer","failureCode",
"failureReason"}`. A `failed` fact carries `failureCode`: `providerBusy` (the provider was
running a turn), `providerUnavailable` (no runtime or executable could answer) or
`providerFailed` (the provider ran and failed). Every `failed` side question carries
`failureCode`, in this fact and in the `asked`, `cancelled` and `sideQuestions` records
(`{"sideQuestionId","conversationId","question","status","answer","failureCode","failureReason",
"createdAtUnixMs"}`, `failureCode` null unless `failed`). `failureReason` is diagnostic text only;
render the code. Claurst answers side questions only between turns:
its catalog `/btw` reports `availability.blockedWhileTurnActive: true`, and an ask while a turn
runs is rejected before acceptance as `{"type":"error","body":{"code":
"sideQuestionBlockedByActiveTurn","message":…}}`. Between turns Claurst answers with the
conversation's selected local model, loading it first when it is not loaded, so the first answer
after a restart takes the model's load time. Claude and Codex answer during a turn.
`askReceiptId` is the `receiptId` the client sent in `askSideQuestion`, so a fact that arrives
before the `asked` reply is matched by that id; the reply's `sideQuestionId` is not needed. It is
an immutable projection fact, so a restore from pages sees settled answers and followers need no
side-question poll.

While a prompt is held for a model download, the held prompt's own waiter appends
`{"type":"modelDownloadProgress",…scope,"modelId","messageId","receiptId","downloadedBytes",
"totalBytes","phase":"downloading|verifying|ready|failed"}` to that prompt's conversation. A
follower never becomes a download holder. It is emitted on every phase change and at most once
per hundredth of `totalBytes` while downloading; `verifying` means every byte arrived and the
digest is being checked. `ready` is followed by `promptReleased`, `failed` by `promptCanceled`;
a prompt the user cancels ends with `promptCanceled` alone.

## Opening a long conversation from a turn boundary

With `agent-chat-projection-window-v1`, a client restores a long conversation from a turn boundary
instead of folding from cursor zero:

1. `conversationTurnCursorsRequest{requestId, conversationId, beforeCursor?:{value}, limit<=200}`
   answers `conversationTurnCursors{requestId, conversationId, turns:[{turnId, runId,
   firstProjectionCursor, firstTranscriptCursor, firstActivityCursor}], nextBeforeCursor}`,
   newest first. Page older turns with `beforeCursor: nextBeforeCursor`. A page holds only the
   turns whose window, from their `firstProjectionCursor` up to `beforeCursor` (or the head), fits
   in 10,000 projection facts and 8 MiB of stored payload, and always at least the newest turn
   (reaching further back only while the window's carry would exceed 4096 facts), so
   a page can be shorter than `limit` while `nextBeforeCursor` is set. A set `nextBeforeCursor`
   means older history exists: start the window at the oldest returned turn. A null one means the
   page reaches the first turn: restore the rest from cursor zero. Imported history is stored as one
   turn, so each imported question is a boundary of its own: several entries of a page can name the
   same `turnId`, each with its own `firstProjectionCursor`.
2. Pick a boundary `S = firstProjectionCursor` and send
   `conversationWindowRequest{requestId, conversationId, fromCursor:{value:S}}`. The answer
   `conversationWindow{requestId, conversationId, fromCursor, lastTurn, carried}` names the turn
   before `S` (`lastTurn`: `turnId`, `runId`, `phase`, …) and carries the immutable projection
   deltas below `S` that a fold starting at `S` still needs: every fact of each turn still open,
   of each turn holding a pending decision (with its full request), of each turn that recorded
   subagent or command work the run's live status still counts as running (the same work that
   sets `subagentWork`, `commandWork` and `backgroundWorkRunning`), even when that turn settled,
   and of each turn that also has facts at or after `S`, except imported history, whose entries are
   each complete; the latest `goalUpdated`, `planUpdated` and `summary`; the latest
   32 `sideQuestionSettled`; the current task list; and the conversation's linkage facts. The task list is the
   latest `TodoWrite` or `update_plan` `toolActivity` plus, after it, each top-level `TaskCreate` with its
   final `toolOutput` (it holds the `Task #N` id) and each task's `TaskUpdate` facts that set its subject or
   latest status, at most 512 facts, dropping whole tasks oldest first. These facts name turns before `S`:
   use them for the task list only, never as transcript rows. Queued prompts, steer requests and rejections, held admissions
   and queued questions are facts of those turns, so they arrive here.
3. Fold `carried`, then `followConversation{afterCursor:{value:S-1}}` to head. Permission policy
   and grants stay on their own read.

Every read is index-backed. All are independent of history length except the open-work read,
which folds each run's subagent and command lifecycle facts exactly as the live status does. More than 4096 carried facts is
rejected as `projectionWindowTooLarge`; restore from cursor zero then.

A follow and a window merge the consecutive partial output of one command into one delta per
kind: a `toolOutput` activity fact, a `toolActivity` transcript event and a `toolOutputDelta`
lifecycle event, each with the texts joined in order (at most 1 MiB) and the cursor of the last
fact merged. Appending partial text in order reduces to the same output, so a 45 MB command
reaches a client as about 45 deltas of each kind instead of thousands. Cursors stay increasing but
skip the merged ones. A lifecycle event never carries more than 64 KiB of provider text.

`lookupReceipt` for an accepted prompt also returns `prompt.delivery`
(`queued|awaitingReadiness|awaitingProvider`; a stored queue intent reads
`queued` and a stored send reads `awaitingReadiness`).


## Summaries of every conversation

With `agent-chat-summary-follow-v1`, `followSummaries{requestId, afterCursor:{value}}` streams a
`summary` delta whenever a conversation that is not archived is created, even before its first turn,
or changes its summary: a rename, a cleared name, a generated title or recap, a selection switch or
a saved configuration, made by any client. Each delta carries the latest summary of one conversation; `afterCursor:{value:0}` first
reports every conversation that has one. Resume from the highest delta cursor received.

## Bounded restore and the full output of a command

With `agent-chat-bounded-output-v1` a restore can skip the bulk of long command output and read it
on demand.

- `followConversation{requestId, conversationId, afterCursor:{value}, boundedThrough:{value:T}}`
  follows as usual, but up to and including `T` (use the snapshot cursor of the restore):
  - the `toolActivity` transcript copies and `toolOutputDelta` lifecycle copies of streamed partial
    output are left out (the `toolOutput` activity facts carry the same text);
  - a command whose partial output in the range exceeds 64 KiB delivers only its last 64 KiB. The
    first delivered part is `{"type":"toolOutputTail","body":{"cursor":{value},"fact":<the
    toolOutput activity fact, its text cut to the tail>,"totalBytes":N,"omittedBytes":M}}`; any
    later parts of that tail are ordinary `toolOutput` activity deltas. Fold the fact as an output
    delta and remember `totalBytes`/`omittedBytes` for that `toolUseId`;
  - the delta at `T` is always delivered, so a client waiting for `T` reaches it.
  Without the capability `boundedThrough` is ignored and the follow is the full one.
- A follow on a connection that negotiated the capability is lean after `T`, or after
  `afterCursor` when it sends no `boundedThrough`. Durable facts, pages, windows and restores are
  unchanged; only these live deltas shrink:

  | Streamed partial output after the cursor | Full follow | Lean follow |
  |---|---|---|
  | `toolOutputDelta` lifecycle copy | delivered | never delivered |
  | `toolActivity` partial transcript copy followed in the same read by an activity delta | delivered with text | left out; that activity delta's body carries `"transcriptCursor": <the copy's event.cursor>` |
  | any other `toolActivity` partial transcript copy | delivered with text | delivered with `"text": ""` |
  | `toolOutput` activity fact | delivered | delivered with its text |

  A live chunk of command output is one frame instead of three. Fold `transcriptCursor` exactly as
  a transcript event at that cursor (advance the transcript cursor when greater, then settle a
  turn terminal waiting for it), after folding the fact. Every transcript cursor of the full
  follow still reaches the client, and projection cursors stay increasing.
- `toolOutputRequest{requestId, conversationId, toolUseId, offset, limit<=1048576}` answers
  `toolOutputPage{requestId, conversationId, toolUseId, offset, text, totalBytes, nextOffset}`:
  UTF-8 bytes `[offset, offset+limit)` of the command's output, cut to whole characters (`offset`
  in the answer is where the text really starts), `nextOffset` null at the end. The output is the
  command's streamed partial parts in order, or its final text when it streamed none. Page from
  `0` with `nextOffset` to rebuild it byte for byte, or read the last `omittedBytes..totalBytes`
  window first. `toolOutputLimitInvalid` rejects a zero or oversized limit.

## Live state on every read, and conversation times

Gentd writes nothing at startup except its new epoch, and nothing is ever settled on restart. A
turn, tool, child, command or decision an earlier Gentd left open is ended when it is read: the
facts stay as they were written, and every reply that hands a client a range of facts says what is
live now and how each item in that range ended. Clients take this as given and never infer
liveness from facts.

`conversationSnapshot.snapshot.liveness`, `conversationWindow.liveness`:

```
{"ownerEpoch": 7,
 "liveTurn": {"runId", "turnId", "state": "running|waitingPermission|waitingQuestion|compacting"} | null,
 "liveWork": [{"kind": "tool|child|command", "runId", "turnId": string|null, "workId"}],
 "ended": [<endedItem>]}
```

- `ownerEpoch` is the epoch of the Gentd that answered. Send it as `followConversation.ownerEpoch`.
- `liveTurn` is the conversation's open turn in this epoch, or null. Only it may show a running
  indicator; a turn the reply does not name is not running.
- `liveWork` is every tool, subagent and command of the whole conversation still running in this
  epoch, whatever range the reply covers.
- `ended` covers the items opened in the reply's range: the snapshot's tail facts, or a window's
  `carried` facts plus the facts from `fromCursor` through `throughCursor` (the head when absent).
  An item is listed when it ended only by derivation (its Gentd died), or when its ending fact lies
  after the range (filed under a later turn, or a turnless `childTerminal`/`commandTerminal`), so
  a page shows it ended without loading later pages. An item that ended inside the range is not
  listed; its fact is in the range.

`endedItem` is tagged by `kind`; `endCursor` is the projection cursor of the ending fact, or null
when the end is derived:

| `kind` | fields | derived end |
|---|---|---|
| `turn` | `runId, turnId, phase, cause, notice, endCursor` | `phase: interrupted`, `cause: gentdRestarted`, `notice` |
| `tool` | `runId, turnId, toolUseId, phase, notice, endCursor` | `phase: failed`; a `background` command also carries `notice` |
| `child` | `runId, turnId?, childId, phase, endCursor` | `phase: interrupted` |
| `command` | `runId, turnId?, commandId, phase, endCursor` | `phase: interrupted` |
| `decision` | `runId, turnId, decisionId, outcome, endCursor` | `outcome: cancelled` |
| `steer` | `runId, turnId, messageId, receiptId, outcome: requeued, reason: null` | the prompt is queued again and runs next |
| `linkedConversation` | `childConversationId, phase` | the linked chat's derived turn phase |

`notice` is `{"failureCode": "gentdRestarted", "text"}`. Show `text` as the turn notice: "Gentd
restarted while this turn was running." for a turn and "Gentd
restarted, which stopped a background command this turn had started." for a background command.
Turn terminals and live reads also type such a turn `terminal{phase: interrupted, cause:
gentdRestarted}`; `gentdRestarted` is a new `TurnTerminalCause`.

`conversationWindowRequest{…, throughCursor?:{value}}` bounds a window used to page older history:
`ended` then covers `fromCursor..throughCursor`, and items that end later are listed with their
`endCursor`. Conversation summaries (`summary` deltas, `conversations` and detail reads) carry
`liveTurn` with the same shape, so a list shows live state without loading the conversation. With
`conversation-background-work-v1` they also carry `backgroundWork` (`docs/conversation-state.md`). Offer it
on `summaryRequest`, `detailRequest`, goal and activity requests too: without it they return only what 0.7.20 knew. Show a
conversation as active from `liveTurn` and `backgroundWork`, never from open transcript rows.

A side question a dead Gentd left pending reads `failed` with `failureCode: providerUnavailable`
and no longer counts against the live-question limits. An automation run recorded `running`
reads the status of its conversation's first turn (`success`, `error`, `cancelled`), so a run
whose Gentd died never reads `running` again.

A restart never moves `summary.updatedAtUnixMs`. It is the time of the conversation's last
activity (its last projection fact, within seconds of its last transcript event), so a list can
use it as the last-activity time of a conversation whose transcript it has not loaded. Every
transcript event read (pages, windows, tails, follows, turn follows) carries `recordedAtUnixMs`;
events recorded before Gentd stored that time carry null.

## Selection changes while a turn runs

`switchSelection` with the same provider and preserved context updates the current run in place:
the reply's `runId` equals `parentRunId`, and the chip shows the new selection at once. With no
turn running the change is in effect and only a summary delta follows. While a turn runs, the change
appends `selectionUpdated{selection, previous, state, providerMessage?}` on that turn, and a later
`selectionUpdated` settles it, with `state`: `applying` (the provider is taking it inside the
running turn), `applied` (the provider confirmed it in that turn), `nextTurn`
(it applies from the next turn; `providerMessage` says why when the provider refused it mid-turn)
or `failed` (the provider refused it; `selection` is the restored previous selection, which the
chip shows again, and `providerMessage` is the provider's text). The summary carries
`selectionPending{reason, runningSelection}` while a change waits, with `reason` one of `applying`,
`providerAppliesNextTurn`, `providerChange`, `contextClear`; show "applies next turn" for every
reason but `applying`, and offer cancel as a `switchSelection` back to `runningSelection`.

```json
{"type":"selectionUpdated","conversationId":"c","runId":"r","turnId":"t","hostEpoch":1,"cursor":51,
 "selection":{"provider":"claude","model":"sonnet","effort":"low","mode":"agent"},
 "previous":{"provider":"claude","model":"haiku","effort":"low","mode":"agent"},"state":"applying"}
```

## Reading a sent attachment's bytes

With `attachment-read-v1`, a client reads the bytes of an attachment shown on a user message of a
conversation. Messages carry `attachments[{attachmentId, displayName, mediaType, byteLen}]` and no
path; Gentd verifies the stored blob against its recorded length and SHA-256 before it sends a
byte. Without the capability, show the attachment's icon.

`readAttachment{requestId, conversationId, attachmentId}` is answered by zero or more
`attachmentChunk{requestId, offset, dataBase64}` frames in offset order, then exactly one
`attachmentRead{requestId, attachmentId, byteLen, digestSha256}` that ends the read. Chunks use
the `attachments-v1` upload encoding: standard padded base64 of at most 262144 decoded bytes, with
`offset` the position of the chunk's first byte. A rejection is one
`{"type":"error","body":{"code","message"}}` and no chunk: `attachmentNotFound` (no available
attachment has the id), `attachmentNotInConversation` (it is not on a user message of that
conversation), `attachmentUnavailable` (its blob or record cannot be read) or
`attachmentUnverified` (the blob no longer matches its length or digest).

```json
{"type":"readAttachment","body":{"requestId":"r1","conversationId":"c","attachmentId":"a"}}
{"type":"attachmentChunk","body":{"requestId":"r1","offset":0,"dataBase64":"iVBORw0KGgo="}}
{"type":"attachmentRead","body":{"requestId":"r1","attachmentId":"a","byteLen":8,"digestSha256":"…"}}
```
