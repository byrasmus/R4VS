import test, {type TestContext} from 'node:test';
import {out, runningProcess, task} from '../../runtime/tests/processes.mts';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {writeFileSync} from 'node:fs';
import {cachedArtifacts} from '../../runtime/cargo.mts';
import {setImmediate} from 'node:timers/promises';
import {mkdtemp, mkdir, readdir, readFile, rm, writeFile} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {tmpdir} from 'node:os';
import {registerHooks} from 'node:module';
import {pathToFileURL} from 'node:url';

// The approval dialog shows these calls. The runtime must run exactly them. The module only
// needs some module in place of VS Code's API, which exists in the Extension Host alone.
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'vscode' ? {url: 'node:events', shortCircuit: true} : next(specifier, context)
});
const {buildActions}: typeof import('../src/build.ts') = await import(pathToFileURL(join(out, 'build.js')).href);

test('overlapping builds use separate artifacts and a failed build leaves the last cache usable', async t => {
  const root = await mkdtemp(join(tmpdir(), 'r4vs-cache-'));
  t.after(() => rm(root, {recursive: true, force: true}));
  const stamp = join(root, 'cache', 'stamp');
  const build = (key: string, dir: string, generate: () => void) =>
    cachedArtifacts(stamp, key, ['module'], join(root, dir), generate);
  build('a', 'outer', () => {
    build('b', 'inner', () => writeFileSync(join(root, 'inner', 'module'), 'second'));
    writeFileSync(join(root, 'outer', 'module'), 'first');
  });
  assert.equal(await readFile(join(root, 'inner', 'module'), 'utf8'), 'second');
  assert.throws(
    () =>
      build('b', 'failed', () => {
        throw new Error('compiler stopped');
      }),
    /compiler stopped/
  );
  build('a', 'next', () => assert.fail('Expected a cache hit'));
  assert.equal(await readFile(join(root, 'next', 'module'), 'utf8'), 'first');
});

const devtools = (() => {
  try {
    execFileSync('Rscript', ['--vanilla', '-e', 'stopifnot(requireNamespace("devtools", quietly = TRUE))'], {
      stdio: 'ignore'
    });
    return true;
  } catch {
    return false;
  }
})();
const needsDevtools = devtools ? {} : {skip: 'devtools is not installed in the R library'};

async function project(t: TestContext, tests: string, folderName = 'addr') {
  const root = await mkdtemp(join(tmpdir(), 'r4vs-build-'));
  // Windows releases the folder of a killed process shortly after it ends.
  t.after(() => rm(root, {recursive: true, force: true, maxRetries: 10}));
  const cwd = join(root, folderName);
  await mkdir(join(cwd, 'R'), {recursive: true});
  await mkdir(join(cwd, 'tests', 'testthat'), {recursive: true});
  await writeFile(
    join(cwd, 'DESCRIPTION'),
    'Package: addr\nTitle: Add\nVersion: 0.1.0\nDescription: Adds.\nLicense: MIT\nEncoding: UTF-8\n' +
      'Roxygen: list(markdown = TRUE)\nSuggests: testthat (>= 3.0.0)\nConfig/testthat/edition: 3\n'
  );
  await writeFile(join(cwd, 'NAMESPACE'), 'export(add)\n');
  await writeFile(join(cwd, 'R', 'add.R'), "#' Add two numbers\n#' @export\nadd <- function(a, b) a + b\n");
  await writeFile(join(cwd, 'tests', 'testthat', 'test-add.R'), tests);
  return cwd;
}

function build(cwd: string, action: string, env?: NodeJS.ProcessEnv) {
  return task(cwd, ['--build', action], env);
}

