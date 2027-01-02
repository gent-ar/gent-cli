use std::collections::BTreeMap;

use gent_types::{AgentChatProvider, ProviderAccount, ProviderAccountSignOut, Receipt, ReceiptId};
use serde::{Deserialize, Serialize};

use crate::ProviderAuthFrame;

pub const PROVIDER_ACCOUNTS_CAPABILITY: &str = "provider-accounts-v1";
pub const PROVIDER_DEFAULT_ACCOUNT_CAPABILITY: &str = "provider-default-account-v1";
pub const PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY: &str = "provider-standard-account-label-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProviderAccountsFrame {
    ListProviderAccounts {
        request_id: String,
    },
    ProviderAccounts {
        request_id: String,
        accounts: Vec<ProviderAccount>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        defaults: Option<BTreeMap<AgentChatProvider, String>>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        standard_labels: BTreeMap<AgentChatProvider, String>,
    },
    SetDefaultProviderAccount {
        request_id: String,
        receipt_id: ReceiptId,
        provider: AgentChatProvider,
        account_id: String,
    },
    DefaultProviderAccountSet {
        request_id: String,
        receipt: Receipt,
        provider: AgentChatProvider,
        account_id: String,
    },
    AddProviderAccount {
        request_id: String,
        receipt_id: ReceiptId,
        provider: AgentChatProvider,
        label: String,
    },
    RenameProviderAccount {
        request_id: String,
        receipt_id: ReceiptId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<AgentChatProvider>,
        account_id: String,
        label: String,
    },
    ProviderAccountSaved {
        request_id: String,
        receipt: Receipt,
        account: ProviderAccount,
    },
    RemoveProviderAccount {
        request_id: String,
        receipt_id: ReceiptId,
        account_id: String,
    },
    ProviderAccountRemoved {
        request_id: String,
        receipt: Receipt,
        account_id: String,
        sign_out: ProviderAccountSignOut,
    },
    AccountAuth {
        account_id: String,
        frame: Box<ProviderAuthFrame>,
    },
}

#[cfg(test)]
mod tests {
    use gent_types::{HostEpoch, ProviderAuthProvider, ReceiptStatus};
    use serde_json::json;

    use super::*;

    fn wire(frame: &ProviderAccountsFrame, expected: serde_json::Value) {
        assert_eq!(serde_json::to_value(frame).unwrap(), expected);
        assert_eq!(
            &serde_json::from_value::<ProviderAccountsFrame>(expected).unwrap(),
            frame
        );
    }

    #[test]
    fn account_changes_have_a_stable_wire_shape() {
        wire(
            &ProviderAccountsFrame::AddProviderAccount {
                request_id: "request".into(),
                receipt_id: ReceiptId("receipt".into()),
                provider: AgentChatProvider::Claude,
                label: "Work".into(),
            },
            json!({"type":"addProviderAccount","body":{"requestId":"request","receiptId":"receipt",
                "provider":"claude","label":"Work"}}),
        );
        wire(
            &ProviderAccountsFrame::ProviderAccountSaved {
                request_id: "request".into(),
                receipt: Receipt {
                    receipt_id: ReceiptId("receipt".into()),
                    idempotency_key: "key".into(),
                    status: ReceiptStatus::Settled,
                    host_epoch: HostEpoch(1),
                },
                account: ProviderAccount {
                    account_id: "account-1".into(),
                    provider: AgentChatProvider::Claude,
                    label: "Work".into(),
                    created_at_unix_ms: 5,
                },
            },
            json!({"type":"providerAccountSaved","body":{"requestId":"request",
                "receipt":{"receiptId":"receipt","idempotencyKey":"key","status":"settled","hostEpoch":1},
                "account":{"accountId":"account-1","provider":"claude","label":"Work","createdAtUnixMs":5}}}),
        );
    }

    #[test]
    fn the_default_account_has_a_stable_wire_shape() {
        wire(
            &ProviderAccountsFrame::SetDefaultProviderAccount {
                request_id: "request".into(),
                receipt_id: ReceiptId("receipt".into()),
                provider: AgentChatProvider::Claude,
                account_id: "account-1".into(),
            },
            json!({"type":"setDefaultProviderAccount","body":{"requestId":"request",
                "receiptId":"receipt","provider":"claude","accountId":"account-1"}}),
        );
        let list = |defaults| ProviderAccountsFrame::ProviderAccounts {
            request_id: "request".into(),
            accounts: Vec::new(),
            defaults,
            standard_labels: BTreeMap::new(),
        };
        wire(
            &list(None),
            json!({"type":"providerAccounts","body":{"requestId":"request","accounts":[]}}),
        );
        wire(
            &list(Some(BTreeMap::from([(
                AgentChatProvider::Claude,
                "account-1".into(),
            )]))),
            json!({"type":"providerAccounts","body":{"requestId":"request","accounts":[],
                "defaults":{"claude":"account-1"}}}),
        );
    }

