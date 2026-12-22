import {execFileSync} from 'node:child_process';
import path from 'node:path';

// Cargo configuration can relocate the target directory or add a target triple.
// Only consume artifacts reported by this invocation, including cache hits.
type Artifact = {
  reason: string;
  manifest_path: string;
  target: {kind: string[]};
  filenames: string[];
  executable: string | null;
};

export default function cargoBuild(crate: string, ...args: string[]) {
  const output = execFileSync(
    'cargo',
    ['build', '--locked', '--release', '-p', 'r4vs-' + crate, '--message-format=json-render-diagnostics', ...args],
    {
      cwd: path.dirname(import.meta.dirname),
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
      // The JSON stream grows with the dependency graph and must not hit Node's 1 MiB default.
      maxBuffer: Infinity
    }
  );
  const artifacts = output
    .trimEnd()
    .split('\n')
    .map(line => JSON.parse(line) as Artifact)
    .filter(item => item.reason === 'compiler-artifact' && path.basename(path.dirname(item.manifest_path)) === crate);
  return (kind: string): Artifact => {
    const matches = artifacts.filter(item => item.target.kind.includes(kind));
    if (matches.length !== 1) throw new Error(`Expected one ${kind} artifact for ${crate}.`);
    return matches[0]!;
  };
}