test.suite('package builds', {concurrency: 4}, () => {
  test('Test streams the exact call and its Unicode results and reports failures', needsDevtools, async t => {
    const passing = await project(t, 'test_that("æøå 🌊 adds", expect_equal(add(1, 2), 3))\n');
    const ok = await build(passing, 'test').done;
    assert.equal(ok.code, 0, ok.log);
    assert.ok(ok.log.startsWith(`==> ${buildActions.test.call}\n`), ok.log);
    assert.match(ok.log, /PASS 1 \]/);
    const failing = await project(t, 'test_that("fails", expect_equal(add(1, 2), 4, label = "æøå 🌊"))\n');
    const failed = await build(failing, 'test').done;
    assert.equal(failed.code, 1);
    assert.match(failed.log, /Expected æøå 🌊 to equal 4\.[\s\S]*\[ FAIL 1 \|/);
  });

  // A file name is visible atomically. The marker identifies both R and
  // its descendant, even if R has already exited when the watcher runs.
  async function runningTree(t: TestContext, leaveChild: boolean) {
    const cwd = await project(
      t,
      `test_that("starts a child", {
        rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript")
        child <- processx::process$new(rscript, c("-e", "Sys.sleep(120)"), stdout = "", cleanup = FALSE)
        file.create(sprintf("../../running-%d-%d", Sys.getpid(), child$get_pid()))
        ${leaveChild ? 'expect_true(TRUE)' : 'Sys.sleep(120)'}
      })`
    );
    const signal = AbortSignal.timeout(60000);
    const running = runningProcess(cwd, signal);
    const {child, done} = build(cwd, 'test');
    try {
      const {parent, pid} = await running;
      if (leaveChild) {
        assert.ok(parent > 0);
        // Wait for the process to exit, not an assumed devtools duration.
        while (true) {
          signal.throwIfAborted();
          try {
            process.kill(parent, 0);
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === 'ESRCH') break;
            throw error;
          }
          await setImmediate();
        }
      }
      assert.equal(child.exitCode, null);
      assert.ok(process.kill(pid, 0));
      const started = performance.now();
      child.stdin.end();
      const {code, log, errors} = await done;
      assert.ok(performance.now() - started < (leaveChild ? 5000 : 10000));
      assert.equal(code, 1);
      assert.equal(errors, '');
      assert.throws(() => process.kill(pid, 0), {code: 'ESRCH'});
      return log;
    } finally {
      if (!child.stdin.writableEnded) child.stdin.end();
      await done;
    }
  }

  test('Stop ends R and the processes it started and keeps the log', needsDevtools, async t => {
    assert.ok((await runningTree(t, false)).startsWith('==> '));
  });

  test('Document rewrites NAMESPACE from roxygen comments', needsDevtools, async t => {
    const cwd = await project(t, 'test_that("adds", expect_equal(add(1, 2), 3))\n');
    const {code, log} = await build(cwd, 'document').done;
    assert.equal(code, 0, log);
    assert.ok(log.startsWith(`==> ${buildActions.document.call}\n`));
    assert.match(await readFile(join(cwd, 'NAMESPACE'), 'utf8'), /export\(add\)/);
  });

  test('Install and Clean and Install run R CMD INSTALL without devtools into the target library', async t => {
    const cwd = await project(t, '', 'my pkg æøå');
    const lib = join(dirname(cwd), 'lib');
    await mkdir(lib);
    const env = {R_LIBS_USER: lib, R_LIBS: lib};
    const installed = await build(cwd, 'install', env).done;
    assert.equal(installed.code, 0, installed.log + installed.errors);
    assert.ok(installed.log.startsWith(`==> ${buildActions.install.call} my pkg æøå\n`), installed.log);
    const r = execFileSync('Rscript', ['--vanilla', '-e', 'library(addr); cat(add(2, 5))'], {
      env: {...process.env, ...env},
      encoding: 'utf8'
    });
    assert.equal(r.trim(), '7');
    const cleaned = await build(cwd, 'cleanInstall', env).done;
    assert.equal(cleaned.code, 0, cleaned.log + cleaned.errors);
    assert.ok(cleaned.log.startsWith(`==> ${buildActions.cleanInstall.call} my pkg æøå\n`), cleaned.log);
  });

  test('Build Source Package and Build Binary Package write archives to the parent folder without polluting the library', async t => {
    const cwd = await project(t, '', 'addr pkg');
    const parent = dirname(cwd);
    const lib = join(parent, 'empty-lib');
    await mkdir(lib);
    const env = {R_LIBS_USER: lib, R_LIBS: lib};
    const src = await build(cwd, 'sourcePackage', env).done;
    assert.equal(src.code, 0, src.log + src.errors);
    assert.ok(src.log.startsWith(`==> ${buildActions.sourcePackage.call} addr pkg\n`), src.log);
    assert.match(src.log, /Source package written to .*addr_0\.1\.0\.tar\.gz/);
    assert.ok((await readdir(parent)).includes('addr_0.1.0.tar.gz'));
    const bin = await build(cwd, 'binaryPackage', env).done;
    assert.equal(bin.code, 0, bin.log + bin.errors);
    assert.ok(bin.log.startsWith(`==> ${buildActions.binaryPackage.call} addr pkg\n`), bin.log);
    assert.match(bin.log, /Binary package written to /);
    const entries = await readdir(parent);
    assert.ok(
      entries.some(name => name !== 'addr_0.1.0.tar.gz' && /^addr_0\.1\.0\.(zip|tgz|.*tar\.gz)$/.test(name)),
      JSON.stringify(entries)
    );
    assert.deepEqual(await readdir(lib), [], 'Build Binary Package must not install into the user library');
  });

  test('A missing devtools names the install command and an unknown action never starts R', async t => {
    const cwd = await project(t, '');
    const empty = join(cwd, 'library');
    await mkdir(empty);
    const missing = await build(cwd, 'check', {R_LIBS_USER: empty, R_LIBS: empty}).done;
    assert.equal(missing.code, 1);
    assert.ok(missing.log.startsWith(`==> ${buildActions.check.call}\n`));
    assert.match(missing.log, /install\.packages\("devtools"\)/);
    const unknown = build(cwd, 'unknown');
    const refused = await unknown.done;
    assert.notEqual(refused.code, 0);
    assert.equal(refused.log, '');
  });

  test('A process left holding the output keeps the build open until Stop ends it', needsDevtools, async t => {
    assert.match(await runningTree(t, true), /PASS 1 \]/);
  });
});
