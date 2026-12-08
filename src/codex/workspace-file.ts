import { execFile } from "node:child_process";

const MAX_WORKSPACE_FILE_BYTES = 30 * 1024 * 1024;

export function readWorkspaceFile(binary: string, workspace: string, relative: string): Promise<Buffer> {
  return readRestrictedFile(binary, "--read-workspace-file", workspace, relative);
}

export function readGeneratedImage(binary: string, codexHome: string, relative: string): Promise<Buffer> {
  return readRestrictedFile(binary, "--read-generated-image", codexHome, relative);
}

function readRestrictedFile(binary: string, mode: string, workspace: string, relative: string): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    execFile(binary, [mode, workspace, relative], {
      encoding: "buffer",
      maxBuffer: MAX_WORKSPACE_FILE_BYTES,
      timeout: 30_000,
      windowsHide: true
    }, (error, stdout) => {
      if (error) return reject(new Error("受限文件读取失败或原生桥不可用"));
      resolve(stdout);
    });
  });
}
