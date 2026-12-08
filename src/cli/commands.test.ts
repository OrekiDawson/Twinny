import { afterEach, describe, expect, it, vi } from "vitest";
import { runCli } from "./commands.js";

const runInstallAgent = vi.fn(async () => undefined);
const runInstallWizard = vi.fn(async () => undefined);

vi.mock("./install-wizard.js", () => ({
  runInstallAgent,
  runInstallWizard
}));

afterEach(() => {
  vi.clearAllMocks();
});

describe("CLI command parsing", () => {
  it("passes the explicit old-instance assertion to the agent installer", async () => {
    await runCli(["node", "codex-twinny-bridge", "install", "agent", "--confirm-old-instances-stopped"]);
    expect(runInstallAgent).toHaveBeenCalledWith(expect.objectContaining({ confirmOldInstancesStopped: true }));
  });
  it("passes system-daemon to the agent installer when set on the parent install command", async () => {
    await runCli(["node", "codex-twinny-bridge", "install", "--system-daemon", "agent", "--start", "false"]);

    expect(runInstallAgent).toHaveBeenCalledWith(expect.objectContaining({
      systemDaemon: true,
      start: false
    }));
  });

  it("passes system-daemon to the agent installer when set on the agent subcommand", async () => {
    await runCli(["node", "codex-twinny-bridge", "install", "agent", "--system-daemon", "--start", "false"]);

    expect(runInstallAgent).toHaveBeenCalledWith(expect.objectContaining({
      systemDaemon: true,
      start: false
    }));
  });

  it("inherits disable-keychain from the parent install command for agent installs", async () => {
    await runCli(["node", "codex-twinny-bridge", "install", "--disable-keychain", "agent", "--start", "false"]);

    expect(runInstallAgent).toHaveBeenCalledWith(expect.objectContaining({
      disableKeychain: true
    }));
  });
});
