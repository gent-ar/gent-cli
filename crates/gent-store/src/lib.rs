mod attachment_blobs;
mod sqlite;

pub use attachment_blobs::FileAttachmentBlobs;
pub use sqlite::{
    CheckpointTurn, FileEdit, FileEditOutcome, LedgerWake, ModelDownloadReport, SqliteLedger,
    SummaryChange, SummaryChanges, ToolOutputSlice, UserCommandEnd, UserCommandStart,
    WorkspaceChangeTurn,
};

pub const CURRENT_LEDGER_SCHEMA_VERSION: u32 = 38;
pub const FRESH_SCHEMA_COMPATIBILITY_VERSION: u32 = CURRENT_LEDGER_SCHEMA_VERSION;
