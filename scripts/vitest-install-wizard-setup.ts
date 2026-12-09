import { vi } from "vitest";

// The wizard fixtures model native Linux, macOS and Windows. The service
// routing tests exercise WSL2 detection separately with controlled proc data.
vi.mock(import("../src/platform/detect.js"), async (importOriginal) => ({
  ...await importOriginal(),
  isWsl2: async () => false
}));
