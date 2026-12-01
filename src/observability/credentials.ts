const SENSITIVE_KEY = /^(?:authorization|proxy[-_]?authorization|token|secret|.*(?:api[-_]?key|access[-_]?token|refresh[-_]?token|bearer[-_]?token|app[-_]?secret|client[-_]?secret|password))$/i;
const ASSIGNMENT = /((?:["']?)(?:authorization|proxy[-_]?authorization|token|secret|[\w.-]*(?:api[-_]?key|access[-_]?token|refresh[-_]?token|bearer[-_]?token|app[-_]?secret|client[-_]?secret|password))["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;}]+)/gi;

export function redactCredentialText(text: string): string {
  return text
    .replace(/\\(["'])/g, "$1")
    .replace(/\b(Bearer|Basic)\s+[^\s,;"']+/gi, "$1 [REDACTED]")
    .replace(ASSIGNMENT, "$1[REDACTED]");
}

export function createSafeStderrLogger(emit: (line: string) => void, limit = 65_536): {
  write(chunk: string): void;
  end(): void;
} {
  let pending = "";
  let discarded = false;
  const finishLine = () => {
    if (discarded) emit("[stderr line omitted: size limit exceeded]");
    else if (pending) emit(redactCredentialText(pending));
    pending = "";
    discarded = false;
  };
  return {
    write(chunk) {
      const parts = chunk.split("\n");
      for (let i = 0; i < parts.length; i++) {
        if (!discarded) {
          pending += parts[i];
          if (pending.length > limit) {
            pending = "";
            discarded = true;
          }
        }
        if (i < parts.length - 1) finishLine();
      }
    },
    end: finishLine
  };
}

export function redactCredentials(value: unknown, seen = new WeakSet<object>()): unknown {
  if (typeof value === "string") return redactCredentialText(value);
  if (!value || typeof value !== "object") return value;
  if (seen.has(value)) return "[Circular]";
  seen.add(value);
  if (value instanceof Error) {
    return { name: value.name, message: redactCredentialText(value.message), stack: redactCredentialText(value.stack ?? "") };
  }
  if (Array.isArray(value)) return value.map((item) => redactCredentials(item, seen));
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [
    key, SENSITIVE_KEY.test(key) ? "[REDACTED]" : redactCredentials(item, seen)
  ]));
}
