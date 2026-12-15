import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
} from "node:fs";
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

const bundleDirectory = join(targetDirectory, hostTriple, "release", "bundle");
const appPath = join(bundleDirectory, "macos", "Stoke.app");
const bundledCli = join(appPath, "Contents", "MacOS", "stoke");

if (!statSync(bundledCli, { throwIfNoEntry: false })?.isFile()) {
  throw new Error(`Tauri bundle is missing the CLI sidecar at ${bundledCli}`);
}

run("codesign", ["--force", "--sign", "-", bundledCli]);
run("codesign", ["--force", "--deep", "--sign", "-", "--options", "runtime", appPath]);
run(bundledCli, ["--help"]);
run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appPath]);
console.log(`Verified local app bundle: ${appPath}`);

if (process.argv.includes("--dmg")) {
  const version = output("plutil", [
    "-extract",
    "CFBundleShortVersionString",
    "raw",
    "-o",
    "-",
    join(appPath, "Contents", "Info.plist"),
  ]).trim();
  const architecture = hostTriple === "aarch64-apple-darwin" ? "arm64" : "x64";
  const dmgDirectory = join(bundleDirectory, "dmg");
  const dmgName = `Stoke-${version}-${architecture}.dmg`;
  const dmgPath = join(dmgDirectory, dmgName);
  mkdirSync(dmgDirectory, { recursive: true });
  const staging = mkdtempSync(join(dmgDirectory, ".stoke-"));
  try {
    const contents = join(staging, "contents");
    const image = join(staging, dmgName);
    mkdirSync(contents);
    run("ditto", [appPath, join(contents, "Stoke.app")]);
    symlinkSync("/Applications", join(contents, "Applications"));
    run("hdiutil", [
      "create",
      "-volname", "Stoke",
      "-format", "UDZO",
      "-fs", "HFS+",
      "-srcfolder", contents,
      image,
    ]);
    run("hdiutil", ["verify", image]);
    renameSync(image, dmgPath);
    console.log(`Verified local disk image: ${dmgPath}`);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}
