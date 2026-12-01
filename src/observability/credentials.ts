const SENSITIVE_KEY = /^(?:authorization|proxy[-_]?authorization|token|secret|.*(?:api[-_]?key|access[-_]?token|refresh[-_]?token|bearer[-_]?token|app[-_]?secret|client[-_]?secret|password))$/i;
const SENSITIVE_ASSIGNMENT_START = /(?<![\w.-])["']?[\w.-]*(?:authorization|token|secret|api[-_]?key|password)["']?\s*[:=]\s*/gi;
const ASSIGNMENT = /((?<![\w.-])["']?[\w.-]*(?:authorization|token|secret|api[-_]?key|password)["']?\s*[:=]\s*)(?:"""[\s\S]*?"""|'''[\s\S]*?'''|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;}]+)/gi;
const AUTHORIZATION = /((?<![\w.-])["']?(?:proxy[-_])?authorization["']?\s*[:=]\s*)[^\r\n]*/gi;

export function redactCredentialText(text: string): string {
  const redact = (input: string) => input
    .replace(/\b(Bearer|Basic)\s+[^\s,;"']+/gi, "$1 [REDACTED]")
    .replace(ASSIGNMENT, "$1[REDACTED]")
    .replace(AUTHORIZATION, "$1[REDACTED]");
  // Redact quoted values before decoding each serialization layer, so escaped
  // quotes inside a credential cannot expose the remainder of that value.
  let result = redact(text);
  while (/\\[\\"']/.test(result)) {
    result = redact(result.replace(/\\([\\"'])/g, "$1"));
  }
  return result;
}

function hasUnclosedSensitiveQuote(text: string): boolean {
  SENSITIVE_ASSIGNMENT_START.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = SENSITIVE_ASSIGNMENT_START.exec(text))) {
    const start = SENSITIVE_ASSIGNMENT_START.lastIndex;
    const quote = text[start];
    if (quote !== '"' && quote !== "'") continue;
    const triple = text.slice(start, start + 3) === quote.repeat(3);
    const delimiter = triple ? quote.repeat(3) : quote;
    let closed = false;
    for (let i = start + delimiter.length; i < text.length; i++) {
      if (text[i] === "\\") { i++; continue; }
      if (text.startsWith(delimiter, i)) {
        SENSITIVE_ASSIGNMENT_START.lastIndex = i + delimiter.length;
        closed = true;
        break;
      }
    }
    if (!closed) return true;
  }
  return false;
}

export function createSafeStderrLogger(emit: (line: string) => void, limit = 65_536): {
  write(chunk: string): void;
  end(): void;
} {
  let pending = "";
  let discarded = false;
  let disabled = false;
  const finishLine = () => {
    if (!discarded && hasUnclosedSensitiveQuote(pending)) {
      pending += "\n";
      return;
    }
    if (discarded) emit("[stderr line omitted: size limit exceeded]");
    else if (pending) emit(redactCredentialText(pending));
    pending = "";
    discarded = false;
  };
  return {
    write(chunk) {
      if (disabled) return;
      const parts = chunk.split("\n");
      for (let i = 0; i < parts.length; i++) {
        if (!discarded) {
          pending += parts[i];
          if (pending.length > limit) {
            if (hasUnclosedSensitiveQuote(pending)) {
              pending = "";
              disabled = true;
              emit("[stderr omitted: oversized sensitive value]");
              return;
            }
            pending = "";
            discarded = true;
          }
        }
        if (i < parts.length - 1) finishLine();
      }
    },
    end() {
      if (disabled) return;
      if (hasUnclosedSensitiveQuote(pending)) {
        emit("[stderr omitted: incomplete sensitive value]");
        pending = "";
        return;
      }
      finishLine();
    }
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
