use std::path::Path;

use gent_git::{PullRequestBranch, Repository, pull_request_branch};
use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitFailure, WorkspaceGitOperation, WorkspaceGitResult,
    WorkspacePullRequest, WorkspacePullRequestCreator as Creator,
};
use serde::Deserialize;

#[path = "github_cli.rs"]
mod github_cli;
#[path = "github_repository.rs"]
mod github_repository;

pub(crate) use github_cli::GithubCli;
use github_cli::GithubError;
use github_repository::{RemoteRepository, without_credentials};

use crate::workspace_git_gate;

const MAX_TITLE_CHARS: usize = 256;
const MAX_BODY_CHARS: usize = 65_536;

type Answer = Result<WorkspaceGitResult, WorkspaceGitFailure>;

pub(crate) fn answer(
    github: &GithubCli,
    directory: &Path,
    operation: &WorkspaceGitOperation,
) -> Option<Answer> {
    match operation {
        WorkspaceGitOperation::PullRequestState { base } => {
            Some(state(github, directory, base.as_deref()))
        }
        WorkspaceGitOperation::CreatePullRequest {
            base,
            expected_head,
            title,
            body,
            draft,
        } => Some(create(
            github,
            directory,
            &Creation {
                base,
                expected_head,
                title: title.trim(),
                body,
                draft: *draft,
            },
        )),
        _ => None,
    }
}

struct Creation<'a> {
    base: &'a str,
    expected_head: &'a str,
    title: &'a str,
    body: &'a str,
    draft: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    number: u64,
    url: String,
    base_ref_name: String,
    head_repository_owner: Option<Owner>,
}

#[derive(Deserialize)]
struct Owner {
    login: String,
}

struct Target {
    base: RemoteRepository,
    head: RemoteRepository,
}

impl Target {
    fn of(github: &GithubCli, branch: &PullRequestBranch) -> Option<Self> {
        let repository = |url| RemoteRepository::parse(url, |host| github.ssh_host(host));
        Some(Self {
            base: repository(&branch.base_remote_url)?,
            head: repository(&branch.head_remote_url)?,
        })
    }

    fn open_requests(
        &self,
        github: &GithubCli,
        branch: &PullRequestBranch,
    ) -> Result<Vec<Listed>, GithubError> {
        let listed = github.run(
            &[
                "pr".into(),
                "list".into(),
                format!("--repo={}", self.base.selector()),
                format!("--head={}", branch.head),
                "--state=open".into(),
                "--limit=100".into(),
                "--json=number,url,baseRefName,headRepositoryOwner".into(),
            ],
            "",
        )?;
        let mut listed = serde_json::from_str::<Vec<Listed>>(&listed)
            .map_err(|_| GithubError::Failed("gh returned an unreadable list".into()))?;
        listed.retain(|request| {
            request
                .head_repository_owner
                .as_ref()
                .is_some_and(|owner| owner.login.eq_ignore_ascii_case(self.head.owner()))
        });
        listed.sort_by_key(|request| request.base_ref_name != branch.base);
        Ok(listed)
    }
}

fn state(github: &GithubCli, directory: &Path, base: Option<&str>) -> Answer {
    let branch = pull_request_branch(&Repository::require(directory)?, base)?;
    let target = Target::of(github, &branch);
    let web_url = target.as_ref().map(|target| {
        target
            .base
            .creation_url(&branch.base, &target.head, &branch.head)
    });
    let mut creator_message = None;
    let (creator, existing) = match target.filter(|target| target.base.is_github()) {
        None => (Creator::OtherHost, None),
        Some(target) => match target.open_requests(github, &branch) {
            Ok(listed) => (Creator::Ready, listed.into_iter().next().map(pull_request)),
            Err(GithubError::Missing) => (Creator::Missing, None),
            Err(GithubError::SignedOut) => (Creator::SignedOut, None),
            Err(GithubError::Failed(message)) => {
                creator_message = Some(message);
                (Creator::Failed, None)
            }
        },
    };
    Ok(WorkspaceGitResult::PullRequestState {
        base: branch.base,
        head: branch.head,
        head_commit: branch.head_commit,
        unpushed: branch.unpushed,
        creator,
        creator_message,
        existing,
        web_url,
    })
}