    #[test]
    fn the_original_login_has_a_label_and_is_renamed_by_its_provider() {
        let rename = |provider, account_id: &str| ProviderAccountsFrame::RenameProviderAccount {
            request_id: "request".into(),
            receipt_id: ReceiptId("receipt".into()),
            provider,
            account_id: account_id.into(),
            label: "Personal".into(),
        };
        wire(
            &rename(None, "account-1"),
            json!({"type":"renameProviderAccount","body":{"requestId":"request",
                "receiptId":"receipt","accountId":"account-1","label":"Personal"}}),
        );
        wire(
            &rename(Some(AgentChatProvider::Codex), "default"),
            json!({"type":"renameProviderAccount","body":{"requestId":"request",
                "receiptId":"receipt","provider":"codex","accountId":"default","label":"Personal"}}),
        );
        wire(
            &ProviderAccountsFrame::ProviderAccounts {
                request_id: "request".into(),
                accounts: Vec::new(),
                defaults: None,
                standard_labels: BTreeMap::from([(AgentChatProvider::Codex, "Personal".into())]),
            },
            json!({"type":"providerAccounts","body":{"requestId":"request","accounts":[],
                "standardLabels":{"codex":"Personal"}}}),
        );
    }

    #[test]
    fn a_removal_says_whether_the_sign_out_was_confirmed() {
        for (sign_out, name) in [
            (ProviderAccountSignOut::SignedOut, "signedOut"),
            (ProviderAccountSignOut::NotConfirmed, "notConfirmed"),
        ] {
            wire(
                &ProviderAccountsFrame::ProviderAccountRemoved {
                    request_id: "request".into(),
                    receipt: Receipt {
                        receipt_id: ReceiptId("receipt".into()),
                        idempotency_key: "key".into(),
                        status: ReceiptStatus::Settled,
                        host_epoch: HostEpoch(1),
                    },
                    account_id: "account-1".into(),
                    sign_out,
                },
                json!({"type":"providerAccountRemoved","body":{"requestId":"request",
                    "receipt":{"receiptId":"receipt","idempotencyKey":"key","status":"settled","hostEpoch":1},
                    "accountId":"account-1","signOut":name}}),
            );
        }
    }

    #[test]
    fn account_sign_in_carries_the_existing_auth_frame() {
        let frame = ProviderAuthFrame::LoginRequest {
            request_id: "request".into(),
            provider: ProviderAuthProvider::Codex,
        };
        wire(
            &ProviderAccountsFrame::AccountAuth {
                account_id: "account-1".into(),
                frame: Box::new(frame.clone()),
            },
            json!({"type":"accountAuth","body":{"accountId":"account-1",
                "frame":serde_json::to_value(frame).unwrap()}}),
        );
    }

    fn unchanged<T: serde::de::DeserializeOwned + Serialize>(
        sent_before_accounts: serde_json::Value,
    ) {
        let read = serde_json::from_value::<T>(sent_before_accounts.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), sent_before_accounts);
    }

    #[test]
    fn payloads_of_the_default_account_are_the_ones_from_before_accounts() {
        let selection = json!({"provider":"claude","model":"haiku","effort":"low","mode":"ask"});
        unchanged::<crate::AgentChatIntentFrame>(json!({"type":"createConversation","body":{
            "requestId":"request","receiptId":"receipt","workspacePath":"/work","selection":selection}}));
        unchanged::<crate::AgentChatIntentFrame>(json!({"type":"switchSelection","body":{
            "requestId":"request","receiptId":"receipt","conversationId":"conversation",
            "parentRunId":"run","selection":selection,"contextPolicy":"preserve"}}));
        unchanged::<gent_types::AgentChatRun>(json!({"runId":"run","parentRunId":null,
            "selection":selection,"state":"idle"}));
        unchanged::<gent_types::ProviderUsage>(
            json!({"provider":"claude","updatedAtUnixMs":5,"limits":[]}),
        );
        let summary = serde_json::from_value::<gent_types::AgentChatConversationSummary>(
            json!({"conversationId":"conversation","title":null,"updatedAtUnixMs":5,
                "selection":selection}),
        )
        .unwrap();
        assert!(
            !serde_json::to_string(&summary)
                .unwrap()
                .contains("accountId")
        );
    }
}
