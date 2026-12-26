# Queued prompts, Send now and Stop

Gentd owns all three behaviours for Claude, Codex and Claurst. Clients only send intents and
render the facts below.

## A queued prompt

A queued prompt is delivered as soon as possible, in queue order:

- A prompt is admitted when it is saved. An admission that meets a full disk or a busy ledger
  leaves the prompt queued in its place, and Gentd admits it again on its next 15 second pass,
  without a restart or a resend. One case still fails the prompt instead: a ledger that is busy
  at the moment a finished model download releases it.
- Claude and Codex take mid-turn input. While a turn runs, whoever started it, the provider
  lifecycle claims the oldest waiting prompt of the conversation into that turn
  (`claim_for_turn` in `prompt_steer.rs`), whether it was queued or sent while the turn ran, so a
  sent prompt never holds back the queue behind it, and writes it: Claude as a stream-json user
  message with its own uuid,
  Codex as `turn/steer` with `expectedTurnId` and `clientUserMessageId`. It runs under the
  running turn's run, selection and permission policy. Gentd records `promptSteered`, scoped to
  that turn, only when the provider confirms consumption (Claude `command_lifecycle started` or
  the replayed uuid; Codex the `userMessage` item carrying the `clientId`).
- Claude reads a joined message only when the tool calls of its turn have answered. While a joined
  message is written and not started, the driver therefore asks Claude to move the foreground
  command or sub-agent the turn waits on to the background, with the message itself or as soon as
  Claude reports that work as started. Nothing is interrupted: the tool call answers at once, the
  turn reads the message, and the moved work keeps running and reports its end later
  (`docs/background-commands.md`). A command inside a sub-agent stays where it is, because the turn
  waits on the sub-agent. Other tool calls cannot be moved and still finish first.
- A prompt the provider returns unconsumed (Claude `command_lifecycle cancelled`, Codex a
  rejected or unconfirmed steer, or a turn that ends first) goes back to the head of the queue
  and runs next. Claude may instead run a written prompt as its own next turn; Gentd then
  records `promptReleased` and opens that turn without resending.
- A `result` that lists a message uuid Claude never reported as started counts as its start, in
  that turn. When Claude's session reports `idle` while a joined message is still unstarted, the
  driver asks Claude to cancel it; Claude either returns it (`command_lifecycle cancelled`) or
  answers `{cancelled: false}` for a message it does not hold, and both put it back in the queue.
- A joined prompt that was written but not reported as taken up when gentd ended may have run, so
  it is never written again: the next gentd records it as `promptSteered` into the turn it was
  written into, which the restart cut. A prompt that was never written stays queued, in order.
  The same holds while gentd keeps running when Codex exits, or when Gentd itself has to stop a
  provider run. When Claude exits by itself, a prompt it never reported as started goes back to
  the queue, because Claude reports the start before it runs a prompt.
- A Codex steer is never returned silently. When Codex answers `turn/steer` with an error while
  the turn still runs, Gentd records `promptSteerRejected` with reason `providerRejected` and
  Codex's error text in `providerMessage` (once per prompt and turn), keeps the prompt at the head
  of the queue and writes it again a second later, for as long as that turn runs. A steer still
  unconsumed when the turn ends, by `turn/completed` or, for a turn Codex started itself, by the
  thread reporting idle, records `promptSteerRejected` with reason `providerUnconfirmed`
  and runs as the next turn.
- Claurst has no mid-turn input; its queued prompts run as the next turn.
- A write that fails is rejected once (`promptSteerRejected`, `deliveryRejected`) and never
  claimed into a turn again; it runs as the next turn.

The conversation summary carries `queueDelivery` while a turn is running: `joinTurn` when the
running turn's provider takes queued prompts into that turn (Claude, Codex), `nextTurn` when
they wait for the next turn (Claurst, or the conversation has left the account of the running turn).
It comes from `AgentChatProvider::queue_delivery` of the running run and is omitted when no turn runs.

Each `promptQueued` carries its own `queueDelivery`, decided in the transaction that queues it:
`joinTurn` when the conversation has a running turn (a dispatched prompt turn of this host epoch,
or a provider-started turn) whose provider takes queued prompts into it and that turn has no
Send now interrupt marker, the same marker that stops `claim_for_turn`; `nextTurn` otherwise. A prompt
never joins a turn of the same provider on an account the conversation has left, also when it was queued
before that change.

## Remove

`cancelQueuedPrompt` cancels a prompt Gentd still holds in its own transaction
(`promptCanceled`). A prompt already written into a running Claude turn is marked in the
removal's transaction; the Claude lifecycle then writes
`control_request {subtype: cancel_async_message, message_uuid}` for its uuid, and when Claude
answers `command_lifecycle cancelled` the prompt ends `promptCanceled` instead of returning to
the queue. If Claude already took it in, it keeps its `promptSteered` or `promptReleased`.
Codex has no request to withdraw a steered input, so a prompt written into a Codex turn is
rejected with `queuedPromptNotCancelable`, and its `promptQueued` says `cancelable: false`.

