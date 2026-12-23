# Diffs, commit text and pull requests

Four capabilities, each negotiated on its own next to the one that owns its frame. A frame whose
capability was not negotiated is `invalidCommand`.

| Capability | Also needs | Frames |
|---|---|---|
| `agent-chat-turn-diff-v1` | nothing | `readTurnDiff` -> `turnDiff`, or `turnDiffUnavailable` |
| `workspace-git-branch-diff-v1` | `workspace-git-v2` | `gitRequest` with `diff`, `scope: "branch"` |
| `workspace-git-text-v1` | `workspace-git-v2` | `gitRequest` with `writeText` |
| `workspace-git-pull-request-v1` | `workspace-git-v2` | `gitRequest` with `pullRequestState`, `createPullRequest` |

A turn diff compares the turn's own start and end checkpoint commits. A branch diff compares with the
merge base of the default branch. Neither writes the user's index, working tree, references or HEAD.

## Writing a text

`writeText` runs once on the provider, account and model in the request, through the same runner as
titles and recaps (`gentd/src/git_text.rs`, `text_only_run.rs`). It never falls back to another one,
and Gent local models cannot write one. An account problem is a top-level `error` with the account
codes of `provider-accounts.md`; everything else is `gitFailed`.

The diff is untrusted. It is bounded, sits between two random lines, and the run has nothing to act
with: an empty folder, no tools, no MCP servers. Both CLIs also expand text in the prompt itself, so
`@` and `$` in the diff are replaced by their full-width forms and restored in the answer; the
evidence is in `providers/claude.md` and `providers/codex.md`.

While a text is written the connection accepts nothing else. Closing it ends the run.

## Pull requests

`gentd/src/pull_requests.rs` starts GitHub's `gh` with arguments and stdin, never a shell, with
`--repo` and `--head` always given, so `gh` neither pushes nor asks. `createPullRequest` first looks
for an open pull request of the same head: the same base answers with that one, another base is
`pullRequestExists`. One creation runs at a time per repository; it does not hold up a push. The
branch must be on its remote exactly at HEAD (`branchNotPushed`). Without a
usable `gh`, or on another host, `pullRequestState` names the page that opens one in the browser.
When `gh` fails (offline, rate limit, no access), the state keeps everything Git knows, `creator` is
`failed` and `creatorMessage` holds its message. Credentials are removed from every returned URL and
message.

The base repository is the remote named `upstream`, else `origin`, else the first one, unless the
chosen base names a remote (`fork/main`). Only github.com and `*.ghe.com` count as GitHub. The host of
an SSH remote is the one `ssh -G` reports, so aliases work; without `ssh` the written host counts.
