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
    const description = storageError.kind === "EDQUOT" ? "磁盘配额已用尽" : "磁盘空间不足";
    const details = [`code=${storageError.code ?? storageError.kind}`];
    if (storageError.errno !== undefined) details.push(`errno=${storageError.errno}`);
    if (storageError.syscall) details.push(`syscall=${storageError.syscall}`);
    if (storageError.hasPath) details.push("path=<已隐藏>");
    if (storageError.causeDepth) details.push(`cause=第${storageError.causeDepth}层`);
    return `${description} (${storageError.kind}): ${details.join(", ")}。请检查目标文件系统的可用空间、inode 和用户配额，或将临时目录迁移至有足够空间的位置。`;
  }
  if (error instanceof Error) {
    return redactCredentialText(error.message);
  }
  return redactCredentialText(String(error));
}

function findStorageError(error: unknown): {
  kind: "EDQUOT" | "ENOSPC";
  code?: string;
  errno?: number;
  syscall?: string;
  hasPath: boolean;
  causeDepth: number;
} | undefined {
  const seen = new Set<object>();
  let causeDepth = 0;
  while (error && typeof error === "object" && !seen.has(error)) {
    seen.add(error);
    try {
      const candidate = error as { code?: unknown; errno?: unknown; syscall?: unknown; path?: unknown; cause?: unknown };
      const code = candidate.code;
      let rawErrno: unknown;
      try { rawErrno = candidate.errno; } catch { /* Optional diagnostic field. */ }
      const errno = typeof rawErrno === "number" && Number.isSafeInteger(rawErrno) ? rawErrno : undefined;
      let kind: "EDQUOT" | "ENOSPC" | undefined;
      if (code === "EDQUOT" || code === "ENOSPC") kind = code;
      if (!kind && process.platform === "linux" && errno !== undefined) {
        if (errno === -osConstants.errno.EDQUOT) kind = "EDQUOT";
        if (errno === -osConstants.errno.ENOSPC) kind = "ENOSPC";
      }
      if (kind) {
        const knownCodes = ["UNKNOWN", "EDQUOT", "ENOSPC"];
        if (errno !== undefined) knownCodes.push(`Unknown system error ${errno}`);
        let syscall: unknown;
        let path: unknown;
        try { syscall = candidate.syscall; } catch { /* Optional diagnostic field. */ }
        try { path = candidate.path; } catch { /* Optional diagnostic field. */ }
        return {
          kind,
          code: typeof code === "string" && knownCodes.includes(code) ? code : undefined,
          errno,
          syscall: typeof syscall === "string" && ["write", "open", "mkdir", "rename", "fsync", "ftruncate", "copyfile"].includes(syscall) ? syscall : undefined,
          hasPath: typeof path === "string",
          causeDepth
        };
      }
      error = candidate.cause;
      causeDepth++;
    } catch {
      return undefined;
    }
  }
  return undefined;
}
