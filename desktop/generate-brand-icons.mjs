import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const 桌面目录 = dirname(fileURLToPath(import.meta.url));
const 母版 = join(桌面目录, "..", "configs", "logo.png");
const Tauri入口 = join(桌面目录, "node_modules", "@tauri-apps", "cli", "tauri.js");
const 检查 = process.argv.includes("--check");
const 临时根 = realpathSync(tmpdir());
const 临时目录 = mkdtempSync(join(临时根, "twinny-brand-"));
const 发行图标目录 = "src-tauri/icons";
const 资源 = [
  ["icon.ico", 发行图标目录 + "/icon.ico"],
  ["icon.icns", 发行图标目录 + "/icon.icns"],
  ["icon.png", 发行图标目录 + "/icon.png"],
  ["32x32.png", 发行图标目录 + "/32x32.png"],
  ["128x128.png", 发行图标目录 + "/128x128.png"],
  ["128x128@2x.png", 发行图标目录 + "/128x128@2x.png"],
  ["32x32.png", "public/favicon.png"],
];

// Tauri 生成的 ICNS 图层顺序会变化。仅排序容器块，原样保留各图层。
function 规范化ICNS(数据) {
  if (数据.toString("ascii", 0, 4) !== "icns" || 数据.readUInt32BE(4) !== 数据.length) {
    throw new Error("无效的 ICNS 容器。");
  }
  const 图层 = [];
  for (let 位置 = 8; 位置 < 数据.length;) {
    const 长度 = 数据.readUInt32BE(位置 + 4);
    if (长度 < 8 || 位置 + 长度 > 数据.length) throw new Error("无效的 ICNS 图层。");
    图层.push(数据.subarray(位置, 位置 + 长度));
    位置 += 长度;
  }
  图层.sort((甲, 乙) => Buffer.compare(甲.subarray(0, 4), 乙.subarray(0, 4)));
  return Buffer.concat([数据.subarray(0, 8), ...图层]);
}

try {
  const 生成 = spawnSync(process.execPath, [Tauri入口, "icon", 母版, "--output", 临时目录], {
    cwd: 桌面目录,
    encoding: "utf8",
  });
  if (生成.error) throw 生成.error;
  if (生成.status !== 0) throw new Error(生成.stderr || "Tauri 图标生成失败。");

  for (const [来源, 相对目标] of 资源) {
    const 生成文件 = join(临时目录, 来源);
    const 目标 = join(桌面目录, 相对目标);
    const 图标 = readFileSync(生成文件);
    const 内容 = 来源 === "icon.icns" ? 规范化ICNS(图标) : 图标;
    if (检查) {
      if (!existsSync(目标) || !readFileSync(目标).equals(内容)) {
        throw new Error(相对目标 + " 与品牌母版不一致。请运行 npm run generate:icons。");
      }
    } else {
      mkdirSync(dirname(目标), { recursive: true });
      writeFileSync(目标, 内容);
    }
  }
} finally {
  const 清理目录 = realpathSync(临时目录);
  if (dirname(清理目录) === 临时根 && basename(清理目录).startsWith("twinny-brand-")) {
    rmSync(清理目录, { recursive: true });
  }
}
