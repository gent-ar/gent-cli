# Codex — provider knowledge map

Pinned version: `providers.codex` in `fixtures/provider-contracts/pins.json` (0.180.0 as of
2026-12-29). Snapshot: `fixtures/provider-contracts/codex/0.180.0/` (`source.json`, `cli.json`,
`launch-probe.json`, `protocol.json` — no `commands.json`/`models.json`: Codex has no
slash-command surface and `models.json` is Claude-only). Update playbook:
`docs/provider-update-playbook.md` §3. Command-catalog design: `docs/provider-commands-and-updates.md`.

Abbreviations: `D:` = `crates/gent-drivers/src/`, `G:` = `crates/gentd/src/`, `A:` = `crates/gent-adapters/src/`.

## Concern → file → symbols

| Concern | File(s) | Key symbols |
|---|---|---|
| Launch argv/env | `D:launch_spec.rs::codex_app_server_arguments()` (line 41) → `["app-server", "-c", "check_for_update_on_startup=false", "-c", "features.step_model_switching=true", "-c", "tools.update_plan.enabled=true"]` — the ONE definition, called from `D:codex_runner.rs:132` and `G:model_catalog_codex.rs:60`<br>Turn params: `D:codex_session/types.rs` — `CodexTurnOptions` (10), `CodexTurnEffort` (28), `CodexSandboxPolicy` (39), `from_selection()`/`from_selection_with_permissions()` (48/59), `CodexSessionConfig` (217)<br>Env stripping: `D:process_node_search.rs:60-64` strips inherited `CODEX_MANAGED_BY_NPM/BUN/PNPM/VITE_PLUS`, `CODEX_MANAGED_PACKAGE_ROOT` before spawn |
| Protocol wire parsing | `D:codex_turn.rs::CodexTurnDriver` (45) — `start()`, `start_with_attachments()`, `receive()`, `submit()`, `steer()`, `interrupt()`; submodules `D:codex_turn/correlation.rs`, `D:codex_turn/facts.rs`<br>`D:public_protocol/codex_protocol_support.rs` — `tool_kind()` (11), `inert_item()` (26), `housekeeping()` (35, ~19 methods deliberately ignored, incl. `skills/changed`)<br>One `initialize` request: `D:message_encoding.rs::codex_initialize_request` (33) sends `capabilities:{experimentalApi:true, requestAttestation:false}` for both `encode_codex_handshake` (23) and `D:codex_session.rs::CodexAppServerSession::start` |
| Failure classification | `D:public_protocol/codex_protocol/failure.rs::classify` reads the typed `codexErrorInfo`; only `unauthorized` is `Authentication`, which `G:public_driver_runtime/session_mapping.rs::transcript_event_id` records as a `failureCode:"providerAuthRequired"` notice. Message text never classifies authentication. Tests: `G:codex_prompt_lifecycle_failure_tests.rs` |
| Unknown server-request reply | `D:codex_client_request.rs::respond_to_codex_client_request()` (24), `reject_unhandled_codex_request()` (78) — already replies `-32601` JSON-RPC error for unknown server requests |
| Queued prompt into the turn | `D:codex_session/steer.rs::CodexSteerOutcome{Consumed,Rejected,Unconfirmed}`, `CodexSteers` (`pub(super)`), `CodexSteers::request()`. Every queued prompt is sent as `turn/steer` into the running turn. `turn/interrupt` has no option to cancel accepted input (protocol 0.153.4: params `threadId`, `turnId` only); input still unconsumed when the turn ends comes back `Unconfirmed` and returns to the queue, or is withdrawn after a Stop |
| Interrupt/cancel (two distinct paths) | Steady-state user interrupt: `D:codex_session/interrupt.rs::request()` sends JSON-RPC `turn/interrupt {threadId, turnId}` (when a turn is open) followed by the experimental `thread/backgroundTerminals/clean {threadId}`: observed on 0.153.4 (round 6), `turn/interrupt` leaves a unified-exec terminal running (`thread/backgroundTerminals/list` still lists it) and `clean` kills it with `item/completed status:"failed"`, which Gent reports as `interrupted`. A command still running when its root turn completes becomes phase `background` and keeps the session reported running until its `item/completed` (observed: the root thread reports `idle` while the terminal runs, and `item/completed` still arrives after the turn) (`D:codex_turn/commands.rs`, `docs/background-commands.md`), via `G:codex_prompt_lifecycle/interrupt.rs::interrupt()` (31) → `codex_runner.rs::interrupt_turn()` (208)<br>OS-signal: `D:codex_prompt_runner.rs:275::interrupt()` calls `signal_process(run_id, ProcessTreeSignal::Interrupt)` — reached only for launch-rollback cleanup (`G:codex_prompt_lifecycle/start.rs:72,141`), not the normal user-triggered path |
| Permission relay | `D:codex_control.rs::CodexControlRequest` (13), `CodexControlDecision` (23), `parse()` (28), `encode()` (125); `D:codex_control/answers.rs::question_answers()`, `D:codex_control/redaction.rs::dynamic_tool_name()` (both `pub(super)`, no public API here)<br>`D:codex_client_request.rs` (see above) |
| Usage/token parsing | `D:public_protocol/codex_protocol/stream.rs:80::token_usage()` builds `TokenUsage{...}` (line 97) |
| Model listing / auth probing | `G:model_catalog_codex.rs::CodexModelSource` (22, `provider()/label()/ttl()/revision()/load()`), `ModelListPages` (73, `accept()` 79), `model_list_request()` (121), `codex_model()` (133, parses `model/list` entries)<br>`G:provider_auth_process.rs::login_arguments()` (162) returns `&["login"]` for Codex, `classify()` (87) text-matches `login status` output |
| Skills / no slash commands | No dispatch exists yet: `skills/changed` and `thread/goal/{updated,cleared}` are ignored `housekeeping()` methods only (`codex_protocol_support.rs:45,74-75`). `skills/list`, `review/start`, `thread/fork`, `thread/rollback` and `UserInput{type:"skill"}` have **zero references anywhere** in `gent-drivers`/`gentd` — turn text is literal, unimplemented per playbook §4 step 5 |
| Compaction | `D:codex_session/compaction.rs::is_compaction()` (7), `start_compaction()` (12, sends `thread/compact/start`), `settled()` (45), `announced()` (83). `G:public_driver_runtime/session.rs::record_normalized_session()` (85) routes `PublicWireFact::Compaction(_)` (lines 28-32, 133, 181) to the dedicated compaction ingress — the file exists; the playbook's `:156` line reference is stale (current line is 85) |
| Session recovery/resume fallback | `D:codex_session/wire.rs::thread_request()` (22) branches on `thread/resume` (36); `D:codex_session/responses.rs::response()` (10), `confirm_resume_unavailable()` (63), `settle()` (98). Tests: `G:codex_prompt_lifecycle_resume_tests.rs`. Ledger events (`runExecutableRebound`, `runSessionRetired`, `providerSessionRecovered`) live in `crates/gent-store/src/sqlite/leases.rs` and `crates/gent-types/src/bounded_text.rs` — **cross-provider, not in gent-drivers/gentd codex files** |
| Provider upgrade rebind | `G:codex_authority_composition.rs::PrivateCodexAuthorityConfig`/`PrivateCodexAuthorityHost` (44/50), `compose_private_codex_authority()` (147), `respond_codex_permission()` (111)<br>`G:codex_authority_preflight.rs::CodexAuthorityPreflight` (16), `load()` (75), `verify()` (87)<br>`G:codex_authority_supervisor.rs`, `G:codex_standalone_authority.rs` |
| Install/provisioning, package policy | `D:npm_pack_install.rs::VerifiedNpmInstaller`, `install()` (29), `verify_integrity()` (131, SRI); `D:installer.rs::install_package()` (68) — shared with Claude. Package `@openai/codex` (`A:provider_platform.rs:3` `CODEX_PACKAGE`); native path `vendor/<triple>/bin/codex` built by `A:provider_platform.rs::executable()` (98-109) and mirrored in `G:standalone_provider_setup.rs:42`; version/integrity/digest in `pins.json`. Extra shipped binaries `codex-code-mode-host`/`codex-path/rg`/`codex-resources/zsh` have **no Rust-source reference anywhere** — covered only by install-time SRI, never re-verified per launch |
| Native binary verification | Shared, not Codex-only: `G:provider_executables.rs::ProviderExecutables` (`installed_readiness()`, `executable()`, `revision()`, `locks()`, `launch_lock()`), `G:standalone_provider_readiness.rs::StandaloneProviderReadinessAuthority`. `tools/provider-native-digest.py codex` |
| Fake executables / test harnesses | `G:codex_fake_cli_harness.rs::FakeCodexDaemon` — `start()` (45), `restart()` (71), `lose_thread()` (83), `reject_resumes()` (88), `prompt()` (119), `drive_until()` (158), `requests()` (231). Backing script `crates/gentd/testdata/fake-codex-app-server.py` (logs `CODEX_MANAGED*` stripping at line 168) |
| Contract snapshot / drift test | `tools/provider-contract-snapshot.py codex --executable EXE`.<br>`crates/gent-drivers/tests/provider_contract_drift.rs::{codex_findings(),codex_launch_findings()}`. `codex_findings()` scans method/field string literals in every `is_codex_source()` file against `protocol.json`'s method schema (a literal scanner, not a declared enum list) and probes real notifications/server-requests through `CodexTurnDriver` to classify `unsupportedCodexNotification`/`unsupportedCodexServerRequest`. `codex_launch_findings()` checks `launch_spec::codex_app_server_arguments()` against the pinned `cli.json` + `launch-probe.json` |
| Live verification tools | `tools/capture-codex-app-server-transcript.py`, `tools/capture-codex-mcp-transcript.py`, `tools/capture-codex-subagent-transcript.py`, `tools/public_driver_codex_appserver.py`<br>`tools/verify-live-driver-parsing.py codex --model gpt-5.6-luna` |

