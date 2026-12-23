import test, {type TestContext} from 'node:test';
import assert from 'node:assert/strict';
import {spawn, execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {join} from 'node:path';
import {mkdtemp, mkdir, readFile, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {registerHooks} from 'node:module';
import {pathToFileURL} from 'node:url';

const out = process.env.R4VS_TEST_OUT || join(import.meta.dirname, '../out');
const binary = join(out, process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');
// The approval dialog shows these calls. The runtime must run exactly them. The module only
// needs some module in place of VS Code's API, which exists in the Extension Host alone.
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'vscode' ? {url: 'node:events', shortCircuit: true} : next(specifier, context)
});
const {buildActions}: typeof import('../src/build.ts') = await import(pathToFileURL(join(out, 'build.js')).href);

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

async function project(t: TestContext, tests: string) {
  const cwd = await mkdtemp(join(tmpdir(), 'r4vs-build-'));
  // Windows releases the folder of a killed process shortly after it ends.
  t.after(() => rm(cwd, {recursive: true, force: true, maxRetries: 10}));
  await mkdir(join(cwd, 'R'));
  await mkdir(join(cwd, 'tests', 'testthat'), {recursive: true});
  await writeFile(
    join(cwd, 'DESCRIPTION'),
    'Package: addr\nTitle: Add\nVersion: 0.1.0\nDescription: Adds.\nLicense: MIT\nEncoding: UTF-8\n' +
      'Roxygen: list(markdown = TRUE)\nSuggests: testthat (>= 3.0.0)\nConfig/testthat/edition: 3\n'
  );
  await writeFile(join(cwd, 'R', 'add.R'), "#' Add two numbers\n#' @export\nadd <- function(a, b) a + b\n");
  await writeFile(join(cwd, 'tests', 'testthat', 'test-add.R'), tests);
  return cwd;
}

function build(cwd: string, action: string, env?: NodeJS.ProcessEnv) {
  const child = spawn(binary, ['--build', action], {cwd, env: {...process.env, ...env}});
  let log = '';
  let errors = '';
  child.stdout.setEncoding('utf8').on('data', text => {
    log += text;
  });
  child.stderr.setEncoding('utf8').on('data', text => {
    errors += text;
  });
  return {child, done: once(child, 'close').then(([code]) => ({code, log, errors}))};
}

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

test('Stop ends R and the processes it started and keeps the log', needsDevtools, async t => {
  const cwd = await project(
    t,
    // A grandchild of the build, like the R CMD check that Check starts.
    'test_that("slow", {\n' +
      '  rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript")\n' +
      '  child <- processx::process$new(rscript, c("-e", "Sys.sleep(120)"), cleanup = FALSE)\n' +
      '  writeLines(as.character(child$get_pid()), "../../pid")\n' +
      '  Sys.sleep(120)\n' +
      '})\n'
  );
  const {child, done} = build(cwd, 'test');
  let pid;
  for (let i = 0; !pid; i++) {
    assert.ok(i < 600, 'The test never started.');
    pid = await readFile(join(cwd, 'pid'), 'utf8').then(Number, () => undefined);
    if (!pid) await new Promise(resolve => setTimeout(resolve, 100));
  }
  const started = performance.now();
  child.stdin.end();
  const {code, log} = await done;
  assert.ok(performance.now() - started < 10000);
  assert.equal(code, 1);
  assert.ok(log.startsWith('==> '));
  assert.throws(() => process.kill(pid, 0), {code: 'ESRCH'});
});

test('Document rewrites NAMESPACE from roxygen comments', needsDevtools, async t => {
  const cwd = await project(t, 'test_that("adds", expect_equal(add(1, 2), 3))\n');
  const {code, log} = await build(cwd, 'document').done;
  assert.equal(code, 0, log);
  assert.ok(log.startsWith(`==> ${buildActions.document.call}\n`));
  assert.match(await readFile(join(cwd, 'NAMESPACE'), 'utf8'), /export\(add\)/);
});

test('A missing devtools names the install command and an unknown action never starts R', async t => {
  const cwd = await project(t, '');
  const empty = join(cwd, 'library');
  await mkdir(empty);
  const missing = await build(cwd, 'check', {R_LIBS_USER: empty, R_LIBS: empty}).done;
  assert.equal(missing.code, 1);
  assert.ok(missing.log.startsWith(`==> ${buildActions.check.call}\n`));
  assert.match(missing.log, /install\.packages\("devtools"\)/);
  const unknown = build(cwd, 'install');
  const refused = await unknown.done;
  assert.notEqual(refused.code, 0);
  assert.equal(refused.log, '');
});

test('A process left holding the output keeps the build open until Stop ends it', needsDevtools, async t => {
  let pid: number | undefined;
  // Registered first, so the leftover ends before its folder is removed.
  t.after(() => {
    try {
      if (pid) process.kill(pid);
    } catch {}
  });
  const cwd = await project(
    t,
    'test_that("leaves a process", {\n' +
      '  rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript")\n' +
      '  child <- processx::process$new(rscript, c("-e", "Sys.sleep(120)"), stdout = "", cleanup = FALSE)\n' +
      '  writeLines(as.character(child$get_pid()), "../../pid")\n' +
      '  expect_true(TRUE)\n' +
      '})\n'
  );
  const {child, done} = build(cwd, 'test');
  const exited = once(child, 'exit');
  let ended = false;
  exited.then(() => {
    ended = true;
  });
  for (let i = 0; !pid; i++) {
    assert.ok(i < 600, 'The test never started.');
    pid = await readFile(join(cwd, 'pid'), 'utf8').then(Number, () => undefined);
    if (!pid) await new Promise(resolve => setTimeout(resolve, 100));
  }
  // The build's own R exits soon after the test. Its leftover child still holds the output.
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.equal(ended, false);
  const started = performance.now();
  child.stdin.end();
  const [code] = await exited;
  assert.ok(performance.now() - started < 5000);
  assert.equal(code, 1);
  // On Windows the leftover inherits the runtime's pipes, so they close only when it ends.
  // The host therefore ends a stopped build on exit. The runtime names a folder it could not remove.
  process.kill(pid);
  const {log, errors} = await done;
  assert.match(log, /PASS 1 \]/);
  const folder = /^Could not remove (.+): /m.exec(errors)?.[1];
  if (folder) await rm(folder, {recursive: true, force: true, maxRetries: 10});
});
