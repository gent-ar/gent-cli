# Provider accounts

A user can sign in to several Claude and several Codex accounts and choose one per conversation.
Clients negotiate `provider-accounts-v1`, `provider-default-account-v1` to choose the default, and
`provider-standard-account-label-v1` to name the original login;
frames live in `crates/gent-protocol/src/provider_accounts.rs`.

## Accounts

- The original login is the login the provider already has on the machine. Gentd gives its processes
  no extra variable and removes none. Its id is `default`, from before another account could be the
  default; on the wire an absent `accountId` in a summary, run or usage row means the original login.
- The original login can have a label, stored in `provider_standard_labels`. It is never in `accounts` and
  does not count toward the limit.
- Each provider has one default account, stored in `provider_default_accounts`. It is the original login
  until a client chooses another one, and again when the chosen account is removed.
- An added account is a row in `provider_accounts` and a directory
  `<data dir>/accounts/<claude|codex>/<accountId>`. The id is generated; the label (1 to 64
  characters, no control characters) is user text and never part of a path. Each provider can have 8.
- The directory is the provider's home: `CLAUDE_CONFIG_DIR`, plus `ANTHROPIC_CONFIG_DIR` at
  `<home>/anthropic` for Console sign-in profiles, or `CODEX_HOME`. The provider CLI writes its
  login, session files and state there. Gent's own code never opens a credential file.
- `ProviderLaunch.home` is required and applied only in `SystemLauncher::launch`, so every launch
  states its account. For an added account the launcher also removes inherited variables that would
  choose another login. `crates/gent-drivers/src/provider_home.rs` is the list: every `ANTHROPIC_*`
  and `OPENAI_*` variable, the Claude cloud-provider, OAuth and host-managed variables, and
  `CODEX_API_KEY`, `CODEX_ACCESS_TOKEN`, `CODEX_SQLITE_HOME`, `CODEX_AGENT_IDENTITY*` and the Codex
  variables that point sign-in at another server or client. A custom `ANTHROPIC_BASE_URL` or
  `ANTHROPIC_MODEL` therefore applies to the original login only.
- On Unix the directories are created with mode 0700. On Windows they inherit the data directory's
  access list.

## User settings in an added account

Gentd copies a fixed list from the original login's home, one way, each time it opens an added account's home.
A later change or deletion in the user's settings therefore arrives with the account's next process.
A copy is used instead of a link because the provider writes into these folders. The user's own files
are read through links; nothing is written through a link inside the account.

| | Rules: always the user's version | Extras: the account's own file wins |
|---|---|---|
| Claude | `CLAUDE.md`, `rules`, the keys below in `settings.json` | `agents`, `commands`, `output-styles`, `skills`, `workflows` |
| Codex | `AGENTS.md`, `AGENTS.override.md`, `hooks.json`, `rules`, the keys below in `config.toml` | `prompts`, `skills` |

- Claude keys: `allowedHttpHookUrls`, `alwaysThinkingEnabled`, `attribution`, `autoMode`,
  `claudeMdExcludes`, `cleanupPeriodDays`, `crossSessionInbound`, `deniedMcpServers`,
  `disableAllHooks`, `disableArtifact`, `disableAutoMode`, `disableBundledSkills`,
  `disableClaudeAiConnectors`, `disabledMcpjsonServers`, `disableRemoteControl`,
  `disableSkillShellExecution`, `disableWorkflows`, `enableArtifact`, `hooks`,
  `httpHookAllowedEnvVars`, `isolatePeerMachines`, `language`, `outputStyle`, `permissions`,
  `respectGitignore`, `sandbox`, `skillOverrides`, `syncClaudeAiPlugins`, `syncClaudeAiSkills`,
  `useAutoModeDuringPlan`. They include every restriction that Claude's settings reference lets a
  user set.
