# Goals

A goal is one durable, revisioned objective per conversation (`conversation_goals`). Gentd keeps
the agent working on it by admitting a hidden continuation prompt (origin `goalContinuation`)
after the agent finishes, and stops when the goal leaves `active`. Pure rules live in
`gent-core` `goal.rs` and `goal_pursuit.rs`; `gent-runtime` `goal_pursuit.rs` reads the ledger
and admits; `gentd` `goal_pursuit_host.rs` ticks after each ledger commit.

## Continuation rule

- GOAL-C1: A continuation is admitted only when the goal is `active` and nothing the agent waits for
  is running. The goal waits while:
  - a prompt-backed turn is open, pending, held or awaiting readiness, a turn the provider started
    itself is live, or a background child agent is live, also after the turn that started it. A Gent
    local agent is live from the moment its `Agent` tool runs in the background: Claurst names it as a
    child only when it calls its first tool. `backgroundWork.subAgents` counts the same agents.
  - a background child agent or command ended less than 10 seconds ago
    (`PROVIDER_ANSWER_SECONDS`) and no later turn has started, for every provider. Claude answers
    such an end with a turn of its own, observed 0.1 to 0.2 seconds later; that turn replaces the
    continuation. An end nobody answers, such as that of a stopped task, is followed by exactly one
    continuation when the time is up. The time counts from the end recorded in the ledger, and
    Gentd wakes when it is up. A Gentd restart ends this hold, because the provider that could
    answer is gone.
  - a Gent chat the conversation created has an open turn, including one waiting on a permission or
    a question, or waits on chats it handed work to; or a finished one still owes this conversation
    its wake. The wake prompt replaces the continuation.
  - a Gent chat the conversation sent a message to has an open or queued turn. Only that chat's own
    turns count, never what it waits for, so two chats that message each other never block each other.
  - a background command of the conversation runs and the agent answered the last continuation
    without calling a tool, which the continuation prompt asks for when it is only waiting. The end
    of any of its background commands continues it, by the rule above. A user prompt, a set, a resume or a Gentd restart ends
    the wait too. A turn that called a tool continues, so a dev server never stops a goal that works.
    Gentd cannot tell a tool call that only polls from work, so the prompt also asks not to poll.
- GOAL-C2: One continuation per turn end. Its request id is `goal-continuation:<goal>:<ordinal of
  the accounted turn>`, so repeated ticks after one turn end admit it once.
- GOAL-C3: A prompt the user sends or queues while a goal is active runs first; the continuation
  waits until that prompt's turn has ended.
- GOAL-C4: Only a natural end keeps a goal going. When the latest turn of an active goal ends
  `interrupted` or `cancelled`, or `failed` without a provable dispatch (a turn cut short by a
  Gentd restart reads `interrupted`), and no later turn follows it, the goal becomes `paused`
  with reason `turnInterrupted` and nothing is admitted. A queued prompt withdrawn or cancelled
  before it ran is not a turn end and neither keeps nor pauses the goal. Restore, follow,
  reconnect and startup never admit a new continuation by themselves; a continuation admitted
  before a restart that never started is woken once and keeps its request id. The user resumes the goal to
  continue. Clients label it "Paused because the turn was interrupted" and offer Resume.
- GOAL-C5: Stop pauses the goal (`userStopped`). Send now interrupts with a queued prompt that
  follows, so it never pauses the goal (`docs/agent-chat-turn-steer.md`).
- GOAL-C6: `paused`, `blocked`, `usageLimited`, `budgetLimited`, `setAside`, `complete` and `cleared` goals
  are never continued. Provider failures block the goal and a spent token budget limits it.
- GOAL-C9: Twenty continuation turns in a row without the user pause the goal
  (`paused`, reason `noProgressLimit`). Only the user proves the goal is still worth pursuing:
  a completed user prompt turn, a set or a resume resets the count (`turnsWithoutProgress`), and
  an agent report ends pursuit on its own. An automatic usage-limit resume the user turned on for
  that chat resumes the goal, so it resets the count too. Tool calls and tokens do not reset it: a weak model
  can search forever without moving the goal, and local models report no tokens, so neither
  signal can stop such a loop. One continuation is a whole agentic turn, so twenty is hours of
  real Claude or Codex work. A continuation answered by waiting for a command never raises the
  count above one.
  A stalled continuation counts as ten: its turn completed without a single tool call while
  nothing the agent waits for runs or just ended (the conversation is quiet, GOAL-C1). So two
  stalled continuations without the user pause the goal, and a stall leaves ten turns for work
  that calls tools. Such a turn did nothing: it read the whole context again to answer in text,
  most often that it is done or blocked when it cannot or does not report so with
  `gent_goal_update`. So every continuation prompt first asks for that report. Every further continuation repeats that answer at full context cost. The
  first stall is still continued once, because a model may describe its next step before taking
  it. The bound never depends on the model reporting. The user resumes to grant twenty more.
  Clients label it "Goal stopped without confirming it finished" and offer Mark goal done and
  Resume.
- GOAL-C7: Setting or resuming a goal while the conversation is quiescent starts work at once:
  the set or resume is the user's request to continue.