## Send now

`steerQueuedPrompt`, `steerQueuedPromptForTurn` and `steerPromptForTurn` all mean Send now, on
every provider. One decision serves all three (`agent_chat_send_now::apply`): the acceptance
transaction finds the turn that is open in the conversation at that moment, whoever started it,
records `promptSteerRequested` and a steer-interrupt receipt for it; the owner then interrupts
exactly that turn, which ends with terminal `cause: steered`. No further prompt joins that turn. The
pressed prompt is claimed first for the next turn, ahead of older queued prompts; prompts that
were written into the interrupted turn and come back unconsumed join it in queue order. With no
live turn the prompt is simply released. A Send now never pauses a goal.

Claude's interrupt is `control_request {subtype: interrupt, cancel_queued: true}`, so Claude
cancels every written, unconsumed message (`command_lifecycle cancelled`) instead of running it
itself; Gentd re-queues or withdraws each one.

`steerQueuedPromptForTurn` and `steerPromptForTurn` still carry `expectedRunId` and
`expectedTurnId`. Gentd accepts them and does not act on them: an ended or stale target is never
a refusal, and a repeat of the same receipt with another target is the same command. A prompt
already written into the running turn can still be sent now. A prompt already requested, claimed,
delivered or started answers success without a second interrupt or fact, and its own turn is
never interrupted. `queuedPromptNotSteerable` remains only for a message that is not in the
conversation or was removed (`promptCanceled`, `promptWithdrawn`).

An interrupt for a Codex turn that Codex has not opened yet is kept and written once Codex opens
that turn.

## Stop

`interrupt` records its receipt and, in the same store transaction
(`agent_chat_stop::stop`), withdraws every queued prompt of the conversation the provider has
not been handed: its dispatch settles, its queued turn ends `cancelled`, and
`promptWithdrawn` is appended in queue order with the prompt's `text` and attachment
references. Prompts already written into the turn are marked, and whatever the provider reports for a marked
prompt withdraws it: returned, taken into the stopped turn, or picked as the provider's own next
turn because the result and the interrupt crossed. In that last case Gentd also interrupts that
provider turn and records none of its output, and a prompt sent after the Stop starts once it has
ended. A prompt reported taken up before the Stop stays delivered. A sent prompt that no provider
has been handed ends with an `interrupted` turn. A Stop whose `expectedTurnId` has already ended
still covers the queue behind it, including a queued prompt that began its turn meanwhile; it
answers `interruptTurnEnded` only when nothing followed that turn. Queued goal continuations end with
`promptCanceled`. Withdrawn prompts are settled, so nothing delivers them again, including
after a daemon restart. The same transaction appends `interruptRequested` for every turn of
the conversation that is still open (running, launching or waiting), except a prompt's turn that
was written into the running turn. A Stop retried with the same receipt appends nothing more.
The turn then ends `interrupted` without a cause. A Claurst turn whose runtime is still
launching ends at once: the lifecycle drops the launch, which finishes in the background and
stays warm for the next prompt, and the turn settles through the unstarted-prompt path.

A Stop on a conversation with no open turn whose provider has nothing live for the run (no
session, no background work) ends the run's open background commands `interrupted` in one
transaction and answers `{"type":"error","body":{"code":"nothingToInterrupt","message":…}}`.
The conversation is settled; clients treat the code as a finished Stop, not a failure. A Stop
the provider cannot deliver while a turn is still open keeps the generic `agentChatRejected`.

## Facts

```json
{"type":"promptWithdrawn","conversationId":"…","runId":"…","turnId":"<queued turn>",
 "hostEpoch":1,"cursor":42,"messageId":"…","receiptId":"<the prompt's receipt>",
 "text":"…","attachments":[{"attachmentId":"…","displayName":"…","mediaType":"…","byteLen":5}]}
```

```json
{"type":"interruptRequested","conversationId":"…","runId":"…","turnId":"<turn Stop ends>",
 "hostEpoch":1,"cursor":43}
```

`promptSteerRejected` has scope, `messageId`, `receiptId`, `reason` and, for
`providerRejected`, `providerMessage`. Reasons: `deliveryRejected` (the write failed; it runs as
the next turn),
`providerRejected` (Codex refused it for now; it stays queued and is retried in the same turn) and
`providerUnconfirmed` (the turn ended before Codex took it; it runs as the next turn). Older ledgers may also hold `targetExpired`, `selectionSwitched` and `deliveryUnprovable`.
