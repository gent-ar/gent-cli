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
   page reaches the first turn: restore the rest from cursor zero.
2. Pick a boundary `S = firstProjectionCursor` and send
   `conversationWindowRequest{requestId, conversationId, fromCursor:{value:S}}`. The answer
   `conversationWindow{requestId, conversationId, fromCursor, lastTurn, carried}` names the turn
   before `S` (`lastTurn`: `turnId`, `runId`, `phase`, …) and carries the immutable projection
   deltas below `S` that a fold starting at `S` still needs: every fact of each turn still open,
   of each turn holding a pending decision (with its full request), of each turn that recorded
   subagent or command work the run's live status still counts as running (the same work that
   sets `subagentWork`, `commandWork` and `backgroundWorkRunning`), even when that turn settled,
   and of each turn that also has facts at or after `S`; the latest `goalUpdated`, `planUpdated` and `summary`; the latest
   32 `sideQuestionSettled`; and the conversation's linkage facts. Queued prompts, steer requests and rejections, held admissions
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

## Work a previous Gentd left open, and conversation times

Startup recovery closes every piece of work an earlier host epoch left open, once, with ordinary
immutable facts, so a restore from pages or a window sees it closed and a client needs no
settle-on-restore rule. A command whose latest phase in the conversation is `background` gets
`failed` with a `gentdRestarted` notice. Then, per turn, a tool whose latest `toolActivity` in
that turn is `started`, `waitingPermission` or `background` gets `toolActivity` `interrupted`
in that turn, and a `subagentStarted` child without an end gets
`workPhase{kind: subagent, phase: interrupted}`. A turn the provider opened itself (no prompt)
that is still open gets `terminal{phase: failed}` with the `gentdRestarted` notice. Work recorded
in the current epoch is never touched, and reads never write.

Recovery never moves `summary.updatedAtUnixMs`. It is the time of the conversation's last
activity (its last projection fact, within seconds of its last transcript event), so a list can
use it as the last-activity time of a conversation whose transcript it has not loaded. Every
transcript event read (pages, windows, tails, follows, turn follows) carries `recordedAtUnixMs`;
events recorded before Gentd stored that time carry null.
