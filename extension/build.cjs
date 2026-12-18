const {execFileSync} = require('node:child_process');
const path = require('node:path');
const cargoBuild = require('../runtime/cargo.cjs');

// Use the same build for development and isolated PR tests.
function build(out, {runtime = true, ui = true} = {}) {
  const run = (bin, ...args) => execFileSync(bin, args, {cwd: __dirname, stdio: 'inherit'});
  if (runtime) run(process.execPath, '../runtime/build.cjs', '--out', out);
  if (ui) {
    const artifact = cargoBuild('workbench', '--target', 'wasm32-unknown-unknown');
    const wasm = artifact('cdylib').filenames.find(file => file.endsWith('.wasm'));
    if (!wasm) throw new Error('Cargo did not produce the workbench Wasm module.');
    run('wasm-bindgen', '--target', 'web', '--no-typescript', '--out-dir', out, '--out-name', 'r4vs_ui', wasm);
  }
  run(process.execPath, require.resolve('typescript/bin/tsc'), '--outDir', out);
}

if (require.main === module) build(path.join(__dirname, 'out'));
module.exports = build;
