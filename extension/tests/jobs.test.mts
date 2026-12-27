import test, {type TestContext} from 'node:test';
import {binary, out, runningProcess, task} from '../../runtime/tests/processes.mts';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {existsSync} from 'node:fs';
import {mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {registerHooks} from 'node:module';
import {pathToFileURL} from 'node:url';

registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'vscode' ? {url: 'node:events', shortCircuit: true} : next(specifier, context)
});
const {buildImportCall, defaultResultsName, parseJobMeta}: typeof import('../src/jobs.ts') = await import(
  pathToFileURL(join(out, 'jobs.js')).href
);

const {runTask}: typeof import('../src/runtime.ts') = await import(pathToFileURL(join(out, 'runtime.js')).href);

test('the task bridge delivers both UTF-8 streams before completion and reports launch failure', async t => {
  const cwd = await makeTempDir(t);
  const output: string[] = [];
  const append = (text: string) => output.push(text);
  const footer = 'æøå 🌊'.repeat(25000);
  const script = join(cwd, 'log.R');
  await writeFile(script, 'cat(strrep("æøå 🌊", 25000))');
  await runTask(binary, ['--job', script, 'none'], cwd, append, (code, stopped) => {
    assert.equal(stopped, false);
    assert.equal(code, 0);
    assert.ok(output.join('').includes(footer));
  }).done;
  output.length = 0;
  await runTask(binary, ['--job', script, 'invalid'], cwd, append, code => {
    assert.equal(code, 1);
    assert.match(output.join(''), /Unknown job results mode/);
  }).done;
  output.length = 0;
  await runTask(join(cwd, 'missing'), [], cwd, append, code => {
    assert.equal(code, null);
    assert.ok(output.join('').includes('missing'));
  }).done;
});

test('Missing or malformed job results cannot look like a successful empty job', () => {
  for (const text of ['', '{}', '{"saved":["x",42],"skipped":[]}', '{"saved":[],"skipped":[{"name":"x"}]}'])
    assert.throws(() => parseJobMeta(text));
  assert.deepEqual(parseJobMeta('{"saved":[],"skipped":[]}'), {saved: [], skipped: []});
});

async function makeTempDir(t: TestContext, prefix = 'r4vs-jobs-') {
  const dir = await mkdtemp(join(tmpdir(), prefix));
  t.after(() => rm(dir, {recursive: true, force: true, maxRetries: 10}));
  return dir;
}

const runJob = (cwd: string, args: string[]) => task(cwd, ['--job', ...args]);

