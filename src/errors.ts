import { redactCredentialText } from "./observability/credentials.js";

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
  if (error instanceof Error) {
    return redactCredentialText(error.message);
  }
  return redactCredentialText(String(error));
}
