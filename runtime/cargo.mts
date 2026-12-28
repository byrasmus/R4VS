import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

// Cargo releases its lock before the R linker and wasm-bindgen run. A competing
// invocation can build directly into its own output without touching this cache.
export function cachedArtifacts(stampPath: string, stamp: string, files: string[], out: string, build: () => void) {
  const cache = path.dirname(stampPath);
  fs.mkdirSync(cache, {recursive: true});
  fs.mkdirSync(out, {recursive: true});
  const lock = stampPath + '.lock';
  try {
    fs.writeFileSync(lock, '', {flag: 'wx'});
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
    return build();
  }
  try {
    const copy = (from: string, to: string) => {
      for (const file of files) fs.copyFileSync(path.join(from, file), path.join(to, file));
    };
    if (
      fs.existsSync(stampPath) &&
      fs.readFileSync(stampPath, 'utf8') === stamp &&
      files.every(file => fs.existsSync(path.join(cache, file)))
    )
      return copy(cache, out);
    build();
    fs.rmSync(stampPath, {force: true});
    copy(out, cache);
    fs.writeFileSync(stampPath, stamp);
  } finally {
    fs.unlinkSync(lock);
  }
}

// Cargo configuration can relocate the target directory or add a target triple.
// Only consume artifacts reported by this invocation, including cache hits.
type Artifact = {
  reason: string;
  manifest_path: string;
  target: {kind: string[]};
  filenames: string[];
  executable: string | null;
};

export default function cargoBuild(crate: string, {dev = false, args = [] as string[]} = {}) {
  const output = execFileSync(
    'cargo',
    [
      'build',
      '--locked',
      ...(dev ? [] : ['--release']),
      '-p',
      'r4vs-' + crate,
      '--message-format=json-render-diagnostics',
      ...args
    ],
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
