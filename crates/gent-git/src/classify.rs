use gent_types::{WorkspaceGitErrorCode as Code, WorkspaceGitFailure};

const RULES: &[(Code, &[&str])] = &[
    (Code::NotRepository, &["not a git repository"]),
    (Code::BranchNotMerged, &["is not fully merged"]),
    (Code::BranchExists, &["a branch named"]),
    (
        Code::WorktreeDirty,
        &["contains modified or untracked files"],
    ),
    (Code::WorktreeExists, &["already exists"]),
    (
        Code::LocalChangesOverwritten,
        &[
            "would be overwritten by",
            "your local changes to the following files",
            "untracked working tree files would be",
        ],
    ),
    (
        Code::Conflict,
        &[
            "conflict",
            "could not apply",
            "after resolving the conflicts",
            "you need to resolve your current index first",
            "is unmerged",
        ],
    ),
    (
        Code::NothingToCommit,
        &[
            "nothing to commit",
            "nothing added to commit",
            "no changes added to commit",
            "no local changes to save",
        ],
    ),
    (
        Code::AuthenticationFailed,
        &[
            "authentication failed",
            "could not read username",
            "could not read password",
            "terminal prompts disabled",
            "permission denied (publickey",
            "invalid username or password",
        ],
    ),
    (
        Code::PushRejected,
        &["[rejected]", "failed to push some refs", "non-fast-forward"],
    ),
    (
        Code::NoUpstream,
        &[
            "no tracking information",
            "has no upstream branch",
            "no upstream configured",
        ],
    ),
    (
        Code::NoRemote,
        &[
            "no configured push destination",
            "no remote repository specified",
            "does not appear to be a git repository",
        ],
    ),
    (
        Code::NoOperationInProgress,
        &[
            "no merge to abort",
            "no rebase in progress",
            "no cherry-pick or revert in progress",
            "no cherry-pick in progress",
            "no revert in progress",
        ],
    ),
];

pub(crate) fn outdated(output: &str) -> Option<WorkspaceGitFailure> {
    (output.starts_with("--path-format") || output.contains("unknown switch `z'")).then(|| {
        WorkspaceGitFailure::new(
            Code::GitUnavailable,
            "Gent needs Git 2.36 or newer; update Git on this device",
        )
    })
}

pub(crate) fn classify(stderr: &str, stdout: &str) -> WorkspaceGitFailure {
    if let Some(failure) = outdated(stderr) {
        return failure;
    }
    let message = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    let haystack = format!("{stderr}\n{stdout}").to_lowercase();
    let code = RULES
        .iter()
        .find(|(_, needles)| needles.iter().any(|needle| haystack.contains(needle)))
        .map_or(Code::GitFailed, |(code, _)| *code);
    let message = if message.is_empty() {
        "git failed without a message"
    } else {
        message
    };
    WorkspaceGitFailure::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::{Code, classify, outdated};

    #[test]
    fn a_git_that_is_too_old_is_named_as_the_reason() {
        let listing = classify("error: unknown switch `z'\nusage: git worktree list", "");
        assert_eq!(listing.code, Code::GitUnavailable);
        assert!(listing.message.contains("2.36"));
        assert!(outdated("--path-format=absolute\n/work/repo\n").is_some());
        assert!(outdated("/work/repo\n/work/repo/.git\n").is_none());
    }

    #[test]
    fn classifies_the_git_messages_a_client_acts_on() {
        let cases = [
            (
                "error: the branch 'topic' is not fully merged.",
                "",
                Code::BranchNotMerged,
            ),
            (
                "fatal: '/x/wt' contains modified or untracked files, use --force to delete it",
                "",
                Code::WorktreeDirty,
            ),
            (
                "",
                "nothing to commit, working tree clean",
                Code::NothingToCommit,
            ),
            (
                "",
                "CONFLICT (content): Merge conflict in a.txt",
                Code::Conflict,
            ),
            (
                " ! [rejected]        main -> main (fetch first)",
                "",
                Code::PushRejected,
            ),
            (
                "fatal: a branch named 'x' already exists",
                "",
                Code::BranchExists,
            ),
            ("something odd", "", Code::GitFailed),
        ];
        for (stderr, stdout, code) in cases {
            assert_eq!(classify(stderr, stdout).code, code, "{stderr}{stdout}");
        }
        assert_eq!(
            classify("", "nothing to commit").message,
            "nothing to commit"
        );
    }
}
