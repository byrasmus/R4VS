import {execFileSync, spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import cargoBuild, {cachedArtifacts} from '../runtime/cargo.mts';

declare global {
  // Node 24.2 and later. The installed Node types follow the older VS Code host.
  interface ImportMeta {
    main: boolean;
  }
}

const tsc = fileURLToPath(import.meta.resolve('typescript/bin/tsc'));

function runSync(bin: string, ...args: string[]) {
  execFileSync(bin, args, {cwd: import.meta.dirname, stdio: 'inherit'});
}

function runAsync(bin: string, ...args: string[]): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, {cwd: import.meta.dirname, stdio: 'inherit'});
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`${path.basename(bin)} failed (${signal || code})`));
    });
  });
}

function buildWorkbench(out: string, dev = false) {
  const artifact = cargoBuild('workbench', {dev, args: ['--target', 'wasm32-unknown-unknown']});
  const wasm = artifact('cdylib').filenames.find(file => file.endsWith('.wasm'));
  if (!wasm) throw new Error('Cargo did not produce the workbench Wasm module.');
  const cacheDir = path.join(path.dirname(wasm), 'r4vs-bindgen');
  const stampPath = path.join(cacheDir, 'r4vs_ui.stamp');
  const stamp = createHash('sha256').update(fs.readFileSync(wasm)).digest('hex');
  const files = ['r4vs_ui.js', 'r4vs_ui_bg.wasm'];
  cachedArtifacts(stampPath, stamp, files, out, () => {
    runSync('wasm-bindgen', '--target', 'web', '--no-typescript', '--out-dir', out, '--out-name', 'r4vs_ui', wasm);
  });
}

export async function buildRustAsync(out: string, {runtime = true, ui = true, dev = false} = {}) {
  out = path.resolve(import.meta.dirname, out);
  const flags = dev ? ['--dev'] : [];
  if (runtime) await runAsync(process.execPath, '../runtime/build.mts', ...flags, '--out', out);
  if (ui) buildWorkbench(out, dev);
}

export async function buildAsync(out: string, {runtime = true, ui = true, dev = false} = {}) {
  out = path.resolve(import.meta.dirname, out);
  // Both writers must finish before the caller can clean up an isolated output directory.
  const builds = await Promise.allSettled([
    runAsync(process.execPath, tsc, '--outDir', out),
    buildRustAsync(out, {runtime, ui, dev})
  ]);
  for (const result of builds) if (result.status === 'rejected') throw result.reason;
}

if (import.meta.main) {
  const {values} = parseArgs({
    args: process.argv.slice(2),
    options: {dev: {type: 'boolean', default: false}}
  });
  await buildAsync(path.join(import.meta.dirname, 'out'), {dev: values.dev});
}
