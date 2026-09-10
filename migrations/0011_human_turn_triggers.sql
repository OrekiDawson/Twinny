CREATE TABLE human_turn_triggers (
  thread_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  open_id TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  PRIMARY KEY (thread_id, turn_id)
);
CREATE INDEX idx_human_turn_triggers_time ON human_turn_triggers(thread_id, started_at DESC);
