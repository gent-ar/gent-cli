# Reviewed-plan execution contract

This records the native-agent-chat behavior Gent must own before Flutter uses
it for live provider work. It is a future authority contract, not a capability
of the shipped observer daemon.

## One source of truth

Gent owns the reducer, durable records, permission evaluation, context boundary,
provider selection, and lifecycle facts. `gent` renders and invokes those same
commands directly in the terminal. The native app is another IPC client: it
renders Gent durable typed records/pages and sends typed user choices, but does not keep a second
plan state machine, rebuild context, select a provider, or infer execution
state. A capability unavailable to `gent` is unavailable to the native app.
The complete browse/create/prompt/follow-up/reconnect lifecycle is specified in
[the realtime agent-chat client contract](realtime-agent-chat-client-plan.md).

## Existing foundation

`AgentChatSelection` already carries provider, model, effort, and mode. A
receipt-backed `SwitchSelection` already creates an immutable child run and
freezes its inherited conversation ordinal. The current isolated authority
profile persists only intent; it does not review a provider plan, launch a
provider, or make activity live truth.

## Required reviewed-plan flow

1. A provider-normalized plan becomes an immutable durable `PlanArtifact` with
   an ID, source run/turn, revision, content digest, review status, actions,
   risks, diffs, and a permission preview. Provider raw events, provider session
   IDs, credentials, and hidden reasoning do not become plan fields. Its closed
   reducer states are draft, readyForReview, approved, rejected, superseded, and
   terminallyFailed; the review history is append-only.
2. The app requests an immutable revision-bound plan artifact by plan ID. It includes the
   plan revision, its source boundary, actions/diffs/risks/permission preview,
   supported selection choices, and the current terminal status. It is
   cursor/revision bound and cannot be inferred from displayed text.
3. `Start implementing` is a receipt-backed command for one exact reviewed
   plan revision. The user chooses provider, model, effort, and mode at this
   approval point; Gent validates that choice against the locked provider
   live composed provider capabilities rather than trusting an app-side model list. It also
   freezes the policy revision and host epoch evaluated at approval.
4. Approval creates a new immutable implementation child run. It never mutates
   the plan run or changes a provider/model in place. The child records its
   parent, selection, reviewed-plan ID/revision/digest, host epoch, and receipt.
5. A duplicate approval with the same idempotency key returns the original
   child; a changed plan revision, parent, selection, or context policy is
   rejected. Provider work starts only after the durable reservation and all
   authority, sandbox, binary-lock, and evidence checks succeed.

## Context policy

The approval dialog offers both choices below; neither deletes durable history.

| Choice | New provider input | Durable lineage |
| --- | --- | --- |
| Preserve context | Reviewed plan plus the frozen conversation history through its recorded ordinal | Child inherits that ordinal |
| Clear context and proceed | Reviewed plan and fixed system policy only; no prior conversation or provider-native session is resumed | Child records a zero inherited-history ordinal and the plan handoff digest |

"Clear context" therefore means a fresh provider context, not erasure. The
old conversation, plan, receipts, and runs remain readable and auditable. Gent
must never silently substitute a summary or retain a hidden provider session in
the clear-context path.

## Client and lifecycle requirements

- Gentd sends typed review, approval, rejection, and terminal activity facts;
  Flutter renders them and never starts a provider or owns alternate logic.
- The terminal UI maps its review action to the same IPC command. `/login`,
  review-plan, and approval controls all use the negotiated daemon capability.
- Plan mode stays Plan after any permission approval. Selection approval does
  not escalate permissions, and Autonomous/Bypass still need enforced sandbox
  containment for provider execution.
- `AgentChatMode` is deliberately separate from the durable permission policy:
  Plan is a read-only Codex projection today, while Autonomous remains an
  explicit Gent permission mode. Claude and Claurst receive no inferred native
  mode/model/effort flags until their adapter evidence authorizes an exact mapping.
- The explicit terminal spelling is `gent permissions set --mode autonomous`.
  It records policy only; it does not change `gent --mode agent`, launch a
  provider, or claim that any provider has accepted an autonomous posture.
- If the selected provider changes, the implementation run is a child with the
  same immutable rules. Context preservation is provider-neutral normalized
  history; a provider-native resume token is never copied across providers.
