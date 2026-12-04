import { randomUUID } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { execa } from "execa";

export async function writePrivateFile(filePath: string, contents: string): Promise<void> {
  await fs.mkdir(path.dirname(filePath), { recursive: true });
  if (process.platform !== "win32") {
    await fs.writeFile(filePath, contents, { encoding: "utf8", mode: 0o600 });
    await fs.chmod(filePath, 0o600);
    return;
  }

  const temporaryPath = `${filePath}.${randomUUID()}.tmp`;
  try {
    await fs.writeFile(temporaryPath, "", { encoding: "utf8", flag: "wx" });
    await restrictToCurrentUser(temporaryPath);
    await fs.writeFile(temporaryPath, contents, "utf8");
    await fs.rename(temporaryPath, filePath);
  } catch (error) {
    await fs.rm(temporaryPath, { force: true }).catch(() => undefined);
    throw error;
  }
}

async function restrictToCurrentUser(filePath: string): Promise<void> {
  const identity = await execa("whoami.exe", ["/user", "/fo", "csv", "/nh"], { windowsHide: true });
  const sid = parseWindowsUserSid(identity.stdout);
  if (!sid) {
    throw new Error("could not determine the current Windows user SID for private file permissions");
  }
  await execa("icacls.exe", [path.resolve(filePath), "/inheritance:r", "/grant:r", `*${sid}:(F)`], {
    windowsHide: true
  });
}

export function parseWindowsUserSid(csvOutput: string): string | undefined {
  const line = csvOutput.trim().split(/\r?\n/).at(-1)?.replace(/^\uFEFF/, "");
  if (!line) return undefined;

  const fields: string[] = [];
  let field = "";
  let quoted = false;
  for (let index = 0; index < line.length; index += 1) {
    const character = line[index];
    if (character === '"') {
      if (quoted && line[index + 1] === '"') {
        field += '"';
        index += 1;
      } else {
        quoted = !quoted;
      }
    } else if (character === "," && !quoted) {
      fields.push(field.trim());
      field = "";
    } else {
      field += character;
    }
  }
  if (quoted) return undefined;
  fields.push(field.trim());

  const sid = fields[1];
  return sid && /^S-1-\d+(?:-\d+)+$/.test(sid) ? sid : undefined;
}
