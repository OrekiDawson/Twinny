import fs from "node:fs/promises";
import { randomUUID } from "node:crypto";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { decodeGoalObjective, encodeGoalObjective, goalCharacterCount, validateGoalObjective } from "./goal-objective.js";

describe("goal objectives", () => {
  it("counts Unicode code points, including emoji and line breaks", () => {
    expect(goalCharacterCount("中😀\n" )).toBe(3);
    expect(() => validateGoalObjective("\ud800")).toThrow("Unicode");
    expect(() => validateGoalObjective("\u0085 \u0085\n")).toThrow("must not be empty");
    expect(() => validateGoalObjective("\u0085有效\u0085")).not.toThrow();
  });

  it("enforces the default and configurable hard limit without truncation", () => {
    expect(() => validateGoalObjective("中".repeat(16_000))).not.toThrow();
    expect(() => validateGoalObjective("中".repeat(16_001))).toThrow("16000");
    expect(() => validateGoalObjective("😀".repeat(32_000), 32_000)).not.toThrow();
    expect(() => validateGoalObjective("😀".repeat(32_001), 32_000)).toThrow("32000");
    expect(() => validateGoalObjective("x", 32_001)).toThrow("32000");
  });

  it.each(["  中😀\n\n尾部  \n", "\u0085保留", "保留\u0085", "\ufeff前缀"])("preserves native-trimmable short objectives %j", async (value) => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const encoded = await encodeGoalObjective(value, home);
      expect(encoded).not.toBe(value);
      expect(await decodeGoalObjective(encoded, home)).toBe(value);
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it.each([4_000, 8_000, 16_000, 32_000])("round-trips %i code points", async (length) => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const value = "中😀\n".repeat(Math.floor((length - 1) / 3)) + "x".repeat((length - 1) % 3) + "尾";
      expect(goalCharacterCount(value)).toBe(length);
      const encoded = await encodeGoalObjective(value, home, 32_000);
      expect(await decodeGoalObjective(encoded, home)).toBe(value);
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("rejects missing, invalid UTF-8, and symlinked goal attachments", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const reference = await encodeGoalObjective("x".repeat(4_001), home);
      const file = reference.slice("Read the Codex goal objective file at ".length, -" before continuing.".length);
      await fs.writeFile(file, Buffer.from([0xff]));
      await expect(decodeGoalObjective(reference, home)).rejects.toThrow();
      await fs.unlink(file);
      await expect(decodeGoalObjective(reference, home)).rejects.toMatchObject({ code: "ENOENT" });
      if (process.platform !== "win32") {
        const outside = path.join(home, "outside");
        await fs.writeFile(outside, "not a goal");
        await fs.symlink(outside, file);
        await expect(decodeGoalObjective(reference, home)).rejects.toThrow("regular file");
      }
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("rejects a truncated attachment and a missing checksum", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const reference = await encodeGoalObjective("x".repeat(4_001) + "tail", home);
      const file = reference.slice("Read the Codex goal objective file at ".length, -" before continuing.".length);
      await fs.writeFile(file, "x".repeat(4_001));
      await expect(decodeGoalObjective(reference, home)).rejects.toThrow("integrity check");
      await fs.unlink(path.join(path.dirname(file), "twinny-goal.sha256"));
      await expect(decodeGoalObjective(reference, home)).rejects.toMatchObject({ code: "ENOENT" });
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("reads legacy Codex TUI attachments without a checksum", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const directory = path.join(home, "attachments", randomUUID());
      await fs.mkdir(directory, { recursive: true });
      const file = path.join(directory, "goal-objective.md");
      const objective = "上游目标😀\n".repeat(1000);
      await fs.writeFile(file, objective);
      await expect(decodeGoalObjective(`Read the Codex goal objective file at ${file} before continuing.`, home)).resolves.toBe(objective);
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("preserves a leading BOM and a literal attachment reference", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const withBom = `\ufeff${"x".repeat(4_001)}`;
      expect(await decodeGoalObjective(await encodeGoalObjective(withBom, home), home)).toBe(withBom);
      const literal = `Read the Codex goal objective file at ${path.join(home, "attachments", randomUUID(), "goal-objective.md")} before continuing.`;
      expect(await decodeGoalObjective(await encodeGoalObjective(literal, home), home)).toBe(literal);
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("rejects migrated Twinny references while preserving new literal references", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const oldReference = "Read the Codex goal objective file at /old/attachments/01234567-89ab-8cde-8abc-0123456789ab/goal-objective.md before continuing.";
      await expect(decodeGoalObjective(oldReference, home)).rejects.toThrow("different Codex home");
      const encodedLiteral = await encodeGoalObjective(oldReference, home);
      expect(await decodeGoalObjective(encodedLiteral, home)).toBe(oldReference);
      const windowsReference = "Read the Codex goal objective file at C:\\old\\attachments\\01234567-89ab-8cde-8abc-0123456789ab\\goal-objective.md before continuing.";
      await expect(decodeGoalObjective(windowsReference, home)).rejects.toThrow("different Codex home");
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it("rejects oversized attachments before reading them into memory", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const reference = await encodeGoalObjective("x".repeat(4_001), home);
      const file = reference.slice("Read the Codex goal objective file at ".length, -" before continuing.".length);
      await fs.writeFile(file, Buffer.alloc(128_001));
      await expect(decodeGoalObjective(reference, home)).rejects.toThrow("maximum supported size");
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  it.skipIf(process.platform === "win32")("rejects a symlinked attachments directory", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-goal-objective-"));
    try {
      const outside = path.join(home, "outside");
      const id = randomUUID();
      await fs.mkdir(path.join(outside, id), { recursive: true });
      await fs.writeFile(path.join(outside, id, "goal-objective.md"), "external");
      await fs.symlink(outside, path.join(home, "attachments"));
      const reference = `Read the Codex goal objective file at ${path.join(home, "attachments", id, "goal-objective.md")} before continuing.`;
      await expect(decodeGoalObjective(reference, home)).rejects.toThrow("real directory");
      await expect(encodeGoalObjective("x".repeat(4_001), home)).rejects.toThrow("real directory");
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  });
});