## Run lifecycle

- Prompt identity: a client turn is the one `turn/start` returned; `turn/completed` for that
  turn id is the only authority that it ended. Steers carry `clientId` echoes.
- Session state: the root thread's `thread/status/changed` (`active` with `activeFlags`
  `waitingOnApproval`/`waitingOnUserInput`, `idle`, `notLoaded`, `systemError`) becomes
  `CodexRunnerEffect::SessionState { idle }` (`D:codex_turn.rs::root_session_state`); child
  threads are ignored. Observed on 0.153.4: `active` precedes `turn/started`, and `systemError`
  precedes the failing `turn/completed`.
- Provider-initiated turns: the 0.153.4 schema has `turn/started` as an uncorrelated server
  notification and a server-fed input queue (`thread/queue/changed`, no client method that
  mutates it), so Codex can start a root turn the client did not request. A root `turn/started`
  while no client turn is live (`D:codex_session/notifications.rs`) becomes
  `ProviderTurnStarted`, adopts that turn id for interrupt and completion, and opens a Gent
  provider turn (`G:codex_prompt_lifecycle/provider_turn.rs`), settled by its `turn/completed`
  or by the thread reporting idle. Approvals inside it bind to that turn, and queued prompts are
  steered into it as into a client turn; the ones it leaves unread run as the next turn.
  Not live-verified: the test account was at its usage limit.
