# How a decision was settled

Every `decisionSettled` activity fact that Gentd records for a permission or question it relayed
carries `outcome`:

```json
{"type":"decisionSettled","conversationId":"c1","runId":"run-3","turnId":"turn-12","hostEpoch":1,"cursor":251,"decisionId":"decision-12","outcome":"skipped"}
```

| outcome | when |
|---|---|
| `allowed` | the user approved it (any approve response), or answered a question with its answers as `input` |
| `denied` | the user denied a permission |
| `skipped` | the user answered a question (a tool that needs a user response, such as `AskUserQuestion`) with `deny` |
| `cancelled` | it ended without the user's answer: its turn or child ended, Stop, a stale or undeliverable answer, a broken provider pipe, or Gentd restart recovery |

`outcome` is absent on facts recorded before this field existed and on a settlement the provider
reported itself (Gent local's `decision_settled`). Treat an absent `outcome` as unknown, never as
`cancelled`. The matching `decisionPending` fact still carries the request, so a client can render
"Skipped" for a question and "Denied" for a permission from `outcome` alone.

## Files on an answer

With `agent-chat-answer-attachments-v1` and `agent-chat-permissions-v1`, the `response` of `respond`
and `respondLinked` may carry files that were uploaded as attachments before:

```json
"answerAttachments":[{"question":"Which layout?","attachmentIds":["attachment-1"]}]
```

Gentd saves each file under `.gent/attachments` in the folder of the chat that asked and adds
`Attached file: <name of the saved file>, saved at <path>` to that question's answer. The provider gets the path only.
The receipt keeps the answer as it was given, and `decisionSettled` carries `answerAttachments` with
each question and its files (`attachmentId`, `displayName`, `mediaType`, `byteLen`).

`answerAttachmentUnavailable` (unknown or incomplete upload) and `answerAttachmentNeedsWorkspace`
(the folder is missing or cannot hold files) are found before the answer is recorded, so the question
stays open and the same answer can be sent again. A file on a denial, on a question that was not
asked, on a question with a `valueType`, or on an answer that grows past 16 KiB is
`agentChatPermissionInputInvalid`.
