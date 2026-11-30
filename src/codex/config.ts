import type { CodexProtocolClient } from "./protocol.js";

export interface CodexRuntimeConfig {
  model?: string;
  modelProvider?: string;
  modelReasoningEffort?: string;
}

interface ConfigReadParams {
  cwd?: string | null;
  includeLayers?: boolean;
}

interface ConfigReadResponse {
  config?: Record<string, unknown>;
}

export async function readCodexRuntimeConfig(
  protocol: CodexProtocolClient,
  cwd?: string
): Promise<CodexRuntimeConfig> {
  const response = await protocol.request<ConfigReadResponse, ConfigReadParams>("config/read", {
    ...(cwd ? { cwd } : {}),
    includeLayers: false
  });
  const config = response.config ?? {};
  return {
    model: nonEmptyString(config.model),
    modelProvider: nonEmptyString(config.model_provider),
    modelReasoningEffort: nonEmptyString(config.model_reasoning_effort)
  };
}

function nonEmptyString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}