- Codex keys: `approval_policy`, `default_permissions`, `developer_instructions`, `hooks`,
  `permissions`, `sandbox_mode`, `sandbox_workspace_write`, `shell_environment_policy`. Codex trusts a
  hook by the path of its file, so Gentd rewrites that path for hooks the user already trusted.
- On every open these keys are merged into the account's own file: the user's value replaces the
  account's, a key the user removed goes away, and every other key the account wrote stays. A Codex
  rule approved inside an added account in a file the user also has is replaced by the user's file.
- If one of the user's rules exists but cannot be read or parsed, or the rules exceed the limits, the
  account is refused with `providerAccountUnavailable`. It never runs without them. An extra that
  cannot be read is skipped.
- `env`, `apiKeyHelper` and the login keys of either provider can choose a login, so they stay out.
  User-level MCP servers and plugins are not copied, and a link to another file of the provider's home
  is never followed. Gent's own MCP servers are passed at launch and work in every account.
- `gent-shared-settings.json` in the account lists what Gentd copied. Names starting with a dot are
  skipped. Rules and extras are each bounded to 4096 files, 64 MiB and 12 levels.
- Project settings can still override the account. `.claude/settings.json` in a workspace with `env`
  or `apiKeyHelper` chooses the login for every account, as it already does for the original one.

## Binding

- A run is bound to its account in the transaction that creates it (`agent_chat_run_accounts`) and the
  binding never changes. Processes, warm processes and resume records belong to a run, so they cannot
  cross accounts. Codex and Claude sandbox credentials are cached per home.
- `accountId` on `createConversation`, `createWorktreeConversation`, `switchSelection` and
  `createLinkedConversation` chooses the account. `"default"` chooses the original login. Absent keeps
  the account the conversation last used with that provider; a conversation that never used the provider
  starts on the provider's default account. The transaction that creates the run decides this.
- Changing the default never changes a run that exists.
- An account is its home, not the login inside it. When the user signs that home in to another
  provider account, its runs resume on the new sign-in: Claude is resumed with
  `--allow-account-switch`, which keeps the session and its history.
- Another account always creates a child run with Gent's preserved history, never an in-place switch,
  and cancels a scheduled usage-limit resume. While a turn runs, the pending switch has the reason
  `providerChange`. A waiting prompt never joins a running turn of the account the conversation has left:
  it is the next turn, on the chosen account, and its `queueDelivery` is `nextTurn`.
- `/new`, a fork, a checkpoint restore and a reviewed plan keep the account, the original login included.
  A linked conversation inherits it when it uses the parent's provider.
- Conversation titles, recaps and side questions run on the conversation's account.
- An added account is refused when the workspace contains `<data dir>/accounts`
  (`providerAccountInsideWorkspace`), and every account, the original login included, is refused in a workspace
  inside it (`workspaceInsideProviderAccounts`). This also holds for an added account that is the
  default: Gentd refuses the prompt and never falls back to another account.
- The original login may still work in a folder that contains the data directory, such as the user's
  home. An agent there can reach the account directories as it can reach the user's own `~/.claude` or
  `~/.codex`.
- Automations, Git text, and linked conversations on another provider than their parent use the
  provider's default account unless a request names one.
- Usage rows and the resume at a limit reset are per account.
- The model list and the command list are those of the provider's default account.

## Frames

Each frame is `{"type": ..., "body": ...}`. `receiptId` makes add, rename, remove and set default safe to repeat, also after a restart
of Gentd: a repeat returns the original result.

| Request | Reply |
|---|---|
| `listProviderAccounts{requestId}` | `providerAccounts{requestId, accounts, defaults?, standardLabels?}` |
| `setDefaultProviderAccount{requestId, receiptId, provider, accountId}` | `defaultProviderAccountSet{requestId, receipt, provider, accountId}` |
| `addProviderAccount{requestId, receiptId, provider, label}` | `providerAccountSaved{requestId, receipt, account}` |
| `renameProviderAccount{requestId, receiptId, provider?, accountId, label}` | `providerAccountSaved{requestId, receipt, account}` |
| `removeProviderAccount{requestId, receiptId, accountId}` | `providerAccountRemoved{requestId, receipt, accountId, signOut}` |
| `accountAuth{accountId, frame}` | `accountAuth{accountId, frame}` |

