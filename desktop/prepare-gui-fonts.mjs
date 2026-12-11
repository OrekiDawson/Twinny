import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const python = process.env.PYTHON ?? (process.platform === "win32" ? "python" : "python3");
const script = fileURLToPath(new URL("../scripts/prepare_gui_fonts.py", import.meta.url));
const output = fileURLToPath(new URL("./public/fonts/bundled", import.meta.url));
const run = spawnSync(python, [script, "--out", output], { stdio: "inherit" });
if (run.error) throw run.error;
process.exitCode = run.status ?? 1;
