import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { accessSync, constants, copyFileSync, cpSync, existsSync, lstatSync, mkdirSync,
  mkdtempSync, readFileSync, readlinkSync, readdirSync, realpathSync, renameSync, symlinkSync,
  writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const 项目 = fileURLToPath(new URL(".", import.meta.url));
const 平台 = process.platform;
const Windows = 平台 === "win32";
const macOS = 平台 === "darwin";
const Linux = 平台 === "linux";
if (!Windows && !macOS && !Linux) throw new Error("当前系统不支持桌面验收构建。");

function 执行(程序, 参数, 选项 = {}) {
  const 结果 = spawnSync(程序, 参数, { cwd: 项目, windowsHide: true, stdio: "inherit", ...选项 });
  if (结果.error) throw 结果.error;
  if (结果.status !== 0) throw new Error(程序 + " 执行失败。此前的桌面入口仍可使用。");
  return 结果.stdout?.trim();
}

const 主目录 = homedir();
const 本地数据 = Windows ? process.env.LOCALAPPDATA ?? join(主目录, "AppData", "Local")
  : macOS ? join(主目录, "Library", "Application Support")
  : process.env.XDG_DATA_HOME ?? join(主目录, ".local", "share");
const 固定目录 = join(本地数据, "Twinny", "ManualAcceptance");
const 版本目录 = join(固定目录, "versions");
const [动作, 已验收版本, ...额外参数] = process.argv.slice(2);
if (额外参数.length || (动作 !== undefined && (动作 !== "--promote" || !已验收版本))) {
  throw new Error("用法：npm run build:acceptance [-- --promote <已实机验收的版本目录>]");
}

if (动作 === "--promote") {
  const 版本 = realpathSync(已验收版本);
  if (resolve(版本, "..") !== realpathSync(版本目录) || 版本.split(sep).at(-1).startsWith(".")) {
    throw new Error("只能切换到持久目录内的完整验收版本。");
  }
  accessSync(join(版本, Windows ? "twinny-desktop.exe" : macOS ? "Twinny.app/Contents/MacOS/twinny-desktop" : "twinny-desktop"), constants.X_OK);
  发布入口(版本);
} else {
  构建候选();
}

function 构建候选() {
  const 构建目录 = resolve(项目, process.env.CARGO_TARGET_DIR ?? join("src-tauri", "target"));
  const 编译环境 = { ...process.env, CARGO_TARGET_DIR: 构建目录 };
  const 提交 = 执行("git", ["rev-parse", "HEAD"], { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  if (!/^[0-9a-f]{40}$/.test(提交 ?? "")) throw new Error("无法确认构建提交。");

  const npm程序 = process.env.npm_execpath;
  if (!npm程序) throw new Error("请使用 npm run build:acceptance。");
  const Tauri参数 = macOS ? ["--bundles", "app"] : ["--no-bundle"];
  执行(process.execPath, [npm程序, "run", "tauri", "--", "build", "--debug", ...Tauri参数], { env: 编译环境 });
  const 调试输出 = join(构建目录, "debug");
  const 接收构建 = { ...编译环境, CARGO_TARGET_DIR: join(构建目录, "acceptance-agent-link") };
  const 接收程序 = Windows ? "twinny-agent-link.exe" : "twinny-agent-link";
  执行("cargo", ["build", "--locked", "-p", "twinny-core", "--features", "agent-link-lan",
    "--bin", "twinny-agent-link"], { cwd: join(项目, ".."), env: 接收构建 });
  const 接收输出 = join(接收构建.CARGO_TARGET_DIR, "debug", 接收程序);

  const 引擎文件 = Windows ? "codex.exe" : "codex";
  function 选用运行时() {
    const 指定 = process.env.TWINNY_ACCEPTANCE_RUNTIME;
    if (指定) return realpathSync(指定);
    for (const 位置 of [join(调试输出, "runtime"), join(固定目录, "runtime")]) {
      if (existsSync(join(位置, "bin", 引擎文件))) return realpathSync(位置);
    }
    if (existsSync(版本目录)) {
      const 已有版本 = readdirSync(版本目录, { withFileTypes: true })
        .filter(项 => 项.isDirectory() && !项.name.startsWith("."));
      for (const 版本 of 已有版本) {
        const 位置 = join(版本目录, 版本.name, "runtime");
        if (existsSync(join(位置, "bin", 引擎文件))) return realpathSync(位置);
      }
    }
    throw new Error("找不到受管 Codex 运行时。可用 TWINNY_ACCEPTANCE_RUNTIME 指定经过校验的官方运行时。");
  }

  const 运行时 = 选用运行时();
  accessSync(join(运行时, "bin", 引擎文件), constants.X_OK);
  mkdirSync(版本目录, { recursive: true });
  const 暂存 = mkdtempSync(join(版本目录, ".pending-"));
  const 版本 = join(版本目录, 提交 + "-" + randomUUID().slice(0, 8));
  const 实际程序 = Windows ? "twinny-desktop.exe" : "twinny-desktop";
  const 图标 = Windows ? "Twinny.ico" : "Twinny.png";
  if (macOS) {
    cpSync(join(调试输出, "bundle", "macos", "Twinny.app"), join(暂存, "Twinny.app"), { recursive: true });
    const 资源 = join(暂存, "Twinny.app", "Contents", "Resources");
    mkdirSync(join(资源, "host-tools"), { recursive: true });
    copyFileSync(接收输出, join(资源, "host-tools", 接收程序));
    cpSync(运行时, join(资源, "runtime"), { recursive: true, dereference: true });
  } else {
    accessSync(join(调试输出, 实际程序), constants.X_OK);
    copyFileSync(join(调试输出, 实际程序), join(暂存, 实际程序));
    copyFileSync(接收输出, join(暂存, 接收程序));
    copyFileSync(join(项目, "src-tauri", "icons", Windows ? "icon.ico" : "icon.png"), join(暂存, 图标));
    if (运行时.startsWith(固定目录 + sep)) {
      symlinkSync(运行时, join(暂存, "runtime"), Windows ? "junction" : "dir");
    } else {
      cpSync(运行时, join(暂存, "runtime"), { recursive: true, dereference: true });
    }
  }
  renameSync(暂存, 版本);
  console.log("待实机验收的 Twinny 版本 " + 版本);
}

function 发布入口(版本) {
  const 实际程序 = Windows ? "twinny-desktop.exe" : "twinny-desktop";
  const 图标 = Windows ? "Twinny.ico" : "Twinny.png";
  const 桌面 = Windows
    ? 执行("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
      "[Environment]::GetFolderPath([Environment+SpecialFolder]::DesktopDirectory)"],
      { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] })
    : macOS ? join(主目录, "Desktop")
    : 执行("xdg-user-dir", ["DESKTOP"], { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  if (!桌面 || !isAbsolute(桌面) || !lstatSync(桌面).isDirectory()) throw new Error("找不到桌面目录。");

  if (Windows) {
    const 脚本 = [
      "$ErrorActionPreference = 'Stop'",
      "$目录 = $env:TWINNY_ACCEPTANCE_DESKTOP",
      "$入口 = Join-Path $目录 'Twinny.lnk'",
      "$外壳 = New-Object -ComObject WScript.Shell",
      "if (Test-Path -LiteralPath $入口) {",
      "  $现有 = $外壳.CreateShortcut($入口)",
      "  if (!$现有.TargetPath.StartsWith($env:TWINNY_ACCEPTANCE_ROOT + '\\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Twinny 快捷方式由其他安装管理。' }",
      "}",
      "$暂存 = Join-Path $目录 ('.Twinny-' + [Guid]::NewGuid().ToString('N') + '.lnk')",
      "try {",
      "  $快捷方式 = $外壳.CreateShortcut($暂存)",
      "  $快捷方式.TargetPath = Join-Path $env:TWINNY_ACCEPTANCE_VERSION 'twinny-desktop.exe'",
      "  $快捷方式.WorkingDirectory = $env:TWINNY_ACCEPTANCE_VERSION",
      "  $快捷方式.IconLocation = (Join-Path $env:TWINNY_ACCEPTANCE_VERSION 'Twinny.ico') + ',0'",
      "  $快捷方式.Description = 'Twinny 桌面验收'",
      "  $快捷方式.Save()",
      "  if (Test-Path -LiteralPath $入口) { [IO.File]::Replace($暂存,$入口,[NullString]::Value) } else { [IO.File]::Move($暂存,$入口) }",
      "} finally { [IO.File]::Delete($暂存) }",
    ].join("\n");
    执行("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", 脚本], {
      env: { ...process.env, TWINNY_ACCEPTANCE_DESKTOP: 桌面,
        TWINNY_ACCEPTANCE_ROOT: 版本目录, TWINNY_ACCEPTANCE_VERSION: 版本 },
    });
  } else if (Linux) {
    const 入口 = join(桌面, "Twinny.desktop");
    if (existsSync(入口) && !readFileSync(入口, "utf8").split("\n")
      .some(行 => 行.startsWith('Exec="' + 版本目录 + "/"))) {
      throw new Error("Twinny 快捷方式由其他安装管理。");
    }
    if (/[\r\n"\\%]/.test(版本)) throw new Error("验收路径不能写入桌面入口。");
    const 暂存入口 = join(桌面, ".Twinny-" + randomUUID() + ".desktop");
    writeFileSync(暂存入口, [
      "[Desktop Entry]", "Type=Application", "Name=Twinny",
      'Exec="' + join(版本, 实际程序) + '"', "Path=" + 版本,
      "Icon=" + join(版本, 图标), "Terminal=false", "Categories=Development;", "",
    ].join("\n"), { flag: "wx", mode: 0o755 });
    renameSync(暂存入口, 入口);
  } else {
    const 入口 = join(桌面, "Twinny.app");
    if (existsSync(入口) && (!lstatSync(入口).isSymbolicLink() || !readlinkSync(入口).startsWith(版本目录 + sep))) {
      throw new Error("Twinny 桌面应用由其他安装管理。");
    }
    const 暂存入口 = join(桌面, ".Twinny-" + randomUUID() + ".app");
    symlinkSync(join(版本, "Twinny.app"), 暂存入口, "dir");
    renameSync(暂存入口, 入口);
  }
  console.log("Twinny 桌面验收版本已更新 " + 版本);
}
