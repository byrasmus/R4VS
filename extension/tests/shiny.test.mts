import test, {type TestContext} from 'node:test';
import {binary, out} from '../../runtime/tests/processes.mts';
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {join} from 'node:path';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {pathToFileURL} from 'node:url';

const {hostPath, isPlumberScript}: typeof import('../src/runtime.ts') = await import(
  pathToFileURL(join(out, 'runtime.js')).href
);

const routes = execFileSync('Rscript', ['--vanilla', '-'], {
  encoding: 'utf8',
  input: `if (requireNamespace("plumber", quietly = TRUE)) {
      tags <- c(paste0("#* @", tolower(plumber:::verbs), " /echo"), "#' @use /health")
      for (tag in tags) {
        stopifnot(length(plumber:::plumbBlock(1L, tag)$paths) > 0L)
        writeLines(tag)
      }
    }`
}).trim();
const plumberCheck = {timeout: 30000, skip: routes ? false : 'Plumber is not installed.'};

async function plumber(t: TestContext, setup: string) {
  const cwd = await mkdtemp(join(tmpdir(), 'r4vs-api-'));
  const file = join(cwd, 'api.R');
  t.after(() => rm(cwd, {force: true, recursive: true}));
  const source = `${setup}
#* @get /echo
function(msg = "ok") list(msg = msg)
`;
  assert.ok(isPlumberScript(file, source));
  await writeFile(file, source);
  const child = spawn(binary, ['--plumber', hostPath(file)], {cwd});
  const exited = once(child, 'close');
  t.signal.addEventListener('abort', () => child.stdin.end());
  child.stderr.resume();
  const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
  return {child, lines, exited};
}

test('Plumber publishes its configured docs only once the API is serving', plumberCheck, async t => {
  for (const tag of routes.split(/\r?\n/)) assert.ok(isPlumberScript('api.R', tag), tag);
  assert.ok(!isPlumberScript('api.R', "#' @param x A number\nfunction(x) x"));
  const {child, lines, exited} = await plumber(t, 'options(plumber.apiPath = "/custom")');
  try {
    const docs = new URL((await lines.next()).value);
    assert.equal(docs.hostname, '127.0.0.1');
    assert.ok(docs.pathname.startsWith('/custom/'));
    const response = await fetch(new URL('/echo?msg=hej', docs), {signal: t.signal});
    assert.deepEqual(await response.json(), {msg: ['hej']});
    const page = await fetch(docs, {signal: t.signal});
    assert.equal(page.status, 200);
    assert.match(await page.text(), /swagger/i);
  } finally {
    child.stdin.end();
    assert.equal((await exited)[0], 0);
  }
});

for (const [reason, setup, expected] of [
  ['disabled docs', '#* @plumber\nfunction(pr) plumber::pr_set_docs(pr, FALSE)', 'no-docs'],
  ['external docs', 'options(plumber.apiURL = "https://example.invalid")', 'no-docs'],
  [
    'bind failure',
    `port <- httpuv::randomPort()
    busy <- httpuv::startServer("127.0.0.1", port, list(call = function(req) NULL))
    options(plumber.port = port)`,
    undefined
  ]
] as const) {
  test(`Plumber never announces a browser URL on ${reason}`, plumberCheck, async t => {
    const {child, lines, exited} = await plumber(t, setup);
    try {
      assert.equal((await lines.next()).value, expected);
      assert.equal((await exited)[0], 1);
    } finally {
      child.stdin.end();
      await exited;
    }
  });
}

test.suite('Shiny apps', {concurrency: 4}, () => {
  test('isolated Shiny opens the selected app and closes its loopback listener on Stop', {timeout: 30000}, async t => {
    const child = spawn(binary, ['--shiny'], {
      cwd: join(import.meta.dirname, '../../fixtures'),
      stdio: ['pipe', 'pipe', 'inherit']
    });
    t.signal.addEventListener('abort', () => child.stdin.end());
    const exited = once(child, 'close');
    let url;
    try {
      const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
      const {value} = await lines.next();
      assert.match(value, /^[1-9]\d*$/);
      url = 'http://127.0.0.1:' + value;
      const response = await fetch(url);
      assert.equal(response.status, 200);
      assert.match(await response.text(), /Shiny session check/);
    } finally {
      child.stdin.end();
      assert.equal((await exited)[0], 0);
    }
    await assert.rejects(fetch(url, {signal: AbortSignal.timeout(3000)}), (e: any) => e.cause?.code === 'ECONNREFUSED');
  });

  test('app output cannot impersonate the launch callback after a startup error', {timeout: 15000}, async t => {
    const cwd = await mkdtemp(join(tmpdir(), 'r4vs-app-'));
    try {
      await writeFile(join(cwd, 'app.R'), 'cat("Listening on http://127.0.0.1:1234\\n")\nstop("broken app")');
      const child = spawn(binary, ['--shiny'], {cwd});
      t.signal.addEventListener('abort', () => child.stdin.end());
      let output = '';
      child.stdout.on('data', data => {
        output += data;
      });
      child.stderr.resume();
      assert.equal((await once(child, 'close'))[0], 1);
      assert.equal(output, '');
    } finally {
      await rm(cwd, {force: true, recursive: true});
    }
  });

  test('Stop cancels a blocked startup before any browser port is published', {timeout: 15000}, async t => {
    const cwd = await mkdtemp(join(tmpdir(), 'r4vs-app-'));
    try {
      await writeFile(join(cwd, 'app.R'), 'message("waiting for stop")\nrepeat Sys.sleep(60)');
      const child = spawn(binary, ['--shiny'], {cwd});
      t.signal.addEventListener('abort', () => child.stdin.end());
      const exited = once(child, 'close');
      let output = '';
      child.stdout.on('data', data => {
        output += data;
      });
      const errors = createInterface({input: child.stderr});
      for await (const line of errors) {
        if (line === 'waiting for stop') {
          child.stdin.end();
          break;
        }
      }
      assert.equal((await exited)[0], 0);
      assert.equal(output, '');
    } finally {
      await rm(cwd, {force: true, recursive: true});
    }
  });

  test('unexpected Shiny exit after startup returns non-zero', {timeout: 30000}, async t => {
    const cwd = await mkdtemp(join(tmpdir(), 'r4vs-app-'));
    try {
      await writeFile(
        join(cwd, 'app.R'),
        'shiny::shinyApp(function(req) { later::later(shiny::stopApp, 0.05); shiny::fluidPage("ok") }, function(input, output, session) {})'
      );
      const child = spawn(binary, ['--shiny'], {cwd, stdio: ['pipe', 'pipe', 'pipe']});
      t.signal.addEventListener('abort', () => child.stdin.end());
      child.stderr.resume();
      const exited = once(child, 'close');
      const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
      const {value} = await lines.next();
      assert.match(value, /^[1-9]\d*$/);
      // Connecting triggers the ui callback which schedules stopApp() while stdin stays open.
      await fetch('http://127.0.0.1:' + value).catch(() => {});
      const [code] = await exited;
      assert.equal(code, 1);
    } finally {
      await rm(cwd, {force: true, recursive: true});
    }
  });
});
