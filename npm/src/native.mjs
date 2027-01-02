import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { PACKAGE_VERSION } from "./index.mjs";

const PLATFORM_TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "linux-arm64": "aarch64-unknown-linux-gnu",
  "win32-x64": "x86_64-pc-windows-msvc",
};

export function resolveRustTarget(platform = process.platform, arch = process.arch) {
  return PLATFORM_TARGETS[`${platform}-${arch}`] || null;
}

export function findLocalSeedmemBinary() {
  const ext = process.platform === "win32" ? ".exe" : "";
  const candidates = [
    process.env.SEEDMEM_NATIVE_BIN,
    path.join(os.homedir(), ".local", "bin", `seedmem${ext}`),
    path.join(os.homedir(), ".cargo", "bin", `seedmem${ext}`),
  ].filter(Boolean);

  // The npm shim shares the executable name and points back to seedmem.mjs.
  const isNative = (file) => fs.existsSync(file) && !fs.realpathSync(file).endsWith(".mjs");
  for (const candidate of candidates) {
    if (isNative(candidate)) return candidate;
  }

  const probe = spawnSync(process.platform === "win32" ? "where" : "which", [`seedmem${ext}`], {
    encoding: "utf8",
  });
  if (probe.status === 0 && probe.stdout.trim()) {
    const first = probe.stdout.trim().split(/\r?\n/)[0];
    if (first && isNative(first)) return first;
  }
  return null;
}

function downloadBuffer(url, redirectsLeft = 5) {
  return new Promise((resolve, reject) => {
    https
      .get(url, { headers: { "User-Agent": `seedmem/${PACKAGE_VERSION}` } }, (res) => {
        if (
          res.statusCode &&
          res.statusCode >= 300 &&
          res.statusCode < 400 &&
          res.headers.location &&
          redirectsLeft > 0
        ) {
          res.resume();
          resolve(downloadBuffer(res.headers.location, redirectsLeft - 1));
          return;
        }
        if (res.statusCode !== 200) {
          res.resume();
          reject(new Error(`Failed to download ${url}: HTTP ${res.statusCode}`));
          return;
        }
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => resolve(Buffer.concat(chunks)));
        res.on("error", reject);
      })
      .on("error", reject);
  });
}

// SDK-only releases reuse the last checksummed Rust release.
const NATIVE_RELEASE = "0.1.0";

export async function ensureNativeSeedmemBinary({ version = NATIVE_RELEASE } = {}) {
  const local = findLocalSeedmemBinary();
  if (local) return local;

  const target = resolveRustTarget();
  if (!target) {
    throw new Error(
      `Unsupported platform ${process.platform}-${process.arch} for prebuilt Seedmem binary. Install via 'cargo install --git https://github.com/tongmd/seedmem'.`
    );
  }

  const ext = process.platform === "win32" ? ".exe" : "";
  const cacheDir = path.join(os.homedir(), ".seedmem", "bin", `v${version}-${target}`);
  const binPath = path.join(cacheDir, `seedmem${ext}`);
  if (fs.existsSync(binPath)) return binPath;

  const archiveExt = process.platform === "win32" ? "zip" : "tar.gz";
  const archiveName = `seedmem-v${version}-${target}.${archiveExt}`;
  const releaseBase = `https://github.com/tongmd/seedmem/releases/download/v${version}`;

  process.stderr.write(`Downloading Seedmem native engine (${archiveName})...\n`);
  const [archiveBuf, sumsBuf] = await Promise.all([
    downloadBuffer(`${releaseBase}/${archiveName}`),
    downloadBuffer(`${releaseBase}/SHA256SUMS.txt`),
  ]);

  const expectedLine = sumsBuf
    .toString("utf8")
    .split(/\r?\n/)
    .find((line) => line.trim().endsWith(archiveName));
  if (!expectedLine) {
    throw new Error(`Checksum entry for ${archiveName} not found in SHA256SUMS.txt`);
  }
  const expectedSha = expectedLine.trim().split(/\s+/)[0].toLowerCase();
  const actualSha = crypto.createHash("sha256").update(archiveBuf).digest("hex").toLowerCase();
  if (actualSha !== expectedSha) {
    throw new Error(`SHA-256 mismatch for ${archiveName}: expected ${expectedSha}, got ${actualSha}`);
  }

  fs.mkdirSync(cacheDir, { recursive: true });
  const tmpArchive = path.join(cacheDir, archiveName);
  fs.writeFileSync(tmpArchive, archiveBuf);
  try {
    if (archiveExt === "tar.gz") {
      const res = spawnSync("tar", ["-xzf", tmpArchive, "-C", cacheDir], { stdio: "inherit" });
      if (res.status !== 0) throw new Error("Failed to extract Seedmem tar.gz archive");
      fs.chmodSync(binPath, 0o755);
    } else {
      const res = spawnSync(
        "powershell",
        ["-NoProfile", "-Command", `Expand-Archive -Force '${tmpArchive}' '${cacheDir}'`],
        { stdio: "inherit" }
      );
      if (res.status !== 0) throw new Error("Failed to extract Seedmem zip archive");
    }
  } finally {
    fs.rmSync(tmpArchive, { force: true });
  }
  return binPath;
}

export async function execNativeSeedmem(args) {
  const bin = await ensureNativeSeedmemBinary();
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, { stdio: "inherit" });
    child.on("error", reject);
    child.on("exit", (code) => resolve(code ?? 0));
  });
}