- Child threads: a frame whose `threadId` is a spawned child, or any thread other than the root,
  never opens, ends or fails the root turn (`D:codex_turn/facts.rs::attribute_to_child`). Its
  tools carry the spawning tool as `parentToolUseId`, its reply text becomes that tool's output,
  its reasoning and usage are dropped, and its approval requests carry `childId`, as Claude's do.
  A child is announced once (`ChildStarted`), from the first `collabAgentToolCall` item that lists
  it; `spawnAgent` lists `receiverThreadIds` only on `item/completed` (observed live, v21).
- One liveness value shared with Claude and Claurst: `G:provider_run_state.rs`. Outstanding
  approvals are retired by `serverRequest/resolved`; nothing is auto-denied when a turn ends.
- Interrupt is the protocol `turn/interrupt`; no retry or resend exists.
- File edits (0.170.0): the completed `fileChange` item holds the exact unified diff of an `update`, the
  whole content of a `delete`, and only the new content of an `add`. A moved file is an `update` whose
  diff ends with `\n\nMoved to: <path>`. The write follows `item/started` within milliseconds, so
  originals come from the completed item (`D:edited_files.rs`, `G:file_edit_capture.rs`). An `add` over an
  existing file is told apart by the file's creation time against the item's `startedAtMs`; its original
  comes from the `turn/diff/updated` that follows the item, a diff from each file's content before the
  turn's first patch of it, with paths from the repository top (else the working directory). Observed on
  0.170.0 with a scripted model: exact for CRLF and unterminated text; after a file that is not UTF-8 is
  written over the diff is empty for the rest of the turn.
- Permissions follow the saved policy exactly as for Claude (`docs/providers/claude.md`); the
  native sandbox and approval policy change only when the next prompt relaunches.
- An approval whose `kind` is not an ordinary one (none, `command`, `writeStdin`), such as
  0.170.0's `humanCommand`, becomes `HumanApproval` (`D:codex_control.rs::parse`): every policy
  asks a human, and the reply is only `accept` or `decline`. Gent never declares
  `requiredHumanApproval`.
- Plan mode is `collaborationMode: plan` in the `readOnly` sandbox with the permission mode's
  ordinary approval policy (ask every time is `untrusted`). Observed on 0.153.4: commands run
  in the sandbox, unknown ones arrive as `commandExecution` approvals that Gent asks or allows
  by policy, writes fail in the sandbox, and a `fileChange` approval is refused (`PlanModeEdit`).
- Rate limits: `account/rateLimits/updated` is remembered per driver; a `RateLimited` failure
  (`usageLimitExceeded`/`rateLimitExceeded`) carries `resetsAt` from the exhausted window
  (`secondary` when only it is at 100%, otherwise `primary`). `account/rateLimits/read` returns the same
  shape as `rateLimits` and per limit in `rateLimitsByLimitId`; observed on 0.170.0 with the driver argv in 0.7 s
  after the handshake, without a turn (`G:provider_auth_usage.rs`).

