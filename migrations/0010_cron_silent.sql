ALTER TABLE cron_jobs ADD COLUMN silent INTEGER NOT NULL DEFAULT 0 CHECK (silent IN (0, 1));

-- Convert the former deployment-only marker once; new jobs use the typed option.
UPDATE cron_jobs
SET silent = 1,
    last_lark_message_id = NULL,
    message_text = trim(replace(char(10) || replace(message_text, char(13) || char(10), char(10)) || char(10),
      char(10) || 'TWINNY_SILENT_CRON=true' || char(10), char(10)), char(10))
WHERE instr(char(10) || replace(message_text, char(13) || char(10), char(10)) || char(10),
  char(10) || 'TWINNY_SILENT_CRON=true' || char(10)) > 0;

-- Preserve silence for unfinished messages from the old deployment patch.
UPDATE lark_messages
SET raw_event_json = json_set(CASE WHEN json_valid(raw_event_json) THEN raw_event_json ELSE '{}' END, '$.silent', json('true'))
WHERE route_kind = 'cron_message' AND status IN ('queued', 'processing')
  AND instr(char(10) || replace(text, char(13) || char(10), char(10)) || char(10),
    char(10) || 'TWINNY_SILENT_CRON=true' || char(10)) > 0;
