const {execFileSync} = require('node:child_process');
const path = require('node:path');

// Cargo configuration can relocate the target directory or add a target triple.
// Only consume artifacts reported by this invocation, including cache hits.
module.exports = function cargoBuild(crate, ...args) {
  const output = execFileSync(
    'cargo',
    ['build', '--locked', '--release', '-p', 'r4vs-' + crate, '--message-format=json-render-diagnostics', ...args],
    {
      cwd: path.dirname(__dirname),
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
      // The JSON stream grows with the dependency graph and must not hit Node's 1 MiB default.
      maxBuffer: Infinity
    }
  );
  const artifacts = output
    .trimEnd()
    .split('\n')
    .map(line => JSON.parse(line))
    .filter(item => item.reason === 'compiler-artifact' && path.basename(path.dirname(item.manifest_path)) === crate);
  return kind => {
    const matches = artifacts.filter(item => item.target.kind.includes(kind));
    if (matches.length !== 1) throw new Error(`Expected one ${kind} artifact for ${crate}.`);
    return matches[0];
  };
};
