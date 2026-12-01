ALTER TABLE agent_card_checkpoints ADD COLUMN item_revision TEXT NOT NULL DEFAULT '';
DROP TRIGGER agent_card_items_insert_revision;
DROP TRIGGER agent_card_items_update_revision;
DROP TRIGGER agent_card_items_delete_revision;
CREATE TRIGGER agent_card_items_insert_revision AFTER INSERT ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET item_revision = lower(hex(randomblob(16))) WHERE message_id = NEW.message_id;
END;
CREATE TRIGGER agent_card_items_update_revision AFTER UPDATE ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET item_revision = lower(hex(randomblob(16))) WHERE message_id IN (OLD.message_id, NEW.message_id);
END;
CREATE TRIGGER agent_card_items_delete_revision AFTER DELETE ON agent_card_checkpoint_items
BEGIN
  UPDATE agent_card_checkpoints SET item_revision = lower(hex(randomblob(16))) WHERE message_id = OLD.message_id;
END;
