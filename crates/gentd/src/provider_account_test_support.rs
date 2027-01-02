use std::path::{Path, PathBuf};

use gent_ports::Ledger;
use gent_store::SqliteLedger;
use gent_types::{AgentChatProvider, ReceiptId};

use super::{ProviderAccounts, UserHomes};

pub(crate) fn accounts(data_dir: &Path) -> ProviderAccounts {
    let ledger = SqliteLedger::open(data_dir.join("gent.db")).unwrap();
    ProviderAccounts::new(
        ledger,
        data_dir,
        UserHomes {
            claude: Some(data_dir.join("user/claude")),
            codex: Some(data_dir.join("user/codex")),
        },
    )
}

pub(crate) fn add(accounts: &ProviderAccounts, provider: AgentChatProvider, label: &str) -> String {
    accounts
        .ledger
        .add_provider_account(
            &ReceiptId(format!("add-{provider:?}-{label}")),
            accounts.ledger.host_ingress().unwrap().epoch,
            provider,
            label,
        )
        .unwrap()
        .1
        .account_id
}

impl ProviderAccounts {
    pub(crate) fn make_default(&self, provider: AgentChatProvider, account_id: &str) {
        self.ledger
            .set_default_provider_account(
                &ReceiptId::new(),
                self.ledger.host_ingress().unwrap().epoch,
                provider,
                account_id,
            )
            .unwrap();
    }
}

pub(crate) fn link_directory(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(
        gent_types::hidden_command("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target].map(|path| path.to_string_lossy().replace('/', "\\")))
            .output()
            .unwrap()
            .status
            .success()
    );
}

pub(crate) struct FakeProviders {
    pub(crate) claude: PathBuf,
    pub(crate) codex: PathBuf,
    launches: PathBuf,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Launch {
    pub(crate) provider: String,
    pub(crate) arguments: String,
    pub(crate) home: String,
}

impl FakeProviders {
    pub(crate) fn install(directory: &Path) -> Self {
        let providers = Self {
            claude: script(directory, "claude", "CLAUDE_CONFIG_DIR"),
            codex: script(directory, "codex", "CODEX_HOME"),
            launches: directory.join("launches"),
        };
        std::fs::create_dir(&providers.launches).unwrap();
        providers
    }

    pub(crate) fn executables(&self) -> crate::provider_executables::ProviderExecutables {
        crate::provider_executables::ProviderExecutables::explicit(
            Some(self.claude.clone()),
            Some(self.codex.clone()),
        )
    }

    pub(crate) fn launches(&self) -> Vec<Launch> {
        let mut launches = std::fs::read_dir(&self.launches)
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect::<String>()
            .lines()
            .filter_map(|line| {
                let mut parts = line.trim_end().splitn(3, '|');
                Some(Launch {
                    provider: parts.next()?.to_owned(),
                    home: parts.next()?.to_owned(),
                    arguments: parts.next()?.trim().to_owned(),
                })
            })
            .collect::<Vec<_>>();
        launches.sort_by(|left, right| left.arguments.cmp(&right.arguments));
        launches
    }
}

fn script(directory: &Path, provider: &str, variable: &str) -> PathBuf {
    let (signed_in, signed_out, usage) = if provider == "claude" {
        (
            r#"{"loggedIn":true}"#,
            r#"{"loggedIn":false}"#,
            "--input-format",
        )
    } else {
        ("Logged in using ChatGPT", "Not logged in", "app-server")
    };
    #[cfg(windows)]
    let (name, source) = (
        format!("{provider}.cmd"),
        format!(
            "@echo off\r\n:log\r\n\
             2>nul (>>\"%~dp0launches\\log\" echo {provider}^|%{variable}%^|%1 %2 %3) || goto log\r\n\
             if \"%1\"==\"--version\" echo provider 1.2.3& exit /b 0\r\n\
             if \"%2\"==\"status\" if exist \"%{variable}%\\signed-in\" echo {signed_in}& exit /b 0\r\n\
             if \"%2\"==\"status\" echo {signed_out}& exit /b 1\r\n\
             set usage=%{variable}%\\usage.json\r\n\
             if \"%{variable}%\"==\"\" set usage=%~dp0{provider}-usage.json\r\n\
             if \"%1\"==\"{usage}\" if exist \"%usage%\" type \"%usage%\"& findstr x >nul& exit /b 0\r\n\
             if exist \"%~dp0logout-fails\" if \"%1\"==\"logout\" exit /b 1\r\n\
             if exist \"%~dp0logout-fails\" if \"%2\"==\"logout\" exit /b 1\r\n\
             :wait\r\n\
             if exist \"%~dp0logout-waits\" goto wait\r\n\
             if \"%1\"==\"logout\" del \"%{variable}%\\signed-in\"& exit /b 0\r\n\
             if \"%2\"==\"logout\" del \"%{variable}%\\signed-in\"& exit /b 0\r\n\
             exit /b 3\r\n"
        ),
    );
    #[cfg(unix)]
    let (name, source) = (
        provider.to_owned(),
        format!(
            "#!/bin/sh\n\
             echo \"{provider}|${variable}|$1 $2 $3\" > \"$(dirname \"$0\")/launches/$$\"\n\
             [ \"$1\" = --version ] && echo 'provider 1.2.3' && exit 0\n\
             if [ \"$2\" = status ]; then\n\
             [ -f \"${variable}/signed-in\" ] && echo '{signed_in}' && exit 0\n\
             echo '{signed_out}'; exit 1; fi\n\
             usage=\"$(dirname \"$0\")/{provider}-usage.json\"\n\
             [ -n \"${variable}\" ] && usage=\"${variable}/usage.json\"\n\
             if [ \"$1\" = \"{usage}\" ] && [ -f \"$usage\" ]; then cat \"$usage\"; cat > /dev/null; exit 0; fi\n\
             if [ -f \"$(dirname \"$0\")/logout-fails\" ]; then exit 1; fi\n\
             while [ -f \"$(dirname \"$0\")/logout-waits\" ]; do sleep 0.05; done\n\
             if [ \"$1\" = logout ] || [ \"$2\" = logout ]; then rm -f \"${variable}/signed-in\"; exit 0; fi\n\
             exit 3\n"
        ),
    );
    let path = directory.join(name);
    std::fs::write(&path, source).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::provider_launch_budget::warm_first_execution(&path);
    }
    path
}
