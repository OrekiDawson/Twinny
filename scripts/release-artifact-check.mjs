import { readArtifact } from "./release-channels.mjs";

const [directory, version] = process.argv.slice(2);
if (!directory || !version) throw new Error("Usage: release-artifact-check.mjs <directory> <version>");
readArtifact(version, directory);
console.log(`发行包校验通过: ${version}`);
