import {execFileSync} from 'node:child_process';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import cargoBuild from '../runtime/cargo.mts';

declare global {
  // Node 24.2 and later. The installed Node types follow the older VS Code host.
  interface ImportMeta {
    main: boolean;
  }
}

// Use the same build for development and isolated PR tests.
export default function build(out: string, {runtime = true, ui = true} = {}) {
  const run = (bin: string, ...args: string[]) => execFileSync(bin, args, {cwd: import.meta.dirname, stdio: 'inherit'});
  if (runtime) run(process.execPath, '../runtime/build.mts', '--out', out);
  if (ui) {
    const artifact = cargoBuild('workbench', '--target', 'wasm32-unknown-unknown');
    const wasm = artifact('cdylib').filenames.find(file => file.endsWith('.wasm'));
    if (!wasm) throw new Error('Cargo did not produce the workbench Wasm module.');
    run('wasm-bindgen', '--target', 'web', '--no-typescript', '--out-dir', out, '--out-name', 'r4vs_ui', wasm);
  }
  run(process.execPath, fileURLToPath(import.meta.resolve('typescript/bin/tsc')), '--outDir', out);
}

if (import.meta.main) build(path.join(import.meta.dirname, 'out'));
