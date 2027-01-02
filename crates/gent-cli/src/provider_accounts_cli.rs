use std::path::PathBuf;

use clap::Subcommand;
use gent_protocol::{
    PROVIDER_ACCOUNTS_CAPABILITY, PROVIDER_DEFAULT_ACCOUNT_CAPABILITY,
    PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY, ProviderAccountsFrame, ProviderAuthFrame,
    write_json_frame,
};
use gent_types::{AgentChatProvider, ProviderAccountSignOut, ReceiptId};

use crate::provider_auth_cli::ProviderArgument;

#[derive(Debug, Subcommand)]
pub(crate) enum ProviderAccountsCommand {
    #[command(about = "List the accounts added to Claude and Codex")]
    List,
    #[command(about = "Add an account; sign in with `gent auth login <provider> --account <id>`")]
    Add {
        #[arg(help = "Provider the account belongs to")]
        provider: ProviderArgument,
        #[arg(help = "Name shown for the account")]
        label: String,
    },
    #[command(about = "Rename an account")]
    Rename {
        #[arg(help = "Account id from `gent accounts list`, or `default` for the original login")]
        account_id: String,
        #[arg(help = "New name shown for the account")]
        label: String,
        #[arg(
            long,
            help = "Provider of the original login",
            required_if_eq("account_id", "default")
        )]
        provider: Option<ProviderArgument>,
    },
    #[command(about = "Choose the account that new conversations start on")]
    Default {
        #[arg(help = "Provider the account belongs to")]
        provider: ProviderArgument,
        #[arg(help = "Account id from `gent accounts list`, or `default` for the original login")]
        account_id: String,
    },
    #[command(about = "Sign out of an added account and delete it from this computer")]
    Remove {
        #[arg(help = "Account id from `gent accounts list`")]
        account_id: String,
    },
}

pub(crate) async fn execute(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    command: ProviderAccountsCommand,
) -> Result<ProviderAccountsFrame, String> {
    let reply = exchange(data_dir, no_autostart, request(command)).await?;
    if let ProviderAccountsFrame::ProviderAccountRemoved { sign_out, .. } = &reply {
        eprintln!("{}", removal_notice(*sign_out));
    }
    Ok(reply)
}

const fn removal_notice(sign_out: ProviderAccountSignOut) -> &'static str {
    match sign_out {
        ProviderAccountSignOut::SignedOut => "The account was signed out and removed.",
        ProviderAccountSignOut::NotConfirmed => {
            "The account was removed, but its sign-out could not be confirmed. \
             To be sure, end this device's session in the account settings of the provider."
        }
    }
}

pub(crate) async fn auth(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    account_id: &str,
    frame: ProviderAuthFrame,
) -> Result<ProviderAuthFrame, String> {
    let request = ProviderAccountsFrame::AccountAuth {
        account_id: account_id.into(),
        frame: Box::new(frame),
    };
    match exchange(data_dir, no_autostart, request).await? {
        ProviderAccountsFrame::AccountAuth { frame, .. } => Ok(*frame),
        _ => Err("gentd returned an invalid provider authentication response".into()),
    }
}

fn request(command: ProviderAccountsCommand) -> ProviderAccountsFrame {
    let request_id = uuid::Uuid::new_v4().to_string();
    let receipt_id = ReceiptId::new();
    match command {
        ProviderAccountsCommand::List => ProviderAccountsFrame::ListProviderAccounts { request_id },
        ProviderAccountsCommand::Add { provider, label } => {
            ProviderAccountsFrame::AddProviderAccount {
                request_id,
                receipt_id,
                provider: agent_provider(provider),
                label,
            }
        }
        ProviderAccountsCommand::Default {
            provider,
            account_id,
        } => ProviderAccountsFrame::SetDefaultProviderAccount {
            request_id,
            receipt_id,
            provider: agent_provider(provider),
            account_id,
        },
        ProviderAccountsCommand::Rename {
            account_id,
            label,
            provider,
        } => ProviderAccountsFrame::RenameProviderAccount {
            request_id,
            receipt_id,
            provider: provider.map(agent_provider),
            account_id,
            label,
        },
        ProviderAccountsCommand::Remove { account_id } => {
            ProviderAccountsFrame::RemoveProviderAccount {
                request_id,
                receipt_id,
                account_id,
            }
        }
    }
}

const fn agent_provider(provider: ProviderArgument) -> AgentChatProvider {
    match provider {
        ProviderArgument::Claude => AgentChatProvider::Claude,
        ProviderArgument::Codex => AgentChatProvider::Codex,
    }
}