fn create(github: &GithubCli, directory: &Path, creation: &Creation<'_>) -> Answer {
    if creation.title.is_empty()
        || creation.title.contains(char::is_control)
        || creation.title.chars().count() > MAX_TITLE_CHARS
        || creation.body.contains('\0')
        || creation.body.chars().count() > MAX_BODY_CHARS
    {
        return Err(refused(
            Code::InvalidRequest,
            "a pull request needs a title of one line and at most 256 characters, and a description of at most 65536 characters",
        ));
    }
    let repository = Repository::require(directory)?;
    workspace_git_gate::gate(repository.root())
        .pull_request(|| create_once(github, &repository, creation))
}

fn create_once(github: &GithubCli, repository: &Repository, creation: &Creation<'_>) -> Answer {
    let branch = pull_request_branch(repository, Some(creation.base))?;
    if branch.head_commit != creation.expected_head {
        return Err(refused(Code::HeadChanged, "the branch changed"));
    }
    if !branch.is_pushed {
        return Err(refused(
            Code::BranchNotPushed,
            "the branch on the remote is not at this commit; push or pull first",
        ));
    }
    let target = Target::of(github, &branch)
        .filter(|target| target.base.is_github())
        .ok_or_else(|| refused(Code::CreatorUnavailable, "this remote is not on GitHub"))?;
    if let Some(first) = existing(github, &target, &branch)? {
        return Ok(first);
    }
    let mut arguments = vec![
        "pr".into(),
        "create".into(),
        format!("--repo={}", target.base.selector()),
        format!("--base={}", branch.base),
        format!("--head={}", target.head.head_of(&target.base, &branch.head)),
        format!("--title={}", creation.title),
        "--body-file=-".into(),
    ];
    if creation.draft {
        arguments.push("--draft".into());
    }
    let created = github.run(&arguments, creation.body).and_then(|output| {
        number_in(&output)
            .ok_or_else(|| GithubError::Failed("gh did not say which pull request it made".into()))
    });
    match created {
        Ok(created) => Ok(WorkspaceGitResult::PullRequestCreated {
            number: created.number,
            url: created.url,
        }),
        Err(error) => match existing(github, &target, &branch) {
            Ok(Some(first)) => Ok(first),
            Err(exists) if exists.code == Code::PullRequestExists => Err(exists),
            _ => Err(failure(error)),
        },
    }
}

fn existing(
    github: &GithubCli,
    target: &Target,
    branch: &PullRequestBranch,
) -> Result<Option<WorkspaceGitResult>, WorkspaceGitFailure> {
    let Some(first) = target
        .open_requests(github, branch)
        .map_err(failure)?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    if first.base_ref_name != branch.base {
        return Err(refused(
            Code::PullRequestExists,
            &format!(
                "pull request {} of this branch into {} is already open",
                first.number, first.base_ref_name
            ),
        ));
    }
    let WorkspacePullRequest { number, url } = pull_request(first);
    Ok(Some(WorkspaceGitResult::PullRequestCreated { number, url }))
}

fn pull_request(listed: Listed) -> WorkspacePullRequest {
    WorkspacePullRequest {
        number: listed.number,
        url: without_credentials(&listed.url),
    }
}

fn number_in(output: &str) -> Option<WorkspacePullRequest> {
    output.split_whitespace().rev().find_map(|word| {
        let (_, number) = word
            .starts_with("https://")
            .then(|| word.rsplit_once("/pull/"))??;
        Some(WorkspacePullRequest {
            number: number.parse().ok()?,
            url: without_credentials(word),
        })
    })
}

fn failure(error: GithubError) -> WorkspaceGitFailure {
    match error {
        GithubError::Missing => refused(
            Code::CreatorUnavailable,
            "GitHub's gh program is not installed",
        ),
        GithubError::SignedOut => refused(Code::CreatorUnavailable, "gh is not signed in"),
        GithubError::Failed(message) => WorkspaceGitFailure::new(Code::GitFailed, message),
    }
}

fn refused(code: Code, message: &str) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(code, message)
}

#[cfg(test)]
#[path = "pull_requests_tests.rs"]
mod tests;
