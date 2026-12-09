import { configDefaults, defineConfig } from "vitest/config";

const installWizardTest = "src/cli/install-wizard.test.ts";

export default defineConfig({
  test: {
    environment: "node",
    restoreMocks: true,
    projects: [
      {
        extends: true,
        test: {
          name: "unit",
          include: ["src/**/*.test.ts"],
          exclude: [...configDefaults.exclude, installWizardTest]
        }
      },
      {
        extends: true,
        test: {
          name: "install-wizard",
          include: [installWizardTest],
          setupFiles: ["scripts/vitest-install-wizard-setup.ts"]
        }
      }
    ]
  }
});
