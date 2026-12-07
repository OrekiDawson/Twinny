import { execFile } from "node:child_process";

const MAX_WORKSPACE_FILE_BYTES = 30 * 1024 * 1024;

export function readWorkspaceFile(binary: string, workspace: string, relative: string, generated = false): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    execFile(binary, [generated ? "--read-generated-image" : "--read-workspace-file", workspace, relative], {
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
