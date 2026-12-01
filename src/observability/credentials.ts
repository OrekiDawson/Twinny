const SENSITIVE_KEY = /^(?:authorization|proxy[-_]?authorization|(?:.*[_.-])?pin|.*(?:token|secret|api[-_]?key|password))$/i;
const ASSIGNMENT = /((?<![\w.-])["']?(?:[\w.-]*(?:authorization|token|secret|api[-_]?key|password)|(?:[\w.-]*[_.-])?pin)["']?\s*[:=]\s*)(?:"""[\s\S]*?"""|'''[\s\S]*?'''|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|(?:Bearer|Basic)\s+(?!["']?(?:[\w.-]*(?:authorization|token|secret|api[-_]?key|password)|(?:[\w.-]*[_.-])?pin)["']?\s*[:=]\s*[^\s,;}=])[^\s,;}"']+|[^\s,;}]+)/gi;
const AUTHORIZATION = /((?<![\w.-])["']?(?:proxy[-_])?authorization["']?\s*[:=]\s*)[^\r\n]*/gi;
const SERIALIZED_SENSITIVE_VALUE = /(?<![\w.-])["']?(?:[\w.-]*(?:authorization|token|secret|api[-_]?key|password)|(?:[\w.-]*[_.-])?pin)(?:\\+["']\s*[:=]|["']?\s*[:=]\s*\\+["'])/i;

export function redactCredentialText(text: string): string {
  const serializedSensitive = SERIALIZED_SENSITIVE_VALUE.test(text);
  if (serializedSensitive && text.length > 262_144) {
    return "[diagnostic omitted: serialized value size limit exceeded]";
  }
  if (/[\r\n]/.test(text) && serializedSensitive) {
    try {
      const parsed: unknown = JSON.parse(text);
      if (parsed && typeof parsed === "object") {
        return JSON.stringify(redactCredentials(parsed), null, 2);
      }
    } catch {
      // Malformed diagnostics may contain an unclosed sensitive value.
    }
    return "[diagnostic omitted: serialized sensitive value]";
  }
  if (/[\r\n]/.test(text)) {
    for (const match of text.matchAll(ASSIGNMENT)) {
      const value = match[0].slice(match[1].length);
      try {
        if (/[\r\n]/.test(match[0]) || !value.startsWith('"') || typeof JSON.parse(value) !== "string" || text[match.index + match[0].length] === '"') {
          return "[REDACTED] multiline diagnostic omitted";
        }
      } catch {
        return "[REDACTED] multiline diagnostic omitted";
      }
    }
  }
  const redact = (input: string) => input
    .replace(ASSIGNMENT, "$1[REDACTED]")
    .replace(/\b(Bearer|Basic)\s+[^\s,;"']+/gi, "$1 [REDACTED]")
    .replace(AUTHORIZATION, "$1[REDACTED]");
  // Redact quoted values before decoding each serialization layer, so escaped
  // quotes inside a credential cannot expose the remainder of that value.
  let result = redact(text);
  if (!serializedSensitive) return result;
  let layers = 0;
  while (/\\[\\"']/.test(result) && layers < 8) {
    result = redact(result.replace(/\\([\\"'])/g, "$1"));
    layers++;
  }
  if (/\\[\\"']/.test(result)) return "[diagnostic omitted: serialized nesting limit exceeded]";
  return result;
}

export function createSafeStderrLogger(emit: (line: string) => void, limit = 65_536): {
  write(chunk: string): void;
  end(): void;
} {
  let pending = "";
  let discarded = false;
  let serializedSensitive = false;
  let key = "";
  let keyEnded = false;
  let awaitingValue = false;
  let valueSlashes = 0;
  let quote = "";
  let openingQuotes = 0;
  let triple = false;
  let quoteRun = 0;
  let delimiterSlashes = 0;
  let slashes = 0;
  const sensitiveSuffix = /(?:authorization|token|secret|api[-_]?key|password|(?:^|[_.-])pin)$/i;
  const scan = (char: string): void => {
    if (quote) {
      if (char === "\\") { slashes++; return; }
      const quoteToken = char === quote && (delimiterSlashes > 0
        ? slashes === delimiterSlashes
        : slashes % 2 === 0);
      slashes = 0;
      if (openingQuotes > 0) {
        if (quoteToken && openingQuotes < 3) {
          openingQuotes++;
          if (openingQuotes === 3) { triple = true; openingQuotes = 0; }
          return;
        }
        if (openingQuotes === 2) {
          quote = "";
          openingQuotes = 0;
          scan(char);
          return;
        }
        openingQuotes = 0;
      }
      if (quoteToken) {
        quoteRun++;
        if (!triple || quoteRun === 3) { quote = ""; quoteRun = 0; triple = false; }
      } else {
        quoteRun = 0;
      }
      return;
    }
    if (awaitingValue) {
      if (/\s/.test(char)) return;
      if (char === "\\") { valueSlashes++; return; }
      awaitingValue = false;
      if (char === '"' || char === "'") {
        quote = char;
        delimiterSlashes = valueSlashes;
        if (delimiterSlashes > 0) serializedSensitive = true;
        valueSlashes = 0;
        openingQuotes = 1;
        return;
      }
      valueSlashes = 0;
    }
    if (/[\w.-]/.test(char)) {
      if (keyEnded) key = "";
      keyEnded = false;
      key = (key + char).slice(-128);
    } else if ((char === '"' || char === "'" || char === "\\") && key) {
      keyEnded = true;
    } else if (/\s/.test(char) && key) {
      keyEnded = true;
    } else {
      if ((char === ":" || char === "=") && sensitiveSuffix.test(key)) awaitingValue = true;
      key = "";
      keyEnded = false;
    }
  };
  const finishLine = () => {
    if (quote || awaitingValue || (keyEnded && sensitiveSuffix.test(key))) return;
    if (discarded) emit("[stderr line omitted: size limit exceeded]");
    else if (serializedSensitive) emit("[stderr omitted: serialized sensitive value]");
    else if (pending) emit(redactCredentialText(pending));
    pending = "";
    discarded = false;
    serializedSensitive = false;
  };
  return {
    write(chunk) {
      for (const char of chunk) {
        scan(char);
        if (!discarded) {
          pending += char;
          if (pending.length > limit) {
            pending = "";
            discarded = true;
          }
        }
        if (char === "\n") finishLine();
      }
    },
    end() {
      if (openingQuotes === 2) { quote = ""; openingQuotes = 0; }
      if (quote || awaitingValue) {
        emit("[stderr omitted: incomplete sensitive value]");
        pending = "";
        return;
      }
      key = "";
      keyEnded = false;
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
