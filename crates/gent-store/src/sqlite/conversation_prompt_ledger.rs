//! Adapter joining durable conversation prompts to the public persistence port.

use gent_ports::{
    ConversationContentReader, ConversationPromptLedger, ConversationPromptSave, LedgerError,
};
use gent_types::{
    ConversationActivityFact, ConversationContentPage, ConversationMessage, ConversationPrompt,
};

use super::{SqliteLedger, conversation_prompts, task_facts};

impl ConversationPromptLedger for SqliteLedger {
    fn save_conversation_prompt(
        &self,
        prompt: &ConversationPrompt,
    ) -> Result<ConversationPromptSave, LedgerError> {
        conversation_prompts::save(self, prompt)
    }

    fn find_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessage>, LedgerError> {
        conversation_prompts::find(self, message_id)
    }

    fn list_run_messages(&self, run_id: &str) -> Result<Vec<ConversationMessage>, LedgerError> {
        conversation_prompts::list(self, run_id)
    }
}

impl ConversationContentReader for SqliteLedger {
    fn conversation_message_ordinal(
        &self,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<Option<u64>, LedgerError> {
        let connection = self.lock()?;
        conversation_prompts::message_ordinal(&connection, conversation_id, message_id)
    }

    fn read_conversation_content(
        &self,
        conversation_id: &str,
        before_ordinal: Option<u64>,
        limit: u16,
    ) -> Result<ConversationContentPage, LedgerError> {
        conversation_prompts::content(self, conversation_id, before_ordinal, limit)
    }

    fn conversation_task_facts(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<ConversationActivityFact>, LedgerError> {
        task_facts::current(&*self.lock()?, conversation_id)
    }
}
