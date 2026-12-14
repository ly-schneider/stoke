import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function run(command, args) {
  execFileSync(command, args, {
    cwd: root,
    stdio: "inherit",
  });
}

function output(command, args) {
  return execFileSync(command, args, {
    cwd: root,
    encoding: "utf8",
  });
}

if (process.platform !== "darwin") {
  throw new Error("build:app must run on macOS and targets the local Rust host.");
}

const hostTriple = output("rustc", ["-vV"])
  .split("\n")
  .find((line) => line.startsWith("host: "))
  ?.slice("host: ".length);

if (!hostTriple?.endsWith("-apple-darwin")) {
  throw new Error(`Unexpected Rust host triple: ${hostTriple ?? "missing"}`);
}

const metadata = JSON.parse(
  output("cargo", ["metadata", "--format-version", "1", "--no-deps"]),
);
const targetDirectory = metadata.target_directory;
const cliSource = join(targetDirectory, hostTriple, "release", "stoke");
const sidecarDirectory = join(root, "src-tauri", "binaries");
const sidecarPath = join(sidecarDirectory, `stoke-${hostTriple}`);

run("cargo", [
  "build",
  "--locked",
  "--package",
  "stoke-mcp",
  "--release",
  "--target",
  hostTriple,
]);

if (!statSync(cliSource, { throwIfNoEntry: false })?.isFile()) {
  throw new Error(`Standalone CLI build did not produce ${cliSource}`);
}

mkdirSync(sidecarDirectory, { recursive: true });
copyFileSync(cliSource, sidecarPath);
chmodSync(sidecarPath, 0o755);

run("pnpm", [
  "tauri",
  "build",
  "--bundles",
  "app",
  "--target",
  hostTriple,
  "--no-sign",
  "--config",
  "src-tauri/tauri.bundle.conf.json",
]);

const appPath = join(
  targetDirectory,
  hostTriple,
  "release",
  "bundle",
  "macos",
  "Stoke.app",
);
const bundledCli = join(appPath, "Contents", "MacOS", "stoke");

if (!statSync(bundledCli, { throwIfNoEntry: false })?.isFile()) {
  throw new Error(`Tauri bundle is missing the CLI sidecar at ${bundledCli}`);
}

run("codesign", ["--force", "--sign", "-", bundledCli]);
run("codesign", ["--force", "--deep", "--sign", "-", "--options", "runtime", appPath]);
run(bundledCli, ["--help"]);
run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appPath]);
console.log(`Verified local app bundle: ${appPath}`);
