import { readFileSync, writeFileSync } from "node:fs";
import {
  argbFromHex, Hct, hexFromArgb, MaterialDynamicColors, SchemeTonalSpot, TonalPalette,
} from "@material/material-color-utilities";

const seed = "#0078d4";
const hct = Hct.fromInt(argbFromHex(seed));
const schemes = { dark: new SchemeTonalSpot(hct, true, 0), light: new SchemeTonalSpot(hct, false, 0) };
const dynamic = MaterialDynamicColors;
const roles = Object.fromEntries(Object.entries(schemes).map(([mode, scheme]) => {
  const values = {
    surface: dynamic.surface,
    "surface-raised": dynamic.surfaceContainerLow,
    "surface-window": dynamic.surfaceContainer,
    "surface-message": dynamic.surfaceContainer,
    "surface-input": dynamic.surfaceContainerHigh,
    "surface-selected": dynamic.secondaryContainer,
    "on-surface-selected": dynamic.onSecondaryContainer,
    "on-surface": dynamic.onSurface,
    "on-surface-variant": dynamic.onSurfaceVariant,
    outline: dynamic.outline,
    "outline-variant": dynamic.outlineVariant,
    primary: dynamic.primary,
    "on-primary": dynamic.onPrimary,
    "primary-container": dynamic.primaryContainer,
    "on-primary-container": dynamic.onPrimaryContainer,
    secondary: dynamic.secondary,
    "on-secondary": dynamic.onSecondary,
    tertiary: dynamic.tertiary,
    "on-tertiary": dynamic.onTertiary,
    error: dynamic.error,
    "on-error": dynamic.onError,
    "error-container": dynamic.errorContainer,
    "on-error-container": dynamic.onErrorContainer,
  };
  const colors = Object.fromEntries(Object.entries(values).map(([role, value]) => [role, hexFromArgb(value.getArgb(scheme))]));
  const tone = mode === "dark" ? 80 : 36;
  const status = {
    warning: TonalPalette.fromInt(argbFromHex("#9c6400")),
    success: TonalPalette.fromInt(argbFromHex("#26734d")),
  };
  for (const [role, palette] of Object.entries(status)) colors[role] = hexFromArgb(palette.tone(tone));
  colors["diff-added"] = colors.success;
  colors["diff-removed"] = colors.error;
  colors["diff-added-background"] = hexFromArgb(status.success.tone(mode === "dark" ? 20 : 92));
  colors["diff-removed-background"] = hexFromArgb(scheme.errorPalette.tone(mode === "dark" ? 20 : 92));
  return [mode, colors];
}));

const palettes = Object.fromEntries(["primary", "secondary", "tertiary", "neutral", "neutralVariant", "error"]
  .map(name => [name, Array.from({ length: 101 }, (_, tone) => hexFromArgb(schemes.dark[name + "Palette"].tone(tone)))]));
const manifest = JSON.stringify({ seed, scheme: "Tonal Spot", palettes, roles }, null, 2) + "\n";
const css = "/* 由 npm run generate:theme 生成。 */\n"
  + Object.entries(roles).map(([mode, values]) => {
    const selector = mode === "dark" ? ":root" : ':root[data-theme="light"]';
    return selector + " {\n  color-scheme: " + mode + ";\n"
      + Object.entries(values).map(([role, color]) => "  --" + role + ": " + color + ";").join("\n")
      + "\n}\n";
  }).join("\n");

for (const [path, value] of [["./src/theme-colors.css", css], ["../configs/theme/md3-colors.json", manifest]]) {
  const file = new URL(path, import.meta.url);
  if (process.argv.includes("--check")) {
    if (readFileSync(file, "utf8") !== value) throw new Error("主题令牌需要重新生成：" + path);
  } else {
    writeFileSync(file, value);
  }
}

const config = JSON.parse(readFileSync(new URL("./src-tauri/tauri.conf.json", import.meta.url), "utf8"));
if (config.app.windows[0].backgroundColor !== roles.dark.surface) {
  throw new Error("主窗口启动背景须与深色表面令牌一致：" + roles.dark.surface);
}
