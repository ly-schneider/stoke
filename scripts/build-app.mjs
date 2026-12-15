import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const signingConfig = join(root, ".stoke-signing.local");
const signingIdentity = (
  process.env.APPLE_SIGNING_IDENTITY ??
  (existsSync(signingConfig) ? readFileSync(signingConfig, "utf8") : "-")
).trim();
const developerId = signingIdentity !== "-";
const developerIdRequirement = "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists";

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

if (!signingIdentity) {
  throw new Error("The configured macOS signing identity is empty.");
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

const signingOptions = ["--force", "--sign", signingIdentity, ...(developerId ? ["--timestamp"] : [])];
const verifyIdentity = developerId ? [`-R=${developerIdRequirement}`] : [];
run("codesign", [...signingOptions, "--options", "runtime", "--identifier", "app.stokemail.desktop.stoke", bundledCli]);
run("codesign", [...signingOptions, "--options", "runtime", appPath]);
run(bundledCli, ["--help"]);
run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", ...verifyIdentity, appPath]);
console.log(`Verified ${developerId ? "Developer ID" : "ad hoc"}-signed app bundle: ${appPath}`);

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
    const image = join(staging, dmgName);
    run("uvx", [
      "--from", "dmgbuild==2.0.0", "dmgbuild",
      "--settings", join(root, "scripts", "dmg-settings.py"),
      "-D", `app=${appPath}`,
      "-D", `background=${join(root, "design", "brand", "dmg-background.png")}`,
      "Stoke",
      image,
    ]);
    if (developerId) {
      run("codesign", [...signingOptions, image]);
      run("codesign", ["--verify", "--verbose=2", ...verifyIdentity, image]);
    }
    run("hdiutil", ["verify", image]);
    renameSync(image, dmgPath);
    console.log(`Verified local disk image: ${dmgPath}`);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}