async fn exchange(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    request: ProviderAccountsFrame,
) -> Result<ProviderAccountsFrame, String> {
    let (mut stream, capabilities) =
        crate::local_ipc::connect_and_negotiate(data_dir, no_autostart)
            .await
            .map_err(|error| error.to_string())?;
    let required = match request {
        ProviderAccountsFrame::SetDefaultProviderAccount { .. } => {
            PROVIDER_DEFAULT_ACCOUNT_CAPABILITY
        }
        ProviderAccountsFrame::RenameProviderAccount {
            provider: Some(_), ..
        } => PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY,
        _ => PROVIDER_ACCOUNTS_CAPABILITY,
    };
    if !capabilities.0.iter().any(|value| value == required) {
        return Err(format!("gentd does not support {required}; upgrade gentd"));
    }
    write_json_frame(&mut stream, &request)
        .await
        .map_err(|error| error.to_string())?;
    let raw = crate::local_ipc::read_reply(&mut stream)
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_value(raw)
        .map_err(|_| "gentd returned an invalid provider accounts frame".into())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use gent_types::ProviderAccountSignOut;

    use super::{ProviderAccountsCommand, removal_notice, request};
    use crate::{Args, CommandLine, provider_auth_cli::ProviderAuthCommand};

    #[test]
    fn a_removal_never_claims_a_sign_out_that_was_not_confirmed() {
        assert!(removal_notice(ProviderAccountSignOut::SignedOut).contains("was signed out"));
        assert!(
            removal_notice(ProviderAccountSignOut::NotConfirmed).contains("could not be confirmed")
        );
    }

    #[test]
    fn the_client_asks_for_every_account_capability_and_can_choose_the_default() {
        let offered = crate::local_ipc::client_capabilities().0;
        for capability in [
            gent_protocol::PROVIDER_ACCOUNTS_CAPABILITY,
            gent_protocol::PROVIDER_DEFAULT_ACCOUNT_CAPABILITY,
            gent_protocol::PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY,
        ] {
            assert!(offered.iter().any(|name| name == capability));
        }
        let parsed =
            Args::try_parse_from(["gent", "accounts", "default", "claude", "account-1"]).unwrap();
        let Some(CommandLine::Accounts { action }) = parsed.command else {
            panic!("accounts default must parse");
        };
        let frame = serde_json::to_value(request(action)).unwrap();
        assert_eq!(
            (&frame["type"], &frame["body"]["accountId"]),
            (&"setDefaultProviderAccount".into(), &"account-1".into())
        );
    }

    #[test]
    fn renaming_the_original_login_names_its_provider() {
        let rename = ["gent", "accounts", "rename", "default", "Personal"];
        assert!(Args::try_parse_from(rename).is_err());
        let parsed = Args::try_parse_from([&rename[..], &["--provider", "codex"]].concat());
        let Some(CommandLine::Accounts { action }) = parsed.unwrap().command else {
            panic!("accounts rename must parse");
        };
        let frame = serde_json::to_value(request(action)).unwrap();
        assert_eq!(
            (&frame["body"]["accountId"], &frame["body"]["provider"]),
            (&"default".into(), &"codex".into())
        );
    }

    #[test]
    fn accounts_and_the_auth_account_option_are_parsed() {
        let add = Args::try_parse_from(["gent", "accounts", "add", "codex", "Work"]).unwrap();
        let Some(CommandLine::Accounts { action }) = add.command else {
            panic!("accounts add must parse");
        };
        assert!(matches!(&action, ProviderAccountsCommand::Add { label, .. } if label == "Work"));
        let frame = serde_json::to_value(request(action)).unwrap();
        assert_eq!(
            (&frame["type"], &frame["body"]["provider"]),
            (&"addProviderAccount".into(), &"codex".into())
        );
        for action in ["status", "login", "logout"] {
            let parsed =
                Args::try_parse_from(["gent", "auth", action, "claude", "--account", "account-1"])
                    .unwrap();
            let Some(CommandLine::Auth {
                action:
                    ProviderAuthCommand::Status { account, .. }
                    | ProviderAuthCommand::Login { account, .. }
                    | ProviderAuthCommand::Logout { account, .. },
            }) = parsed.command
            else {
                panic!("auth {action} must parse");
            };
            assert_eq!(account.as_deref(), Some("account-1"));
        }
    }
}
