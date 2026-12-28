import {execFileSync, spawn} from 'node:child_process';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setImmediate} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {buildRustAsync} from '../build.mts';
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

function run(bin: string, args: string[], env = process.env): Promise<void> {
  console.log(bin === process.execPath ? 'node' : bin, ...args);
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, {cwd, stdio: 'inherit', env});
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`${args[0] || bin} failed (${signal || code})`));
    });
  });
}

const cargo = (...args: string[]) => run('cargo', args);
const test = (out: string, ...args: string[]) => run(process.execPath, args, {...process.env, R4VS_TEST_OUT: out});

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
        // The workbench build reads this one too.
        (!file.startsWith('runtime/src/') || file === 'runtime/src/reference.R') &&
        !file.startsWith('runtime/tests/') &&
        file !== 'runtime/view.c' &&
        file !== 'runtime/embedded.c' &&
        file !== 'extension/tests/session.test.mts' &&
        file !== 'extension/tests/shiny.test.mts' &&
        file !== 'extension/tests/build.test.mts' &&
        file !== 'extension/tests/jobs.test.mts'
    );
    let interrupted = false;
    const interrupt = () => {
      interrupted = true;
    };
    const out = mkdtempSync(join(tmpdir(), 'r4vs-pr-'));
    process.on('SIGINT', interrupt);
    try {
      // Keep Cargo commands serialized on target/ while formatting and TypeScript run alongside them.
      const rustTrack = (async () => {
        await cargo('fmt', '--all', '--check');
        await cargo('clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings');
        await cargo(
          'clippy',
          '--locked',
          '-p',
          'r4vs-workbench',
          '--target',
          'wasm32-unknown-unknown',
          '--',
          '-D',
          'warnings'
        );
        await cargo('test', '--locked', '--workspace', '--quiet');
      })();
      const prep = await Promise.allSettled([
        rustTrack,
        format(true, {rust: false}),
        run(process.execPath, [tsc, '-p', 'extension/tsconfig.tools.json']),
        run(process.execPath, [tsc, '-p', 'extension/tsconfig.json', '--outDir', out])
      ]);
      for (const result of prep) if (result.status === 'rejected') throw result.reason;
      if (interrupted) throw new Error('PR check interrupted.');
      console.log('Building isolated test files...');
      await buildRustAsync(out, {runtime, ui});
      if (interrupted) throw new Error('PR check interrupted.');
      const playwright = fileURLToPath(import.meta.resolve('@playwright/test/cli'));
      const groups = [];
      if (runtime) groups.push(test(out, '--test', 'extension/tests/*.test.mts', 'runtime/tests/embedded.mts'));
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
