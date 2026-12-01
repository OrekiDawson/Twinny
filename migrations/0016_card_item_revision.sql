CREATE TRIGGER agent_card_items_insert_revision AFTER INSERT ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET checkpoint_json = json_set(checkpoint_json, '$.cardItems.revision', lower(hex(randomblob(16))))
  WHERE message_id = NEW.message_id AND json_valid(checkpoint_json) AND json_type(checkpoint_json, '$.cardItems') = 'object';
END;
CREATE TRIGGER agent_card_items_update_revision AFTER UPDATE ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET checkpoint_json = json_set(checkpoint_json, '$.cardItems.revision', lower(hex(randomblob(16))))
  WHERE message_id IN (OLD.message_id, NEW.message_id) AND json_valid(checkpoint_json) AND json_type(checkpoint_json, '$.cardItems') = 'object';
END;
CREATE TRIGGER agent_card_items_delete_revision AFTER DELETE ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET checkpoint_json = json_set(checkpoint_json, '$.cardItems.revision', lower(hex(randomblob(16))))
  WHERE message_id = OLD.message_id AND json_valid(checkpoint_json) AND json_type(checkpoint_json, '$.cardItems') = 'object';
END;
