CREATE TABLE agent_card_checkpoints (
  message_id TEXT PRIMARY KEY,
  state_key TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  checkpoint_json TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
