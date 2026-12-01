CREATE TABLE agent_card_checkpoint_items (
  message_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('messages', 'pageMessages')),
  ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
  item_json TEXT NOT NULL,
  PRIMARY KEY (message_id, kind, ordinal)
);
