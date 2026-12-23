# Provider authentication plan

Provider authentication belongs to Gent's future public-driver authority, not
to the Flutter application. This plan establishes the contract now without
claiming that the observer daemon can launch a provider or authenticate a user.

## Product boundary

Gent detects usable Claude/Codex authentication only through the locked vendor
binary's documented status command. It never reads credential files, keychains,
browser profiles, environment values, or vendor configuration. Claurst remains
an app-private bridge and is excluded from this public contract.

`gent-ports` now defines this discovery boundary as a secret-free port returning
only the daemon-owned binary lock, authentication state, and exact-version
methods. The observer daemon does not construct or invoke any implementation.

If a locked executable reports that it is signed out, the future daemon emits a
durable, typed `askTool` authentication challenge. The terminal and a later
native-app IPC consumer render exactly the same choice. Neither consumer owns,
stores, copies, or relays credentials.

The terminal now exposes `gent auth status <claude|codex>` and `gent auth login
<claude|codex>` as negotiated, secret-free requests. A later interactive chat
surface maps `/login <claude|codex>` to the same request. The native app sends
that request through its long-lived `gentd` connection rather than spawning
Claude or Codex itself.

```text
ProviderAuthRequired {
  challenge_id, provider, binary_digest, methods, expires_at
}
```

The response names a method, never supplies an untyped command. The only method
offered is `accountBrowser`: Gentd runs the locked vendor login command and the
vendor CLI opens the browser. Status carries only a typed lifecycle:
`notInstalled`, `unauthenticated`, `challengeOffered`, `verifying`,
`authenticated`, `expired`, `cancelled`, `timedOut`, `failed`, or
`providerChanged`. An unanswered challenge reports `expired` on the next status
request, and a login process that runs longer than ten minutes is stopped and
reported as `timedOut`.

## Signing out and switching accounts

With `provider-auth-logout-v1` negotiated beside `provider-auth-v1`, a client
sends `logoutRequest {requestId, provider}`. Gentd ends any sign-in still open
for that provider, runs the locked provider's own sign-out command through the
same launcher and environment as login (`claude auth logout`, `codex logout`),
then re-reads the provider's status command and answers `status` with what it
observed: `unauthenticated` once the provider is signed out, `notInstalled`
when no executable exists. A sign-out that cannot start, finish within the
probe budget, or be re-read is rejected with `providerAuthRejected`; a request
without the capability is rejected with `unsupportedCapability`.

Several accounts can stay signed in side by side (`docs/provider-accounts.md`).
Replacing the login of one account is `logoutRequest` followed by an
ordinary `loginRequest` (or `handoffLoginRequest`); no separate frame exists.
The terminal exposes it as `gent auth logout <claude|codex>` and
`gent auth login <claude|codex> --again`.

## Sign-in page when no browser opens

With `provider-auth-sign-in-page-v1` (declared together with
`provider-auth-handoff-v1`), `handoffState.state` carries
`signInPage {url, acceptsCode}` while an `accountBrowser` sign-in is verifying
and the vendor CLI has printed its link. The link is read from the login
process's own output, must be `https`, at most 2048 bytes and on a host of that
provider, and is never stored. The CLI still opens the browser itself.
`handoffSubmitCode {requestId, challengeId, code}` writes the one-time code to
the Claude login's stdin and answers `handoffState`; Codex takes no code because
its page calls back to the agent device. The code is never logged, stored or
echoed. A sign-in that printed no usable link within 15 seconds is replaced by
the next login request instead of staying `verifying`.

Gent ends only the login program, never what it started: a browser the program
opened keeps running after success, cancel, timeout and daemon shutdown. If
Gentd is killed, Windows ends the login program at once; Linux and macOS end it
at the next Gentd start.

## Process and secret boundary

- The daemon rechecks executable path, canonical identity, version, and digest
  immediately before discovery and again immediately before login. Any change
  yields `providerChanged`; no process starts.
- Browser/device login is an explicit user response even in Autonomous or
  Bypass mode. Those modes never select an account or authenticate silently.
- Gent starts only the official locked provider command: Codex login or Claude
  auth login. It runs outside the workspace with no project-write access.
