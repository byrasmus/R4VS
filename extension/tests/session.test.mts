import test, {type TestContext} from 'node:test';
import {binary, out as build, fileMarker} from '../../runtime/tests/processes.mts';
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import path from 'node:path';
import {Readable} from 'node:stream';
import {pathToFileURL} from 'node:url';
import {once} from 'node:events';
import {existsSync} from 'node:fs';
import fs from 'node:fs/promises';
import {tmpdir, availableParallelism} from 'node:os';
import {inflateSync} from 'node:zlib';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;
const {parseReply, readReplies}: typeof import('../src/reply.ts') = await import(
  pathToFileURL(path.join(build, 'reply.js')).href
);
const {
  buildSourceCall,
  errorMessage,
  formatRHistory,
  hostPath,
  isOutsideRelative,
  isPlumberScript,
  opensInCode,
  parseRHistory,
  runtimeBinary
}: typeof import('../src/runtime.ts') = await import(pathToFileURL(path.join(build, 'runtime.js')).href);
const {
  buildAttachCall,
  buildDetachCall,
  buildInstallCall,
  buildRemoveCall,
  buildRenvCall,
  buildUpdateCall,
  parsePackageNames
}: typeof import('../src/packages.ts') = await import(pathToFileURL(path.join(build, 'packages.js')).href);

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
  if (executable === binary) assert.equal(ready.embedded, true);
  async function readResult() {
    const first = await read();
    return first.running ? read() : first;
  }
  let id = 0;
  function send(command: unknown, origin = 'user', target = session, requestId = ++id, pane?: unknown) {
    child.stdin.write(JSON.stringify({v, session: target, command, id: requestId, origin, pane}) + '\n');
    return requestId;
  }
  return {
    send,
    read,
    readResult,
    session,
    ready,
    pid: ready.pid,
    interrupt: ready.interrupt,
    stdout: child.stdout,
    exited
  };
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
      assert.equal(r.ready.embedded, true);
      r.send(`lib <- dirname(getNamespaceInfo("jsonlite", "path"))
    stopifnot(!lib %in% .libPaths(), !"package:jsonlite" %in% search())
    cat(normalizePath(lib))
    View(data.frame(x = 1:4))`);
      const first = await r.read();
      assert.equal(first.result.error, null);
      assert.equal(path.resolve(first.output), path.resolve(out, 'r-library'));
      r.send({diagnostics: {packages: ['jsonlite']}});
      const {diagnostics} = (await r.read()).result;
      assert.equal(diagnostics.packages[0].installed, true);
      assert.ok(diagnostics.packages[0].version);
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

  test('shared host path and error helpers handle edge cases portably', () => {
    assert.equal(isOutsideRelative(''), false);
    assert.equal(isOutsideRelative('a.R'), false);
    assert.equal(isOutsideRelative('..notes'), false);
    assert.equal(isOutsideRelative(path.join('..notes', 'a.R')), false);
    assert.equal(isOutsideRelative('..'), true);
    assert.equal(isOutsideRelative(path.join('..', 'a.R')), true);
    assert.equal(isOutsideRelative(path.resolve('a.R')), true);
    assert.equal(
      runtimeBinary({fsPath: path.join('ext', 'root')}),
      path.join('ext', 'root', 'out', process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime')
    );
    if (process.platform === 'win32') {
      assert.equal(hostPath('c:\\Users\\før\\app.R'), 'C:/Users/før/app.R');
    } else {
      assert.equal(hostPath('/tmp/a\\b/app.R'), '/tmp/a\\b/app.R');
    }
    assert.equal(errorMessage(new Error('boom')), 'boom');
    assert.equal(errorMessage('plain'), 'plain');
    assert.deepEqual(parseRHistory('x <- 1\r\n\r\n  \nmean(x) # æøå\rnext_cmd\n'), [
      'x <- 1',
      'mean(x) # æøå',
      'next_cmd'
    ]);
    assert.equal(
      formatRHistory([{text: 'x <- 1\r\n'}, {text: '  '}, {text: 'a\rb'}, {text: 'mean(x)'}]),
      'x <- 1\na\nb\nmean(x)\n'
    );
    assert.equal(formatRHistory([]), '');
    const viewer = (filenamePattern: string, priority?: string | {textEditor: string}) => ({
      packageJSON: {contributes: {customEditors: [{priority, selector: [{filenamePattern}]}]}}
    });
    const pdf = viewer('*.pdf', {textEditor: 'builtin'});
    for (const [file, extensions, expected] of [
      ['plot.png', [], true],
      ['plot.SVG', [], true],
      ['plot.PDF', [{packageJSON: {}}], false],
      ['plot.PDF', [{packageJSON: {}}, pdf], true],
      ['plot.tiff', [pdf, viewer('*', 'option')], false],
      ['plot.tiff', [viewer('*.{tif,tiff}')], true]
    ] as const)
      assert.equal(opensInCode(path.join('før', file), extensions), expected, file);
  });

  test('rejects mismatched protocol versions and ambiguous Console acknowledgements', () => {
    const frame = {v: 2, session: 'a'.repeat(32), id: 1, continuation: false};
    const prompt = {...frame, continuation: undefined, owner: 3, prompt: 1, kind: 'input', question: ''};
    assert.equal(parseReply(JSON.stringify(prompt)).prompt, 1);
    const frames = [
      {name: 'g', path: 'C:/proj/a.R', line: 3, end: 4},
      {name: '.GlobalEnv', path: null, line: null, end: null}
    ];
    const here = {start: 2, text: 'g <- function() {'};
    const scope = {frame: 1, frames, here, objects: [{name: 'x', kind: 'double', sample: '41'}]};
    const paused = {...prompt, kind: 'debug', segment: '', scope};
    assert.deepEqual(parseReply(JSON.stringify(paused)).scope, scope);
    for (const change of [
      {frame: 3},
      {frames: []},
      {frames: [{...frames[0], end: 2}]},
      {frames: [{...frames[0], end: null}]},
      {here: {start: 0, text: ''}},
      {objects: [{...scope.objects[0], value: 'private'}]}
    ])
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
    // Splitting right after the record separator must decode cleanly on the single-chunk fast path.
    const splitAtSep = readReplies(Readable.from([prefix, Buffer.from(text + '\n')]));
    assert.equal((await splitAtSep.next()).value.tableText, text);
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
    assert.equal(before, '1');
    const header = await viewer(r)({summaries: [0]});
    assert.equal(header.table.summaries[0].bins[0].min, 1);
    r.send({table: {row: 0, col: 0, down: false, search: '', filters: [], full: true}}, 'agent');
    const denied = (await r.read()).result;
    assert.match(denied.error, /active binding/);
    assert.ok(!denied.table);
    const copy = await viewer(r)({copy: {row: 0}});
    assert.match(copy.error, /active binding/);
    assert.ok(!copy.exported);
    r.send('cat(reads)');
    assert.equal((await r.read()).output, before);
    assert.match((await viewer(r)({summaries: [0]})).error, /active binding/);
    const delayed = 'rm(dynamic); delayedAssign("dynamic", {reads <- reads + 1L; data.frame(id=222)})';
    for (const replace of ['rm(dynamic); dynamic <- data.frame(id=111)', delayed]) {
      r.send(replace);
      assert.equal((await r.read()).result.error, null);
      assert.match((await viewer(r)({summaries: [0]})).error, /active binding/);
    }
    r.send('rm(dynamic); dynamic <- data.frame(id=333); View(dynamic)');
    assert.equal((await r.read()).result.table.columns[0].cells[0], '333');
    r.send(delayed);
    assert.equal((await r.read()).result.error, null);
    assert.match((await viewer(r)({summaries: [0]})).error, /Run View again/);
    r.send('cat(reads)');
    assert.equal((await r.read()).output, before);
  });

  test('R names what joins a plot with + when a package is loaded', {timeout: 60000}, async t => {
    const r = await start(t);
    r.send('1');
    assert.deepEqual((await r.read()).result.layers, []);
    r.send('invisible(loadNamespace("ggplot2")); before <- ggplot2::last_plot()');
    const {error, layers} = (await r.read()).result;
    assert.equal(error, null);
    for (const name of ['+', '%+%', 'ggplot', 'geom_point', 'labs', 'theme_bw']) assert.ok(layers.includes(name), name);
    for (const name of ['lm', '&', '*']) assert.ok(!layers.includes(name), name);
    r.send('stopifnot(identical(before, ggplot2::last_plot()))');
    const after = (await r.read()).result;
    assert.equal(after.error, null, "asking for the names keeps the user's last plot");
    assert.equal(after.layers, undefined, 'the names are only sent when they change');
    // A package that builds on ggplot2 adds what it defines, but not the pipe and verbs it passes on.
    r.send(`local({
  dir <- tempfile(); lib <- file.path(dir, "lib"); dir.create(lib, recursive = TRUE); on.exit(unlink(dir, recursive = TRUE))
  source <- file.path(dir, "plus"); dir.create(file.path(source, "R"), recursive = TRUE)
  writeLines(c("Package: plus", "Version: 1.0", "Title: T", "Description: D.", "License: GPL-3", "Author: A", "Maintainer: A <a@example.org>", "Imports: ggplot2, stats"), file.path(source, "DESCRIPTION"))
  writeLines(c("import(ggplot2)", "importFrom(stats, filter)", 'export(geom_plus, filter, "%own%")'), file.path(source, "NAMESPACE"))
  writeLines(c("geom_plus <- function(...) ggplot2::geom_point(...)", "\`%own%\` <- function(a, b) a"), file.path(source, "R", "plus.R"))
  stopifnot(system2(file.path(R.home("bin"), "R"), c("CMD", "INSTALL", "--no-docs", "--no-multiarch", "--no-test-load", paste0("--library=", shQuote(lib)), shQuote(source)), stdout = FALSE, stderr = FALSE) == 0)
  loadNamespace("plus", lib.loc = lib)
})`);
    const added = (await r.read()).result;
    assert.equal(added.error, null);
    assert.ok(added.layers.includes('geom_plus'));
    for (const name of ['filter', '%own%']) assert.ok(!added.layers.includes(name), name);
  });

  test('Environment sends names as code exactly when R cannot read them bare', async t => {
    const r = await start(t);
    const names = ['x²', 'my df', 'a`); stop("ran"); (`\\', 'a\nb', '🐧', '.1', '_x', 'if', 'NA', 'function'];
    // R reads ... and ..1 as the same names with and without quotes.
    const bare = ['...', '..1', 'df', 'målinger.2026', '.x', '..x', 'return', 'T', 'x١'];
    const list = JSON.stringify([...names, ...bare]);
    r.send(`for (n in jsonlite::fromJSON(${JSON.stringify(list)})) assign(n, data.frame(a = n))
rm(n)`);
    const {error, objects} = (await r.read()).result;
    assert.equal(error, null);
    const codes = new Map<string, string | undefined>(objects.map((o: Json) => [o.name, o.code]));
    for (const name of bare) assert.ok(codes.has(name) && !codes.get(name), name);
    // R parses each code to the one name it stands for.
    const pairs = JSON.stringify(names.map(name => [name, codes.get(name)]));
    r.send(`p <- jsonlite::fromJSON(${JSON.stringify(pairs)})
cat(mapply(function(n, code) identical(as.list(parse(text = code, keep.source = FALSE)), list(as.name(n))), p[, 1], p[, 2]))`);
    assert.equal((await r.read()).output, names.map(() => 'TRUE').join(' '));
    for (const name of names.slice(0, 5)) {
      r.send(`View(${codes.get(name)})`);
      const {error, table} = (await r.read()).result;
      assert.deepEqual([error, table?.total], [null, 1], name);
    }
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

  test('full reads stream ordered character columns and explicit row names across batches', async t => {
    const r = await start(t);
    r.send(`n <- 300L
      labels <- sprintf("t%03d", seq_len(n))
      labels[1L] <- NA_character_
      labels[2L] <- "æøå"
      raw_bad <- "x\\xffy"
      Encoding(raw_bad) <- "bytes"
      labels[3L] <- raw_bad
      df <- data.frame(id = seq_len(n), label = labels, stringsAsFactors = FALSE)
      rownames(df) <- sprintf("ræk_%03d", seq_len(n))
      View(df)`);
    assert.equal((await r.read()).result.error, null);
    const table = viewer(r);
    const sorted = {sort: 0, down: true, filters: [{col: 0, name: 'id', min: 1, max: 270}]};
    const full = (await table({...sorted, full: true})).table;
    assert.equal(full.rows, 270);
    assert.equal(full.name_order, undefined);
    assert.equal(full.names.length, 270);
    assert.equal(full.names[0], 'ræk_270');
    assert.equal(full.names[269], 'ræk_001');
    assert.equal(full.columns[1].cells[0], 't270');
    assert.equal(full.columns[1].cells[267], 'x<ff>y');
    assert.equal(full.columns[1].cells[268], 'æøå');
    assert.equal(full.columns[1].cells[269], null);
    const empty = (await table({filters: [{col: 0, name: 'id', min: 999}], full: true})).table;
    assert.equal(empty.rows, 0);
    assert.deepEqual(empty.names, []);
    assert.deepEqual(empty.columns[1].cells, []);
    r.send('cat(Sys.getpid())');
    assert.equal((await r.read()).output, String(r.pid));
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
      const started = fileMarker(dir, name);
      const marker = JSON.stringify(path.join(dir, name));
      const id = r.send(code(`invisible(file.create(${marker}))`), origin);
      await started;
      assert.ok(existsSync(path.join(dir, name)));
      return id;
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
    const early = /^Interrupted(?:\. Code may have changed objects\. Inspect before rerunning\.)?$/;
    const large = r.send('#' + 'x'.repeat(1_000_000) + '\nSys.sleep(5); missed <- TRUE', 'agent');
    await interrupted(large, 'agent', early);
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
      if (result.result.error) assert.match(result.result.error, early);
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
        const started = fileMarker(dir, marker);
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
    const second = await r.readResult();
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
    // The page refuses an image drawn at another scale than it asked for, so every digit must come back.
    const exact = {width: 700, height: 500, scale: 0.9973753280839895};
    r.send({render: {plot: 'p1', ...exact, pane: false}});
    assert.equal((await r.read()).result.render.scale, exact.scale);
    r.send('cat(identical(dev.cur(), mine)); invisible(dev.off()); plot(2:1)');
    const next = await r.read();
    assert.equal(next.output, 'TRUE', "a render leaves the user's device selected");
    assert.deepEqual(
      next.result.render,
      {width: 1300, height: 700, scale: 2, colors: null},
      'only a pane render sets the next plot size'
    );
    const file = path.join(dir, 'plot æ %03d.png');
    r.send({export: {plot: 'p1', format: 'png', width: 1200, height: 800, scale: 1, path: file}}, 'agent');
    const exported = await r.read();
    assert.equal(exported.result.exported.bytes, (await fs.stat(file)).size);
    assert.deepEqual(size(await fs.readFile(file)), [1200, 800]);
    assert.deepEqual(await fs.readdir(dir), [path.basename(file)]);
    const original = await fs.readFile(file);
    const marker = path.join(dir, 'replaying');
    r.send(`replaying <- FALSE; plot(3); recordGraphics(if (replaying) {
      if (fail) stop("device replay failed")
      file.create(${JSON.stringify(marker)})
      Sys.sleep(60)
    }, list(), .GlobalEnv)`);
    const recorded = (await r.read()).result.plot;
    const replay = {export: {plot: recorded, format: 'png', width: 800, height: 600, scale: 1, path: file}};
    r.send('replaying <- TRUE; fail <- TRUE');
    assert.ifError((await r.read()).result.error);
    r.send(replay);
    assert.match((await r.read()).result.error, /device replay failed/);
    assert.deepEqual(await fs.readFile(file), original);
    r.send('fail <- FALSE');
    assert.ifError((await r.read()).result.error);
    const started = fileMarker(dir, 'replaying');
    const id = r.send(replay, 'agent');
    await started;
    r.send({interrupt: id}, 'agent');
    assert.equal((await r.read()).interrupting, id);
    assert.match((await r.read()).result.error, /Interrupted/);
    assert.deepEqual(await fs.readFile(file), original);
    assert.deepEqual((await fs.readdir(dir)).sort(), [path.basename(file), 'replaying']);
    const percent = path.join(dir, '100% plot%03d');
    await fs.mkdir(percent);
    for (const format of ['png', 'jpeg', 'tiff', 'svg', 'pdf']) {
      const pathName = path.join(percent, 'page%03d.' + format);
      r.send({export: {plot: 'p1', format, width: 800, height: 600, scale: 1, path: pathName}});
      const result = (await r.read()).result;
      assert.ifError(result.error);
      assert.equal(result.exported.bytes, (await fs.stat(pathName)).size);
    }
    assert.deepEqual((await fs.readdir(dir)).sort(), [path.basename(percent), path.basename(file), 'replaying']);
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
    const tif = path.join(dir, 'p.tif');
    r.send({export: {plot: 'p1', format: 'tiff', width: 1200, height: 800, scale: 1, path: tif}});
    assert.ifError((await r.read()).result.error);
    const tifHead = (await fs.readFile(tif)).subarray(0, 4);
    assert.ok(
      tifHead.equals(Buffer.from([0x49, 0x49, 0x2a, 0x00])) || tifHead.equals(Buffer.from([0x4d, 0x4d, 0x00, 0x2a])),
      'the exported TIFF starts with a valid TIFF header'
    );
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
    assert.match((await define('---\nparams:\n  n: !r stop("nej")\n---')) ?? '', /written as code failed[^]*nej/);
    assert.match((await define('---\nparams:\n  n: !r 1 +\n---')) ?? '', /written as code failed/);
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
    // A non-pane view (Zoom or chunk window) also reuses its own cached raster on theme switches
    // without overwriting the pane's cached raster or size.
    const zoom = {plot: 'p2', width: 360, height: 240, scale: 1, pane: false};
    r.send({render: {...zoom, colors}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], '1e1e1e');
    r.send({render: {...zoom, colors: [0xffffff, 0]}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], 'ffffff');
    r.send({render: {...pane, width: 310, colors: [0, 0xffffff]}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], '000000');
    r.send('cat(draws)');
    assert.equal(
      (await r.read()).output,
      '3',
      'non-pane theme switch reuses its raster and preserves the pane raster cache'
    );
    // Two distinct plots with identical pixels at the same pane size must still cache in extra_raster.
    r.send('plot(2:1)');
    assert.equal((await r.read()).result.plot, 'p3');
    r.send({render: {plot: 'p2', width: 310, height: 200, scale: 1, pane: false, colors}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], '1e1e1e');
    r.send({render: {plot: 'p2', width: 310, height: 200, scale: 1, pane: false, colors: [0xffffff, 0]}});
    assert.equal(pixels(Buffer.from((await r.read()).image))[0], 'ffffff');
    r.send('cat(draws)');
    assert.equal(
      (await r.read()).output,
      '4',
      'non-pane cache matches by plot identity rather than deep pixel equality'
    );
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
    r.send({forget: {plot: 'p2'}});
    assert.ifError((await r.read()).result.error);
    r.send({render: {...zoom, colors}});
    assert.ok((await r.read()).result.error, 'removing a plot drops both pane and non-pane caches');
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
    assert.equal((await r.readResult()).output, r.pid + ' 15');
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
    assert.equal((await r.readResult()).output, r.pid + ' 0 42');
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
      assert.equal(r.ready.embedded, undefined);
      r.send({owner: 1, console: 'unexpected <- TRUE; sum('});
      assert.match((await r.read()).rejected, /native library/);
      r.send({owner: 1, console: 'cat(Sys.getpid(), exists("unexpected", .GlobalEnv, inherits=FALSE))'});
      assert.equal((await r.read()).continuation, false);
      assert.equal((await r.read()).output, r.pid + ' FALSE');
    } finally {
      t.after(() => fs.rm(dir, {recursive: true, force: true}));
    }
  });

  test('embedded kernel handles explicit R paths, Windows casing and installed R 4.x versions', async t => {
    const installs: {version: string; path: string; default?: boolean}[] = JSON.parse(
      execFileSync(binary, ['--find-r'], {encoding: 'utf8'})
    );
    const r42Plus = installs.filter(item => {
      const [maj, min] = item.version.split('.').map(Number);
      return maj === 4 && (min ?? 0) >= 2;
    });
    assert.ok(r42Plus.length >= 1, 'Expected at least one installed R 4.2+');
    const targets = r42Plus.map(item => item.path);
    if (process.platform === 'win32') {
      const first = targets[0]!;
      targets.push(path.join(path.dirname(first), path.basename(first).toLowerCase()));
    }
    for (const rPath of targets) {
      const child = spawn(binary, [rPath], {stdio: ['pipe', 'pipe', 'inherit']});
      const exited = once(child, 'close');
      t.after(async () => {
        child.stdin.end();
        await exited;
      });
      const replies = readReplies(child.stdout);
      const {value: startup}: {value: Json} = await replies.next();
      assert.equal(startup.ready.embedded, true, `expected embedded mode for ${rPath}`);
      child.stdin.write(
        JSON.stringify({v: 2, session: startup.session, id: 1, origin: 'user', command: 'cat(interactive())'}) + '\n'
      );
      const {value: reply}: {value: Json} = await replies.next();
      assert.equal(reply.output, 'TRUE');
      child.stdin.end();
      await exited;
    }
  });

  test('Diagnostics query reports live R, packages and external tools without mutating .GlobalEnv', async t => {
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-diag-tools-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));
    const exe = process.platform === 'win32' ? '.exe' : '';
    const fakeQuarto = path.join(dir, 'quarto' + exe);
    const pandocDir = path.join(dir, 'pandoc-bin');
    const fakePandoc = path.join(pandocDir, 'pandoc' + exe);
    await fs.mkdir(pandocDir);
    await fs.writeFile(fakeQuarto, '');
    await fs.writeFile(fakePandoc, '');

    const r = await start(t, {
      ...process.env,
      QUARTO_PATH: fakeQuarto,
      QUARTO_PANDOC: pandocDir
    });
    const names = ['jsonlite', 'nonexistent_r4vs_pkg', 'jsonlite'];
    r.send({diagnostics: {packages: names}}, 'user');
    const reply = await r.read();
    assert.ifError(reply.rejected);
    const {diagnostics, error, count} = reply.result;
    assert.ifError(error);
    assert.equal(count, 0);
    assert.equal(diagnostics.interactive, true);
    assert.deepEqual(
      diagnostics.packages.map((pkg: Json) => pkg.name),
      names
    );
    assert.deepEqual(diagnostics.packages[1], {name: names[1], installed: false, version: null});
    assert.deepEqual(diagnostics.packages[2], diagnostics.packages[0]);
    assert.equal(diagnostics.packages[0].installed, true);
    assert.equal(path.resolve(diagnostics.tools.quarto), path.resolve(fakeQuarto));
    assert.equal(path.resolve(diagnostics.tools.pandoc), path.resolve(fakePandoc));
    r.send(`local({
      py <- Sys.which(c("python", "python3"))
      stopifnot(
        identical(${JSON.stringify(diagnostics.rVersion)}, R.version.string),
        identical(c(${diagnostics.libPaths.map((p: string) => JSON.stringify(p)).join(', ')}), .libPaths()),
        ${diagnostics.totalInstalled} == length(unique(utils::installed.packages()[, "Package"])),
        identical(${JSON.stringify(diagnostics.packages[0].version)}, unname(getNamespaceVersion("jsonlite"))),
        identical(unname(py), c(${JSON.stringify(diagnostics.tools.python ?? '')}, ${JSON.stringify(diagnostics.tools.python3 ?? '')}))
      )
      # Verify project-marker filename rules match live installed Shiny & Plumber owners.
      if (requireNamespace("shiny", quietly = TRUE)) {
        d <- tempfile("r4vs-shiny-marker-")
        dir.create(d)
        on.exit(unlink(d, recursive = TRUE), add = TRUE)
        writeLines("function(input, output) {}", file.path(d, "SERVER.r"))
        writeLines("shiny::fluidPage()", file.path(d, "ui.R"))
        app <- shiny::shinyAppDir(d)
        stopifnot(inherits(app, "shiny.appobj"))
      }
      if (requireNamespace("plumber", quietly = TRUE)) {
        d2 <- tempfile("r4vs-plumber-marker-")
        dir.create(d2)
        on.exit(unlink(d2, recursive = TRUE), add = TRUE)
        writeLines("plumber::pr()", file.path(d2, "EntryPoint.r"))
        pr <- plumber::plumb(dir = d2)
        stopifnot(inherits(pr, "Plumber"))
      }
    })`);
    assert.ifError((await r.read()).result.error);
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
    assert.equal((await r.readResult()).output, '1 3 ' + r.pid);
    const quoted = await prompt('n <- 600L; "ø');
    r.send({owner, cancel: quoted});
    assert.equal((await r.read()).cancelled, true);
    r.send({owner, console: 'n <- 700L', continuation: quoted});
    assert.match((await r.read()).rejected, /Stale/);
    for (const console of ['n <- )', 'n <- "\\q"', 'stop("unexpected end of input")']) {
      r.send({owner, console});
      assert.equal((await r.read()).continuation, false);
      assert.ok((await r.readResult()).result.error);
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
    // Object sizes (bytes), expandable environments (without forcing promises/active bindings), and S4 slots.
    assert.ok(sample('df').bytes > 1_000_000, 'Expected byte size for 1M-row data.frame');
    assert.ok(sample('x').bytes > 1_000_000, 'Expected byte size for 1M-length ALTREP vector');
    r.send('labels <- as.character(1:1000000)');
    const labelBytes = (reply: Json) => reply.result.objects.find((item: Json) => item.name === 'labels').bytes;
    const initial = labelBytes(await r.read());
    r.send('unrelated <- 1');
    assert.equal(labelBytes(await r.read()), initial);
    r.send('labels[1000000] <- strrep("z", 5000)');
    assert.ok(labelBytes(await r.read()) > initial);
    r.send('rm(labels)');
    assert.ifError((await r.read()).result.error);
    // Native by-reference writes can keep the same R identity.
    r.send('cat(requireNamespace("data.table", quietly = TRUE))');
    if ((await r.read()).output === 'TRUE') {
      r.send('dt <- data.table::data.table(a = letters); labels <- dt$a');
      const before = labelBytes(await r.read());
      r.send(
        'data.table::set(dt, i = 26L, j = "a", value = strrep("z", 5000)); stopifnot(rlang::is_reference(dt$a, labels))'
      );
      const changed = await r.read();
      assert.ifError(changed.result.error);
      assert.ok(labelBytes(changed) > before);
    }
    r.send(`
      env_box <- new.env(parent = emptyenv())
      env_box$alpha <- 1:4
      delayedAssign("lazy_inside", stop("MUST NOT FORCE"), assign.env = env_box)
      makeActiveBinding("act_inside", function() stop("MUST NOT CALL"), env_box)
      methods::setClass("R4vsPerson", slots = c(name = "character", score = "numeric"))
      person <- methods::new("R4vsPerson", name = "Ada", score = 42.5)
    `);
    const snap2 = (await r.read()).result;
    assert.equal(snap2.error, null);
    const envObj = snap2.objects.find((item: Json) => item.name === 'env_box');
    assert.equal(envObj.kind, 'environment');
    assert.equal(envObj.length, 3);
    assert.ok(envObj.bytes > 0);
    const s4Obj = snap2.objects.find((item: Json) => item.name === 'person');
    assert.equal(s4Obj.kind, 'R4vsPerson');
    assert.equal(s4Obj.s4, true);
    assert.equal(s4Obj.length, 2);
    assert.ok(s4Obj.bytes > 0);
    r.send({object: {name: 'env_box'}}, 'agent');
    const envDetail = (await r.read()).result.detail;
    assert.equal(envDetail.total, 3);
    assert.deepEqual(
      envDetail.fields.find((f: Json) => f.name === 'alpha'),
      {
        name: 'alpha',
        kind: 'integer',
        preview: '1 2 3 4'
      }
    );
    assert.deepEqual(
      envDetail.fields.find((f: Json) => f.name === 'lazy_inside'),
      {
        name: 'lazy_inside',
        kind: 'promise',
        preview: ''
      }
    );
    assert.deepEqual(
      envDetail.fields.find((f: Json) => f.name === 'act_inside'),
      {
        name: 'act_inside',
        kind: 'active binding',
        preview: ''
      }
    );
    r.send({object: {name: 'person'}}, 'agent');
    const s4Detail = (await r.read()).result.detail;
    assert.deepEqual(s4Detail, {
      total: 2,
      fields: [
        {name: '@name', kind: 'character', preview: '"Ada"'},
        {name: '@score', kind: 'double', preview: '42.5'}
      ]
    });

    // B1 regression: captured function env with missing formal/..., empty env, missing S4 slot, and missing arg in .GlobalEnv.
    r.send(`
      e_empty <- new.env(parent = emptyenv())
      e_miss <- (function(a, ...) environment())()
      s4_missing_slot <- methods::new("R4vsPerson", name = "Bob", score = 10)
      attr(s4_missing_slot, "score") <- NULL
      rlang::env_poke(.GlobalEnv, "missing_global", quote(expr = ))
    `);
    const snap3 = (await r.read()).result;
    assert.equal(snap3.error, null);
    assert.equal(snap3.objects.find((item: Json) => item.name === 'missing_global')?.kind, 'unavailable');
    assert.equal(snap3.objects.find((item: Json) => item.name === 'e_empty')?.length, 0);
    r.send({object: {name: 'e_empty'}}, 'agent');
    assert.deepEqual((await r.read()).result.detail, {total: 0, fields: []});
    r.send({object: {name: 'e_miss'}}, 'agent');
    const missDetail = (await r.read()).result.detail;
    assert.equal(missDetail.total, 2);
    assert.deepEqual(
      missDetail.fields.find((f: Json) => f.name === 'a'),
      {
        name: 'a',
        kind: 'unavailable',
        preview: ''
      }
    );
    assert.deepEqual(
      missDetail.fields.find((f: Json) => f.name === '...'),
      {
        name: '...',
        kind: '...',
        preview: ''
      }
    );
    r.send({object: {name: 's4_missing_slot'}}, 'agent');
    assert.deepEqual((await r.read()).result.detail, {
      total: 2,
      fields: [
        {name: '@name', kind: 'character', preview: '"Bob"'},
        {name: '@score', kind: 'unavailable', preview: ''}
      ]
    });
    r.send({object: {name: 'missing_global'}}, 'agent');
    assert.match((await r.read()).result.error, /cannot be inspected safely/i);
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
    assert.match((await reference('../other', '')).error, /Invalid R package name/);
    // R renders its own markup, such as the name of R, Greek letters and S3 methods.
    const lm = (await reference('stats', 'lm')).reference;
    assert.match(lm.docs.find(([name]: [string]) => name === 'singular.ok')[1], /default in S but not in R\)/);
    const correlation = (await reference('stats', 'cor.test')).reference;
    assert.match(correlation.docs.find(([name]: [string]) => name === 'method')[1], /^a character string/);
    assert.match(correlation.docs.find(([name]: [string]) => name === 'exact')[1], /Kendall's tau and Spearman's rho/);
    assert.match(correlation.usage, /## Default S3 method:\s+cor\.test\(x, y,/);
    assert.match((await reference('splines', 'ns')).reference.usage, /intercept = FALSE/);
    const baseIndex = await reference('base', '');
    assert.equal(baseIndex.error, null);
    assert.ok(baseIndex.reference.exports.includes('sum'));
    const sumRef = (await reference('base', 'sum')).reference;
    assert.match(sumRef.usage, /sum\(\.\.\.,\s*na\.rm\s*=\s*FALSE\)/);
    assert.ok(sumRef.docs.some(([name, text]: [string, string]) => name === '...' && text.length > 0));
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
    assert.equal(stats.priority, 'base');
    assert.ok(stats.libPath && stats.libPath.length > 0);
    assert.equal(listed.result.objects, undefined);
    assert.equal(listed.result.attached, undefined);
    const page = (await r.read()).result.help;
    assert.equal(page.package, 'stats');
    assert.match(page.version, /^\d/);
    assert.match(page.html, /Fitting Linear Models/);
    assert.deepEqual(await r.read(), {v: 2, session: r.session, id: 4, turn: true});
    for (const candidate of [
      'dplyr',
      'data.table',
      'R6',
      'a',
      '1bad',
      'bad.',
      'bad_name',
      'pkg123',
      'Åland',
      'bad name!'
    ]) {
      r.send(`cat(grepl(paste0("^(", .standard_regexps()$valid_package_name, ")$"), ${JSON.stringify(candidate)}))`);
      const accepted = (await r.read()).output === 'TRUE';
      r.send({packageNames: ['stats', candidate]}, 'user');
      const error = (await r.read()).result.error;
      if (accepted) assert.equal(error, null, candidate);
      else assert.match(error, /Invalid R package name/, candidate);
    }
    for (const [text, expected] of [
      ['Package: addr\nTitle: Add\n  values\n', 'addr'],
      ['Package: my.pkg2\r\nVersion: 0.1.0\r\n', 'my.pkg2'],
      ['Package: addr\n  continuation', undefined],
      ['Package: addr\n\nPackage: other', undefined],
      ['Package: bad_name', undefined],
      ['Title: Not a package', undefined]
    ]) {
      r.send({description: {text}}, 'user');
      const {result} = await r.read();
      assert.equal(result.error, null);
      assert.equal(result.packageName, expected);
    }
    assert.deepEqual(parsePackageNames('dplyr, tidyr  dplyr'), ['dplyr', 'tidyr']);
    assert.throws(() => buildRemoveCall('stats', {priority: 'base'}), /Cannot remove base R package/);
    assert.throws(() => buildDetachCall('base'), /Cannot detach the base package/);
    assert.match(buildAttachCall('stats'), /library\("stats", character\.only = TRUE\)/);
    assert.match(buildInstallCall({packages: ['dplyr']}), /install\.packages\(c\("dplyr"\)/);
    assert.match(buildInstallCall({packages: ['dplyr'], repos: 'https://cran.example.org'}), /cran\.example\.org/);
    assert.match(buildInstallCall({packages: ['dplyr'], repos: 'file:///tmp/repo'}), /file:\/\/\/tmp\/repo/);
    assert.throws(() => buildInstallCall({packages: ['dplyr'], repos: 'ftp://bad.example'}), /Repository URL/);
    assert.throws(() => buildInstallCall({packages: ['dplyr'], archive: 'a.tar.gz'}), /not both/);
    assert.match(buildUpdateCall({packages: ['dplyr']}), /update\.packages\(ask = FALSE/);
    r.send({help: {topic: 'lm', package: 'stats', text: true}});
    const plain = (await r.read()).result.help;
    assert.equal(plain.package, 'stats');
    assert.equal(plain.version, stats.version);
    assert.match(plain.text, /Fitting Linear Models/);
    assert.match(plain.text, /lm\(formula/);
    assert.ok(plain.text.length > 5000, 'Rd2txt returns complete documentation without truncation');
    r.send({help: {topic: 'png', package: 'grDevices'}});
    assert.match((await r.read()).result.help.html, /PNG/);
    r.send({help: {topic: '', package: 'stats'}});
    assert.match((await r.read()).result.help.html, /stats\/help\/lm"/);
    r.send({help: {topic: '', package: 'grid', text: true}});
    const gridIndex = (await r.read()).result.help;
    assert.match(gridIndex.html, /Vignettes/);
    assert.match(gridIndex.html, /\.\.\/vignette\/grid"/);
    assert.ok(gridIndex.vignettes.some((v: Json) => v.item === 'grid'));
    r.send({help: {topic: '', package: 'grid', vignette: 'grid', text: true}});
    const gridVig = (await r.read()).result.help;
    assert.equal(gridVig.vignette, 'grid');
    assert.match(gridVig.vignetteFile, /grid\.pdf$/i);
    assert.ok(gridVig.text.length > 100);
    r.send({help: {topic: '', package: 'jsonlite', vignette: 'json-apis', text: true}});
    const htmlVig = (await r.read()).result.help;
    assert.equal(htmlVig.vignette, 'json-apis');
    assert.equal(
      htmlVig.vignetteFile ?? null,
      null,
      'HTML vignettes render inline in Help without launching external open'
    );
    assert.match(htmlVig.html, /<h1\b/i);
    assert.ok(htmlVig.text.length > 200);
    r.send({help: {topic: '', search: 'linear model', package: 'stats', text: true}});
    const searched = (await r.read()).result.help;
    assert.equal(searched.search, 'linear model');
    assert.ok(searched.matches.some((m: Json) => m.package === 'stats' && m.topic === 'lm'));
    assert.match(searched.html, /stats\/help\/lm"/);
    r.send({help: {topic: '', search: 'c++(', package: 'stats', text: true}});
    const metaSearch = await r.read();
    assert.equal(metaSearch.result.error, null, 'Regex metacharacters in help.search fall back safely');
    assert.equal(metaSearch.result.help.search, 'c++(');
    r.send('??stats::"linear model"');
    const qq = await r.read();
    assert.equal(qq.result.error, null);
    assert.equal(qq.result.help.search, 'linear model');
    assert.match(qq.result.help.html, /stats\/help\/lm"/);
    r.send('vignette(package = "grid")');
    const vigList = await r.read();
    assert.equal(vigList.result.error, null);
    assert.match(vigList.result.help.html, /grid\/vignette\/grid"/);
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
    // Interactive example() detection via R tools::Rd2ex + base::parse (read-only, does not mutate workspace):
    r.send({help: {topic: 'mean', package: 'base'}});
    const meanHelp = (await r.read()).result.help;
    assert.equal(meanHelp.hasExamples, true);
    assert.equal(
      meanHelp.exampleCode,
      'utils::example("mean", package = "base", character.only = TRUE, ask = FALSE, run.donttest = TRUE)'
    );
    // B3 regression: \donttest{}-only pages (like tools::file_ext) report hasExamples: true AND actually run!
    r.send({help: {topic: 'file_ext', package: 'tools'}});
    const dontTestHelp = (await r.read()).result.help;
    assert.equal(dontTestHelp.hasExamples, true);
    assert.equal(
      dontTestHelp.exampleCode,
      'utils::example("file_ext", package = "tools", character.only = TRUE, ask = FALSE, run.donttest = TRUE)'
    );
    // Pages with no examples or only \dontrun{} report hasExamples: false and omit exampleCode.
    for (const topic of ['base-package', 'Startup']) {
      r.send({help: {topic, package: 'base'}});
      const noEx = (await r.read()).result.help;
      assert.equal(noEx.hasExamples, false, `base::${topic} has no runnable examples`);
      assert.equal(noEx.exampleCode ?? null, null);
    }
    r.send('library(splines)');
    assert.ok((await r.read()).result.attached.includes('splines'));
    r.send('cat(x)');
    assert.equal((await r.read()).output, '1');
    // Running the generated exampleCode executes both standard and \donttest{}-only examples cleanly in non-interactive R.
    r.send(meanHelp.exampleCode);
    const exRun = await r.read();
    assert.equal(exRun.result.error, null);
    assert.match(exRun.output, /mean\(/);
    r.send(dontTestHelp.exampleCode);
    const dtRun = await r.read();
    assert.equal(dtRun.result.error, null);
    assert.match(dtRun.output, /list_files_with_exts/);
    assert.match(dtRun.output, /file_path_sans_ext/);
    assert.ok(!dtRun.output.includes('##D'), 'run.donttest = TRUE must execute \\donttest{} expressions');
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

  test('Exclude, column statistics and header summaries agree with R', async t => {
    const r = await start(t);
    r.send(`d <- data.frame(x = c(1:100, NA), g = factor(c(rep(c("a", "b"), 50), NA)), t = "æ"); View(d)`);
    assert.ifError((await r.read()).result.error);
    const read = viewer(r);
    const inside = {col: 0, name: 'x', min: 10, max: 20};
    const count = async (filters: Json[]) => (await read({filters})).table.rows;
    assert.equal(await count([inside]), 11);
    // Exclude keeps every other row, and missing values are other rows.
    assert.equal(await count([{...inside, exclude: true}]), 90);
    assert.equal(await count([{col: 0, name: 'x', missing: true, exclude: true}]), 100);
    assert.equal(
      await count([
        {...inside, exclude: true},
        {col: 1, name: 'g', values: ['a']}
      ]),
      45
    );
    const text = {col: 2, name: 't', text: 'Æ'};
    assert.deepEqual([await count([text]), await count([{...text, exclude: true}])], [101, 0]);

    const filters = [{...inside, exclude: true}];
    const {facet, filterCode} = (await read({filters, facet: 0})).table;
    r.send(
      'cat(encodeString(jsonlite::toJSON({x <- d$x[is.na(d$x) | d$x < 10 | d$x > 20]; x <- x[!is.na(x)]; list(distinct = length(unique(x)), min = min(x), median = median(x), mean = mean(x), max = max(x), sd = sd(x))}, auto_unbox = TRUE, digits = NA)))'
    );
    const expected = JSON.parse((await r.read()).output.replaceAll('\\"', '"'));
    for (const [name, value] of Object.entries(expected))
      assert.ok(Math.abs(facet.stats[name] - (value as number)) < 1e-9, name);
    assert.equal(facet.missing, 1);
    if (filterCode) {
      r.send(`cat(nrow(${filterCode}))`);
      assert.equal((await r.read()).output, '90');
    }

    // One request answers for several headers, over the rows the filters keep.
    const {summaries} = (await read({filters: [{col: 1, name: 'g', values: ['a']}], summaries: [1, 0]})).table;
    assert.deepEqual(
      summaries.map((s: Json) => [s.col, s.missing, s.distinct]),
      [
        [1, 0, 1],
        [0, 0, summaries[1].distinct]
      ]
    );
    assert.deepEqual(summaries[0].values[0], ['a', 50]);
    assert.equal(
      summaries[1].bins.reduce((n: number, bin: Json) => n + bin.count, 0),
      50
    );
    assert.ok((await read({summaries: [9]})).error);
    assert.equal(await count([]), 101);

    // A logical column reads as two names over R's own codes, in every operation.
    r.send('l <- data.frame(id = 1:5, ok = c(TRUE, NA, FALSE, TRUE, TRUE)); View(l)');
    assert.ifError((await r.read()).result.error);
    const [ok] = (await read({summaries: [1]})).table.summaries;
    assert.deepEqual(
      [ok.missing, ok.distinct, ok.values],
      [
        1,
        2,
        [
          ['TRUE', 3],
          ['FALSE', 1]
        ]
      ]
    );
    const ids = async (query: Json) => (await read(query)).table.columns[0].cells;
    assert.deepEqual(await ids({sort: 1}), ['3', '1', '4', '5', '2']);
    assert.deepEqual(await ids({filters: [{col: 1, name: 'ok', values: ['FALSE']}]}), ['3']);
    assert.deepEqual(await ids({search: 'tru'}), ['1', '4', '5']);
    // A matrix column shows a label for each row, so it has no numbers to describe.
    r.send('m <- data.frame(id = 1:3); m$m <- matrix(c(1, 2, 3, 100, 200, 300), 3); View(m)');
    assert.ifError((await r.read()).result.error);
    assert.equal((await read({facet: 1})).table.facet.stats, undefined);
    // The row count covers the values the list leaves out, and those no bar can show.
    r.send('many <- data.frame(t = sprintf("%03d", 1:150), x = c(Inf, NA, 1:148)); View(many)');
    assert.ifError((await r.read()).result.error);
    const listed = (await read({facet: 0})).table.facet;
    assert.deepEqual([listed.rows, listed.values.length], [150, 100]);
    assert.equal((await read({facet: 1})).table.facet.rows, 150);
    r.send('View(data.frame(ok = logical()))');
    assert.ifError((await r.read()).result.error);
    assert.deepEqual((await read({summaries: [0]})).table.summaries[0].values, []);
  });

  test('Every R 4 release has a label on the Console line', async t => {
    const manifest = JSON.parse(await fs.readFile(path.join(import.meta.dirname, '../package.json'), 'utf8'));
    const labels = new Map<string, string>(
      manifest.contributes.commands.map(({command, title}: Json) => [command, title])
    );
    const r = await start(t);
    r.send('cat(unique(utils::news()$Version), as.character(getRversion()))');
    const releases = (await r.read()).output.split(' ').filter((v: string) => /^[4-9]\.\d+\.\d+$/.test(v));
    assert.ok(releases.length > 10);
    for (const release of releases) assert.equal(labels.get('r4vs.rVersion.' + release), 'R ' + release);
  });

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

  test('viewer code reproduces filtered, sorted rows without replacing globals or guessing a snapshot name', async t => {
    const r = await start(t);
    const table = viewer(r);
    r.send('df <- head(mtcars, 10); View(df)');
    assert.ifError((await r.read()).result.error);
    const numeric = await table({sort: 0, down: true, filters: [{col: 0, name: 'mpg', min: 20}]});
    assert.ifError(numeric.error);
    r.send(`repro <- ${numeric.table.filterCode}
      stopifnot(nrow(repro) == ${numeric.table.rows}, identical(repro$mpg, sort(df$mpg[df$mpg >= 20], decreasing = TRUE)))`);
    assert.ifError((await r.read()).result.error);

    r.send('.d <- 42L; dup <- data.frame(x = 1:4, x = c("ØL", "vin", "øl", NA), check.names = FALSE); View(dup)');
    assert.ifError((await r.read()).result.error);
    const find = {search: 'øl', filters: [{col: 1, name: 'x', text: 'ØL'}], sort: 0, down: true};
    const filtered = await table(find);
    assert.ifError(filtered.error);
    assert.deepEqual(filtered.table.columns[0].cells, ['3', '1']);
    assert.equal((await table({...find, copy: {row: 1, col: 1}})).exported.text, 'ØL');
    assert.match((await table({...find, copy: {row: 2}})).error, /Row no longer exists/);
    r.send(`repro <- ${filtered.table.filterCode}
      stopifnot(identical(.d, 42L), identical(repro[[1]], c(3L, 1L)))
      View(head(dup))`);
    assert.ifError((await r.read()).result.error);
    const snapshot = await table({search: 'øl'});
    assert.ifError(snapshot.error);
    assert.equal(snapshot.table.filterCode, undefined);

    r.send(`d <- data.frame(id = 1:4, n = c(1e-4, NA, 0.3, 0.1 + 0.2),
      time = as.POSIXct("2024-01-01 01:00:00", tz = "Europe/Copenhagen") + 3600 * 0:3)
      View(d)`);
    assert.ifError((await r.read()).result.error);
    for (const [request, expected] of [
      [{search: '0.0001'}, ['1']],
      [{search: '01:00:00'}, ['1']],
      [{filters: [{col: 2, name: 'time', min: 1704070800, max: 1704070800}]}, ['1']],
      [{filters: [{col: 1, name: 'n', min: 0.1 + 0.2}]}, ['4']]
    ] as const) {
      const read = await table(request);
      assert.ifError(read.error);
      assert.deepEqual(read.table.columns[0].cells, expected);
      r.send(`repro <- ${read.table.filterCode}
        stopifnot(identical(repro$id, ${expected[0]}L))`);
      assert.ifError((await r.read()).result.error);
    }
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
    // Infinite POSIXct values have NA gmtoff in R and must stay non-missing in time filters.
    r.send(
      'tinf <- data.frame(t = structure(c(Inf, -Inf, NA_real_, as.numeric(as.POSIXct("2026-01-01", tz = "UTC"))), class = c("POSIXct", "POSIXt"), tzone = "Europe/Copenhagen")); View(tinf)'
    );
    assert.ifError((await r.read()).result.error);
    assert.deepEqual(await names({filters: [{col: 0, name: 't', missing: true}]}), [3]);
    assert.deepEqual(await names({filters: [{col: 0, name: 't', missing: false}]}), [1, 2, 4]);
    r.send('View(d)');
    assert.ifError((await r.read()).result.error);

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

  // The words mix what languages order differently: case, accents and digraphs. Windows contradicts
  // itself on hyphens and apostrophes, so R's own order of such words depends on where they start.
  test('text without hyphens sorts exactly as R sorts it in the language of the session', {timeout: 60000}, async t => {
    const r = await start(t);
    r.send(`set.seed(1)
part <- c("a", "A", "aa", "\\u00e5", "\\u00c6", "\\u00f8", "\\u00e4", "\\u00f6", "\\u00df", "ss", "\\u00e9", "e", "ch", "c", "\\u010d", "ll", "l", "i", "I", "\\u0131", " ", "_", "1", "10", "2", "\\u4e2d")
w <- data.frame(word = replicate(4000, paste(sample(part, sample(4, 1), TRUE), collapse = "")))
View(w)`);
    assert.equal((await r.read()).result.error, null);
    // What the C runtime of Windows orders by, plain bytes, and ICU, which R uses by itself elsewhere.
    const names = process.platform === 'win32' ? ['Danish', 'English', 'German', 'Swedish', 'Czech', 'Spanish'] : [];
    const locales = [
      'NULL',
      ...names.map(name => `stopifnot(nzchar(Sys.setlocale("LC_COLLATE", "${name}.utf8")))`),
      'Sys.setlocale("LC_COLLATE", "C")',
      ...['da_DK', 'en_US', 'de_DE', 'sv_SE', 'cs_CZ', 'nb_NO', 'zh_TW', 'ASCII'].map(
        name => `if (capabilities("ICU")) icuSetCollate(locale = "${name}")`
      )
    ];
    for (const locale of locales) {
      r.send(`invisible(${locale}); cat(order(w$word))`);
      const expected = await r.read();
      assert.equal(expected.result.error, null);
      const order = expected.output.split(' ').map(Number);
      for (const row of [0, 1000, 2500, 3900]) {
        r.send({table: {row, col: 0, search: '', filters: [], sort: 0, down: false}});
        const {names} = (await r.read()).result.table;
        assert.deepEqual(names.map(Number), order.slice(row, row + 100), `${locale} from row ${row}`);
      }
    }
    // Rules that R4VS cannot follow are refused, not replaced by others.
    r.send('if (capabilities("ICU")) icuSetCollate(locale = "de@collation=phonebook"); cat(capabilities("ICU"))');
    if ((await r.read()).output.trim() === 'TRUE') {
      r.send({table: {row: 0, col: 0, search: '', filters: [], sort: 0, down: true}});
      assert.match((await r.read()).result.error, /phonebook/);
    }
  });

  test('Data Viewer exports all filtered and sorted rows directly from R memory as CSV and Excel (.xlsx)', async t => {
    const r = await start(t);
    const outDir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-data-exp-'));
    t.after(() => fs.rm(outDir, {recursive: true, force: true}));

    // Exceed former 100-row x 30-column window cap with Danish UTF-8, quotes, commas, newlines, NA, Inf, NaN, and booleans.
    r.send(`
      n <- 310L
      df <- data.frame(
        id = seq_len(n),
        label = ifelse(seq_len(n) %% 5L == 0L, NA_character_, paste0("ræk, \\"æøå\\" #", seq_len(n))),
        score = c(Inf, -Inf, NaN, NA_real_, seq_len(n - 4L) * 0.5),
        ok = c(TRUE, FALSE, NA, rep(c(TRUE, FALSE), length.out = n - 3L)),
        stringsAsFactors = FALSE
      )
      for (k in seq_len(31L)) df[[paste0("extra_", k)]] <- seq_len(n) + k
      rownames(df) <- paste0("røw_", seq_len(n))
      View(df)
      if (capabilities("profmem")) invisible(tracemem(df$label))
    `);
    assert.equal((await r.read()).result.error, null);

    const csvPath = path.join(outDir, 'eksport_æøå.csv').replaceAll('\\', '/');
    const xlsxPath = path.join(outDir, 'eksport_æøå.xlsx').replaceAll('\\', '/');
    const query = {
      row: 0,
      col: 0,
      full: true,
      sort: 0,
      down: true,
      search: '',
      filters: [{col: 0, name: 'id', min: 1, max: 260, text: '', values: []}]
    };

    // Export filtered + sorted (260 rows x 35 cols) as CSV directly from R memory.
    r.send({table: {...query, export: {path: csvPath, format: 'csv'}}}, 'user');
    const csvReply = await r.read();
    assert.equal(csvReply.result.error, null);
    assert.doesNotMatch(csvReply.output, /tracemem/);
    assert.equal(csvReply.result.exported.format, 'csv');
    assert.equal(csvReply.result.exported.rows, 260);
    assert.equal(csvReply.result.exported.cols, 35);
    assert.ok(csvReply.result.exported.bytes > 5000);

    // Export the exact same filtered + sorted table as Excel (.xlsx) directly from R memory.
    r.send({table: {...query, export: {path: xlsxPath, format: 'xlsx'}}}, 'user');
    const xlsxReply = await r.read();
    assert.equal(xlsxReply.result.error, null);
    assert.doesNotMatch(xlsxReply.output, /tracemem/);
    assert.equal(xlsxReply.result.exported.format, 'xlsx');
    assert.equal(xlsxReply.result.exported.rows, 260);
    assert.equal(xlsxReply.result.exported.cols, 35);
    assert.ok(xlsxReply.result.exported.bytes > 1000);

    // Verify CSV round-trips cleanly via R's utils::read.csv with exact count, descending order, UTF-8, NA, and 35 columns.
    r.send(`
      got <- utils::read.csv(${JSON.stringify(csvPath)}, encoding = "UTF-8", check.names = FALSE)
      stopifnot(
        nrow(got) == 260L,
        ncol(got) == 36L,
        names(got)[1] == "Row",
        names(got)[36] == "extra_31",
        got$Row[1] == "røw_260",
        got$id[1] == 260L,
        is.na(got$label[1]),
        got$id[260] == 1L,
        got$label[260] == 'ræk, "æøå" #1',
        is.infinite(got$score[260]) && got$score[260] > 0,
        is.infinite(got$score[259]) && got$score[259] < 0,
        is.nan(got$score[258]),
        is.na(got$score[257]),
        identical(got$ok[260], TRUE),
        identical(got$ok[259], FALSE),
        is.na(got$ok[258])
      )
      cat("CSV_OK")
    `);
    const csvCheck = await r.read();
    assert.equal(csvCheck.result.error, null);
    assert.equal(csvCheck.output.trim(), 'CSV_OK');

    // Verify XLSX ZIP structure and OpenXML validity via R's zip + xml2 (if installed) or raw PK header + unzip.
    r.send(`
      entries <- utils::unzip(${JSON.stringify(xlsxPath)}, list = TRUE)$Name
      stopifnot(
        "[Content_Types].xml" %in% entries,
        "xl/workbook.xml" %in% entries,
        "xl/styles.xml" %in% entries,
        "xl/worksheets/sheet1.xml" %in% entries
      )
      if (requireNamespace("xml2", quietly = TRUE)) {
        tmp <- tempfile("xlsx_check_")
        dir.create(tmp)
        on.exit(unlink(tmp, recursive = TRUE))
        utils::unzip(${JSON.stringify(xlsxPath)}, exdir = tmp)
        for (f in entries) xml2::read_xml(file.path(tmp, f))
        doc <- xml2::read_xml(file.path(tmp, "xl/worksheets/sheet1.xml"))
        ns <- xml2::xml_ns(doc)
        rows <- xml2::xml_find_all(doc, ".//d1:sheetData/d1:row", ns)
        stopifnot(length(rows) == 261L)
        first_data <- xml2::xml_text(xml2::xml_find_first(rows[[2]], "./d1:c[@r='A2']", ns))
        last_label <- xml2::xml_text(xml2::xml_find_first(rows[[261]], "./d1:c[@r='C261']", ns))
        last_col_hdr <- xml2::xml_text(xml2::xml_find_first(rows[[1]], "./d1:c[@r='AJ1']", ns))
        stopifnot(first_data == "røw_260", last_label == 'ræk, "æøå" #1', last_col_hdr == "extra_31")
      }
      cat("XLSX_OK")
    `);
    const xlsxCheck = await r.read();
    assert.equal(xlsxCheck.result.error, null, xlsxCheck.result.error ?? '');
    assert.equal(xlsxCheck.output.trim(), 'XLSX_OK');

    // B2 regression: untruncated cell (>120 chars) and full-row (>30 cols) copy directly from cached R memory.
    r.send('df$label[260] <- paste(rep("æøå0123456789", 20), collapse = "")');
    assert.equal((await r.read()).result.error, null);
    r.send({table: {...query, full: false, copy: {row: 0, col: 1}}}, 'user');
    const copyCell = await r.read();
    assert.equal(copyCell.result.error, null);
    assert.equal(copyCell.result.exported.text, 'æøå0123456789'.repeat(20));
    r.send({table: {...query, full: false, copy: {row: 0}}}, 'user');
    const copyRow = await r.read();
    assert.equal(copyRow.result.error, null);
    const fields = copyRow.result.exported.text.split('\t');
    assert.equal(fields.length, 36, 'Row name + all 35 columns copied without 30-column truncation');
    assert.equal(fields[0], 'røw_260');
    assert.equal(fields[2], 'æøå0123456789'.repeat(20));
    assert.equal(fields[35], String(260 + 31));
  });

  test('Environment search-path listing and Import Dataset preview work safely against live R', async t => {
    const r = await start(t);
    const outDir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-imp-'));
    t.after(() => fs.rm(outDir, {recursive: true, force: true}));

    // 1. searchPath is reported on commands and updates when attaching a package.
    r.send('x_init <- 1L');
    const first = (await r.read()).result;
    assert.equal(first.error, null);
    assert.ok(Array.isArray(first.searchPath) && first.searchPath[0] === '.GlobalEnv');
    assert.ok(first.searchPath.includes('package:datasets'));

    // 2. Listing package:datasets works without forcing lazy-load promises; unattached env is refused.
    r.send({env: {name: 'package:datasets'}}, 'user');
    const dsEnv = (await r.read()).result;
    assert.equal(dsEnv.error, null);
    assert.equal(dsEnv.env.name, 'package:datasets');
    assert.ok(dsEnv.env.count > 50);
    const mtRow = dsEnv.env.objects.find((o: Json) => o.name === 'mtcars');
    assert.ok(mtRow);
    // B6 regression: env_inventory supplies R deparse1()-quoted View() arguments directly from R.
    assert.equal(
      mtRow.code,
      'get("mtcars", envir = as.environment("package:datasets"), inherits = FALSE), title = "mtcars"'
    );
    r.send({env: {name: 'package:does_not_exist'}}, 'user');
    assert.match((await r.read()).result.error, /not on the R search path/i);

    // 3. Expanding an evaluated object inside a package environment works.
    r.send('invisible(nrow(datasets::mtcars))');
    assert.equal((await r.read()).result.error, null);
    r.send({object: {name: 'mtcars', env: 'package:datasets'}}, 'agent');
    const mtDetail = (await r.read()).result.detail;
    assert.equal(mtDetail.total, 11);
    assert.equal(mtDetail.fields[0].name, 'mpg');

    // 4. Import Dataset preview: European semicolon CSV2 (Danish decimals), TSV with skip, RDS, and R deparse1 quoting.
    const wide = path.join(outDir, 'wide.csv');
    const last = 'æ'.repeat(81) + '🌊';
    const record = Array(21).fill(last).join(',');
    await fs.writeFile(
      wide,
      [Array.from({length: 21}, (_, i) => 'x' + i).join(','), ...Array(25).fill(record)].join('\n')
    );
    for (const scope of [undefined, 'preview', 'all', undefined, 'all']) {
      r.send({importPreview: {path: hostPath(wide), scope}}, scope ? 'agent' : 'user');
      const {rows, cols} = (await r.read()).result.importPreview;
      assert.equal(cols.length, scope ? 21 : 20);
      assert.equal(rows.length, scope === 'all' ? 25 : 20);
      assert.equal(rows.at(-1).at(-1), scope ? last : last.slice(0, 80));
    }

    const csv2Path = path.join(outDir, 'salg-2026.csv');
    await fs.writeFile(csv2Path, 'navn;beløb\nÆble;12,5\nØl;30,25\n', 'utf8');
    // B6 regression: reserved dot-dot names ("..." / "..1") are rejected cleanly.
    for (const badName of ['...', '..1', '..0', '..000']) {
      r.send({importPreview: {path: hostPath(csv2Path), format: 'csv2', name: badName}}, 'user');
      assert.match((await r.read()).result.error, /placeholder|\.\.\./i);
    }
    r.send(
      {
        importPreview: {path: hostPath(csv2Path), format: 'csv2', name: '2026 salg', header: true, skip: 0, view: false}
      },
      'user'
    );
    const prevCsv2 = (await r.read()).result;
    assert.equal(prevCsv2.error, null);
    assert.equal(prevCsv2.importPreview.suggestedName, 'salg.2026');
    assert.equal(prevCsv2.importPreview.name, '2026 salg');
    assert.equal(prevCsv2.importPreview.exists, false);
    assert.match(prevCsv2.importPreview.code, /^`2026 salg` <- utils::read\.csv2\(/);
    assert.equal(prevCsv2.importPreview.rows.length, 2);
    assert.deepEqual(prevCsv2.importPreview.rows[0], ['Æble', '12.5']);
    // Executing the generated code imports the exact values into .GlobalEnv.
    r.send(prevCsv2.importPreview.code);
    assert.equal((await r.read()).result.error, null);
    r.send('cat(sum(`2026 salg`$beløb))');
    assert.equal((await r.read()).output.trim(), '42.75');

    // Re-previewing now flags exists: true.
    r.send(
      {
        importPreview: {path: hostPath(csv2Path), format: 'csv2', name: '2026 salg', header: true, skip: 0, view: false}
      },
      'user'
    );
    assert.equal((await r.read()).result.importPreview.exists, true);

    // TSV with skip = 1 and RDS preview.
    const tsvPath = path.join(outDir, 'notes.tsv');
    await fs.writeFile(tsvPath, '# comment line\na\tb\n1\thej\n2\tverden\n', 'utf8');
    r.send({importPreview: {path: hostPath(tsvPath), format: 'tsv', skip: 1, view: false}}, 'user');
    const prevTsv = (await r.read()).result.importPreview;
    assert.equal(prevTsv.rows.length, 2);
    assert.equal(prevTsv.cols[0].name, 'a');
    assert.match(prevTsv.code, /skip = 1L/);

    const rdsPath = path.join(outDir, 'saved.rds');
    r.send(`saveRDS(data.frame(k = 1:3, v = c("a", "ø", "å")), ${JSON.stringify(hostPath(rdsPath))})`);
    assert.equal((await r.read()).result.error, null);
    r.send({importPreview: {path: hostPath(rdsPath), view: false}}, 'user');
    const prevRds = (await r.read()).result.importPreview;
    assert.equal(prevRds.format, 'rds');
    assert.equal(prevRds.rows.length, 3);
    assert.match(prevRds.code, /^saved <- base::readRDS\(/);
    const typed = {
      path: hostPath(rdsPath),
      view: false,
      name: 'typed frame',
      colTypes: {k: 'character', v: 'skip', absent: 'integer'}
    };
    r.send({importPreview: typed}, 'user');
    const converted = (await r.read()).result.importPreview;
    assert.deepEqual(converted.cols, [{name: 'k', kind: 'character'}]);
    assert.deepEqual(converted.rows, [['1'], ['2'], ['3']]);
    r.send({importPreview: {...typed, scope: 'plan'}}, 'agent');
    const typedPlan = (await r.read()).result.importPreview;
    assert.equal(typedPlan.code, converted.code);
    r.send(typedPlan.code + '\nstopifnot(identical(`typed frame`, data.frame(k = as.character(1:3))))');
    assert.ifError((await r.read()).result.error);
    // Preparing a plain import only resolves the command. Even a damaged
    // file can be named without evaluating readRDS before approval.
    await fs.writeFile(rdsPath, 'invalid');
    r.send({importPreview: {...typed, scope: 'plan'}}, 'agent');
    assert.equal(
      (await r.read()).result.importPreview.code,
      typedPlan.code,
      'planning casts never deserializes the file'
    );
    r.send({importPreview: {path: hostPath(rdsPath), scope: 'plan', view: false}}, 'agent');
    const plan = (await r.read()).result.importPreview;
    assert.deepEqual(plan, {name: 'saved', exists: false, code: prevRds.code, format: 'rds'});
    r.send(plan.code);
    assert.ok((await r.read()).result.error);
    for (const name of ['..1a', 'if', 'a b', 'Å']) {
      r.send({importPreview: {path: hostPath(csv2Path), format: 'csv2', name, view: false, scope: 'plan'}}, 'agent');
      const target = (await r.read()).result.importPreview;
      r.send(target.code + '\ncat(get(' + JSON.stringify(name) + ')[1, 1])');
      assert.equal((await r.read()).output, 'Æble');
    }
  });

  test('R styler Format query reformats, reindents nested slices, preserves UTF-8, and reports syntax errors cleanly', async t => {
    const r = await start(t);
    // 1. Reformat with Danish UTF-8 comments, trailing newline preservation, and baseIndent.
    r.send(
      {
        format: {
          code: '  a<-1+2 # dansk æøå\n  b<-a*3\n',
          mode: 'reformat',
          indent: 2,
          baseIndent: '  '
        }
      },
      'user'
    );
    const fmt = (await r.read()).result;
    assert.equal(fmt.error, null);
    assert.match(fmt.formatted.formatter, /^styler /);
    assert.equal(fmt.formatted.text, '  a <- 1 + 2 # dansk æøå\n  b <- a * 3\n');

    // 2. Reindent slices nested lines accurately using full enclosing context, preserves leading/trailing blank lines,
    // and leaves intra-line spacing untouched (I("indention")).
    const nested = '\nf<-function(x){\nx+1\n    z<-x*2\n}\n\n';
    r.send({format: {code: nested, mode: 'reindent', indent: 2, firstLine: 3, lastLine: 4}}, 'user');
    const reind = (await r.read()).result;
    assert.equal(reind.error, null);
    assert.equal(reind.formatted.text, '  x+1\n  z<-x*2');

    // 3. Syntax error returns plain-text error (no ANSI escape sequences) and leaves .GlobalEnv untouched.
    r.send({format: {code: 'f(1 2)', mode: 'reformat', indent: 2}}, 'user');
    const bad = (await r.read()).result;
    assert.ok(bad.error, 'Expected parse error from styler');
    assert.doesNotMatch(bad.error, /\x1b\[/);
    assert.equal(bad.count, 0);
  });

  test('Blocks 14-16: renvStatus, haven refusal, workspace restore, full-path breakpoints and project indexing', async t => {
    const r = await start(t);
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-b15-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));

    // 1. Read-only renvStatus reports clean structured state without mutating .GlobalEnv.
    const other = path.join(dir, 'other');
    await fs.mkdir(other);
    await fs.writeFile(path.join(other, 'renv.lock'), '{}');
    r.send(`setwd(${JSON.stringify(hostPath(other))})`);
    assert.ifError((await r.read()).result.error);
    r.send({renvStatus: {project: hostPath(dir)}}, 'user');
    const renv = (await r.read()).result;
    assert.equal(renv.error, null);
    assert.equal(typeof renv.renvStatus.installed, 'boolean');
    assert.equal(renv.renvStatus.lockfile, false);
    assert.equal(renv.count, 0);

    // Check the calls with R's parser. Never restore packages or write a user's lockfile here.
    const dest = path.join(dir, 'projekt æøå');
    const lockPath = hostPath(path.join(dir, 'custom æøå.lock'));
    if (renv.renvStatus.installed) {
      r.send(`Sys.setenv(RENV_PATHS_LOCKFILE = ${JSON.stringify(lockPath)})`);
      assert.ifError((await r.read()).result.error);
      r.send({renvStatus: {project: hostPath(dir), resolveOnly: true}}, 'agent');
      const resolved = (await r.read()).result;
      assert.ifError(resolved.error);
      assert.equal(path.relative(lockPath, resolved.renvStatus.lockPath), '');
      r.send('Sys.unsetenv("RENV_PATHS_LOCKFILE")');
      assert.ifError((await r.read()).result.error);
    }
    for (const action of ['renvRestore', 'renvSnapshot'] as const) {
      const code = buildRenvCall(action, dest, lockPath);
      r.send(`local({
        call <- quote(${code})[[4L]]
        stopifnot(identical(call$project, ${JSON.stringify(hostPath(dest))}), identical(call$prompt, FALSE), identical(call$lockfile, ${JSON.stringify(lockPath)}))
      })`);
      assert.ifError((await r.read()).result.error);
    }
    r.send('setwd(tempdir())');
    assert.ifError((await r.read()).result.error);

    // 2. haven format auto-detection (.sav / .dta / .sas7bdat / .xpt) returns actionable error if haven is absent.
    const savFile = path.join(dir, 'survey.sav');
    await fs.writeFile(savFile, 'stub', 'utf8');
    r.send({importPreview: {path: hostPath(savFile)}}, 'user');
    const savRes = (await r.read()).result;
    assert.ok(savRes.error, 'Expected error when haven is missing or stub .sav is invalid');
    assert.match(savRes.error, /haven|parse|invalid|corrupt|unable/i);

    // 3. Workspace .RData save.image / rm / load / gc round-trip.
    const rdata = path.join(dir, 'ws.RData');
    r.send(`ws_val <- 42L; base::save.image(file = ${JSON.stringify(hostPath(rdata))}); rm(ws_val)`);
    const saved = (await r.read()).result;
    assert.equal(saved.error, null);
    assert.equal(saved.count, 0);
    r.send(`base::load(${JSON.stringify(hostPath(rdata))}, envir = .GlobalEnv); invisible(gc()); cat(ws_val)`);
    const loaded = await r.read();
    assert.equal(loaded.result.error, null);
    assert.equal(loaded.output, '42');

    // Two functions in different files with the same basename. Reapplying one stop
    // must keep its sibling and leave an unrelated trace or replacement untouched.
    const bpScript = path.join(dir, 'bp_demo.R');
    const otherBp = path.join(dir, 'other', 'bp_demo.R');
    await fs.mkdir(path.dirname(otherBp), {recursive: true});
    const body = ' <- function(x) {\n  y <- x + 1\n  y * 2\n}\n';
    await fs.writeFile(bpScript, 'bp_fn' + body);
    await fs.writeFile(otherBp, 'other_fn' + body);
    r.send(
      [
        buildSourceCall(bpScript, false),
        buildSourceCall(otherBp, false),
        'delayedAssign("bp_lazy", stop("forced promise"))'
      ].join('\n')
    );
    assert.equal((await r.read()).result.error, null);
    const sync = async (lines: number[], installed: number[]) => {
      r.send({breakpoints: {path: hostPath(bpScript), lines}}, 'user');
      const {result} = await r.read();
      assert.equal(result.error, null);
      assert.deepEqual(result.breakpoints, installed);
    };
    await sync([2, 3, 10], [2, 3]);
    await sync([3], [3]);
    r.send('cat(methods::is(bp_fn, "functionWithTrace"), other_fn(1))');
    assert.equal((await r.read()).output, 'TRUE 4');
    await sync([], []);
    r.send('cat(bp_fn(1))');
    assert.equal((await r.read()).output, '4');
    await sync([2], [2]);
    r.send('bp_fn <- function(x) 99');
    await r.read();
    await sync([], []);
    r.send('cat(bp_fn(1))');
    assert.equal((await r.read()).output, '99');

    // Saved files and dirty editor contents go through the same parser. Neither
    // top-level code nor default arguments may run while indexing.
    const emoji = '\t"🌊"; r"(beregn_æøå)"; beregn_æøå(1)';
    const text = [
      '  beregn_æøå <- function(tal, faktor = 2) {',
      'indvendig <- function(z) z + 1',
      '  # beregn_æøå',
      '  indvendig(tal) * faktor',
      '}',
      'kort = \\(x) beregn_æøå(x) + df$beregn_æøå + pkg::beregn_æøå(1)',
      emoji,
      'stop("not executed")'
    ].join('\r\n');
    const files = [{path: hostPath(bpScript)}, {path: hostPath(other), text}, {path: 'incomplete.R', text: 'foo('}];
    r.send({project: {files}}, 'user');
    const [savedScript, dirty, incomplete] = (await r.read()).result.project;
    assert.equal(savedScript.definitions[0].name, 'bp_fn');
    assert.deepEqual(
      dirty.definitions.map((fn: Json) => [fn.name, fn.line, fn.column]),
      [
        ['beregn_æøå', 0, 2],
        ['kort', 5, 0]
      ]
    );
    assert.equal(dirty.definitions[0].signature, 'beregn_æøå(tal, faktor = 2)');
    assert.match(incomplete.error, /parse/);
    r.send({project: {files, symbol: 'beregn_æøå'}}, 'agent');
    const {usages} = (await r.read()).result.project[1];
    assert.deepEqual(
      usages.map((u: Json) => [u.line, u.isDefinition]),
      [
        [0, true],
        [5, false],
        [6, false]
      ]
    );
    assert.equal(usages[2].column, emoji.lastIndexOf('beregn_æøå'));

    // 6. B3 unit tests for isPlumberScript and buildSourceCall.
    assert.equal(isPlumberScript('plumber.R', 'x <- 1'), true);
    assert.equal(isPlumberScript('plain.R', '# normal script\nx <- 1\n'), false);
    assert.equal(isPlumberScript('plumber.Rmd', '#* @get /x\n'), false);
    assert.match(buildSourceCall(bpScript, true), /echo = TRUE, keep\.source = TRUE\)$/);
  });

  test('Blocks 17-18: live DBI/RSQLite Connections, Import colTypes overrides, and Environment sparkline bins', async t => {
    const r = await start(t);
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-b1718-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));

    // 1. Live DBI + RSQLite connections list, tables, fields, preview (no artificial 1000-row / 120-char cap),
    //    codeOnly, R-authoritative connectCode/disconnectCode, and closed refusal.
    r.send(
      'con <- DBI::dbConnect(RSQLite::SQLite(), ":memory:"); long_txt <- paste(rep("x", 180), collapse = ""); DBI::dbWriteTable(con, "biler", data.frame(id = 1:1005, tekst = c(long_txt, rep("a", 1004)), stringsAsFactors = FALSE))'
    );
    const conInit = await r.read();
    assert.equal(conInit.result.error, null);
    assert.ok(conInit.result.objects?.some((o: Json) => o.name === 'con' && o.dbi === true));

    r.send({connections: {action: 'connectCode', driver: 'sqlite', name: 'my db', path: ':memory:'}}, 'user');
    const cc = (await r.read()).result;
    assert.equal(cc.error, null);
    assert.equal(cc.connections.code, '`my db` <- DBI::dbConnect(RSQLite::SQLite(), dbname = ":memory:")');

    for (const name of ['...', '..1', '..000']) {
      r.send({connections: {action: 'connectCode', driver: 'sqlite', name, path: ':memory:'}}, 'user');
      assert.match((await r.read()).result.error, /Invalid R variable name/i);
    }
    r.send({connections: {action: 'connectCode', driver: 'sqlite', name: '..1a'}}, 'user');
    assert.match((await r.read()).result.connections.code, /^\.\.1a <-/);

    r.send(`reads <- 0L
      makeActiveBinding("active_con", function() { reads <<- reads + 1L; con }, .GlobalEnv)
      delayedAssign("lazy_con", { reads <- reads + 1L; con })`);
    assert.ifError((await r.read()).result.error);
    r.send({connections: {action: 'list'}}, 'user');
    const listed = (await r.read()).result;
    assert.equal(listed.error, null);
    assert.equal(listed.connections.available, true);
    assert.deepEqual(listed.connections.connections, [{name: 'con', driver: 'SQLiteConnection', valid: true}]);
    for (const name of ['active_con', 'lazy_con']) {
      r.send({connections: {action: 'tables', name}}, 'user');
      assert.match((await r.read()).result.error, /cannot be inspected safely/);
    }
    r.send('stopifnot(reads == 0L)');
    assert.ifError((await r.read()).result.error);

    r.send({connections: {action: 'tables', name: 'con'}}, 'user');
    const tbls = (await r.read()).result;
    assert.equal(tbls.error, null);
    assert.deepEqual(tbls.connections.tables, ['biler']);

    r.send({connections: {action: 'fields', name: 'con', table: 'biler'}}, 'user');
    const flds = (await r.read()).result;
    assert.equal(flds.error, null);
    assert.deepEqual(flds.connections.fields, ['id', 'tekst']);

    // codeOnly generates View(...) without fetching rows.
    r.send({connections: {action: 'preview', name: 'con', table: 'biler', limit: 100, codeOnly: true}}, 'user');
    const codeOnly = (await r.read()).result;
    assert.equal(codeOnly.error, null);
    assert.equal(codeOnly.connections.rows, undefined);
    assert.match(codeOnly.connections.code, /DBI::dbQuoteIdentifier\(con, "biler"\)/);

    // Explicit limit > 1000 and >120-char cell text must NOT be artificially capped or truncated.
    r.send({connections: {action: 'preview', name: 'con', table: 'biler', limit: 1005}}, 'user');
    const prev = (await r.read()).result;
    assert.equal(prev.error, null);
    assert.equal(prev.connections.totalShown, 1005);
    assert.equal(prev.connections.rows.length, 1005);
    assert.equal(prev.connections.rows[0][1].length, 180);
    assert.match(prev.connections.code, /DBI::dbQuoteIdentifier\(con, "biler"\)/);
    r.send({connections: {action: 'preview', name: 'con', table: 'biler', limit: 2 ** 32}}, 'user');
    const largeLimit = (await r.read()).result;
    assert.ifError(largeLimit.error);
    assert.ok(largeLimit.connections.rows.length >= 1005);
    assert.match(largeLimit.connections.code, /n = 4294967296\)/);
    r.send('DBI::dbWriteTable(con, "single", data.frame(value = c("abc", "ø")))');
    assert.ifError((await r.read()).result.error);
    r.send({connections: {action: 'preview', name: 'con', table: 'single'}}, 'user');
    assert.deepEqual((await r.read()).result.connections.rows, [['abc'], ['ø']]);

    // Unknown table is refused cleanly.
    r.send({connections: {action: 'preview', name: 'con', table: 'no_such_table'}}, 'user');
    assert.match((await r.read()).result.error, /not found/i);

    // R-authoritative disconnectCode and closed-connection refusal.
    r.send({connections: {action: 'disconnectCode', name: 'con'}}, 'user');
    const dc = (await r.read()).result;
    assert.equal(dc.error, null);
    assert.equal(dc.connections.code, 'DBI::dbDisconnect(con)');
    r.send(dc.connections.code);
    assert.equal((await r.read()).result.error, null);
    r.send({connections: {action: 'tables', name: 'con'}}, 'user');
    assert.match((await r.read()).result.error, /closed|invalid/i);

    // 2. Import Dataset per-column type overrides (cast + skip).
    const csvPath = path.join(dir, 'typed.csv');
    await fs.writeFile(csvPath, 'id,score,drop_me\n007,12.5,x\n008,19.0,y\n', 'utf8');
    r.send(
      {
        importPreview: {
          path: hostPath(csvPath),
          colTypes: {id: 'character', drop_me: 'skip'}
        }
      },
      'user'
    );
    const imp = (await r.read()).result;
    assert.equal(imp.error, null);
    assert.deepEqual(
      imp.importPreview.cols.map((c: Json) => [c.name, c.kind]),
      [
        ['id', 'character'],
        ['score', 'numeric']
      ]
    );
    assert.equal(imp.importPreview.rows[0][0], '007');
    await fs.writeFile(csvPath, 'value\nabc\nø\n', 'utf8');
    r.send({importPreview: {path: hostPath(csvPath)}}, 'user');
    assert.deepEqual((await r.read()).result.importPreview.rows, [['abc'], ['ø']]);
    assert.match(imp.importPreview.code, /colClasses = c\("drop_me" = "NULL", "id" = "character"\)/);

    // 3. Environment object_detail emits 8-bin sparkline heights for numeric columns only (including extreme float range & small non-zero bin).
    r.send(
      'df_spark <- data.frame(num = c(rep(0, 100), 10), extreme = c(-1e308, rep(0, 99), 1e308), txt = rep("a", 101), stringsAsFactors = FALSE)'
    );
    assert.equal((await r.read()).result.error, null);
    r.send({object: {name: 'df_spark', limit: 10}}, 'user');
    const det = (await r.read()).result;
    assert.equal(det.error, null);
    const numField = det.detail.fields.find((f: Json) => f.name === 'num');
    const extField = det.detail.fields.find((f: Json) => f.name === 'extreme');
    const txtField = det.detail.fields.find((f: Json) => f.name === 'txt');
    assert.ok(Array.isArray(numField.bins) && numField.bins.length === 8);
    assert.equal(numField.bins[0], 8);
    assert.ok(numField.bins[7] >= 1, 'Small non-zero bin must stay visible (>= 1)');
    assert.ok(Array.isArray(extField.bins) && extField.bins.length === 8);
    assert.ok(extField.bins[0] >= 1 && extField.bins[7] >= 1, 'Extreme float range must not collapse to constant');
    assert.equal(txtField.bins, undefined);
  });

  test('Blocks 20-23: rstudioapi hostCall RPC, smart stats, and live haven/readxl/duckdb', async t => {
    const r = await start(t);
    const dir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-b2023-'));
    t.after(() => fs.rm(dir, {recursive: true, force: true}));

    // 1. rstudioapi availability, version, honest hasFun (no Addins), and synchronous hostCall/hostReply RPC.
    r.send(
      'c(avail = rstudioapi::isAvailable(), ver = as.character(rstudioapi::getVersion()), doc = rstudioapi::hasFun("getActiveDocumentContext"), addins = rstudioapi::hasFun("browseAddins"))'
    );
    const apiCheck = await r.read();
    assert.equal(apiCheck.result.error, null);
    assert.match(apiCheck.output, /avail[\s\S]*TRUE/);
    assert.match(apiCheck.output, /2026\.11\.1/);
    assert.match(apiCheck.output, /doc[\s\S]*TRUE/);
    assert.match(apiCheck.output, /addins[\s\S]*FALSE/);

    // Verify synchronous hostCall preserves surrounding Console output and returns host value.
    r.send('cat("BEFORE|"); p <- rstudioapi::getActiveProject(); cat("AFTER:", p, "\\n")');
    const rpcCall = await r.read();
    assert.equal(typeof rpcCall.hostCall, 'number');
    assert.equal(rpcCall.payload.method, 'getActiveProject');
    r.send({hostReply: {call: rpcCall.hostCall, ok: true, value: '/proj/dansk_æøå'}}, 'user');
    const ack = await r.read();
    assert.equal(ack.accepted, true);
    const rpcDone = await r.read();
    assert.equal(rpcDone.result.error, null);
    assert.match(rpcDone.output, /BEFORE\|AFTER: \/proj\/dansk_æøå/);

    // Recorded user code runs again during replay, outside the execution approval.
    r.send(
      'replaying <- FALSE; plot(1); grDevices::recordGraphics(if (replaying) rstudioapi::getActiveProject(), list(), .GlobalEnv)'
    );
    const recorded = (await r.read()).result;
    assert.ifError(recorded.error);
    r.send('replaying <- TRUE');
    assert.ifError((await r.read()).result.error);
    r.send({render: {plot: recorded.plot, width: 720, height: 480, scale: 1, pane: false}});
    assert.match((await r.read()).result.error, /rstudioapi is unavailable/);
    r.send('cat(Sys.getpid())');
    assert.equal((await r.read()).output, String(r.pid));

    // 2. Smart Statistical Inspectors (lm + htest).
    r.send('fit_b22 <- lm(mpg ~ wt + hp, data = mtcars); tt_b22 <- t.test(1:10, 5:14)');
    assert.equal((await r.read()).result.error, null);
    r.send({object: {name: 'fit_b22', limit: 20}}, 'user');
    const lmDet = (await r.read()).result;
    assert.equal(lmDet.error, null);
    assert.ok(lmDet.detail.stats, 'lm object_detail must include stats summary');
    assert.ok(lmDet.detail.stats.metrics.some((m: Json) => m.label === 'R²'));
    assert.equal(lmDet.detail.stats.terms.length, 3);

    r.send({object: {name: 'tt_b22', limit: 20}}, 'user');
    const ttDet = (await r.read()).result;
    assert.equal(ttDet.error, null);
    assert.ok(ttDet.detail.stats.metrics.some((m: Json) => m.label === 'p-value'));

    r.send(`calls <- 0L
      summary.custom_fit <- function(...) { calls <<- calls + 1L; stop("unexpected dispatch") }
      custom <- structure(fit_b22, class = c("custom_fit", "lm"))`);
    assert.ifError((await r.read()).result.error);
    r.send({object: {name: 'custom', limit: 20}}, 'user');
    const custom = (await r.read()).result;
    assert.ifError(custom.error);
    assert.equal(custom.detail.stats, undefined);
    r.send('stopifnot(calls == 0L)');
    assert.ifError((await r.read()).result.error);

    // 3. Live real-package tests — haven (.sav + .dta), readxl (.xlsx round-trip) and duckdb DBI.
    const savReal = path.join(dir, 'real.sav');
    const dtaReal = path.join(dir, 'real.dta');
    const xlsxReal = path.join(dir, 'real.xlsx');
    r.send(
      `d_pkg <- data.frame(id = 1:3, tal = c(1.5, 2.5, 3.5)); haven::write_sav(d_pkg, ${JSON.stringify(hostPath(savReal))}); haven::write_dta(d_pkg, ${JSON.stringify(hostPath(dtaReal))}); View(d_pkg)`
    );
    assert.equal((await r.read()).result.error, null);

    // Export .xlsx via R4VS Rust engine, then import it back via readxl::read_excel!
    r.send(
      {
        table: {
          row: 0,
          col: 0,
          search: '',
          down: false,
          filters: [],
          export: {path: hostPath(xlsxReal), format: 'xlsx'}
        }
      },
      'user'
    );
    assert.equal((await r.read()).result.error, null);

    for (const [file, expectCode] of [
      [savReal, /haven::read_sav/],
      [dtaReal, /haven::read_dta/],
      [xlsxReal, /readxl::read_excel/]
    ] as const) {
      r.send({importPreview: {path: hostPath(file)}}, 'user');
      const imp = (await r.read()).result;
      assert.equal(imp.error, null, `Import failed for ${path.basename(file)}: ${imp.error}`);
      assert.equal(imp.importPreview.rows.length, 3);
      assert.match(imp.importPreview.code, expectCode);
      r.send({importPreview: {path: hostPath(file), scope: 'plan'}}, 'agent');
      const plan = (await r.read()).result.importPreview;
      assert.equal(plan.code, imp.importPreview.code);
      assert.equal(plan.rows, undefined);
    }

    // Live DuckDB DBI connection browse. Pass explicit temp directories so duckdb >= 2.0
    // never prompts interactively to create persistent home directories on fresh machines.
    const ddbExt = hostPath(path.join(dir, 'duckdb-ext'));
    const ddbSec = hostPath(path.join(dir, 'duckdb-sec'));
    r.send(
      `ddb <- DBI::dbConnect(duckdb::duckdb(config = list(extension_directory = ${JSON.stringify(ddbExt)}, secret_directory = ${JSON.stringify(ddbSec)})), ":memory:"); DBI::dbWriteTable(ddb, "kunder", data.frame(nr = 1:2, navn = c("Bo", "Liv")))`
    );
    assert.equal((await r.read()).result.error, null);
    r.send({connections: {action: 'preview', name: 'ddb', table: 'kunder', limit: 10}}, 'user');
    const ddbPrev = (await r.read()).result;
    assert.equal(ddbPrev.error, null);
    assert.equal(ddbPrev.connections.totalShown, 2);
    r.send('DBI::dbDisconnect(ddb, shutdown = TRUE); rm(ddb)');
    assert.equal((await r.read()).result.error, null);
  });
});

// R's elapsed-time sampler uses a separate thread on Windows. Do not compete
// with this suite's parallel R workers when checking attribution to specific lines.
test('Interactive R Profiler measures CPU, memory, line numbers and flame spans via Rprof()', async t => {
  const r = await start(t);
  const outDir = await fs.mkdtemp(path.join(tmpdir(), 'r4vs-prof-'));
  t.after(() => fs.rm(outDir, {recursive: true, force: true}));

  // 1. Stopping when not started and invalid interval are refused cleanly.
  r.send({profile: {action: 'stop'}}, 'user');
  assert.match((await r.read()).result.error, /not running/i);
  r.send({profile: {action: 'start', interval: 0}}, 'user');
  assert.match((await r.read()).result.error, /between 0\.001 and 1\.0/i);

  // 2. Sourced file with keep.source = TRUE yields measured CPU, memory, line numbers and flame spans.
  const srcPath = path.join(outDir, 'bench_æøå.R');
  await fs.writeFile(
    srcPath,
    'hot_helper <- function(k) sum(rnorm(k))\nhot_work <- function(n) {\n  s <- 0\n  for (i in seq_len(n)) s <- s + hot_helper(1500)\n  s\n}\n',
    'utf8'
  );
  r.send(`source(${JSON.stringify(hostPath(srcPath))}, keep.source = TRUE)`);
  assert.equal((await r.read()).result.error, null);

  r.send({profile: {action: 'start', interval: 0.005}}, 'user');
  const started = (await r.read()).result;
  assert.equal(started.error, null);
  assert.equal(started.profile.active, true);

  // Use one second of measured CPU per function so the sample window is independent
  // of processor speed and contention with concurrent test workers.
  const profileWork = (name: string) =>
    `local({ until <- proc.time()[["user.self"]] + 1; repeat { ${name}(500L); if (proc.time()[["user.self"]] >= until) break } })`;
  r.send(profileWork('hot_work'));
  assert.equal((await r.read()).result.error, null);

  r.send({profile: {action: 'stop'}}, 'user');
  const stopped = (await r.read()).result;
  assert.equal(stopped.error, null);
  const prof = stopped.profile;
  assert.equal(prof.active, false);
  assert.equal(prof.measured, true);
  assert.equal(prof.source, 'utils::Rprof');
  assert.ok(prof.totalSamples > 0, 'Expected recorded Rprof samples');
  assert.ok(prof.samplingTimeSec > 0);
  assert.ok(prof.bySelf.length > 0);
  assert.ok(prof.byTotal.some((row: Json) => row.name === 'hot_work'));
  assert.ok(
    prof.byLine.some((row: Json) => row.file && row.line > 0),
    'Expected source file:line hotspots'
  );
  assert.ok(prof.spans.length > 0 && Array.isArray(prof.spans[0].stack));
  assert.equal(
    prof.spans.reduce((sum: number, span: Json) => sum + span.samples, 0),
    prof.totalSamples
  );
  for (const span of prof.spans) assert.equal(span.stack.length, span.locs.length);
  assert.ok(
    prof.spans.some((span: Json) => span.locs.some((loc: Json) => loc?.file?.endsWith('bench_æøå.R') && loc.line > 0))
  );

  // 3. Fast expression with zero samples returns a truthful empty profile without summaryRprof errors.
  r.send({profile: {action: 'start', interval: 0.5}}, 'user');
  assert.equal((await r.read()).result.error, null);
  r.send('1L + 1L');
  assert.equal((await r.read()).result.error, null);
  r.send({profile: {action: 'stop'}}, 'user');
  const emptyProf = (await r.read()).result;
  assert.equal(emptyProf.error, null);
  assert.equal(emptyProf.profile.measured, true);
  assert.equal(emptyProf.profile.active, false);

  // 4. B5 + N1 regression: duplicate basenames in different folders stay distinct and clickable via summaryRprof(basenames = 0),
  // and duplicate start + discard actions work cleanly.
  const dirA = path.join(outDir, 'a');
  const dirB = path.join(outDir, 'b');
  await fs.mkdir(dirA, {recursive: true});
  await fs.mkdir(dirB, {recursive: true});
  const utilA = path.join(dirA, 'util.R');
  const utilB = path.join(dirB, 'util.R');
  await fs.writeFile(
    utilA,
    'fn_a <- function(n) { s <- 0; for (i in seq_len(n)) s <- s + sum(rnorm(1200)); s }\n',
    'utf8'
  );
  await fs.writeFile(
    utilB,
    'fn_b <- function(n) { s <- 0; for (i in seq_len(n)) s <- s + sum(rnorm(1200)); s }\n',
    'utf8'
  );
  r.send(
    `source(${JSON.stringify(hostPath(utilA))}, keep.source = TRUE); source(${JSON.stringify(hostPath(utilB))}, keep.source = TRUE)`
  );
  assert.equal((await r.read()).result.error, null);

  r.send({profile: {action: 'start', interval: 0.005}}, 'user');
  assert.equal((await r.read()).result.error, null);
  // Duplicate start is refused while running.
  r.send({profile: {action: 'start', interval: 0.005}}, 'user');
  assert.match((await r.read()).result.error, /already running/i);
  r.send([profileWork('fn_a'), profileWork('fn_b')].join('\n'));
  assert.equal((await r.read()).result.error, null);
  r.send({profile: {action: 'stop'}}, 'user');
  const dupProf = (await r.read()).result.profile;
  assert.ok(dupProf.byLine.some((row: Json) => row.file && row.file.includes('/a/util.R') && row.line === 1));
  assert.ok(dupProf.byLine.some((row: Json) => row.file && row.file.includes('/b/util.R') && row.line === 1));

  // Discard stops Rprof cleanly without returning a profile payload.
  r.send({profile: {action: 'start', interval: 0.005}}, 'user');
  assert.equal((await r.read()).result.error, null);
  r.send({profile: {action: 'discard'}}, 'user');
  const disc = (await r.read()).result;
  assert.equal(disc.error, null);
  assert.equal(disc.profile.active, false);
});