test.suite('background jobs', {concurrency: 4}, () => {
  test('runs a UTF-8 Danish script, streams output, messages, warnings and handles failures', async t => {
    const dir = await makeTempDir(t);
    const okScript = join(dir, 'øvelse æøå.R');
    await writeFile(
      okScript,
      [
        'x <- 1:5',
        'cat("hilsen æøå 🌊\\n")',
        'message("besked fra job")',
        'warning("advarsel ø", call. = FALSE)',
        'mean(x)'
      ].join('\n'),
      'utf8'
    );
    const ok = await runJob(dir, [okScript, 'none']).done;
    assert.equal(ok.code, 0, ok.log + ok.errors);
    assert.match(ok.log, /==> Background job:/);
    assert.match(ok.log, /hilsen æøå 🌊/);
    assert.match(ok.log, /besked fra job/);
    assert.match(ok.log, /\[1\] 3/);
    assert.match(ok.log, /advarsel ø/);

    const badScript = join(dir, 'fail.R');
    const rds = join(dir, 'fail.rds');
    const meta = join(dir, 'fail.tsv');
    await writeFile(badScript, 'cat("before boom\\n")\nstop("fejl æøå")\n', 'utf8');
    const failed = await runJob(dir, [badScript, 'global', rds, meta]).done;
    assert.notEqual(failed.code, 0);
    assert.match(failed.log, /before boom/);
    assert.match(failed.log, /fejl æøå/);
    assert.equal(existsSync(rds), false, 'failed job must not write results RDS');
  });

  test('runs two simultaneous jobs concurrently without blocking each other', async t => {
    const dir = await makeTempDir(t);
    const first = join(dir, 'first.R');
    const second = join(dir, 'second.R');
    await writeFile(first, 'cat("first-start\\n"); Sys.sleep(0.2); cat("first-end\\n")\n', 'utf8');
    await writeFile(second, 'cat("second-start\\n"); Sys.sleep(0.2); cat("second-end\\n")\n', 'utf8');
    const [a, b] = await Promise.all([runJob(dir, [first, 'none']).done, runJob(dir, [second, 'none']).done]);
    assert.equal(a.code, 0, a.log + a.errors);
    assert.equal(b.code, 0, b.log + b.errors);
    assert.match(a.log, /first-start[\s\S]*first-end/);
    assert.match(b.log, /second-start[\s\S]*second-end/);
  });

  test('Stop terminates the running job and child processes it started and preserves the log', async t => {
    const dir = await makeTempDir(t);
    const childScript = join(dir, 'child.R');
    const script = join(dir, 'sleep.R');
    await writeFile(childScript, 'file.create(paste0("running-", Sys.getpid()))\nSys.sleep(30)\n');
    await writeFile(
      script,
      [
        'cat("started-slow-job\\n"); flush.console()',
        'rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript")',
        `system2(rscript, c("--vanilla", shQuote(${JSON.stringify(childScript.replaceAll('\\', '/'))})), wait = FALSE)`,
        'Sys.sleep(30)'
      ].join('\n'),
      'utf8'
    );
    const running = runningProcess(dir, AbortSignal.timeout(10000));
    const {child, done} = runJob(dir, [script, 'none']);
    try {
      const {pid} = await running;
      assert.ok(process.kill(pid, 0));
      const started = performance.now();
      child.stdin.end();
      const {code, log, errors} = await done;
      assert.ok(performance.now() - started < 10000, 'Stop took too long');
      assert.equal(code, 1);
      assert.equal(errors, '');
      assert.match(log, /started-slow-job/);
      assert.throws(() => process.kill(pid, 0), {code: 'ESRCH'});
    } finally {
      if (!child.stdin.writableEnded) child.stdin.end();
      await done;
    }
  });

  test('captures serializable objects via R refhook, skips native handles without forcing promises and ignores env tampering', async t => {
    const dir = await makeTempDir(t);
    const script = join(dir, 'compute.R');
    const rds = join(dir, 'results.rds');
    const meta = join(dir, 'meta.json');
    const tamperTarget = join(dir, 'tampered.rds');
    await writeFile(
      script,
      [
        'værdi <- 42L',
        'df <- data.frame(a = c(1, 2), b = c("ø", "å"), stringsAsFactors = FALSE)',
        'model <- lm(mpg ~ wt, data = mtcars)',
        'ns <- asNamespace("stats")',
        'fn <- function(z) z + værdi',
        'from_global <<- 7L',
        'delayedAssign("lazy_global", stop("PROMISE_FORCED"), assign.env = .GlobalEnv)',
        'makeActiveBinding("active_global", function() stop("ACTIVE_FORCED"), .GlobalEnv)',
        'missing_sym <- formals(mean)$x',
        'delayedAssign("lazy_val", { cat("PROMISE_FORCED\\n"); 100L })',
        'con <- textConnection("ephemeral")',
        'ptr <- methods::new("externalptr")',
        'nested_ptr <- list(ok = 1, bad = ptr)',
        'closure_ptr <- local({ p <- methods::new("externalptr"); function() p })',
        'attr_ptr <- structure(1:3, handle = methods::new("externalptr"))',
        'methods::setClass("PtrBox", slots = c(p = "ANY"))',
        's4_ptr <- methods::new("PtrBox", p = methods::new("externalptr"))',
        'makeActiveBinding("act", function() 99L, environment())',
        // Attempting to hijack or unset R4VS_JOB_* after launch must have no effect (B4).
        `Sys.setenv(R4VS_JOB_RESULTS = ${JSON.stringify(tamperTarget.replaceAll('\\', '/'))})`,
        'Sys.unsetenv("R4VS_JOB_META")'
      ].join('\n'),
      'utf8'
    );
    const res = await runJob(dir, [script, 'global', rds, meta]).done;
    assert.equal(res.code, 0, res.log + res.errors);
    assert.equal(existsSync(tamperTarget), false, 'script must not redirect R4VS_JOB_RESULTS');
    assert.equal(existsSync(rds), true);
    assert.doesNotMatch(res.log, /PROMISE_FORCED/, 'result capture must not force delayedAssign promises');
    const parsed = parseJobMeta(await readFile(meta, 'utf8'));
    assert.deepEqual(parsed.saved.sort(), ['df', 'fn', 'from_global', 'missing_sym', 'model', 'ns', 'værdi']);
    const skippedMap = new Map(parsed.skipped.map(s => [s.name, s.reason]));
    assert.equal(skippedMap.get('con'), 'connection');
    assert.equal(skippedMap.get('ptr'), 'externalptr');
    assert.equal(skippedMap.get('nested_ptr'), 'externalptr');
    assert.equal(skippedMap.get('closure_ptr'), 'externalptr');
    assert.equal(skippedMap.get('attr_ptr'), 'externalptr');
    assert.equal(skippedMap.get('s4_ptr'), 'externalptr');
    assert.equal(skippedMap.get('act'), 'active binding');
    assert.equal(skippedMap.get('active_global'), 'active binding');
    assert.equal(skippedMap.get('lazy_global'), 'promise');
    assert.equal(skippedMap.get('lazy_val'), 'promise');

    // Verify buildImportCall loads the exact captured objects into .GlobalEnv and into a named environment.
    const globalCall = buildImportCall(rds, 'global');
    const globalOut = execFileSync(
      'Rscript',
      [
        '--vanilla',
        '-e',
        `${globalCall}; cat(værdi, from_global, fn(8L), nrow(df), round(coef(model)[1], 2), sep = "|")`
      ],
      {encoding: 'utf8'}
    );
    assert.equal(globalOut.trim(), '42|7|50|2|37.29');

    const envName = defaultResultsName(script);
    assert.equal(envName, 'compute_results');
    const envCall = buildImportCall(rds, 'env', envName);
    const envOut = execFileSync(
      'Rscript',
      [
        '--vanilla',
        '-e',
        `${envCall}; cat(is.environment(compute_results), compute_results$værdi, compute_results$fn(1L), sep = "|")`
      ],
      {encoding: 'utf8'}
    );
    assert.equal(envOut.trim(), 'TRUE|42|43');
  });

  test('rejects invalid job arguments and missing scripts before creating temp work', async t => {
    const dir = await makeTempDir(t);
    const badMode = await runJob(dir, ['script.R', 'invalid']).done;
    assert.equal(badMode.code, 1);
    assert.match(badMode.errors, /Unknown job results mode/);

    const missing = await runJob(dir, [join(dir, 'does-not-exist.R'), 'none']).done;
    assert.equal(missing.code, 1);
    assert.match(missing.errors, /Background job script not found/);
  });
});
