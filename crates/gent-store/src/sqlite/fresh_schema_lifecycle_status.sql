CREATE INDEX IF NOT EXISTS run_lifecycle_facts_root ON run_lifecycle_facts (run_id, cursor)
WHERE coalesce(json_extract(payload, '$.lifecycle.event.type'), json_extract(payload, '$.lifecycle.signal.type')) IN ('turnStarted', 'turnEnded', 'rootActivity', 'providerFailure');
CREATE INDEX IF NOT EXISTS run_lifecycle_facts_work ON run_lifecycle_facts (run_id, cursor)
WHERE coalesce(json_extract(payload, '$.lifecycle.event.type'), json_extract(payload, '$.lifecycle.signal.type')) IN ('childStarted', 'childPhase', 'childTerminal', 'commandPhase', 'commandTerminal');
DROP INDEX IF EXISTS conversation_activity_facts_by_run_cursor;
DROP INDEX IF EXISTS conversation_activity_facts_by_turn;
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_type
ON conversation_activity_facts (conversation_id, run_id, json_extract(payload, '$.type'), cursor);
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_turn_type
ON conversation_activity_facts (conversation_id, run_id, json_extract(payload, '$.turnId'), json_extract(payload, '$.type'), cursor);
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_tool
ON conversation_activity_facts (conversation_id, json_extract(payload, '$.activity.toolUseId'), cursor)
WHERE json_extract(payload, '$.type') = 'toolActivity';
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_background
ON conversation_activity_facts (conversation_id, cursor)
WHERE json_extract(payload, '$.type') = 'toolActivity' AND json_extract(payload, '$.activity.phase') = 'background';
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_message
ON conversation_activity_facts (conversation_id, json_extract(payload, '$.messageId'), cursor)
WHERE json_extract(payload, '$.messageId') IS NOT NULL;
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_output
ON conversation_activity_facts (conversation_id, json_extract(payload, '$.toolUseId'), cursor)
WHERE json_extract(payload, '$.type') = 'toolOutput';
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_child
ON conversation_activity_facts (conversation_id, run_id, json_extract(payload, '$.childId'), cursor)
WHERE json_extract(payload, '$.type') = 'subagentStarted';
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_child_work
ON conversation_activity_facts (conversation_id, run_id, json_extract(payload, '$.workId'), cursor)
WHERE json_extract(payload, '$.type') = 'workPhase' AND json_extract(payload, '$.kind') = 'subagent';
CREATE INDEX IF NOT EXISTS conversation_activity_facts_by_background_start
ON conversation_activity_facts (cursor, conversation_id)
WHERE json_extract(payload, '$.type') IN ('subagentStarted', 'userCommand') OR json_extract(payload, '$.activity.phase') = 'background';