- Vendor CLIs retain their own credential/keychain storage. Gent records only
  method and terminal outcome; it never persists provider URLs, device codes,
  account identities, keys, access tokens, or provider output.
- An API key or access token, where supported, is an ephemeral secret written
  only to the child process's stdin. It never appears in argv, environment,
  SQLite, receipts, events, logs, crash reports, or fixtures; buffers are
  cleared immediately after launch.
- The authentication process needs a narrowly allowlisted vendor-auth network
  profile and browser/local-callback support. It is distinct from a workspace
  provider-run sandbox.

## Bundled-Node provider provisioning

The native app ships the Gent release archive intact, including `runtime/node`
beside `gentd`, but never a Claude Code or Codex executable. A release `gentd`
always uses that packaged Node, the one its signed package policy binds;
`GENT_NODE_BINARY` is honored only by development builds. Gent canonicalizes and
identity-locks the Node, sibling `npm`, and npm CLI module, and executes that
module through the locked Node binary, never through a host `node` found on
`PATH`. A missing or unapproved Node never stops `gentd`: Claude and Codex
readiness reports `runtimeUnverified` while everything else keeps working.

On the first prompt selecting a missing public provider, an approved Gent
authority may perform exactly one receipt-backed provisioning transaction using
fixed `npm --global install` arguments. Immediately before that effect, Gent
re-reads the complete durable prompt-provision command: receipt, idempotency
key, epoch, provider, action, consent, reviewed-plan digest, and the
daemon-selected package name/version/integrity/policy digest. A changed or
unavailable command or package policy fails without running `npm`. The install
target is a private Gent provider prefix, never the app bundle, system-global
prefix, workspace, or
`PATH`; the resulting executable is rediscovered, version-probed, digest-locked,
and checked against a signed package/version/integrity compatibility policy
before it can authenticate or run. A successful provider update follows the
same transaction and creates a new immutable run lock. An interrupted or
ambiguous `npm` process is `unprovable`, not retried automatically.

The verified signed package policy, not the prompt or a caller argument,
produces the private command's exact package coordinates and policy digest.
Gent compares that immutable binding again immediately before npm, then records
the Node digest and verified executable lock. The lock must be
persisted and terminally settled as one Gent-owned transaction before ordinary
provider resolution may use it.

The user prompt is the initiation point, not proof of package authority. Gent
must surface terms/consent required by the selected vendor/package policy and
record the decision durably. Observer mode, missing evidence, an unsigned
package policy, changed Node runtime, or a lock mismatch fail before `npm`
starts. Claurst is excluded: its private bridge never uses public `npm` policy.

The app-driver removal and terminal/native parity gate is
[native-app cutover readiness](native-app-cutover-readiness.md). Provisioning
alone never authorizes a provider launch or changes observer-mode capabilities.

## Authority and evidence gate

The current observer milestone must keep all login commands hard-disabled. The
types, pure reducer, protocol, test fakes, and terminal rendering may land
before authority, but `gentd` may compose the launcher only after:

1. OS sandbox enforcement exists for the requested platform and provider.
2. The provider binary is compatibility-authorized and digest-locked.
3. The public-driver evidence matrix includes redacted live login evidence for
   every supported provider and authentication method.
4. The command/output capability table is pinned to the observed vendor version.
5. The private Claurst bridge has its separate app-owned, private CI evidence.

Tests must prove signed-out discovery, typed choices, cancellation, expiry,
timeout, retry, unsupported methods, changed-binary refusal, and that no secret
reaches argv, environment, persistence, events, logs, or fixtures.

## Vendor references

Codex documents `codex login status`, `codex logout`, browser login, device authentication, and
stdin-based API-key/access-token flows in its
[developer command reference](https://learn.chatgpt.com/docs/developer-commands#codex-login).
Claude documents `claude auth status`, `claude auth login`, and
`claude auth logout` in its
[CLI reference](https://code.claude.com/docs/en/cli-usage) and
[authentication guide](https://code.claude.com/docs/en/authentication).
Gent remains a local launcher rather than a credential broker; Anthropic's
[legal guidance](https://code.claude.com/docs/en/legal-and-compliance) requires
additional product review before a native app presents Claude subscription login.
