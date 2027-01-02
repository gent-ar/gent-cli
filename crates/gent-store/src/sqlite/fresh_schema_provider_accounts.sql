CREATE TABLE IF NOT EXISTS provider_accounts (
    account_id TEXT PRIMARY KEY NOT NULL,
    provider TEXT NOT NULL,
    label TEXT NOT NULL,
    created_at_unix_ms INTEGER NOT NULL,
    removed_at_unix_ms INTEGER,
    sign_out TEXT CHECK (sign_out IN ('signedOut', 'notConfirmed'))
);
CREATE TABLE IF NOT EXISTS agent_chat_run_accounts (
    run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(run_id),
    account_id TEXT NOT NULL REFERENCES provider_accounts(account_id)
);
CREATE INDEX IF NOT EXISTS agent_chat_run_accounts_account ON agent_chat_run_accounts (account_id);
CREATE TABLE IF NOT EXISTS provider_account_rate_limits (
    provider TEXT NOT NULL,
    account_id TEXT NOT NULL,
    limit_window TEXT NOT NULL,
    window_minutes INTEGER,
    used_percent INTEGER,
    resets_at INTEGER,
    exhausted INTEGER NOT NULL CHECK (exhausted IN (0, 1)),
    updated_at_unix_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, account_id, limit_window)
);
CREATE TABLE IF NOT EXISTS provider_standard_labels (
    provider TEXT PRIMARY KEY NOT NULL,
    label TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS provider_default_accounts (
    provider TEXT PRIMARY KEY NOT NULL,
    account_id TEXT NOT NULL REFERENCES provider_accounts(account_id)
);
