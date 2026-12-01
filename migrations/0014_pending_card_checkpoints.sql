CREATE INDEX agent_card_checkpoints_pending ON agent_card_checkpoints (message_id)
WHERE CASE WHEN json_valid(checkpoint_json) THEN
  json_type(checkpoint_json, '$.card.terminalPlan') IS NOT NULL
  OR json_type(checkpoint_json, '$.card.pendingTerminal') IS NOT NULL
  OR json_type(checkpoint_json, '$.card.pendingTerminalReplacement') IS NOT NULL
  OR json_array_length(checkpoint_json, '$.card.pendingArchives') > 0
  OR json_array_length(checkpoint_json, '$.card.pendingFiles') > 0
  OR json_extract(checkpoint_json, '$.card.fallbackFinalOutcome') IN ('unknown', 'failed')
ELSE 1 END;
