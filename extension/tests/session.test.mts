import test, {type TestContext} from 'node:test';
import assert from 'node:assert/strict';
import {spawn, execFileSync} from 'node:child_process';
import path from 'node:path';
import {Readable} from 'node:stream';
import {pathToFileURL} from 'node:url';
const build = process.env.R4VS_TEST_OUT || path.join(import.meta.dirname, '../out');
import {once} from 'node:events';
import {existsSync, watch} from 'node:fs';
import fs from 'node:fs/promises';
import {tmpdir, availableParallelism} from 'node:os';
import {inflateSync} from 'node:zlib';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;
const {parseReply, readReplies}: typeof import('../src/reply.ts') = await import(
  pathToFileURL(path.join(build, 'reply.js')).href
);

const binary = path.join(build, process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');

async function start(t: TestContext, env = process.env, executable = binary) {
  const child = spawn(executable, [], {env, stdio: ['pipe', 'pipe', 'inherit']});
  const exited = once(child, 'close');
  t.after(async () => {
    child.stdin.end();
    await exited;
  });
  const replies = readReplies(child.stdout);
  async function read() {
    const {value: reply}: {value: Json} = await replies.next();
    assert.ok(reply, 'Runtime closed unexpectedly. Check R on PATH and jsonlite.');
    if (reply.tableText) reply.result.table = JSON.parse(reply.tableText);
    return reply;
  }
  const {session, ready, v} = await read();
  assert.equal(v, 2);
  assert.ok(ready.pid > 0);
  let id = 0;
  function send(command: unknown, origin = 'user', target = session, requestId = ++id, pane?: unknown) {
    child.stdin.write(JSON.stringify({v, session: target, command, id: requestId, origin, pane}) + '\n');
    return requestId;
  }
  return {send, read, session, ready, pid: ready.pid, interrupt: ready.interrupt, stdout: child.stdout, exited};
}

// Each case owns its R processes. Leave cores for Shiny, Chromium and the user's editor.
const concurrency = Math.min(4, Math.ceil(availableParallelism() / 2));
test.suite('R sessions', {concurrency}, () => {
  if (process.env.R4VS_INSTALLED)
    test('installed preview starts with base R and keeps its helper private', async t => {
      const out = path.join(process.env.R4VS_INSTALLED!, 'out');
      const r = await start(
        t,
        {...process.env, R_LIBS: 'NULL', R_LIBS_USER: 'NULL', R_LIBS_SITE: 'NULL'},
        path.join(out, path.basename(binary))
      );
      r.send(`lib <- dirname(getNamespaceInfo("jsonlite", "path"))
    stopifnot(!lib %in% .libPaths(), !"package:jsonlite" %in% search())
    cat(normalizePath(lib))
    View(data.frame(x = 1:4))`);
      const first = await r.read();
      assert.equal(first.result.error, null);
      assert.equal(path.resolve(first.output), path.resolve(out, 'r-library'));
      r.send({table: {row: 0, col: 0, down: false, search: '', filters: [], full: true}}, 'agent');
      assert.deepEqual((await r.read()).result.table.columns[0].cells, ['1', '2', '3', '4']);
      r.send('cat(mean(1:4), Sys.getpid())');
      assert.equal((await r.read()).output, '2.5 ' + r.pid);
    });

  test('a lost Console reply pipe still cleans up the R session', {timeout: 10000}, async t => {
    const r = await start(t);
    r.send('cat(tempdir())');
    const tmp = (await r.read()).output;
    assert.ok(existsSync(tmp));
    const closed = once(r.stdout, 'close');
    r.stdout.destroy();
    await closed;
    r.send({owner: 1, console: 'sum('});
    assert.equal((await r.exited)[0], 1, 'fallible write must exit without panic');
    if (!tmp.includes(' ')) assert.equal(existsSync(tmp), false, 'R scratch storage removed');
  });

  test('rejects mismatched protocol versions and ambiguous Console acknowledgements', () => {
    const frame = {v: 2, session: 'a'.repeat(32), id: 1, continuation: false};
    const prompt = {...frame, continuation: undefined, owner: 3, prompt: 1, kind: 'input', question: ''};
    assert.equal(parseReply(JSON.stringify(prompt)).prompt, 1);
    const scope = {frame: 1, frames: [{name: 'g', line: null}], objects: [{name: 'x', kind: 'double', sample: '41'}]};
    const paused = {...prompt, kind: 'debug', segment: '', scope};
    assert.deepEqual(parseReply(JSON.stringify(paused)).scope, scope);
    for (const change of [{frame: 2}, {frames: []}, {objects: [{...scope.objects[0], value: 'private'}]}])
      assert.throws(() => parseReply(JSON.stringify({...paused, scope: {...scope, ...change}})), /Invalid/);
    for (const change of [
      {owner: 0},
      {prompt: -1},
      {kind: 'output'},
      {kind: 'debug'},
      {segment: 'private'},
      {scope},
      {question: null},
      {running: true},
      {prompt: undefined, accepted: true},
      {prompt: undefined, running: true}
    ])
      assert.throws(() => parseReply(JSON.stringify({...prompt, ...change})), /Invalid/);
    for (const change of [{v: 1}, {session: ''}, {id: 0}, {continuation: 0}, {cancelled: true}, {rejected: 'stale'}])
      assert.throws(() => parseReply(JSON.stringify({...frame, ...change})), /Invalid/);
    for (const result of [true, [], {count: -1, error: null}, {count: 0, error: 42}])
      assert.throws(
        () => parseReply(JSON.stringify({...frame, continuation: undefined, output: '', origin: 'user', result})),
        /Invalid R snapshot/
      );
  });

  test('full reads count original bytes across Unicode splits and reject incomplete or malformed bodies', async () => {
    const identity = {v: 2, session: 'a'.repeat(32), id: 1};
    const text = '{"x":"ø🌊"}';
    const headerFor = (body: string) =>
      JSON.stringify({
        ...identity,
        origin: 'agent',
        output: '',
        result: {count: 0, error: null},
        tableBytes: Buffer.byteLength(body)
      });
    const header = headerFor(text);
    const prefix = Buffer.from(header + '\x1e');
    const wire = Buffer.from(header + '\x1e' + text + '\n');
    for (const step of [1, 7, wire.length]) {
      const chunks = [];
      for (let i = 0; i < wire.length; i += step) chunks.push(wire.subarray(i, i + step));
      const replies = readReplies(Readable.from([...chunks, wire, wire.subarray(0, -1)]));
      assert.equal((await replies.next()).value.tableText, text);
      assert.equal((await replies.next()).value.tableText, text);
      assert.ok((await replies.next()).done);
    }
    for (const body of ['{}', text.slice(0, -1) + ' ', '[' + text.slice(1)]) {
      await assert.rejects(readReplies(Readable.from([prefix, Buffer.from(body + '\n')])).next(), /Invalid full table/);
    }
    // The first conversion ends inside the four-byte character. The next input
    // crosses another full buffer and must flush exactly the remaining bytes.
    const large = '{"x":"' + 'a'.repeat(1024 * 1024 - 7) + '🌊' + 'ø'.repeat(600000) + '"}';
    const stream = readReplies(Readable.from([Buffer.from(headerFor(large) + '\x1e'), Buffer.from(large + '\n')]));
    assert.equal((await stream.next()).value.tableText, large);
    const invalid = Buffer.from(wire);
    invalid[prefix.length + 6] = 0xff;
    await assert.rejects(readReplies(Readable.from([invalid])).next(), TypeError);
    assert.throws(() => parseReply(header), /Invalid full table/);
    assert.throws(() => parseReply(JSON.stringify({...identity, tableText: '{}'})), /Unexpected table/);
  });

  test('image frames survive any split and never emit an unfinished frame', async () => {
    const identity = {v: 2, session: 'a'.repeat(32), id: 1, origin: 'user', output: ''};
    const png = Buffer.from('\x89PNG\r\n\x1a\n\n\n{"v":2}\n', 'latin1');
    const header = JSON.stringify({
      ...identity,
      result: {count: 0, error: null, render: {width: 2, height: 1}},
      imageBytes: png.length
    });
    const next = JSON.stringify({...identity, id: 2, result: {count: 0, error: null}});
    const wire = Buffer.concat([
      Buffer.from(header + '\n'),
      png,
      Buffer.from(next + '\n' + header + '\n'),
      png.subarray(0, 3)
    ]);
    for (const step of [1, 7, wire.length]) {
      const chunks = [];
      for (let i = 0; i < wire.length; i += step) chunks.push(wire.subarray(i, i + step));
      const got = [];
      for await (const reply of readReplies(Readable.from(chunks))) got.push(reply);
      assert.deepEqual(
        got.map(reply => reply.id),
        [1, 2]
      );
      assert.deepEqual(Buffer.from(got[0]!.image!), png);
      assert.equal(got[0]!.image!.constructor, Uint8Array, 'a Buffer would reach the webview as JSON');
    }
    assert.throws(
      () => parseReply(JSON.stringify({...identity, result: {count: 0, error: null, render: {width: 2, height: 1}}})),
      /Missing image frame/
    );
    assert.throws(
      () =>
        parseReply(
          JSON.stringify({...identity, result: {count: 0, error: 'x', render: {width: 2, height: 1}}, imageBytes: 3})
        ),
      /Invalid image frame/
    );
  });

  test('malformed commands cannot execute a prefix or terminate the session', async t => {
    const r = await start(t);
    for (const invalid of [
      ['foo', null],
      'bad <- TRUE\u0000x',
      {owner: 1, console: 'bad <- TRUE\ud800'},
      {owner: 1, console: 42},
      {owner: 1, console: 'bad <- TRUE', wait: true},
      'bad <- TRUE\udc00',
      {console: 'bad <- TRUE'},
      {owner: 0, console: 'bad <- TRUE'}
    ]) {
      r.send(invalid);
      assert.ok((await r.read()).rejected);
    }
    r.send('cat(Sys.getpid(), exists("bad", .GlobalEnv, inherits=FALSE))');
    assert.equal((await r.read()).output, r.pid + ' FALSE');
  });

  test('function metadata preserves a quoted comma and never evaluates defaults', async t => {
    const r = await start(t);
    r.send('f <- function(x, `a, b` = stop("never"), ...) NULL');
    const result = (await r.read()).result;
    assert.equal(result.objects.find((o: Json) => o.name === 'f').preview, '(x, `a, b`, ...)');
  });

  test('R reports its working directory at start and after every reply to code', async t => {
    // Windows forbids quotes and backslashes in names, which R must still read elsewhere.
    const name = process.platform === 'win32' ? "r4vs-wd it's æøå 🌊 " : 'r4vs-wd it\'s "q" \\ æøå 🌊 ';
    const r = await start(t);
    // Registered after start, so R has left the folder before it is removed.
    const dir = await fs.realpath(await fs.mkdtemp(path.join(tmpdir(), name)));
    t.after(() => fs.rm(dir, {recursive: true, force: true, maxRetries: 10}));
    assert.equal(typeof r.ready.wd, 'string');
    assert.equal(typeof r.ready.home, 'string');
    // The Console bar sends the folder as a JSON string, which R reads as the same text.
    const target = process.platform === 'win32' ? dir.replaceAll('\\', '/') : dir;
    r.send(`setwd(${JSON.stringify(target)})`);
    const moved = await r.read();
    assert.equal(moved.result.error, null);
    assert.equal(path.resolve(moved.result.wd), dir);
    // An error reply still says where R is.
    r.send('stop("kept")');
    const failed = await r.read();
    assert.match(failed.result.error, /kept/);
    assert.equal(path.resolve(failed.result.wd), dir);
  });

  test('a list reports its length so Environment shows List of n', async t => {
    const r = await start(t);
    r.send('l <- list(a = 1, b = "x", 3)');
    const list = (await r.read()).result.objects.find((o: Json) => o.name === 'l');
    assert.deepEqual([list.kind, list.length, list.preview], ['list', 3, 'a, b, ']);
  });

  test('full reads refuse changing bindings before invoking them', async t => {
    const r = await start(t);
    r.send(
      'reads <- 0L; makeActiveBinding("dynamic", function() {reads <<- reads + 1L; data.frame(id=reads)}, .GlobalEnv); View(dynamic)'
    );
    const before = (await r.read()).result.table.columns[0].cells[0];
    r.send({table: {row: 0, col: 0, down: false, search: '', filters: [], full: true}}, 'agent');
    const denied = (await r.read()).result;
    assert.match(denied.error, /active binding/);
    assert.ok(!denied.table);
    r.send('cat(reads)');
    assert.equal((await r.read()).output, before);
  });

  test('View opens a data frame from an attached package', async t => {
    const r = await start(t);
    r.send('View(mtcars)');
    const opened = (await r.read()).result;
    assert.equal(opened.error, null);
    assert.equal(opened.table.title, 'mtcars');
    assert.equal(opened.table.total, 32);
    r.send({table: {row: 0, col: 0, down: false, search: '', filters: [], full: true}}, 'agent');
    const full = (await r.read()).result.table;
    assert.equal(full.columns[0].cells.length, 32);
    assert.equal(full.names[31], 'Volvo 142E');
  });

  test('a full table read keeps every double exactly while the grid shows 15 digits', async t => {
    const r = await start(t);
    r.send(`View(data.frame(r = c(0.1 + 0.2, 1/3, 1e-300),
      z = complex(real = c(0.1 + 0.2, Inf, NA), imaginary = c(-1/3, 2, 0)),
      tricky = c(8128/1000003*1000, -0, .Machine$double.xmin * .Machine$double.eps),
      missing = c(NA_real_, NaN, -Inf)))`);
    const grid = ['0.3', '0.333333333333333', '1e-300'];
    assert.deepEqual((await r.read()).result.table.columns[0].cells, grid);
    const window = {row: 0, col: 0, down: false, search: '', filters: []};
    r.send({table: {...window, full: true}}, 'agent');
    const full = (await r.read()).result.table.columns;
    assert.deepEqual(full[0].cells, ['0.30000000000000004', '0.3333333333333333', '1e-300']);
    assert.deepEqual(full[1].cells, ['0.30000000000000004-0.3333333333333333i', 'Inf+2i', null]);
    assert.deepEqual(full[2].cells.map(Number), [(8128 / 1000003) * 1000, -0, Number.MIN_VALUE]);
    assert.deepEqual(full[3].cells, [null, 'NaN', '-Inf']);
    r.send({table: window});
    assert.deepEqual(
      (await r.read()).result.table.columns[0].cells,
      grid,
      'the grid keeps 15 digits after a full read'
    );
    const table = viewer(r);
    const sorted = {sort: 0, filters: [{col: 0, name: 'r', min: 0.1}], down: true};
    assert.deepEqual((await table({...sorted, full: true})).table.columns[1].cells, [
      full[1].cells[1],
      full[1].cells[0]
    ]);
    assert.deepEqual((await table(sorted)).table.columns[0].cells, [grid[1], grid[0]]);
  });

  test('full reads reuse the displayed conversion until execution invalidates it', async t => {
    const r = await start(t);
    r.send(`calls <- 0L
    as.data.frame.changing <- function(x, ...) {
      calls <<- calls + 1L
      data.frame(id=c(calls,0L))
    }
    registerS3method("as.data.frame", "changing", as.data.frame.changing, envir=asNamespace("base"))
    d <- structure(data.frame(id=0L),class=c("changing","data.frame"))
    View(d)`);
    assert.deepEqual((await r.read()).result.table.columns[0].cells, ['1', '0']);
    const table = {row: 0, col: 0, down: false, sort: 0, search: '', filters: []};
    r.send({table});
    assert.deepEqual((await r.read()).result.table.columns[0].cells, ['0', '1']);
    r.send({table: {...table, full: true}}, 'agent');
    assert.deepEqual((await r.read()).result.table.columns[0].cells, ['0', '1']);
    r.send('invisible(NULL)');
    await r.read();
    r.send({table: {...table, full: true}}, 'agent');
    assert.match((await r.read()).result.error, /Refresh/);
    r.send({table});
    assert.deepEqual((await r.read()).result.table.columns[0].cells, ['0', '2']);
  });

  test('user → agent → user retains the same live model and R PID', {timeout: 10000}, async t => {
    const r = await start(t);
    r.send('df <- data.frame(x=1:4, y=c(3,5,4,8))\ncat(Sys.getpid())');
    const first = await r.read();
    assert.equal(first.output, String(r.pid));
    assert.equal(first.result.objects[0].name, 'df');
    if (first.result.objects[0].kind === 'data.frame') {
      assert.equal(first.result.objects[0].rows, 4);
      assert.equal(first.result.objects[0].cols, 2);
      assert.equal(first.result.objects[0].preview, 'x, y');
    }
    r.send('model <- lm(y~x, df); results <- summary(model); plot(df); cat(Sys.getpid())', 'agent');
    const fit = await r.read();
    assert.equal(fit.result.error, null);
    assert.ok(Number.isSafeInteger(fit.result.cpuMs) && fit.result.cpuMs >= 0);
    assert.equal(fit.origin, 'agent');
    assert.deepEqual(fit.result.objects.map((x: Json) => x.name).sort(), ['df', 'model', 'results']);
    assert.equal(fit.result.plot, 'p1');
    const png = Buffer.from(fit.image);
    assert.equal(png.toString('ascii', 1, 4), 'PNG');
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [672, 504]);
    assert.equal(fit.output, String(r.pid));
    r.send('confint(model); df$y[1] <- 42');
    const reuse = await r.read();
    assert.match(reuse.output, /Intercept/);
    assert.equal(reuse.result.objects, undefined);
    r.send('cat(df$y[1], Sys.getpid())', 'agent');
    assert.equal((await r.read()).output, '42 ' + r.pid);
  });

  test('an interrupt stops only the running request it names and R stays usable', {timeout: 60000}, async t => {
    const r = await start(t);
    assert.equal(r.interrupt, '', 'the viewer library opened its interrupt channel');
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-interrupt-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));
    // Let R signal entry into the evaluated code even on a loaded host.
    async function running(name: string, code: (signal: string) => string, origin = 'user') {
      const watcher = watch(dir);
      try {
        const started = once(watcher, 'change', {signal: AbortSignal.timeout(15000)});
        const marker = JSON.stringify(path.join(dir, name));
        const id = r.send(code(`invisible(file.create(${marker}))`), origin);
        await started;
        assert.ok(existsSync(path.join(dir, name)));
        return id;
      } finally {
        watcher.close();
      }
    }
    const interrupted = async (id: number, origin = 'user', expected = /^Interrupted$/) => {
      const started = performance.now();
      r.send({interrupt: id}, origin);
      assert.equal((await r.read()).interrupting, id);
      const reply = await r.read();
      assert.equal(reply.id, id);
      assert.match(reply.result.error, expected);
      return performance.now() - started;
    };
    r.send({interrupt: 1});
    assert.equal((await r.read()).rejected, 'Nothing is running');

    // Stop can reach the private channel while R still reads the command.
    const large = r.send('#' + 'x'.repeat(1_000_000) + '\nSys.sleep(5); missed <- TRUE', 'agent');
    await interrupted(
      large,
      'agent',
      /^Interrupted(?:\. Code may have changed objects\. Inspect before rerunning\.)?$/
    );
    r.send('cat(exists("missed"), Sys.getpid())');
    assert.equal((await r.read()).output, 'FALSE ' + r.pid);

    let loop = await running(
      'loop',
      (signal: string) => `step <- 0; repeat {step <- step + 1; if (step == 1) ${signal}}`
    );
    t.diagnostic('R loop interrupt: ' + (await interrupted(loop)).toFixed(1) + ' ms');
    r.send('cat(step > 0, Sys.getpid())');
    assert.equal((await r.read()).output, 'TRUE ' + r.pid, 'the loop ran and the same R answers');

    const sleep = await running('sleep', (signal: string) => `${signal}; Sys.sleep(30); slept <- TRUE`);
    r.send({interrupt: sleep}, 'agent');
    assert.equal((await r.read()).rejected, 'Copilot can only interrupt its own request');
    r.send({interrupt: loop});
    assert.equal((await r.read()).rejected, 'That request is no longer running');
    assert.ok((await interrupted(sleep)) < 5000, 'Sys.sleep stops promptly');
    r.send('cat(exists("slept"))', 'agent');
    assert.equal((await r.read()).output, 'FALSE');

    loop = await running('agent', (signal: string) => `${signal}; repeat {}`, 'agent');
    await interrupted(loop, 'agent');

    // An interrupt that reaches R after its request finished must not touch the next one.
    for (let delay = 0; delay < 40; delay += 2) {
      const quick = r.send('Sys.sleep(0.02); invisible(1)');
      await new Promise(resolve => setTimeout(resolve, delay));
      const stop = r.send({interrupt: quick});
      let result;
      let answer;
      while (!result || !answer) {
        const reply = await r.read();
        if (reply.id === quick) result = reply;
        else if (reply.id === stop) answer = reply;
        else assert.fail(JSON.stringify(reply));
      }
      assert.ok([null, 'Interrupted'].includes(result.result.error), result.result.error);
      r.send('cat("next")');
      const next = await r.read();
      assert.equal(next.result.error, null, 'delay ' + delay);
      assert.equal(next.output, 'next');
    }
  });

  test('SQLite stops inside a statement and keeps the selected connection', {timeout: 30000}, async t => {
    const r = await start(t);
    r.send('cat(requireNamespace("RSQLite", quietly = TRUE))');
    if ((await r.read()).output !== 'TRUE') return t.skip('Requires RSQLite');
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-sqlite-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));
    const file = JSON.stringify(path.join(dir, 'test.sqlite'));
    r.send(`library(RSQLite)
      enable <- function(con) dbGetQuery(con, "SELECT load_extension(?, 'sqlite3_r4vs_init')",
        params = list(getLoadedDLLs()[["r4vsview"]][["path"]]))
      locked <- dbConnect(SQLite(), ":memory:", loadable.extensions = FALSE)
      stopifnot(inherits(try(enable(locked), silent = TRUE), "try-error"))
      dbDisconnect(locked)
      con <- dbConnect(SQLite(), ${file})
      dbExecute(con, "CREATE TABLE sums(n INTEGER)")
      dbExecute(con, "CREATE TEMP TABLE sentinel AS SELECT 42 AS x")`);
    assert.equal((await r.read()).result.error, null);
    try {
      async function cancelAt(marker: string, command: string) {
        const watcher = fs.watch(dir, {signal: AbortSignal.timeout(15000)});
        const started = (async () => {
          for await (const event of watcher) if (event.filename === marker) return;
        })();
        const id = r.send(command, 'agent');
        await started;
        const start = performance.now();
        r.send({interrupt: id}, 'agent');
        assert.equal((await r.read()).interrupting, id);
        const reply = await r.read();
        assert.equal(reply.id, id);
        t.diagnostic('SQLite Stop after ' + marker + ' in ' + (performance.now() - start).toFixed(2) + ' ms');
        return reply;
      }
      // Busy handling works before any SQLite extension is loaded.
      const locked = await cancelAt(
        'locked',
        `source(${JSON.stringify(path.resolve(import.meta.dirname, '../../fixtures/sqlite-lock.R'))}, local = TRUE)$value(con)`
      );
      assert.equal(locked.output, 'lock interrupted');
      assert.match(locked.result.error, /database is locked/);
      r.send(`dbBegin(con)
        invisible(dbExecute(con, "INSERT INTO sums VALUES (23)"))
        cat(Sys.getpid(), dbGetQuery(con, "SELECT x FROM sentinel")$x, dbGetQuery(con, "SELECT n FROM sums")$n)
        dbRollback(con)`);
      assert.equal((await r.read()).output, r.pid + ' 42 23');
      r.send('enable(con)');
      assert.equal((await r.read()).result.error, null);
      // The rollback journal proves the first insert reached the SQLite VM.
      const reply = await cancelAt(
        'test.sqlite-journal',
        `dbExecute(con, "INSERT INTO sums SELECT 0 UNION ALL
        SELECT (WITH RECURSIVE seq(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000000)
        SELECT SUM(x) FROM seq)")`
      );
      assert.match(reply.result.error, /interrupted/i);
      // Cross the polling interval again to detect a sticky cancellation.
      r.send(`cat(Sys.getpid(), unlist(dbGetQuery(con, "WITH RECURSIVE seq(x) AS
        (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000)
        SELECT x, (SELECT SUM(x) FROM seq), (SELECT count(*) FROM sums) FROM sentinel")))`);
      assert.equal((await r.read()).output, r.pid + ' 42 50005000 0');
    } finally {
      r.send('dbDisconnect(con)');
      await r.read();
    }
  });

  test('first plots use the current pane for agent and Console submissions', async t => {
    const r = await start(t);
    const pane = {width: 450, height: 390, scale: 1.25, colors: [0x202020, 0xeeeeee]};
    r.send('stop("must not run")', 'agent', r.session, undefined, {...pane, width: 0});
    assert.match((await r.read()).rejected, /plot pane/);
    r.send('plot(1)', 'agent', r.session, undefined, pane);
    const first = await r.read();
    assert.equal(first.result.plot, 'p1');
    assert.deepEqual(first.result.render, pane);
    r.send('plot(2)', 'user', r.session, undefined, {...pane, width: 10, height: 10});
    assert.ok((await r.read()).result.error);
    r.send('cat(Sys.getpid()); plot(2)');
    const recovered = await r.read();
    assert.equal(recovered.output, String(r.pid));
    assert.deepEqual(recovered.result.render, pane);
    const resized = {...pane, width: 520};
    r.send({owner: 1, console: 'plot(2)'}, 'user', r.session, undefined, resized);
    assert.equal((await r.read()).continuation, false);
    const second = await r.read();
    assert.equal(second.result.plot, 'p3');
    assert.deepEqual(second.result.render, resized);
    assert.equal(Buffer.from(second.image).readUInt32BE(16), resized.width);
  });

  test('plots stay in R memory and redraw or export at any size without files', async t => {
    const r = await start(t);
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-export-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));
    r.send('hist(rnorm(50), main = "Ærø")');
    const drawn = await r.read();
    assert.equal(drawn.result.plot, 'p1');
    assert.deepEqual(drawn.result.render, {width: 672, height: 504, scale: 1, colors: null});
    r.send('pdf(NULL); mine <- dev.cur()');
    assert.equal((await r.read()).result.plot, null, "the user's own device gets no Plots entry");
    const size = (png: Buffer) => [png.readUInt32BE(16), png.readUInt32BE(20)];
    r.send({render: {plot: 'p1', width: 1300, height: 700, scale: 2, pane: true}});
    const pane = await r.read();
    assert.deepEqual(size(Buffer.from(pane.image)), [1300, 700]);
    r.send({render: {plot: 'p1', width: 4000, height: 3000, scale: 1, pane: false}});
    assert.deepEqual(size(Buffer.from((await r.read()).image)), [4000, 3000]);
    r.send('cat(identical(dev.cur(), mine)); invisible(dev.off()); plot(2:1)');
    const next = await r.read();
    assert.equal(next.output, 'TRUE', "a render leaves the user's device selected");
    assert.deepEqual(
      next.result.render,
      {width: 1300, height: 700, scale: 2, colors: null},
      'only a pane render sets the next plot size'
    );
    const file = path.join(dir, 'plot æ.png');
    r.send({export: {plot: 'p1', format: 'png', width: 1200, height: 800, scale: 1, path: file}}, 'agent');
    const exported = await r.read();
    assert.equal(exported.result.exported.bytes, (await fs.stat(file)).size);
    assert.deepEqual(size(await fs.readFile(file)), [1200, 800]);
    r.send({export: {plot: 'p1', format: 'svg', width: 1200, height: 800, scale: 1, path: path.join(dir, 'p.svg')}});
    assert.ifError((await r.read()).result.error);
    assert.match(await fs.readFile(path.join(dir, 'p.svg'), 'utf8'), /width="900" height="600"/);
    // A resolution keeps raster pixels exact and makes vector pages width/dpi inches (72 pt each).
    const dpi = 150;
    r.send({export: {plot: 'p1', format: 'png', width: 1200, height: 800, scale: dpi / 96, path: file}});
    assert.ifError((await r.read()).result.error);
    assert.deepEqual(size(await fs.readFile(file)), [1200, 800]);
    r.send({
      export: {plot: 'p1', format: 'svg', width: 1200, height: 800, scale: dpi / 96, path: path.join(dir, 'p.svg')}
    });
    assert.ifError((await r.read()).result.error);
    assert.match(await fs.readFile(path.join(dir, 'p.svg'), 'utf8'), /width="576" height="384"/);
    // A PDF page starts white under the transparent recording, like PNG and SVG.
    r.send({
      export: {plot: 'p1', format: 'pdf', width: 1200, height: 800, scale: dpi / 96, path: path.join(dir, 'p.pdf')}
    });
    assert.ifError((await r.read()).result.error);
    const pdf = await fs.readFile(path.join(dir, 'p.pdf'));
    // Any compressed stream may hold the page. Look for a white fill of the whole 576 × 384 pt page.
    const streams = [];
    for (let at = pdf.indexOf('stream\n'); at >= 0; at = pdf.indexOf('stream\n', at + 7)) {
      const start = at + 7;
      if (pdf.subarray(at - 3, at).toString() === 'end') continue;
      try {
        streams.push(inflateSync(pdf.subarray(start, pdf.indexOf('endstream', start))).toString());
      } catch {}
    }
    assert.ok(
      streams.some(text => /1 1 1 rg[^]*?\b0 0 576 384 re f\b/.test(text)),
      'the PDF page is painted white'
    );
    // The Source pane shows a PDF or TIFF through the runtime, at the screen's pixel ratio.
    const draw = (file: string) => {
      const out = execFileSync(binary, ['--file', file, '2']);
      const end = out.indexOf(10);
      return [JSON.parse(out.toString('utf8', 0, end)), size(out.subarray(end + 1))];
    };
    assert.deepEqual(draw(path.join(dir, 'p.pdf')), [{width: 768, height: 512}, [1536, 1024]]);
    r.send({export: {plot: 'p1', format: 'tiff', width: 1200, height: 800, scale: 1, path: path.join(dir, 'p.tif')}});
    assert.ifError((await r.read()).result.error);
    assert.deepEqual(draw(path.join(dir, 'p.tif')), [{width: 1200, height: 800}, [1200, 800]]);
    assert.throws(() => draw(file), /not a readable TIFF/);
    r.send({forget: {plot: 'p1'}});
    assert.ifError((await r.read()).result.error);
    r.send({render: {plot: 'p1', width: 10, height: 10, scale: 1}});
    assert.match((await r.read()).result.error, /no longer available/);
    r.send('cat(dev.cur(), length(list.files(tempdir(), recursive = TRUE)))');
    assert.equal((await r.read()).output, '1 0', 'no open devices or files remain');
  });

  test("code from a report finds the report's parameters, but never replaces the user's own", async t => {
    const r = await start(t);
    const run = async (code: string) => {
      r.send(code);
      return (await r.read()).output;
    };
    if ((await run('cat(requireNamespace("knitr", quietly = TRUE))')) !== 'TRUE') return t.skip('knitr is required.');
    const define = async (front: string) => {
      r.send({parameters: front});
      return (await r.read()).result.error;
    };
    assert.ifError(await define('---\nparams:\n  n: 5\n  dag: !r as.Date("2026-01-02")\n---'));
    assert.equal(await run('cat(params$n, class(params$dag), class(params))'), '5 Date knit_param_list');
    assert.ifError(await define('---\nparams:\n  n: 6\n---'));
    assert.equal(await run('cat(params$n)'), '6');
    assert.match((await define('---\nparams:\n  n: !r stop("nej")\n---')) ?? '', /written as code failed/);
    // A default can draw, use random numbers or take long. Unchanged front matter runs it once.
    const draws = '---\nparams:\n  n: !r "{plot(1); dev.new(); plot(2); runif(1)}"\n---';
    r.send({parameters: draws});
    const drawn = await r.read();
    assert.deepEqual([drawn.result.error, drawn.result.plot, drawn.image?.length ?? 0], [null, null, 0]);
    assert.equal(await run('cat(length(dev.list())); params$n <- 10; set.seed(1); a <- runif(1); set.seed(1)'), '0');
    assert.ifError(await define(draws));
    assert.equal(await run('cat(params$n, identical(a, runif(1)))'), '10 TRUE');
    assert.equal(await run('params <- list(n = 1); cat(params$n)'), '1');
    assert.ifError(await define('---\nparams:\n  n: 7\n---'));
    assert.equal(await run('cat(params$n)'), '1');
  });

  test('warnings are shown after each expression and stay in warnings()', async t => {
    const r = await start(t);
    const run = async (code: string) => {
      r.send(code);
      const {output, result} = await r.read();
      return (output ?? '').replaceAll('\r\n', '\n').trim() + (result.error ? '|' + result.error : '');
    };
    await run('Sys.setenv(LANGUAGE = "en"); invisible(bindtextdomain("R-base"))');
    assert.equal(await run('warnings()'), '');
    assert.match(
      await run('as.numeric("a"); 2'),
      /^\[1\] NA\nWarning message:\nNAs introduced by coercion ?\n\[1\] 2$/
    );
    assert.match(await run('warnings()'), /NAs introduced by coercion/);
    assert.match(
      await run('f <- function() { warning("obs æ"); 1 }; f()'),
      /^\[1\] 1\nWarning message:\nIn f\(\) : obs æ$/
    );
    assert.match(await run('warning("før"); stop("nej")'), /^Warning message:\nfør ?\|nej$/);
    assert.match(await run('{warning("samme"); stop("nej")}'), /^Warning message:\nsamme ?\|nej$/);
    assert.equal(await run('for (i in 1:12) warning(i)'), 'There were 12 warnings (use warnings() to see them)');
    assert.equal(
      await run('for (i in 1:60) warning(i)'),
      'There were 50 or more warnings (use warnings() to see the first 50)'
    );
    assert.equal(await run('cat(length(warnings()))'), '50');
    // Handlers and options keep the last word, as in R.
    assert.equal(await run('suppressWarnings(f())'), '[1] 1');
    assert.equal(await run('tryCatch(f(), warning = function(w) "fanget")'), '[1] "fanget"');
    assert.equal(await run('signalCondition(simpleWarning("tavs"))'), 'NULL');
    assert.equal(await run('options(warn = -1); f()'), '[1] 1');
    assert.match(await run('options(warn = 1); f()'), /^Warning in f\(\) : obs æ\n\[1\] 1$/);
    assert.match(await run('options(warn = 2); f()'), /converted from warning/);
    // R refuses a malformed warning, and the session goes on.
    for (const message of ['c("a", "b")', '1L', 'NULL'])
      assert.match(
        await run(
          `options(warn = 0); warning(structure(class = c("x", "warning", "condition"), list(message = ${message}, call = NULL)))`
        ),
        /\|/
      );
    assert.equal(await run('cat("lever")'), 'lever');
  });

  test('messages and warnings are marked beside unchanged output', async t => {
    const r = await start(t);
    r.send('Sys.setenv(LANGUAGE = "en"); message("Læser 😀"); cat("ud\\n"); message("to"); warning("adv")');
    const {output, marks} = await r.read();
    assert.doesNotMatch(output, /[\u0001]/);
    const parts = marks.map(([start, end, warning]: number[]) => [output.slice(start, end).trim(), warning]);
    assert.deepEqual(parts.slice(0, 2), [
      ['Læser 😀', 0],
      ['to', 0]
    ]);
    assert.match(parts[2][0], /^Warning message:\s+adv$/);
    assert.equal(parts[2][1], 1);
    r.send('suppressMessages(message("x")); tryCatch(message("y"), message = function(m) cat("fanget"))');
    const quiet = await r.read();
    assert.deepEqual([quiet.output, quiet.marks], ['fanget', undefined]);
    r.send('if (requireNamespace("rlang", quietly = TRUE)) rlang::inform("q") else message("q"); cat("x")');
    assert.equal((await r.read()).output.replaceAll('\r', ''), 'q\nx');
    // Capturing messages must not cost the later ones.
    r.send('x <- capture.output(message("i"), type = "message"); message("a"); cat("b\\n", file = stderr())');
    assert.equal((await r.read()).output.replaceAll('\r', ''), 'a\nb\n');
    r.send('{ x <- capture.output(message("i"), type = "message"); message("c") }');
    assert.equal((await r.read()).output.replaceAll('\r', ''), 'c\n');
    // The user's own sink gets the text alone.
    r.send(
      'f <- tempfile(); con <- file(f, "w"); sink(con, type = "message"); message("fil"); sink(type = "message"); close(con); cat(readLines(f))'
    );
    assert.equal((await r.read()).output, 'fil');
  });

  test('a printed value uses the methods the user defined', async t => {
    const r = await start(t);
    r.send('print.foo <- function(x, ...) cat("foo\\n"); structure(1, class = "foo")');
    assert.equal((await r.read()).output.trim(), 'foo');
    r.send(
      'setClass("P", representation(a = "numeric")); setMethod("show", "P", function(object) cat("P\\n")); new("P", a = 1)'
    );
    assert.equal((await r.read()).output.trim(), 'P');
    r.send('print <- function(...) cat("forkert"); 1');
    assert.equal((await r.read()).output.trim(), '[1] 1');
  });

  test('the pane draws grey in the editor theme and exports keep the plot colours', async t => {
    const r = await start(t);
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-theme-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));
    // Decode the 8-bit RGB or RGBA PNG the runtime encodes into one hex string per pixel.
    const pixels = (png: Buffer) => {
      const [width, height, channels] = [png.readUInt32BE(16), png.readUInt32BE(20), png[25] === 6 ? 4 : 3];
      const chunks = [];
      for (let at = 8; at < png.length; at += png.readUInt32BE(at) + 12)
        if (png.toString('latin1', at + 4, at + 8) === 'IDAT')
          chunks.push(png.subarray(at + 8, at + 8 + png.readUInt32BE(at)));
      const data = inflateSync(Buffer.concat(chunks));
      const stride = width * channels;
      const out = Buffer.alloc(stride * height);
      for (let y = 0; y < height; y++) {
        const filter = data[y * (stride + 1)];
        for (let x = 0; x < stride; x++) {
          const raw = data[y * (stride + 1) + 1 + x];
          const left = x >= channels ? out[y * stride + x - channels]! : 0;
          const up = y ? out[(y - 1) * stride + x]! : 0;
          const corner = x >= channels && y ? out[(y - 1) * stride + x - channels]! : 0;
          const p = left + up - corner;
          const paeth = [left, up, corner].sort((a, b) => Math.abs(p - a) - Math.abs(p - b))[0];
          const predict = [0, left, up, (left + up) >> 1, paeth!][filter!]!;
          out[y * stride + x] = (raw! + predict) & 255;
        }
      }
      return Array.from({length: width * height}, (_, i) => out.toString('hex', i * channels, i * channels + 3));
    };
    r.send('plot(1:10, col = "red", pch = 19, main = "Ærø"); abline(h = 5, col = "red", lwd = 2)');
    const first = await r.read();
    assert.equal(first.result.plot, 'p1');
    assert.equal(
      pixels(Buffer.from(first.image))[0],
      'ffffff',
      'before the pane reports a theme, a plot shows on white'
    );
    const colors = [0x1e1e1e, 0xcccccc];
    r.send({render: {plot: 'p1', width: 300, height: 200, scale: 1, pane: true, colors}});
    const reply = await r.read();
    assert.ifError(reply.result.error);
    const themed = pixels(Buffer.from(reply.image));
    assert.equal(themed[0], '1e1e1e', 'white background becomes the editor background');
    assert.ok(themed.includes('cccccc'), 'black axes become the editor foreground');
    assert.ok(themed.includes('ff0000'), 'red points keep their colour');
    assert.ok(!themed.includes('ffffff'));
    // A plot recorded before the theme was known must not keep a white page that tints red edges pink.
    assert.ok(!themed.some(pixel => /^ff([1-9a-f][0-9a-f])\1$/.test(pixel)), 'no red edge blended with white');
    r.send(`plot(2:1)
    draws <- 0L
    recordGraphics(draws <<- draws + 1L, list(), .GlobalEnv)`);
    const next = await r.read();
    assert.equal(pixels(Buffer.from(next.image))[0], '1e1e1e', 'the next plot draws in the pane theme');
    assert.deepEqual(next.result.render.colors, colors, 'R reports the theme it drew with');
    const pane = {plot: 'p2', width: 300, height: 200, scale: 1, pane: true};
    r.send({render: {...pane, colors: [0, 0xffffff]}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], '000000');
    r.send({render: {...pane, colors}});
    assert.deepEqual((await r.read()).image, next.image);
    r.send('cat(draws)');
    assert.equal((await r.read()).output, '1', 'changing only the theme must not replay recorded R code');
    r.send({render: {...pane, colors, width: 310}});
    assert.equal(Buffer.from((await r.read()).image).readUInt32BE(16), 310);
    r.send('cat(draws)');
    assert.equal((await r.read()).output, '2', 'new geometry requires a fresh display list replay');
    r.send({render: {plot: 'p2', width: 300, height: 200, scale: 1, pane: false}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], 'ffffff', 'without a theme the plot keeps white');
    const file = path.join(dir, 'p.png');
    r.send({export: {plot: 'p2', format: 'png', width: 300, height: 200, scale: 1, path: file}});
    assert.ifError((await r.read()).result.error);
    const exported = pixels(await fs.readFile(file));
    assert.equal(exported[0], 'ffffff', 'an export keeps the plot colours');
    r.send({render: {plot: 'p2', width: 30, height: 20, scale: 1, colors: [1, 2, 3]}});
    assert.ok((await r.read()).rejected, 'the supervisor refuses a malformed theme');
    r.send({render: {plot: 'p2', width: 30, height: 20, scale: 1, colors: [0, 16777216]}});
    assert.match((await r.read()).result.error, /Invalid plot theme/);
  });

  test('every page of a run stays in Plots and earlier pages draw on demand', {timeout: 60000}, async t => {
    const r = await start(t);
    const run = async (command: unknown) => {
      r.send(command);
      return (await r.read()).result;
    };
    const size = (png: Buffer) => [png.readUInt32BE(16), png.readUInt32BE(20)];
    // Plot storage must not dispatch through S3 methods installed by the project.
    let result = await run(`if ("hashtab" %in% getNamespaceExports("utils")) {
      registerS3method("[[", "hashtab", function(...) stop("intercepted read"), envir = asNamespace("base"))
      registerS3method("[[<-", "hashtab", function(...) stop("intercepted write"), envir = asNamespace("base"))
    }
    setHook("before.plot.new", function() NULL)
    for (i in 1:3) plot(i, main = i)`);
    assert.deepEqual([result.pages, result.plot], [['p1', 'p2'], 'p3']);
    r.send({render: {plot: 'p1', width: 300, height: 200, scale: 1, pane: false}});
    assert.deepEqual(size(Buffer.from((await r.read()).image)), [300, 200], 'an earlier page draws later');
    result = await run('par(mfrow = c(1, 2)); plot(1); plot(2)');
    assert.deepEqual([result.pages, result.plot], [undefined, 'p4'], 'figures on one page are one plot');
    result = await run('grid::grid.newpage(); grid::grid.rect(); grid::grid.newpage(); grid::grid.circle()');
    assert.deepEqual([result.pages, result.plot], [['p5'], 'p6']);
    result = await run('plot(1); plot(2); stop("late")');
    assert.match(result.error, /late/);
    assert.ok(Number.isSafeInteger(result.cpuMs) && result.cpuMs >= 0);
    assert.deepEqual([result.pages, result.plot], [['p7'], null], 'finished pages survive a later error');
    result = await run('pdf(NULL); plot(1); plot(2); invisible(dev.off())');
    assert.deepEqual([result.pages, result.plot], [undefined, null], "the user's own device gets no Plots entry");
    result = await run('for (i in 1:500) plot(i)');
    assert.deepEqual(
      [...result.pages, result.plot],
      Array.from({length: 500}, (_, i) => 'p' + (i + 8))
    );
    assert.ifError((await run({forget: {plot: 'p250'}})).error);
    // Collect after removal. Earlier and later recordings must remain rooted.
    assert.ifError((await run('invisible(gc())')).error);
    const render = (plot: string) => run({render: {plot, width: 300, height: 200, scale: 1, pane: false}});
    assert.match((await render('p250')).error, /no longer available/);
    assert.ifError((await render('p1')).error);
    assert.ifError((await render('p251')).error);
    assert.equal((await run('plot(1)')).plot, 'p508');
    const plots = Array.from({length: 508}, (_, i) => 'p' + (i + 1)).filter(id => id !== 'p250');
    assert.ifError(
      (await run('registerS3method("anyDuplicated", "list", function(...) 0L, envir = asNamespace("base"))')).error
    );
    for (const invalid of [plots.slice(1), [...plots.slice(1), 'p2'], [...plots.slice(1), 'p250']])
      assert.match((await run({forget: {plots: invalid}})).error, /history changed|no longer available/);
    assert.ifError((await render('p1')).error);
    assert.ifError((await render('p508')).error);
    assert.ifError((await run({forget: {plots}})).error);
    assert.match((await render('p1')).error, /no longer available/);
    assert.match((await render('p508')).error, /no longer available/);
    assert.equal((await run('plot(2)')).plot, 'p509');
    r.send('cat(length(getHook("before.plot.new")), length(getHook("before.grid.newpage")))');
    // This run adds one hook of each kind. Earlier runs left none and the user's hook stays.
    assert.equal((await r.read()).output, '2 1');
  });

  test('a failed ggplot leaves the original data and Console usable', {timeout: 30000}, async t => {
    const r = await start(t);
    r.send(
      'd <- data.frame(d=1:5, l=LETTERS[1:5]); View(d); plot(mtcars$cyl, mtcars$hp); cat(requireNamespace("ggplot2", quietly=TRUE))'
    );
    const before = await r.read();
    assert.ifError(before.result.error);
    if (before.output === 'FALSE') return t.skip('ggplot2 unavailable');
    r.send(
      `library(ggplot2)
    ggplot(mtcars, aes(factor(cyl), hp)) + geom_boxplot(outlier.shape=NA) +
      geom_jitter(width=0.12) + labs(title="Hestekræfter") + theme_minimal()`,
      'agent'
    );
    const plotted = await r.read();
    assert.ifError(plotted.result.error);
    assert.ok(plotted.result.plot);
    r.send('ggplot(d, aes(d, missing_column)) + geom_point()', 'agent');
    const failed = await r.read();
    assert.match(failed.result.error, /missing_column/);
    assert.ok(!failed.result.plot);
    r.send({owner: 1, console: 'cat(Sys.getpid(), sum(d$d))'});
    assert.equal((await r.read()).continuation, false);
    assert.equal((await r.read()).output, r.pid + ' 15');
  });

  test('a broken preview cannot replace the view, replay code or block a large plot', {timeout: 30000}, async t => {
    const r = await start(t);
    r.send('n <- 0L; d <- data.frame(x=42); View(d)');
    assert.ifError((await r.read()).result.error);
    r.send(
      `n <- n + 1L; label <- rawToChar(as.raw(255)); Encoding(label) <- "bytes"
    bad <- list(1); names(bad) <- label; View(data.frame(y=n), title=label); rm(label); plot(1); plot(2)`,
      'agent'
    );
    const failed = await r.read();
    assert.match(failed.result.error, /preview/);
    assert.deepEqual(failed.result.pages, ['p1']);
    assert.equal(failed.result.plot, null);
    assert.equal(failed.result.table, undefined);
    assert.deepEqual(failed.result.objects, []);
    assert.equal(failed.result.count, 3);
    assert.equal((await viewer(r)({})).table.title, 'd');
    r.send('stopifnot(n == 1L, length(bad) == 1L); rm(bad); n <- 0L');
    const recovered = (await r.read()).result;
    assert.ifError(recovered.error);
    assert.deepEqual(recovered.objects.map((item: Json) => item.name).sort(), ['d', 'n']);
    assert.equal(recovered.attached, undefined);
    // High entropy keeps the PNG larger than the former frame limit after compression.
    r.send(`set.seed(42); plot.new(); par(mar=c(0,0,0,0), usr=c(0,1,0,1))
    cols <- sprintf("#%06x", sample.int(16777215L,65536))
    rasterImage(matrix(sample(cols,1200*1000,TRUE),1000),0,0,1,1,interpolate=FALSE)`);
    const plotted = await r.read();
    assert.ifError(plotted.result.error);
    r.send({render: {plot: plotted.result.plot, width: 2400, height: 2000, scale: 1}});
    const large = await r.read();
    assert.ifError(large.result.error);
    const png = Buffer.from(large.image);
    assert.ok(png.length > 3 * 1024 * 1024);
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [2400, 2000]);
    assert.equal(png.toString('ascii', png.length - 8, png.length - 4), 'IEND');
    // The failed preview left no hidden recording, so these are all of them.
    r.send({forget: {plots: [...failed.result.pages, plotted.result.plot]}});
    assert.ifError((await r.read()).result.error);
    r.send({owner: 1, console: 'cat(Sys.getpid(), n, d$x)'});
    assert.equal((await r.read()).continuation, false);
    assert.equal((await r.read()).output, r.pid + ' 0 42');
  });

  test('Environment retains every binding beyond the former inventory limit', async t => {
    const r = await start(t);
    r.send('invisible(list2env(setNames(as.list(1:257), paste0("x", 1:257)), .GlobalEnv))');
    const before = (await r.read()).result;
    assert.equal(before.count, 257);
    assert.equal(before.objects.length, 257);
    r.send('rm(list=ls(.GlobalEnv, all.names=TRUE, sorted=FALSE)[257])', 'agent');
    const after = (await r.read()).result;
    assert.equal(after.count, 256);
    assert.deepEqual(after.objects, before.objects.slice(0, 256));
  });

  test('rejects foreign targets without mutation', {timeout: 10000}, async t => {
    const a = await start(t);
    const b = await start(t);
    a.send('leak <- TRUE', 'agent', b.session);
    const refusal = await a.read();
    assert.ok(refusal.rejected);
    assert.equal(refusal.session, a.session);
    a.send('x <- 1');
    assert.deepEqual(
      (await a.read()).result.objects.map((x: Json) => x.name),
      ['x']
    );
    b.send('ls()');
    assert.deepEqual((await b.read()).result.objects, []);
  });

  test('a missing native parser refuses the draft without executing or losing R', async t => {
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-parser-'));
    const executable = path.join(dir, path.basename(binary));
    try {
      await fs.copyFile(binary, executable);
      const r = await start(t, process.env, executable);
      r.send({owner: 1, console: 'unexpected <- TRUE; sum('});
      assert.match((await r.read()).rejected, /native library/);
      r.send({owner: 1, console: 'cat(Sys.getpid(), exists("unexpected", .GlobalEnv, inherits=FALSE))'});
      assert.equal((await r.read()).continuation, false);
      assert.equal((await r.read()).output, r.pid + ' FALSE');
    } finally {
      t.after(() => fs.rm(dir, {recursive: true, force: true}));
    }
  });

  test('only the submitting Console can finish or cancel an incomplete expression', {timeout: 10000}, async t => {
    const r = await start(t, {...process.env, LANGUAGE: 'en'});
    const owner = 17;
    const prompt = async (console: Json, continuation?: boolean) => {
      r.send({owner, console, continuation});
      const reply = await r.read();
      assert.equal(reply.continuation, true);
      assert.equal(reply.output, undefined);
      assert.equal(reply.result, undefined);
      return reply.id;
    };
    const prefix = 'n <- n + 1L; værdi <- sum(';
    // R can change its diagnostic language without changing the session.
    r.send('n <- 0L; Sys.setenv(LANGUAGE="fr")');
    assert.equal((await r.read()).result.error, null);
    const first = await prompt(prefix);
    const current = await prompt(prefix + '\n1,', first);
    r.send({owner, cancel: current}, 'user', r.session, current);
    assert.match((await r.read()).rejected, /sequence/);
    r.send({owner, cancel: current, console: 'n <- 99L', continuation: current});
    assert.equal((await r.read()).rejected, 'Invalid query');
    r.send({owner, console: 'n <- 99L\u0000', continuation: current});
    assert.match((await r.read()).rejected, /unsupported R string/);
    const refused: [command: unknown, origin: string][] = [
      ['n <- 100L', 'agent'],
      ['n <- 200L', 'user'],
      [{owner, console: 'n <- 300L'}, 'user'],
      [{owner, console: 'n <- 400L', continuation: current}, 'agent'],
      [{owner, cancel: current}, 'agent'],
      [{owner, console: 'n <- 500L', continuation: first}, 'user'],
      [{owner, cancel: first}, 'user'],
      [{owner: 18, console: 'n <- 600L', continuation: current}, 'user'],
      [{owner: 18, cancel: current}, 'user']
    ];
    for (const [command, origin] of refused) {
      r.send(command, origin);
      assert.match((await r.read()).rejected, /Console/);
    }
    r.send({owner, console: prefix + '\n1,\n2); cat(n, værdi, Sys.getpid())', continuation: current});
    assert.equal((await r.read()).continuation, false);
    assert.equal((await r.read()).output, '1 3 ' + r.pid);
    const quoted = await prompt('n <- 600L; "ø');
    r.send({owner, cancel: quoted});
    assert.equal((await r.read()).cancelled, true);
    r.send({owner, console: 'n <- 700L', continuation: quoted});
    assert.match((await r.read()).rejected, /Stale/);
    for (const console of ['n <- )', 'n <- "\\q"', 'stop("unexpected end of input")']) {
      r.send({owner, console});
      assert.equal((await r.read()).continuation, false);
      assert.ok((await r.read()).result.error);
    }
    r.send('sum(', 'agent');
    const incomplete = (await r.read()).result;
    assert.ok(incomplete.error);
    assert.equal(incomplete.cpuMs, undefined);
    r.send('cat(n, værdi, Sys.getpid())', 'agent');
    assert.equal((await r.read()).output, '1 3 ' + r.pid);
  });

  test('passive names, errors, Unicode and complete large frames leave R usable', {timeout: 10000}, async t => {
    const r = await start(t);
    r.send(
      'makeActiveBinding("trap",function() stop("forced"),.GlobalEnv); delayedAssign("lazy",stop("forced")); stop("øvelse")'
    );
    const failure = await r.read();
    assert.equal(failure.result.error, 'øvelse');
    assert.deepEqual(failure.result.objects.map((x: Json) => x.name).sort(), ['lazy', 'trap']);
    for (const name of ['lazy', 'trap']) {
      r.send({object: {name, limit: 4}});
      assert.match((await r.read()).result.error, /cannot be inspected safely/);
    }
    r.send('cat(strrep("a", 1000000))');
    assert.equal((await r.read()).output, 'a'.repeat(1000000));
    r.send('cat("' + 'ø'.repeat(70000) + ' \\t\\n\\n")', 'agent');
    assert.equal((await r.read()).output.replaceAll('\r\n', '\n'), 'ø'.repeat(70000) + ' \t\n\n');
    r.send('sink(tempfile())');
    assert.equal((await r.read()).result.error, null);
    r.send('sink()');
    assert.equal((await r.read()).result.error, null);
    r.send('cat("trailing\\r")');
    assert.equal((await r.read()).output, 'trailing\r');
    r.send('cat("rødgrød")');
    assert.equal((await r.read()).output, 'rødgrød');
  });

  test('Environment expands bounded values without calling object methods', {timeout: 10000}, async t => {
    const r = await start(
      t,
      process.platform === 'win32'
        ? {...process.env, LANG: 'C.UTF-8', LC_ALL: 'C.UTF-8', LC_CTYPE: 'C.UTF-8'}
        : process.env
    );
    r.send(`format.trap <- length.trap <- function(...) stop("dispatched")
    df <- data.frame(id=1:1000000, amount=rep(4.5, 1000000))
    x <- 1:1000000
    bad <- rawToChar(as.raw(255))
    Encoding(bad) <- "UTF-8"
    result <- list(names=c("Æble", NA_character_, "NA", "<b>", "last"), structure(1, class="trap"))
    names(result)[2] <- NA_character_
    ratio <- c(41.98123456789, 1e6, NA, -Inf)
    cyl <- factor(c("6","6","4","8"), c("4","6","8","10","12"))
    cars <- data.frame(cyl, ratio = c(41.98123456789, 0.1 + 0.2, 1e-300, NA))`);
    const snapshot = (await r.read()).result;
    assert.equal(snapshot.error, null);
    if (snapshot.objects.find((item: Json) => item.name === 'df').kind === 'object') return t.skip('rlang unavailable');
    const sample = (name: string) => snapshot.objects.find((item: Json) => item.name === name);
    assert.equal(sample('x').sample, '1 2 3 4 5 6 7 8 9 10 …');
    assert.equal(sample('ratio').sample, '41.98123 1000000 NA -Inf');
    assert.deepEqual([sample('cyl').kind, sample('cyl').length], ['factor', 4]);
    assert.equal(sample('cyl').sample, 'w/ 5 levels "4","6","8","10",..: 2 2 1 3');
    r.send({object: {name: 'df', limit: 1}}, 'agent');
    const read = (await r.read()).result;
    assert.equal(read.objects, undefined);
    assert.deepEqual(read.detail, {
      total: 2,
      fields: [{name: 'id', kind: 'integer', preview: '1 2 3 4 5 6 7 8 9 10 …'}]
    });
    r.send({object: {name: 'result', limit: 24}});
    const list = (await r.read()).result.detail;
    assert.equal(list.fields[0].preview, '"Æble" NA "NA" "<b>" "last"');
    assert.deepEqual(list.fields[1], {name: '[[2]]', kind: 'trap', preview: ''});
    r.send({object: {name: 'cars'}}, 'agent');
    const levels = (await r.read()).result.detail.fields[0];
    assert.deepEqual(levels, {name: 'cyl', kind: 'factor', preview: 'w/ 5 levels "4","6","8","10","12": 2 2 1 3'});
    // An approved full read rounds nothing, unlike the local one-line form.
    const full = (await (r.send({object: {name: 'cars'}}, 'agent'), r.read())).result.detail.fields[1].preview;
    assert.equal(full, '41.98123456789 0.30000000000000004 1e-300 NA');
  });

  test('installed references use static Rd and preserve the original session', async t => {
    const r = await start(t);
    r.send('before <- loadedNamespaces()');
    await r.read();
    const reference = async (packageName: string, topic: string) => {
      r.send({reference: {package: packageName, topic}});
      return (await r.read()).result;
    };
    const index = await reference('ggplot2', '');
    assert.equal(index.error, null);
    assert.ok(index.reference.exports.includes('ggplot'));
    const help = (await reference('ggplot2', 'ggplot')).reference;
    assert.equal(help.version, index.reference.version);
    assert.match(help.usage, /ggplot\(/);
    assert.ok(help.docs.some(([name, text]: [string, string]) => name === 'mapping' && text.length > 0));
    assert.match((await reference('../other', '')).error, /Invalid reference/);
    assert.match((await reference('splines', 'ns')).reference.usage, /intercept = FALSE/);
    r.send('stopifnot(identical(before, loadedNamespaces()), identical(ls(), "before")); cat(Sys.getpid())');
    const after = await r.read();
    assert.equal(after.result.error, null);
    assert.equal(after.output, String(r.pid));
  });

  test('workbench queries read packages and help without touching the workspace', {timeout: 60000}, async t => {
    const r = await start(t);
    r.send('x <- 1');
    assert.ok((await r.read()).result.attached.includes('stats'));
    r.send({packages: {}});
    r.send({help: {topic: 'lm', package: 'stats'}});
    r.send({wait: true});
    const listed = await r.read();
    const stats = listed.result.packages.find((p: Json) => p.name === 'stats');
    assert.match(stats.version, /^\d/);
    assert.equal(listed.result.objects, undefined);
    assert.equal(listed.result.attached, undefined);
    const page = (await r.read()).result.help;
    assert.equal(page.package, 'stats');
    assert.match(page.html, /Fitting Linear Models/);
    assert.deepEqual(await r.read(), {v: 2, session: r.session, id: 4, turn: true});
    r.send({help: {topic: 'png', package: 'grDevices'}});
    assert.match((await r.read()).result.help.html, /PNG/);
    r.send({help: {topic: '', package: 'stats'}});
    assert.match((await r.read()).result.help.html, /stats\/help\/lm"/);
    r.send({help: {topic: 'no_such_topic_r4vs'}});
    assert.equal((await r.read()).result.help.html, undefined);
    r.send({help: {topic: '', package: 'no_such_package_r4vs'}});
    assert.ok((await r.read()).result.error);
    r.send('?`[.data.frame`');
    const typed = await r.read();
    assert.equal(typed.output, '');
    assert.equal(typed.result.objects, undefined, 'queries preserve the previous Environment snapshot');
    assert.equal(typed.result.attached, undefined);
    assert.equal(typed.result.help.package, 'base');
    r.send('library(splines)');
    assert.ok((await r.read()).result.attached.includes('splines'));
    r.send('cat(x)');
    assert.equal((await r.read()).output, '1');
  });

  // Asks for one window and one column's counts, as the workbench does.
  const viewer = (r: Json) => async (window: Json) => {
    r.send({
      table: {
        row: 0,
        col: 0,
        down: false,
        search: '',
        ...window,
        filters: (window.filters ?? []).map((filter: Json) => ({text: '', values: [], ...filter}))
      }
    });
    return (await r.read()).result;
  };

  test('full summaries preserve long labels and all distinct values across viewport changes', async t => {
    const r = await start(t);
    r.send(`labels <- paste0(sprintf("%03d",1:130), strrep("ø",5000))
    d <- data.frame(x=c(NA,labels,labels[130]), f=factor(c(NA,labels,labels[130]), levels=rev(labels)))
    View(d)`);
    assert.ifError((await r.read()).result.error);
    for (const facet of [0, 1]) {
      const table = {row: 0, col: 0, down: false, search: '', filters: [], facet};
      for (const full of [false, true, false]) {
        r.send({table: {...table, full}}, full ? 'agent' : 'user');
        const {result} = await r.read();
        assert.ifError(result.error);
        const summary = result.table.facet;
        assert.deepEqual([summary.distinct, summary.missing], [130, 1]);
        const suffix = 'ø'.repeat(5000);
        assert.deepEqual(
          summary.values,
          Array.from({length: full ? 130 : 100}, (_, i) => [String(i || 130).padStart(3, '0') + suffix, i ? 1 : 2])
        );
      }
    }
    const filters = [{col: 0, name: 'x', text: '130', values: []}];
    const query = {row: 0, col: 0, sort: 1, down: false, search: '', filters, facet: 0, full: true};
    r.send({table: query}, 'agent');
    const filtered = (await r.read()).result.table;
    assert.equal(filtered.rows, 2);
    assert.equal(filtered.facet.values.length, 130);
    assert.ok(filtered.facet.values[0][0].startsWith('130'));
    const name = 'forkert-"'.repeat(10000) + 'slut';
    r.send({table: {...query, facet: null, filters: [{...filters[0], name}]}}, 'agent');
    assert.equal((await r.read()).result.error, 'Column ' + name + ' changed. Clear its filter to continue.');
    r.send('cat(Sys.getpid())');
    assert.equal((await r.read()).output, String(r.pid));
  });

  test('approved full reads preserve off-screen rows, columns, long text and active order', async t => {
    const r = await start(t);
    r.send('d <- as.data.frame(matrix(1:3100, nrow=100)); d$long <- strrep("å", 300); d <- rbind(d, d); View(d)');
    const shown = (await r.read()).result.table;
    assert.equal(shown.columns.length, 30);
    const request = {
      row: 0,
      col: 0,
      sort: 0,
      down: true,
      search: '',
      filters: [{col: 0, name: 'V1', min: 10, text: '', values: []}]
    };
    r.send({table: request});
    const visible = (await r.read()).result.table;
    r.send({table: {...request, full: true}}, 'agent');
    const reply = await r.read();
    assert.ok(reply.tableText);
    const full = reply.result.table;
    assert.equal(full.full, true);
    assert.equal(full.sort, 0);
    assert.equal(full.down, true);
    assert.equal(full.filters[0].min, 10);
    assert.deepEqual(full.filters[0].values, []);
    assert.ok(!('objects' in full || 'output' in full || 'session' in full));
    assert.equal(full.columns.length, 32);
    assert.deepEqual(full.names.slice(0, 100), visible.names);
    assert.equal(full.columns[0].cells.length, 182);
    assert.equal(full.columns[0].cells.at(-1), '10');
    assert.equal(full.columns[31].cells.at(-1), 'å'.repeat(300));
    r.send({object: {name: 'd'}}, 'agent');
    const result = (await r.read()).result;
    if (!result.error) {
      assert.equal(result.detail.fields.length, 32);
      assert.equal(
        result.detail.fields[31].preview,
        Array(200)
          .fill('"' + 'å'.repeat(300) + '"')
          .join(' ')
      );
    } else assert.match(result.error, /cannot be inspected safely/);
  });

  test('full reads preserve indexed columns, custom names and recovery before output', async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send(`d <- data.frame(key=c(2L,3L,1L), i=c(-7L,42L,NA_integer_),
    x=c("rød", "hidden", NA), score=c(1.25, 2, NaN),
    flag=c(FALSE, TRUE, NA), bytes=as.raw(c(0, 10, 255)), row.names=c("to", "tre", "én"))
    names(d)[2] <- NA_character_
    View(d)`);
    assert.ifError((await r.read()).result.error);
    const request = {full: true, sort: 0, filters: [{col: 0, name: 'key', max: 2}]};
    const sorted = await table(request);
    assert.ifError(sorted.error);
    assert.deepEqual(sorted.table.names, ['én', 'to']);
    assert.equal(sorted.table.columns[1].name, null);
    assert.deepEqual(
      sorted.table.columns.map((c: Json) => c.cells),
      [
        ['1', '2'],
        [null, '-7'],
        [null, 'rød'],
        ['NaN', '1.25'],
        [null, 'FALSE'],
        ['ff', '00']
      ]
    );
    const natural = [
      ['FALSE', 'TRUE', null],
      ['00', '0a', 'ff']
    ];
    for (const full of [true, false]) {
      const {columns} = (await table({full})).table;
      assert.deepEqual(
        columns.slice(-2).map((c: Json) => c.cells),
        natural
      );
    }
    const empty = await table({...request, search: 'absent'});
    assert.ifError(empty.error);
    assert.deepEqual(empty.table.names, []);
    assert.ok(empty.table.columns.every((c: Json) => c.cells.length === 0));
    r.send('d <- structure(list(x=1:2), class="data.frame", row.names=c("a","b","c")); View(d)');
    assert.ifError((await r.read()).result.error);
    assert.match((await table({full: true})).error, /Incomplete display column/);
    r.send('d$x <- 1:3; View(d); cat(Sys.getpid())');
    assert.equal((await r.read()).output, String(r.pid));
    assert.deepEqual((await table({full: true})).table.columns[0].cells, ['1', '2', '3']);
  });

  test('View reads bounded windows and never changes the data', {timeout: 60000}, async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send(`big <- data.frame(id = 1:1e6, v = rev(seq_len(1e6)) / 2)
    odd <- data.frame(n = c(1.5, NA, NaN, Inf), s = c("a", NA, "NA", "Ø"), f = factor(c("y","x",NA,"y")),
      d = as.Date("2026-01-02") + 0:3, row.names = c("r1","r2","r3","r4"))
    odd$l <- list(1:3, "b", NULL, mean); View(odd)`);
    const opened = (await r.read()).result;
    assert.equal(opened.error, null);
    const {open, title, total, names, columns} = opened.table;
    assert.deepEqual([open, title, total, names], [true, 'odd', 4, ['r1', 'r2', 'r3', 'r4']]);
    assert.deepEqual(
      columns.map((c: Json) => c.kind),
      ['numeric', 'character', 'factor', 'Date', 'list']
    );
    assert.deepEqual(columns[0].cells, ['1.5', null, 'NaN', 'Inf']);
    assert.deepEqual(columns[1].cells, ['a', null, 'NA', 'Ø']);
    assert.equal(columns[3].cells[0], '2026-01-02');
    assert.equal(columns[4].cells[0], '<integer [3]>');
    const searched = await table({search: 'ø'});
    assert.ifError(searched.error);
    assert.deepEqual(searched.table.names, ['r4']);
    const descending = await table({sort: 0, down: true});
    assert.ifError(descending.error);
    assert.deepEqual(descending.table.names, ['r4', 'r1', 'r2', 'r3']);
    r.send('names(odd)[1] <- strrep("æ", 10000); attr(odd, "row.names") <- c("r1","r2")');
    assert.ifError((await r.read()).result.error);
    assert.equal((await table({sort: 0})).error, 'R sent column ' + 'æ'.repeat(10000) + ' incomplete.');
    r.send('names(odd)[1] <- "n"; attr(odd, "row.names") <- paste0("r", 1:4)');
    assert.ifError((await r.read()).result.error);
    assert.deepEqual((await table({sort: 0, down: true})).table.names, descending.table.names);
    r.send('View(big); stop("aborted")');
    assert.match((await r.read()).result.error, /aborted/);
    assert.equal((await table({})).table.title, 'odd');
    r.send('odd$n[1] <- 99');
    await r.read();
    assert.equal((await table({})).table.columns[0].cells[0], '99');
    r.send('View(big)');
    await r.read();
    const last = (await table({row: 999950, sort: 1})).table;
    assert.deepEqual([last.rows, last.names.length, last.names[49]], [1000000, 50, '1']);
    r.send('View(subset(big, id < 3)); rm(big)');
    assert.equal((await r.read()).result.table.total, 2);
    r.send('View(odd); rm(odd)');
    assert.match((await r.read()).result.error, /odd/);
    r.send('search()[2]; ls()');
    assert.match((await r.read()).output, /tools:r4vs[^]*character\(0\)/);
  });

  test('View reaches the last row of a compact R data frame at the integer boundary', async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send('d <- data.frame(id = seq_len(.Machine$integer.max)); View(d)');
    const opened = (await r.read()).result;
    assert.ifError(opened.error);
    assert.equal(opened.table.total, 2147483647);
    const last = await table({row: 2147483547});
    assert.ifError(last.error);
    assert.equal(last.table.names.at(-1), '2147483647');
    assert.equal(last.table.columns[0].cells.at(-1), '2147483647');
    assert.equal((await table({row: 0})).table.names[0], '1');
  });

  test('viewer reads resident vectors without exporting or duplicating a column', {timeout: 30000}, async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send(`set.seed(42)
    d <- data.frame(x=runif(1e6), id=seq_len(1e6))
    d$x[1] <- 2
    View(d)
    trace("writeBin", where=baseenv(), tracer=quote(stop("unexpected column export")), print=FALSE)
    if (capabilities("profmem")) invisible(tracemem(d$x))`);
    assert.ifError((await r.read()).result.error);
    const request = {sort: 0, down: true, filters: [{col: 0, name: 'x', min: 1}]};
    r.send(
      {table: {row: 0, col: 0, search: '', ...request, filters: [{...request.filters[0], text: '', values: []}]}},
      'agent'
    );
    const read = await r.read();
    assert.ifError(read.result.error);
    assert.doesNotMatch(read.output, /tracemem/);
    assert.deepEqual(read.result.table.names, ['1']);
    r.send('d$x[1] <- 0; d$x[2] <- 3; invisible(gc()); cat(Sys.getpid())');
    assert.ok((await r.read()).output.endsWith(String(r.pid)));
    assert.deepEqual((await table(request)).table.names, ['2']);
    r.send('untrace("writeBin", where=baseenv()); d <- d[0, ]');
    assert.ifError((await r.read()).result.error);
    assert.equal((await table(request)).table.rows, 0);
    r.send(`d <- data.frame(x = rep(c("rød", NA_character_, "NA", "", 'a"\\x1eb'), 1000))
    View(d)
    if (capabilities("profmem")) invisible(tracemem(d$x))`);
    assert.ifError((await r.read()).result.error);
    r.send({table: {row: 0, col: 0, full: true, down: false, search: '', filters: []}}, 'agent');
    const full = await r.read();
    assert.ifError(full.result.error);
    assert.doesNotMatch(full.output, /tracemem/);
    assert.deepEqual(full.result.table.columns[0].cells, Array(1000).fill(['rød', null, 'NA', '', 'a"\x1eb']).flat());
  });

  test('byte-marked labels retain UTF-8 and invalid bytes remain visible', async t => {
    const r = await start(t);
    r.send(`x <- c(rawToChar(as.raw(c(0xc3,0xb8))), rawToChar(as.raw(255)), NA)
    Encoding(x) <- "bytes"
    broken <- rawToChar(as.raw(c(0x61,0xe2,0x82,0x22,0xc3,0xb8,0xff,0x0a,0xe2,0x82)))
    Encoding(broken) <- "bytes"
    d <- data.frame(valid=x[c(1,1,3)], mixed=x, broken=c(broken, "", NA))
    View(d)`);
    assert.ifError((await r.read()).result.error);
    const read = await viewer(r)({facet: 0, full: true});
    assert.ifError(read.error);
    assert.deepEqual(read.table.columns[0].cells, ['ø', 'ø', null]);
    assert.deepEqual(read.table.columns[1].cells, ['ø', '<ff>', null]);
    assert.deepEqual(read.table.columns[2].cells, ['a<e2><82>"ø<ff>\n<e2><82>', '', null]);
    assert.deepEqual(read.table.facet.values, [['ø', 2]]);
    assert.match((await viewer(r)({facet: 1, full: true})).error, /utf-8/i);
    assert.deepEqual((await viewer(r)({})).table.columns[0].cells, ['ø', 'ø', null]);
    r.send('cat(Sys.getpid())');
    assert.equal((await r.read()).output, String(r.pid));
  });

  test('deferred columns, integer NA and histogram boundaries retain R semantics', async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send('d <- data.frame(i=c(NA_integer_,2L,1L), s=as.character(1:3), x=c(0.1234567890123456,1,2)); View(d)');
    assert.ifError((await r.read()).result.error);
    assert.equal((await table({search: 'nan'})).table.rows, 0);
    assert.deepEqual((await table({sort: 1, down: true})).table.names, ['3', '2', '1']);
    const {min, max} = (await table({facet: 2})).table.facet.bins[0];
    assert.equal(min, 0.1234567890123456);
    assert.deepEqual((await table({filters: [{col: 2, name: 'x', min, max}]})).table.names, ['1']);
    r.send('d <- d[,FALSE,drop=FALSE]');
    assert.ifError((await r.read()).result.error);
    assert.equal((await table({search: 'x'})).table.rows, 0);
  });

  test('an explicit NA factor level keeps its rank apart from missing codes', async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send(`d <- data.frame(f=structure(c(NA_integer_,2L,1L,3L), levels=c("a",NA,"z"), class="factor"))
    View(d); cat(order(d$f, decreasing=TRUE))`);
    const opened = await r.read();
    assert.deepEqual(opened.result.table.columns[0].cells, [null, null, 'a', 'z']);
    const sorted = (await table({sort: 0, down: true, facet: 0})).table;
    assert.deepEqual(sorted.names, opened.output.split(' '));
    assert.equal(sorted.facet.missing, 2);
    assert.deepEqual((await table({filters: [{col: 0, name: 'f', missing: true}]})).table.names, ['1', '2']);
  });

  test('filters, order and counts in the viewer agree with R', {timeout: 60000}, async t => {
    const r = await start(t);
    const table = viewer(r);
    const names = async (window: Json) => (await table(window)).table.names.map(Number);
    // R is the reference for every expected result.
    const expected = async (code: string) => {
      r.send(`cat(${code})`);
      return (await r.read()).output.split(' ').filter(Boolean).map(Number);
    };
    r.send(`set.seed(4); n <- 60
    d <- data.frame(num = c(round(rnorm(n - 3), 1), NA, NaN, Inf),
      word = sample(c("Åse","åse","aase","Aase","Ærø","Øl","øl","Zebra","zebra","Abe","abe","é","ez","", NA), n, TRUE),
      level = factor(sample(c("low","mid","high",NA), n, TRUE), c("low","mid","high")),
      day = as.Date("2026-03-28") + sample(0:5, n, TRUE),
      time = as.POSIXct("2026-03-28 23:30", tz = "Europe/Copenhagen") + 1800 * (n:1))
    View(d)`);
    const {columns} = (await r.read()).result.table;
    assert.deepEqual(
      columns.map((c: Json) => c.shape),
      ['number', 'text', 'text', 'date', 'time']
    );

    for (const [col, name] of ['num', 'word', 'level', 'day', 'time'].entries()) {
      for (const down of [false, true]) {
        const order = await expected(`order(d$${name}, decreasing = ${down ? 'TRUE' : 'FALSE'})`);
        assert.deepEqual(await names({sort: col, down}), order, `${name} ${down}`);
      }
    }
    const both = [
      {col: 0, name: 'num', min: -0.5, max: 1},
      {col: 2, name: 'level', values: ['low', 'high']}
    ];
    const full = await expected('order(d$num)');
    const filtered = await expected(
      '{k <- which(d$num >= -0.5 & d$num <= 1 & d$level %in% c("low","high")); k[order(d$num[k])]}'
    );
    assert.deepEqual(await names({sort: 0}), full);
    assert.deepEqual(await names({filters: both, sort: 0}), filtered);
    const restored = (await table({sort: 0, facet: 2})).table;
    assert.deepEqual(restored.names.map(Number), full);
    assert.equal(
      restored.facet.values.reduce((n: number, [, count]: [string, number]) => n + count, restored.facet.missing),
      full.length
    );
    assert.deepEqual(
      await names({filters: [{col: 1, name: 'word', text: 'ØL'}]}),
      await expected('which(tolower(d$word) == "øl")')
    );
    assert.deepEqual(
      await names({filters: [{col: 0, name: 'num', missing: true}]}),
      await expected('which(is.na(d$num))')
    );
    assert.deepEqual(
      await names({filters: [{col: 2, name: 'level', missing: false}]}),
      await expected('which(!is.na(d$level))')
    );
    // 02:00 to 03:00 does not exist on this clock. The filter uses the times that are shown.
    const clock = (text: string) => Date.parse(text + 'Z') / 1000;
    const night = {col: 4, name: 'time', min: clock('2026-03-29T01:30'), max: clock('2026-03-29T03:30')};
    assert.deepEqual(
      await names({filters: [night]}),
      await expected('which(format(d$time, "%d %H:%M") >= "29 01:30" & format(d$time, "%d %H:%M") <= "29 03:30")')
    );

    const {facet, rows, total} = (await table({filters: both, facet: 2})).table;
    const [passing] = await expected('sum(d$num >= -0.5 & d$num <= 1, na.rm = TRUE)');
    assert.equal(
      facet.values.reduce((n: number, [, count]: [string, number]) => n + count, facet.missing),
      passing
    );
    assert.ok(
      facet.values.some(([value]: [string]) => value === 'mid'),
      'A column lists values its own filter hides'
    );
    assert.ok(total === 60 && rows < 60);
    const {bins, missing} = (await table({facet: 0})).table.facet;
    assert.ok(bins.some((bin: Json) => !bin.count));
    assert.ok(bins.every((bin: Json) => Number.isFinite(bin.min) && Number.isFinite(bin.max)));
    assert.deepEqual([missing, bins.reduce((n: number, bin: Json) => n + bin.count, 0)], [2, 57]);
    const bin = bins.find((bin: Json) => bin.count > 1);
    const inside = [{col: 0, name: 'num', min: bin.min, max: bin.max}];
    assert.equal((await table({filters: inside})).table.rows, bin.count);

    r.send('names(d)[1] <- "other"');
    await r.read();
    assert.match((await table({filters: both})).error, /Column num changed/);
    assert.match((await table({sort: 9})).error, /Column 10 no longer exists/);
    r.send({table: {row: -1}});
    assert.equal((await r.read()).rejected, 'Invalid query');
    r.send('nrow(d)');
    assert.match((await r.read()).output, /^\[1\] 60\r?\n$/);
    if (process.platform === 'win32') {
      for (const locale of ['English_United States.utf8', 'Danish_Denmark.utf8', 'German_Germany.utf8']) {
        r.send(`stopifnot(nzchar(Sys.setlocale("LC_COLLATE", "${locale}"))); cat(order(d$word))`);
        const reference = await r.read();
        assert.equal(reference.result.error, null);
        assert.equal((await table({facet: 1})).table.rows, 60);
        assert.deepEqual(await names({sort: 1}), reference.output.split(' ').map(Number), locale);
      }
    }
  });
});
