import { redactCredentialText } from "./observability/credentials.js";
import { constants as osConstants } from "node:os";

export class TwinnyError extends Error {
  constructor(
    message: string,
    readonly code = "TWINNY_ERROR",
    readonly cause?: unknown
  ) {
    super(message);
    this.name = "TwinnyError";
  }
}

export function toErrorMessage(error: unknown): string {
  const storageError = findStorageError(error);
  if (storageError) {
    const description = storageError === "EDQUOT" ? "磁盘配额已用尽" : "磁盘空间不足";
    const message = error instanceof Error ? error.message : String(error);
    return redactCredentialText(`${description} (${storageError}): ${message}`);
  }
  if (error instanceof Error) {
    return redactCredentialText(error.message);
  }
  return redactCredentialText(String(error));
}

function findStorageError(error: unknown): "EDQUOT" | "ENOSPC" | undefined {
  const seen = new Set<object>();
  while (error && typeof error === "object" && !seen.has(error)) {
    seen.add(error);
    try {
      const candidate = error as { code?: unknown; errno?: unknown; cause?: unknown };
      if (candidate.code === "EDQUOT" || candidate.code === "ENOSPC") return candidate.code;
      if (process.platform === "linux" && typeof candidate.errno === "number") {
        if (candidate.errno === -osConstants.errno.EDQUOT) return "EDQUOT";
        if (candidate.errno === -osConstants.errno.ENOSPC) return "ENOSPC";
      }
      error = candidate.cause;
    } catch {
      return undefined;
    }
  }
  return undefined;
}