- A generic selection switch has an explicit Preserve/Clear policy. A Preserve
  switch that keeps the provider updates the current run in place
  (`runId == parentRunId`, `G:switch_in_place.rs`): the stored selection changes
  at once, so permission gating follows the new mode on the next request. While
  a turn runs, a `selectionUpdated` activity records `applying` (the provider
  takes it inside the running turn) or `nextTurn`, and a later one settles it;
  with no turn running the change is in effect and only the summary changes. Claude applies
  model, effort, flag settings and permission mode on the live process through
  `set_model`, `apply_flag_settings` and `set_permission_mode`; each success is
  the applied fact, an error is `failed` with Claude's text and restores the
  previous selection. A mode change also relaunches the session with `--resume`
  at the next prompt, because the mode instruction and the OS sandbox access are
  fixed at launch. Codex applies model and effort to the running turn through
  the experimental `turn/settings/update` (`applied`, or `nextTurn` with Codex's
  reason, such as `targetUnavailable`); every later `turn/start` carries the new
  values, and a Codex mode change relaunches at the next prompt. Claurst applies
  nothing mid-turn (`nextTurn`).
- A provider change or a Clear records a child run at once: the running turn
  finishes on its parent, prompts not yet dispatched move to the child, and no
  child prompt dispatches until every turn of an earlier run is terminal, so its
  context includes that turn's reply. Clear atomically records ordinal zero and
  a fresh child with no session binding; policy-changing retries are rejected.
  A switch is never rejected because a turn is running.
- `AgentChatConversationSummary.selectionPending` is present while a selection
  waits: `{reason, runningSelection}` with reason `applying`,
  `providerAppliesNextTurn`, `providerChange` or `contextClear`.
  `runningSelection` is what the running turn uses; switching back to it cancels
  the pending change (for a provider change this records another child run that
  keeps Gent history). `selectionAppliesNextTurn` is true exactly when a pending
  reason other than `applying` is present. A queued prompt joins the running turn
  (Claude, Codex) or waits for the next turn (Claurst); Send now interrupts the
  running turn and runs the prompt next under the current selection. Any
  undispatched prompt left on an earlier run, by a released claim, a returned
  in-turn prompt or restart recovery, moves to the
  current run. The bounded context projector joins
  frozen prompt turns with final normalized assistant/tool/notice facts, but
  it remains uncomposed until a lifecycle authority consumes that artifact.
- A normalized `tooFewGroups` recovery reducer can reserve one fresh,
  preserve-context child; its live Codex ingress remains disabled because the
  recorded fixture has no turn identity or failure discriminator.
- The private Codex composition can construct a bounded host only after signed
  evidence and compatibility revalidation. Claude currently has only an
  uncomposed bounded host/supervisor, not a matching authority composition.
  Their unadvertised supervisors recover once, tick/drain bounded work, and
  escalate daemon-owned process trees interrupt → terminate → kill without
  fabricating settlement. Neither has bootstrap wiring, an authority
  capability, complete evidence, or sandbox proof, so no client can start or
  advertise either lifecycle.
- Every plan approval, clear-context choice, provider change, and launch result
  has a durable receipt and an explicit terminal result even if the provider
  never acknowledges it.

## Delivery gate

Before advertising this flow, add types, protocol frames, SQLite records,
reducer tests, receipt/idempotency/epoch and policy-fence tests, cancellation
and provider-drain tests, cursor-resumable lifecycle facts, native-app IPC
fixture coverage, and redacted live provider evidence. The observer daemon must
keep the capability absent until that work is approved.

## Native-app driver retirement

The native app’s direct Claude, Codex, and other provider drivers are temporary
reference implementations, not a permanent dual architecture. After Gent has
passed the authority and provider-evidence gates, app integration must proceed
as one reviewed cutover:

1. Move each app surface to the negotiated Gent IPC bounded reads, cursor deltas, transcript,
   plan, permission, login, and reconnect contracts; verify parity using the
   same provider-neutral fixtures as `gent`.
2. Delete the matching app driver, stdout parser, process launcher, provider
   session store, lifecycle reducer, provider-auth path, and tests. No dormant
   fallback or feature flag may retain a second provider authority.
3. Preserve only app-owned local/LAN/relay transport, IDE/system/voice UI,
   pairing, and app-only automations, all as typed Gent clients.
4. Prove the result in CI: the app contains no provider process launch, raw
   provider stdout parsing, or Gent-ledger writes; a disconnected Gent host is
   visibly unavailable rather than silently falling back to an app driver.

The installed Gent
pair remains independently updateable, so provider and harness fixes land in
Gent without a native-app provider-driver release. The app may bundle Node only;
on a consented first prompt Gent alone may provision policy-approved Claude
Code/Codex packages into its private prefix. Claurst credentials, endpoints,
and routing remain outside public Gent and outside the app client contract.

Claurst keeps its private bridge and CI evidence boundary, but its app-facing
behavior follows the same cutover rule: the app may request it through Gent's
typed contract and must not regain direct endpoint, credential, routing, or
lifecycle ownership.
