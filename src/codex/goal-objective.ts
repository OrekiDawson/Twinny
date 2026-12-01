import { createHash, randomUUID } from "node:crypto";
import { constants } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

export const DEFAULT_GOAL_MAX_CHARACTERS = 16_000;
export const HARD_GOAL_MAX_CHARACTERS = 32_000;
export const CODEX_GOAL_MAX_CHARACTERS = 4_000;
const PREFIX = "Read the Codex goal objective file at ";
const SUFFIX = " before continuing.";
const GOAL_FILE = "goal-objective.md";
const INTEGRITY_FILE = "twinny-goal.sha256";

export function goalCharacterCount(value: string): number {
  return Array.from(value).length;
}

export function validateGoalObjective(value: string, maxCharacters = DEFAULT_GOAL_MAX_CHARACTERS): void {
  if (!Number.isInteger(maxCharacters) || maxCharacters < 1 || maxCharacters > HARD_GOAL_MAX_CHARACTERS) {
    throw new RangeError(`Goal maximum must be between 1 and ${HARD_GOAL_MAX_CHARACTERS} characters.`);
  }
  if (!value.replace(/[\s\u0085]/gu, "")) throw new Error("Goal objective must not be empty.");
  if (Array.from(value).some((character) => character.length === 1 && character.charCodeAt(0) >= 0xd800 && character.charCodeAt(0) <= 0xdfff)) {
    throw new Error("Goal objective contains invalid Unicode.");
  }
  const count = goalCharacterCount(value);
  if (count > maxCharacters) {
    throw new RangeError(`Goal objective is ${count} characters; the configured limit is ${maxCharacters}.`);
  }
}

export async function encodeGoalObjective(
  value: string,
  codexHome: string,
  maxCharacters = DEFAULT_GOAL_MAX_CHARACTERS
): Promise<string> {
  validateGoalObjective(value, maxCharacters);
  // Native thread/goal/set trims surrounding Unicode whitespace. Preserve the
  // exact objective through an attachment even when it fits the native limit.
  const nativeWouldTrim = /^(?:\s|\u0085)|(?:\s|\u0085)$/u.test(value);
  if (goalCharacterCount(value) <= CODEX_GOAL_MAX_CHARACTERS && !nativeWouldTrim && !attachmentPath(value, codexHome) && !isTwinnyAttachmentReference(value)) return value;
  const attachments = path.resolve(codexHome, "attachments");
  const uuid = randomUUID();
  // UUID v8 marks Twinny attachments with a mandatory checksum; Codex TUI uses v4.
  const directory = path.join(attachments, `${uuid.slice(0, 14)}8${uuid.slice(15)}`);
  const file = path.join(directory, GOAL_FILE);
  const reference = `${PREFIX}${file}${SUFFIX}`;
  if (goalCharacterCount(reference) > CODEX_GOAL_MAX_CHARACTERS) {
    throw new Error("Goal objective file path exceeds the Codex objective limit.");
  }
  await fs.mkdir(attachments, { recursive: true, mode: 0o700 });
  if (!(await fs.lstat(attachments)).isDirectory()) throw new Error("Goal attachments path must be a real directory.");
  await fs.mkdir(directory, { mode: 0o700 });
  await fs.writeFile(file, value, { encoding: "utf8", flag: "wx", mode: 0o600 });
  await fs.writeFile(path.join(directory, INTEGRITY_FILE), createHash("sha256").update(value, "utf8").digest("hex"), { flag: "wx", mode: 0o600 });
  return reference;
}

export async function decodeGoalObjective(value: string, codexHome: string): Promise<string> {
  const file = attachmentPath(value, codexHome);
  if (!file) {
    if (isTwinnyAttachmentReference(value)) {
      throw new Error("Goal attachment points to a different Codex home; restore the original path before continuing.");
    }
    return value;
  }
  const parts = path.relative(path.resolve(codexHome, "attachments"), file).split(path.sep);
  const directory = path.dirname(file);
  const attachments = path.resolve(codexHome, "attachments");
  if (!(await fs.lstat(attachments)).isDirectory()) throw new Error("Goal attachments path must be a real directory.");
  if (!(await fs.lstat(directory)).isDirectory() || !(await fs.lstat(file)).isFile()) {
    throw new Error("Goal objective attachment must be a regular file in a real directory.");
  }
  const resolvedHome = await fs.realpath(codexHome);
  if (await fs.realpath(file) !== path.join(resolvedHome, "attachments", parts[0]!, parts[1]!)) {
    throw new Error("Goal objective attachment must resolve inside the Codex home directory.");
  }
  const handle = await fs.open(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    if (!(await handle.stat()).isFile()) throw new Error("Goal objective attachment is not a regular file.");
    const bytes = await readBounded(handle, HARD_GOAL_MAX_CHARACTERS * 4);
    if (parts[0]![14] === "8") {
      const checksumPath = path.join(directory, INTEGRITY_FILE);
      if (!(await fs.lstat(checksumPath)).isFile()) throw new Error("Goal objective checksum must be a regular file.");
      const checksum = await fs.open(checksumPath, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
      try {
        const expected = (await readBounded(checksum, 64)).toString("utf8");
        const actual = createHash("sha256").update(bytes).digest("hex");
        if (expected !== actual) throw new Error("Goal objective attachment failed its integrity check.");
      } finally {
        await checksum.close();
      }
    }
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } finally {
    await handle.close();
  }
}

function attachmentPath(value: string, codexHome: string): string | undefined {
  if (!value.startsWith(PREFIX) || !value.endsWith(SUFFIX)) return undefined;
  const file = value.slice(PREFIX.length, -SUFFIX.length);
  if (!path.isAbsolute(file)) return undefined;
  const relative = path.relative(path.resolve(codexHome, "attachments"), file);
  const parts = relative.split(path.sep);
  return parts.length === 2 && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(parts[0]!) && parts[1] === GOAL_FILE ? file : undefined;
}

function isTwinnyAttachmentReference(value: string): boolean {
  if (!value.startsWith(PREFIX) || !value.endsWith(SUFFIX)) return false;
  const file = value.slice(PREFIX.length, -SUFFIX.length);
  return [path.posix, path.win32].some((syntax) => {
    const directory = syntax.dirname(file);
    return syntax.isAbsolute(file) && syntax.basename(file) === GOAL_FILE &&
      syntax.basename(syntax.dirname(directory)) === "attachments" &&
      /^[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(syntax.basename(directory));
  });
}

async function readBounded(handle: fs.FileHandle, maxBytes: number): Promise<Buffer> {
  const buffer = Buffer.allocUnsafe(maxBytes + 1);
  let length = 0;
  while (length < buffer.length) {
    const { bytesRead } = await handle.read(buffer, length, buffer.length - length, length);
    if (bytesRead === 0) break;
    length += bytesRead;
  }
  if (length > maxBytes) throw new Error("Goal objective attachment exceeds the maximum supported size.");
  return buffer.subarray(0, length);
}
