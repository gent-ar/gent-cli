use reqwest::Url;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RemoteRepository {
    host: String,
    path: String,
}

impl RemoteRepository {
    pub(crate) fn parse(
        remote: &str,
        ssh_host: impl FnOnce(&str) -> Option<String>,
    ) -> Option<Self> {
        let (host, path, by_ssh) = if remote.contains("://") {
            let url = Url::parse(remote).ok()?;
            if !matches!(url.scheme(), "https" | "http" | "ssh" | "git" | "git+ssh") {
                return None;
            }
            (
                url.host_str()?.to_owned(),
                url.path().to_owned(),
                url.scheme().ends_with("ssh"),
            )
        } else {
            let (host, path) = remote.split_once(':')?;
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            (host.to_owned(), path.to_owned(), true)
        };
        let plain = |text: &str| {
            text.chars()
                .all(|character| character.is_ascii_alphanumeric() || "._-~".contains(character))
        };
        if host.len() < 2 || host.starts_with('-') || !plain(&host) {
            return None;
        }
        let host = by_ssh
            .then(|| ssh_host(&host))
            .flatten()
            .unwrap_or(host)
            .to_ascii_lowercase();
        let host = match host.strip_prefix("www.").unwrap_or(&host) {
            "ssh.github.com" => "github.com",
            "altssh.gitlab.com" => "gitlab.com",
            host => host,
        };
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        (host.contains('.')
            && plain(host)
            && path.contains('/')
            && path.split('/').all(|part| {
                plain(part) && !part.starts_with('-') && !matches!(part, "" | "." | "..")
            }))
        .then(|| Self {
            host: host.to_owned(),
            path: path.to_owned(),
        })
    }

    pub(crate) fn is_github(&self) -> bool {
        (self.host == "github.com" || self.host.ends_with(".ghe.com"))
            && self.path.split('/').count() == 2
    }

    pub(crate) fn owner(&self) -> &str {
        self.path.split_once('/').map_or("", |(owner, _)| owner)
    }

    pub(crate) fn selector(&self) -> String {
        format!("{}/{}", self.host, self.path)
    }

    pub(crate) fn head_of(&self, base: &Self, branch: &str) -> String {
        if self.owner().eq_ignore_ascii_case(base.owner()) {
            branch.to_owned()
        } else {
            format!("{}:{branch}", self.owner())
        }
    }

    pub(crate) fn creation_url(&self, base: &str, head_repository: &Self, head: &str) -> String {
        let (host, path) = (&self.host, &self.path);
        if self.is_github() {
            let head = head_repository.head_of(self, head);
            return format!(
                "https://{host}/{path}/compare/{}...{}?expand=1",
                encoded(base),
                encoded(&head)
            );
        }
        if self.host.contains("gitlab") {
            return format!(
                "https://{host}/{}/-/merge_requests/new?merge_request%5Bsource_branch%5D={}&merge_request%5Btarget_branch%5D={}",
                head_repository.path,
                encoded(head),
                encoded(base)
            );
        }
        format!("https://{host}/{path}")
    }
}

fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-_.~/:".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

pub(crate) fn without_credentials(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let (before, after) = rest.split_at(start + 3);
        clean.push_str(before);
        let end = after
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '/' | '"' | '\'' | '?' | '#')
            })
            .unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        clean.push_str(
            authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host),
        );
        rest = tail;
    }
    clean.push_str(rest);
    clean
        .split_inclusive(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .map(|word| {
            let secret = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]
                .iter()
                .any(|prefix| word.starts_with(prefix));
            if secret { "[removed] " } else { word }
        })
        .collect()
}

#[cfg(test)]
#[path = "github_repository_tests.rs"]
mod tests;
