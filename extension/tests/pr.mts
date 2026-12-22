import {execFileSync, spawn} from 'node:child_process';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setImmediate} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import build from '../build.mts';
import format from './format.mts';

const cwd = join(import.meta.dirname, '../..');
const tsc = fileURLToPath(import.meta.resolve('typescript/bin/tsc'));
const git = (...args: string[]) => execFileSync('git', args, {cwd, encoding: 'utf8'}).trimEnd();

function revision() {
  const status = git('status', '--porcelain=v1', '-z', '--no-renames', '--untracked-files=normal');
  if (status.split('\0').some(entry => entry && entry[1] !== ' '))
    throw new Error('Review and stage all changes or use a clean checkout before checking a PR.');
  return {
    base: git('rev-parse', '--verify', 'refs/remotes/origin/main'),
    head: git('rev-parse', 'HEAD'),
    tree: git('write-tree')
  };
}

function cargo(...args: string[]) {
  console.log('cargo', ...args);
  execFileSync('cargo', args, {cwd, stdio: 'inherit'});
}

function test(out: string, ...args: string[]): Promise<void> {
  console.log('node', ...args);
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, {
      cwd,
      stdio: 'inherit',
      env: {...process.env, R4VS_TEST_OUT: out}
    });
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`${args[0]} failed (${signal || code})`));
    });
  });
}

async function check() {
  const {base, head, tree} = revision();
  if (git('merge-base', base, head) !== base)
    throw new Error('Integrate the latest origin/main before checking this PR.');
  execFileSync('git', ['diff', '--check', base, tree], {cwd, stdio: 'inherit'});
  // Count both sides of renames. Only known, isolated paths can narrow the suites.
  const files = git('diff', '--no-renames', '--name-only', '-z', base, tree).split('\0').filter(Boolean);
  if (!files.length) throw new Error('No changes against origin/main.');
  const prose = ['README.md', 'CONTRIBUTING.md', 'SECURITY.md', 'extension/README.md'];
  const code = files.filter(file => !prose.includes(file) && !/^docs\/.*\.md$/.test(file));
  if (code.length) {
    const runtime = code.some(
      file =>
        !file.startsWith('workbench/') &&
        !file.startsWith('extension/tests/ui/') &&
        file !== 'extension/resources/workbench.css'
    );
    const ui = code.some(
      file =>
        !file.startsWith('runtime/src/') &&
        !file.startsWith('runtime/tests/') &&
        file !== 'runtime/view.c' &&
        file !== 'extension/tests/session.test.mts' &&
        file !== 'extension/tests/shiny.test.mts' &&
        file !== 'extension/tests/build.test.mts'
    );
    format(true);
    cargo('clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings');
    cargo('clippy', '--locked', '-p', 'r4vs-workbench', '--target', 'wasm32-unknown-unknown', '--', '-D', 'warnings');
    cargo('test', '--locked', '--workspace', '--quiet');
    let interrupted = false;
    const interrupt = () => {
      interrupted = true;
    };
    execFileSync(process.execPath, [tsc, '-p', 'extension/tsconfig.tools.json'], {cwd, stdio: 'inherit'});
    const out = mkdtempSync(join(tmpdir(), 'r4vs-pr-'));
    process.on('SIGINT', interrupt);
    try {
      console.log('Building isolated test files...');
      build(out, {runtime, ui});
      const playwright = fileURLToPath(import.meta.resolve('@playwright/test/cli'));
      const groups = [];
      if (runtime) groups.push(test(out, '--test', 'extension/tests/*.test.mts'));
      if (ui)
        groups.push(
          test(out, playwright, 'test', '--config', 'extension/tests/ui/playwright.config.mts', '--forbid-only')
        );
      // Wait for both groups to release the build even if the first one fails.
      for (const result of await Promise.allSettled(groups)) if (result.status === 'rejected') throw result.reason;
      await setImmediate();
      if (interrupted) throw new Error('PR check interrupted.');
    } finally {
      process.off('SIGINT', interrupt);
      rmSync(out, {recursive: true, force: true});
    }
  } else console.log('Documentation only. Review the rendered pages and links manually.');
  const final = revision();
  if (final.base !== base || final.head !== head || final.tree !== tree)
    throw new Error('The checkout changed during tests. Rerun the PR check.');
  console.log(`PR checks passed in ${process.uptime().toFixed(1)}s. Base ${base}, head ${head}, tree ${tree}.`);
}

check().catch((error: Error) => {
  console.error(error.message);
  process.exitCode = 1;
});
