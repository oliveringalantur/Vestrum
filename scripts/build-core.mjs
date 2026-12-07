import { readFileSync, existsSync, mkdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
const version = readFileSync("Cargo.lock", "utf8").match(
  /name = "wasm-bindgen"\nversion = "([^"]+)"/,
)[1];
const exe =
  "target/bindgen/bin/wasm-bindgen" +
  (process.platform === "win32" ? ".exe" : "");
function run(bin, args) {
  const result = spawnSync(bin, args, { stdio: "inherit" });
  if (result.status !== 0) process.exit(result.status ?? 1);
}
if (
  !existsSync(exe) ||
  spawnSync(exe, ["--version"], { encoding: "utf8" }).stdout.trim() !==
    "wasm-bindgen " + version
)
  run("cargo", [
    "install",
    "--locked",
    "--root",
    "target/bindgen",
    "--version",
    version,
    "wasm-bindgen-cli",
  ]);
run("cargo", [
  "build",
  "--locked",
  "-p",
  "vestrum-core",
  "--lib",
  "--target",
  "wasm32-unknown-unknown",
  "--release",
]);
mkdirSync("src/generated", { recursive: true });
run(exe, [
  "--target",
  "web",
  "--out-dir",
  "src/generated",
  "target/wasm32-unknown-unknown/release/vestrum_core.wasm",
]);