- Task list: Codex registers its `update_plan` tool only when `tools.update_plan.enabled` is
  true (default false in 0.172.0), so the launch argv enables it. Accepted with clean stderr on
  0.153.4 and 0.172.0. The tool reports `turn/plan/updated`, never an item, so
  `D:public_protocol/codex_protocol/plan.rs::updated` records it as one `update_plan` tool
  activity per turn (`<turnId>:plan`, each step's text as `content`), replaced in place by every
  later update. The checklist is not a proposed plan: only an `item/completed` of type `plan` is,
  and Codex refuses `update_plan` in Plan mode.
- Sub-agent model: `D:codex_session/wire.rs` adds the user's choice to the thread `config`
  (`agents.default_subagent_model`, `agents.default_subagent_reasoning_effort`). In the source of 0.172.0
  (`core/src/agent/child_config.rs`) a model named by `spawn_agent` wins, then this default, then the
  parent's model; a role file overrides all three; without an effort the model's own default is used;
  and a model that `spawn_agent` does not offer fails the spawn, so gentd passes only a listed one. The
  keys are absent in 0.140.0 and present in 0.153.4. Not observed on a real session.
- Live selection: a model or effort change while a turn runs is
  `turn/settings/update{threadId, turnId, model, effort}` (experimental, schema only with
  `generate-json-schema --experimental`; present in 0.170.0). Codex answers `applied` only
  when the under-development `step_model_switching` feature is on, so the launch argv enables
  it as `-c features.step_model_switching=true`. `--enable <name>` is the same override but
  exits with `Unknown feature flag` on a Codex that lacks the feature, while the `-c` form only
  warns on stderr and the handshake still succeeds (probed on 0.170.0 and 0.172.0, 2026-12-08;
  a mid-turn model change through gentd recorded `applying` then `applied` on 0.172.0).
  A pinned Codex that drops the feature fails the drift test through that stderr warning in
  `launch-probe.json`. `{"status":"applied"}` is the
  applied fact; `targetUnavailable` or an error is `nextTurn` with that reason
  (`D:codex_session/settings.rs`). The session's turn options take the new values either way,
  so the next `turn/start` carries them. A mode change relaunches at the next prompt
  (`G:codex_prompt_lifecycle/selection.rs`).

- Text without tools (`D:codex_session/text_only.rs`, 0.170.0): a read-only sandbox still offers the
  shell. Only `thread/start` with `environments: []`, `dynamicTools: []`, the tool features off and
  every server from `config/read` set to `enabled: false` leaves nothing but `request_user_input`,
  which ends the run. Codex also puts the body of an installed skill into the prompt when the text
  contains `$name`, so untrusted text must not contain `$`.
- An answer arrives twice: in pieces as `item/agentMessage/delta` and whole as `item/completed`.
  One-shot runs (`G:codex_summary_runner.rs`) read only the whole message.

## If X changes in a new Codex version…

| Trigger | Edit | Run |
|---|---|---|
| A used `app-server` flag/subcommand renamed or removed | `D:launch_spec.rs::codex_app_server_arguments()` | `cargo test -p gent-drivers --test provider_contract_drift` |
| A sent/handled JSON-RPC method disappears from the schema (e.g. today's stale `turn/failed`/`turn/aborted`/`codex/event/*` cleanup) | Delete/replace the branch in `D:public_protocol/codex_protocol*.rs`, `D:codex_turn*.rs`, or `D:codex_session/notifications.rs`; delete tests exercising only that branch | `cargo test -p gent-drivers --test provider_contract_drift` |
| A new server notification appears | Handle it in `D:public_protocol/codex_protocol.rs` or add to `housekeeping()` in `D:codex_protocol_support.rs` with one line of reasoning in the commit | drift test (fails until classified) |
| A new server request appears | Answer it in `D:codex_control.rs` or `D:codex_client_request.rs`; confirm the `-32601` fail-closed path still covers anything left unhandled. If it gates approvals/auth: HUMAN | drift test + a live smoke (playbook §3 step 8) |
| A `model/list` field changes | `G:model_catalog_codex.rs::codex_model()` | `cargo test -p gentd model_catalog` |
| Version bump itself | `fixtures/provider-contracts/pins.json` (`providers.codex`), snapshot dir, `python3 tools/provider-native-digest.py codex <target> W/<tgz>` | Full gate: playbook §3 steps 3–8 |

## Notes for a future cleanup (report only, not applied here)

- Two interrupt paths (native `turn/interrupt` vs OS `ProcessTreeSignal::Interrupt`) are both live.
- `codex_control/answers.rs` and `codex_control/redaction.rs` expose no `pub` items — correct, but
  worth noting so a future agent doesn't look for a public API there.
