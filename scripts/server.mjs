// Gets the server ready for a QloudOS server.
//
//   node scripts/server.mjs compile   on your computer: compiles it into prebuilt/
//   node scripts/server.mjs unpack    on the QloudOS server: unpacks it into build/
//
// QloudOS builds apps in a Node.js image that has no Rust and can't download it,
// so the compiled server is kept in the repository. A fingerprint of the source
// is kept beside it, and unpacking stops if the source has changed since.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync, gzipSync } from "node:zlib";

// musl makes a program that needs no libraries from the system.
const target = "aarch64-unknown-linux-musl";
const root = fileURLToPath(new URL("..", import.meta.url));
const prebuilt = join(root, "prebuilt", "todo-server-linux-arm64.gz");
const fingerprintFile = join(root, "prebuilt", "source.sha256");

const commands = { compile, unpack };
const command = commands[process.argv[2]];
if (!command) throw new Error(`usage: node scripts/server.mjs ${Object.keys(commands).join("|")}`);
command();

function compile() {
  execFileSync("cargo", ["zigbuild", "--release", "--locked", "--target", target, "--target-dir", "target"], {
    cwd: root,
    stdio: "inherit",
  });
  mkdirSync(join(root, "prebuilt"), { recursive: true });
  const program = readFileSync(join(root, "target", target, "release", "todo-server"));
  writeFileSync(prebuilt, gzipSync(program, { level: 9 }));
  writeFileSync(fingerprintFile, sourceFingerprint() + "\n");
  console.log("Compiled the server. Commit the prebuilt folder with your changes.");
}

function unpack() {
  if (process.platform !== "linux" || process.arch !== "arm64") {
    throw new Error(`The compiled server is for linux-arm64, and this is ${process.platform}-${process.arch}.`);
  }
  if (readFileSync(fingerprintFile, "utf8").trim() !== sourceFingerprint()) {
    throw new Error('The source changed after it was compiled. Run "npm run build:server" and commit the prebuilt folder.');
  }
  mkdirSync(join(root, "build"), { recursive: true });
  writeFileSync(join(root, "build", "todo-server"), gunzipSync(readFileSync(prebuilt)), { mode: 0o755 });
  console.log("Unpacked the server.");
}

/** A hash of everything that goes into the compiled server. The page in web/ is part of it. */
function sourceFingerprint() {
  const files = ["src", "web"].flatMap((folder) => readdirSync(join(root, folder)).map((name) => `${folder}/${name}`));
  const hash = createHash("sha256");
  for (const file of ["Cargo.toml", "Cargo.lock", ...files.sort()]) {
    // Git may check text out with Windows line endings.
    const text = readFileSync(join(root, file), "utf8").replaceAll("\r\n", "\n");
    hash.update(`${file}\0${text}\0`);
  }
  return hash.digest("hex");
}