`account` is `{accountId, provider, label, createdAtUnixMs}`. The list holds added accounts only.
`defaults` maps a provider to its default account and leaves out a provider whose default is the original
login. It is present only with `provider-default-account-v1`, which `setDefaultProviderAccount` needs too;
`accountId: "default"` there makes the original login the default again.
`renameProviderAccount` with `accountId: "default"` and `provider` names the original login; the reply's
`account` then has `accountId: "default"` and `createdAtUnixMs: 0`. Without `provider` it is
`providerAccountNotFound`. `standardLabels` maps a provider to that label and is absent when there is none.
Both need `provider-standard-account-label-v1`; `provider` is sent only for the original login.
`signOut` is `signedOut` or `notConfirmed`.
`accountAuth.frame` is an ordinary provider auth frame (`docs/provider-auth-plan.md`), so status,
login, challenge answers, handoff and logout work for one account with the same capabilities.
`accountId` also appears on the conversation summary, on each run of a conversation detail and on
`providerUsage` rows.

An older Gentd rejects an unknown field, so a client sends `accountId` only after it negotiated
`provider-accounts-v1`.

| Code | Meaning |
|---|---|
| `providerAccountNotFound` | no such account, or it belongs to another provider |
| `providerAccountRemoved` | the account was removed or is being removed; choose another |
| `providerAccountInUse` | a turn is open on the account |
| `providerAccountLabelInvalid` | the label is empty, too long or has control characters |
| `providerAccountLimitReached` | the provider already has 8 added accounts |
| `providerAccountUnsupported` | the provider is not Claude or Codex |
| `providerAccountInsideWorkspace` | the workspace contains the accounts directory |
| `workspaceInsideProviderAccounts` | the workspace is inside the accounts directory |
| `providerAccountUnavailable` | the account's directory or the user's rules could not be used, or Gentd stopped before a removal was finished |

A prompt whose account cannot be prepared after it was accepted ends its turn with a notice that says
why. No path replaces a removed account of a conversation with another one.

## Removing

1. One ledger transaction refuses if a turn is open on the account and otherwise marks it as removed,
   cancels its scheduled resumes and deletes its usage rows. If it was the default, new conversations use
   the original login. From then on every turn, resume, goal
   continuation, sign-in and rename gets `providerAccountRemoved`. The check for a turn is in the
   transaction that creates the turn, so neither can slip past the other. The mark is never undone.
2. Open sign-ins end, idle processes stop, and Gentd waits up to 10 seconds for the rest. This comes
   before the sign-out so that no process can write a refreshed login after it.
3. The provider's own sign-out runs, without a lock that another request needs. Its status command
   decides `signOut`: `signedOut` only if the provider then reports signed out, otherwise
   `notConfirmed`. That includes a provider that is not installed. The result is stored.
4. The directory is deleted without following links. If a file is held open, Gentd deletes it at its
   next start.

A crash after step 1 is finished at the next start, sign-out included. If Gentd is stopping and cannot
run the sign-out, the request gets `providerAccountUnavailable`; repeating it with the same receipt
returns the result later. With `notConfirmed` the provider may still accept that login, and the user
can end the session on the provider's site.

Conversations of a removed account keep their history and continue after another account is chosen.
Every sign-out or removal also drops the sandbox credentials Gentd holds in memory.

On macOS Claude's documentation says the Keychain entry is keyed to the configuration directory. That
two accounts stay apart there, and that sign-out removes the entry, needs a check on a Mac.

## Terminal

`gent accounts list|add|rename|default|remove`, and `gent auth status|login|logout <provider> --account <id>`.
Chat commands and the terminal browser have no account option yet; they keep a conversation's account.
