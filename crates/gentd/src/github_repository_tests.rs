use super::{RemoteRepository, without_credentials};

fn parse(remote: &str) -> Option<RemoteRepository> {
    RemoteRepository::parse(remote, |_| None)
}

fn parsed(remote: &str) -> Option<String> {
    parse(remote).map(|repository| repository.selector())
}

#[test]
fn every_form_of_a_remote_names_the_same_repository_without_its_login() {
    for remote in [
        "https://github.com/Base/repo.git",
        "https://user:secret@github.com/Base/repo",
        "https://www.GitHub.com/Base/repo/",
        "git@github.com:Base/repo.git",
        "ssh://git@ssh.github.com:443/Base/repo.git",
        "git://github.com/Base/repo.git",
    ] {
        assert_eq!(
            parsed(remote).as_deref(),
            Some("github.com/Base/repo"),
            "{remote}"
        );
        assert!(parse(remote).unwrap().is_github());
    }
}

#[test]
fn the_ssh_configuration_names_the_host_of_an_ssh_remote_only() {
    let configured = |host: &str| {
        assert!(!host.starts_with('-') && !host.contains(' '), "{host}");
        Some(
            if host.contains("ork") {
                "github.com"
            } else {
                "altssh.gitlab.com"
            }
            .to_owned(),
        )
    };
    for (remote, repository) in [
        (
            "git@github-work:base/repo.git",
            Some("github.com/base/repo"),
        ),
        (
            "git@github.com-Work:base/repo.git",
            Some("github.com/base/repo"),
        ),
        ("ssh://git@work/base/repo.git", Some("github.com/base/repo")),
        ("git@gitlab.com:base/repo.git", Some("gitlab.com/base/repo")),
        (
            "https://work.example.com/base/repo",
            Some("work.example.com/base/repo"),
        ),
        ("-oProxyCommand=ork:base/repo", None),
        ("-Fwork:base/repo", None),
        ("two work:base/repo", None),
    ] {
        let parsed = RemoteRepository::parse(remote, configured);
        assert_eq!(
            parsed.map(|parsed| parsed.selector()).as_deref(),
            repository,
            "{remote}"
        );
    }
}

#[test]
fn hostile_and_local_remotes_are_not_repositories_of_a_host() {
    for remote in [
        "C:\\work\\repo",
        "C:/work/repo",
        "/srv/repo.git",
        "file:///srv/repo.git",
        "https://github.com/owner",
        "https://github.com/--upload-pack=x/repo",
        "https://github.com/--web/repo",
        "git@github.com:owner/re po",
        "git@github.com:owner/repo\n--web",
        "git@github.com:../repo",
        "-oProxyCommand=x:owner/repo",
        "ext::sh -c touch% /tmp/x",
        "work-alias:owner/repo",
    ] {
        assert_eq!(parsed(remote), None, "{remote}");
    }
}

#[test]
fn a_browser_address_keeps_branch_names_inside_their_place() {
    let base = parse("git@github.com:base/repo.git").unwrap();
    let fork = parse("https://t0k:x@github.com/me/repo.git").unwrap();
    assert_eq!(
        base.creation_url("main", &fork, "fix/a&b?title=x#y"),
        "https://github.com/base/repo/compare/main...me:fix/a%26b%3Ftitle%3Dx%23y?expand=1"
    );
    let gitlab = parse("https://gitlab.com/group/sub/repo.git").unwrap();
    assert!(!gitlab.is_github());
    assert_eq!(
        gitlab.creation_url("main", &gitlab, "a&b"),
        "https://gitlab.com/group/sub/repo/-/merge_requests/new?merge_request%5Bsource_branch%5D=a%26b&merge_request%5Btarget_branch%5D=main"
    );
    let other = parse("https://code.example.com/team/repo.git").unwrap();
    assert_eq!(
        other.creation_url("main", &other, "x"),
        "https://code.example.com/team/repo"
    );
    let lookalike = parse("https://github.com.example.com/a/b").unwrap();
    assert!(!lookalike.is_github());
}

#[test]
fn messages_lose_the_credentials_they_carry() {
    assert_eq!(
        without_credentials(
            "fatal: 'https://user:pa@ss@github.com/a/b' and ssh://git@host/x failed"
        ),
        "fatal: 'https://github.com/a/b' and ssh://host/x failed"
    );
    let cleaned = without_credentials("token ghp_abcDEF123 or github_pat_11AB_cd is invalid");
    assert!(
        !cleaned.contains("abcDEF") && !cleaned.contains("11AB"),
        "{cleaned}"
    );
    assert_eq!(
        without_credentials("mail me@host about it"),
        "mail me@host about it"
    );
}