- GOAL-C8: The goal reaches the provider inside the continuation prompt and in the goal note of a
  user prompt (GOAL-F3).

## Follow-up rule

The user's next message answers a stopped goal, so a goal never stays blocked behind a
conversation that moved on.

- GOAL-F1: A user prompt sets a stopped goal aside (`setAside`, reason `userContinued`) and
  dismisses a `complete` one (`cleared`, same reason), in the transaction that saves the prompt.
- GOAL-F2: It never changes an `active` goal, nor one the user paused (`userPaused`).
- GOAL-F3: While the conversation has an unfinished goal the user did not pause, the provider
  receives the user's text followed by a `<gent-goal-note>` with the objective and what the agent
  may do. The note also follows an automatic usage-limit resume. The transcript, restores and
  forks hold only the user's text. A slash command and a prompt that would pass the prompt limit
  carry no note.
- GOAL-F4: A prompt queued before the goal settled applies F1 when its dispatch starts.
- GOAL-F5: A goal the agent leaves aside is never continued and never asks for attention. The
  user resumes, completes or clears it at any time.
- GOAL-F6: After a goal was completed and the user wrote on, every prompt carries a goal note
  saying that the conversation has no goal and that the agent may set the next one for work that
  needs several steps. It ends with the next goal, and never follows a goal the user cleared.

## Completion

- GOAL-D1: A goal is achieved only when the agent says so: `gent_goal_update` with status
  `complete` during a live turn of the goal's conversation (reason `modelCompleted`), or when the
  user marks it done (`complete` request, reason `userCompleted`). Gentd never
  infers completion from assistant text. `blocked` (reason `modelBlocked`, with a note) stops
  pursuit until the user resumes. The user stops pursuit with pause, Stop or clear.
- GOAL-D2: A report is accepted only while the conversation has a live turn or a live child
  agent, including a provider-started turn; otherwise it is rejected `goalNoActiveTurn`.
- GOAL-D3: The agent completes any unfinished goal. It resumes only a `setAside` goal (reason
  `modelResumed`), so it never overrides a pause, and never restarts a goal without a newer user
  message. A spent token budget refuses the resume with `goalBudgetExhausted`.
- GOAL-D4: `setAside` and the reasons `userContinued`, `userCompleted` and `modelResumed` reach a client's
  goal, summary and activity reads only when it offers `conversation-background-work-v1`. Without it they
  name the nearest value 0.7.20 knows
  ([Work that runs in the background](conversation-state.md#work-that-runs-in-the-background)).

## Agent tools (`gent-goal` MCP server)

`gent mcp goal` serves the goal domain of `gent_types::internal_tools`. Gentd launches it with
`--conversation-id <launch conversation>` like `gent-chat`, so every call acts on the calling
conversation's goal; a model cannot name another conversation. Gentd trusts these tools as owned
internal tools: they run without a permission prompt, like the `gent-chat` tools.

- GOAL-M1: `gent_goal_get` returns the conversation's current goal, or `null`.
- GOAL-M2: `gent_goal_set {objective, tokenBudget?, replace?}` sets the conversation's goal
  through the same `GoalService::set` path as `/goal`. It refuses with the tool code
  `goalAlreadySet` while the conversation has an unfinished goal (any status but `complete` and
  `cleared`) unless `replace` is `true`, which clears the old goal (`userReplaced`). Set a goal
  when the user asked for a persistent objective, or follows a finished goal with more work that
  needs several steps. The server's MCP `instructions` say so, because clients may load tool
  descriptions only on demand.
- GOAL-M3: `gent_goal_update {status: complete|blocked|active, note?, goalId?}` reports on the
  conversation's goal. A `goalId` naming any other goal is refused `goalMissing`.
- GOAL-M5: `gent_goal_update` is marked `anthropic/alwaysLoad`: an agent that first has to search
  for it tends to report only in text, which settles nothing.
- GOAL-M4: A refusal is an MCP tool error whose text is a JSON object `{"code", "message"}`.
  `code` is a `GoalRejectionCode` name, or one of the tool-only codes `goalAlreadySet` and
  `goalConversationMissing` (the server was launched without a conversation).

## Typed refusals

Every goal request is answered with `goal` or `rejected {requestId, code}`; Gentd never answers
a well-formed goal request with an untyped error. Codes (`gent-protocol` `GoalRejectionCode`):
`goalInvalid`, `goalMissing`, `goalRevisionMismatch`, `goalNotActive`, `goalNotResumable`,
`goalBudgetExhausted`, `goalNoActiveTurn`, and:

- GOAL-E1: `goalObserverDisabled`: Gentd runs as an observer and has no goal authority.
- GOAL-E2: `goalConversationMissing`: the conversation does not exist or has no run yet.
- GOAL-E3: `goalUnavailable`: Gentd is shutting down, its epoch moved, or storage failed, is busy
  or is full. Gentd logs the underlying error to its stderr; retrying later may succeed.

Wire shape: `{"type":"rejected","body":{"requestId":"<id>","code":"<code>"}}`, both on the
`goal` endpoint and inside a `goalRejected` command error, whose `message` is the code.

A refused `goal` command intent fails with `goalRejected` whose `message` is the same code.
Agent goal changes reach clients as ordinary `goalUpdated` facts.
