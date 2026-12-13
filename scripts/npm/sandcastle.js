#!/usr/bin/env node
// Runs the binary of the platform package npm installed beside this one.
const { spawnSync } = require("node:child_process");

const platform = `@umum-ai/sandcastle-${process.platform}-${process.arch}`;
let binary;
try {
  binary = require.resolve(`${platform}/sandcastle`);
} catch {
  console.error(
    `sandcastle: ${platform} is not installed. Supported: macOS on Apple silicon, Linux on x64 or arm64. ` +
      "Install without --omit=optional.",
  );
  process.exit(1);
}
const run = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });
if (run.error) throw run.error;
process.exit(run.status ?? 1);
