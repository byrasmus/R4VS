import test from 'node:test';
import {binary, fileMarker, out} from './processes.mts';
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {mkdtempSync, readdirSync, realpathSync, rmSync, watch, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {createServer, type AddressInfo, type Socket} from 'node:net';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;

const suffix = process.platform === 'win32' ? '.exe' : '';
const runtime = process.env.R4VS_RUNTIME ?? binary;
const probe = process.env.R4VS_PROBE ?? path.join(out, 'r4vs-embed' + suffix);
const owner = 19;

test('a late interrupt already in the pipe cannot stop the next execution', {timeout: 10000}, async t => {
  // Hold the real C front end between two evaluations. The normal supervisor
  // refuses this stale request before it reaches the pipe.
  const start = `local({
    .Call("r4vs_console", function(frame) "null")
    .Call("r4vs_console", FALSE)
    cat("ended\\n")
    flush(stdout())
    input <- file("stdin", "r")
    stopifnot(readLines(input, n = 1L) == "continue")
    .Call("r4vs_console", function(frame) "null")
    cat(readline("next"), "\\n", sep = "")
    .Call("r4vs_console", FALSE)
  })`;
  // Use R's own host paths, including multi-architecture bin directories.
  const installs: {path: string; default?: boolean}[] = JSON.parse(
    execFileSync(runtime, ['--find-r'], {encoding: 'utf8'})
  );
  const selected = installs.find(item => item.default);
  assert.ok(selected, 'Select an installed R for the callback test.');
  const rscript = path.join(path.dirname(selected.path), 'Rscript' + suffix);
  const [rHome, libDir] = execFileSync(
    rscript,
    ['--vanilla', '-e', "writeLines(c(R.home(), R.home(if (.Platform$OS.type == 'windows') 'bin' else 'lib')))"],
    {encoding: 'utf8'}
  )
    .trim()
    .split(/\r?\n/);
  assert.ok(rHome && libDir, 'Rscript did not report its home and shared library directory.');
  const libKey =
    process.platform === 'win32' ? 'PATH' : process.platform === 'darwin' ? 'DYLD_LIBRARY_PATH' : 'LD_LIBRARY_PATH';
  const env = {
    ...process.env,
    R_HOME: rHome,
    [libKey]: libDir + (process.env[libKey] ? path.delimiter + process.env[libKey] : ''),
    R4VS_CALLBACK: 'a'.repeat(32)
  };
  const child = spawn(probe, ['--vanilla', '--slave', '-e', start], {
    env,
    windowsHide: true
  });
  const exited = once(child, 'close');
  t.signal.addEventListener('abort', () => child.kill());
  const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
  // Node makes each pipe a socket, so the test can write where the supervisor would.
  const controls = child.stderr as Socket;
  function control(epoch: number, line = '') {
    const bytes = Buffer.from(line);
    const header = Buffer.alloc(8);
    header.writeUInt32LE(epoch, 0);
    header.writeUInt32LE(bytes.length, 4);
    controls.write(header);
    if (bytes.length) controls.write(bytes);
  }
  async function until(pattern: RegExp) {
    for (;;) {
      const {done, value} = await lines.next();
      assert.ok(!done, 'Unexpected probe exit');
      if (pattern.test(value)) return;
    }
  }
  try {
    await until(/^ended$/);
    control(1);
    child.stdin.end('continue\n');
    await until(/"epoch":2,"capacity":[1-9]/);
    control(2, 'ok\n');
    await until(/^nextok$/);
    assert.equal((await exited)[0], 0);
  } finally {
    if (child.exitCode === null) child.kill();
    await exited;
  }
});

test('absent and incompatible R hosts fail before ready and remove the private session', async () => {
  const tmp = mkdtempSync(path.join(tmpdir(), 'r4vs-missing-'));
  try {
    // Node starts but refuses R's --vanilla argument.
    for (const host of [path.join(tmp, 'absent'), process.execPath]) {
      const child = spawn(runtime, [host], {
        env: {...process.env, TMPDIR: tmp, TEMP: tmp, TMP: tmp},
        windowsHide: true
      });
      const records: Buffer[] = [];
      child.stdout.on('data', (chunk: Buffer) => records.push(chunk));
      child.stderr.resume();
      assert.equal((await once(child, 'close'))[0], 1);
      assert.deepEqual(records, []);
      assert.deepEqual(readdirSync(tmp), []);
    }
  } finally {
    rmSync(tmp, {recursive: true, force: true});
  }
});

test('real R callbacks bind answers and interrupts to one execution', {timeout: 20000}, async t => {
  const child = spawn(runtime, [], {
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'inherit']
  });
  const exited = once(child, 'close');
  t.signal.addEventListener('abort', () => child.stdin.end());
  const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
  async function read() {
    const {value} = await lines.next();
    assert.ok(value, 'R callback host disconnected');
    return JSON.parse(value);
  }
  try {
    const {session, ready, v} = await read();
    assert.equal(ready.embedded, true);
    let id = 0;
    function send(command: unknown, origin = 'user', target = session) {
      child.stdin.write(JSON.stringify({v, id: ++id, session: target, command, origin}) + '\n');
      return id;
    }
    async function run(console: string, sourceLine?: number) {
      const execution = send({owner, console, sourceLine});
      assert.equal((await read()).continuation, false);
      assert.deepEqual(await read(), {v, session, id: execution, owner, running: true});
      return execution;
    }
    async function afterStop(execution: number) {
      let reply = await read();
      // Some R builds service events during unwind. Polling is not completion.
      if (reply.running) {
        assert.deepEqual(reply, {v, session, id: execution, owner, running: true});
        reply = await read();
      }
      assert.equal(reply.id, execution);
      return reply;
    }
    async function interrupted(execution: number) {
      assert.equal((await afterStop(execution)).result.error, 'Interrupted');
    }
    // Name, first and last line of each frame, innermost first.
    const places = (stop: Json) => stop.scope.frames.map(({name, line, end}: Json) => [name, line, end]);
    const execution = await run(
      'x <- 42; cat("Browse[1]> \\n"); ans <- readline("Ø\\nSpørgsmål? "); browser(); cat(ans)'
    );
    const input = await read();
    assert.deepEqual(input, {v, session, id: execution, owner, prompt: 1, kind: 'input', question: 'Ø\nSpørgsmål? '});
    const response = {owner, execution, prompt: 1, answer: 'hej ø'};
    const refused: [command: unknown, origin?: string, target?: string][] = [
      [response, 'agent'],
      [response, 'user', 'old'],
      [{...response, owner: 20}],
      [{...response, prompt: 2}],
      [{...response, execution: 0}],
      [{...response, answer: 'x\ny'}],
      [{...response, answer: 'x'.repeat(100000)}],
      [{...response, interrupt: true}],
      [{owner, execution, interrupt: true}],
      ['x <- 0', 'agent']
    ];
    for (const args of refused) {
      send(...args);
      assert.ok((await read()).rejected);
    }
    send(response);
    assert.ok((await read()).accepted);
    const debug = await read();
    assert.equal(debug.kind, 'debug');
    assert.equal(debug.scope.frames[0].name, '.GlobalEnv');
    assert.match(debug.segment, /^Browse\[1\]> [\r\n]/);
    assert.equal(debug.prompt, 2);
    send(response);
    assert.ok((await read()).rejected);
    send({...response, prompt: 2, answer: 'c'});
    assert.ok((await read()).accepted);
    const result = await read();
    assert.equal(result.result.error, null);
    assert.doesNotMatch(result.output, /Browse/);
    assert.match(result.output, /hej ø$/);
    send({owner, console: 'browser()', sourceLine: 1}, 'agent');
    assert.match((await read()).rejected, /foreign Console/);
    send({owner, console: 'x <- 0; sum(', sourceLine: 1});
    assert.equal((await read()).continuation, false);
    assert.ok((await read()).result.error);
    send('cat(x, Sys.getpid())');
    assert.equal((await read()).output, '42 ' + ready.pid);
    const paused = await run(
      'x <- 99; touched <- FALSE; g <- function(z) { z + 1 }; f <- function(x, missingArg, ...) { værdi <- x + 1; delayedAssign("lazy", {touched <<- TRUE; 0}); makeActiveBinding("active", function() {touched <<- TRUE; 0}, environment()); browser(); værdi <- g(værdi); værdi }; f(40)'
    );
    let stop = await read();
    assert.equal(stop.kind, 'debug');
    assert.match(stop.segment, /f\(40\)/);
    const binding = (name: string) => stop.scope.objects.find((item: Json) => item.name === name);
    assert.deepEqual(
      stop.scope.frames.map((f: Json) => f.name),
      ['f', '.GlobalEnv']
    );
    assert.equal(binding('værdi').sample, '41');
    assert.equal(binding('active').kind, 'active binding');
    assert.equal(binding('lazy').kind, 'promise');
    assert.equal(binding('missingArg').kind, 'unavailable');
    async function debugLine(answer: Json, origin = 'user') {
      send({owner, execution: stop.id, prompt: stop.prompt, answer}, origin);
      assert.equal((await read()).accepted, true);
      return read();
    }
    for (const [answer, origin] of [
      ['x <- 0', 'agent'],
      ['c\nx <- 0', 'agent']
    ]) {
      send({owner, execution: paused, prompt: stop.prompt, answer}, origin);
      assert.ok((await read()).rejected);
    }
    stop = await debugLine('invisible(options(continue="Browse[1]> "))');
    for (const answer of ['print(', 'Q # note', 'Q;', '1; Q', '\x60Q\x60', '"\\z"']) {
      stop = await debugLine(answer);
      assert.match(stop.segment, /Use Interrupt/);
    }
    stop = await debugLine('stop("debug error")');
    assert.match(stop.segment, /debug error/);
    stop = await debugLine('print(c(x, værdi))');
    assert.match(stop.segment, /40 41/);
    stop = await debugLine('cat(strrep("ø", 1000000), "sidste")');
    assert.equal(stop.segment, 'ø'.repeat(1000000) + ' sidste');
    stop = await debugLine('n', 'agent');
    assert.equal(stop.kind, 'debug');
    send({owner, execution: paused, prompt: 1, answer: 'c'}, 'agent');
    assert.ok((await read()).rejected);
    stop = await debugLine('s', 'agent');
    assert.match(stop.segment, /g\(værdi\)/);
    assert.deepEqual(
      stop.scope.frames.map((f: Json) => f.name),
      ['g', 'f', '.GlobalEnv']
    );
    assert.equal(binding('z').kind, 'promise');
    const frameRequest = {owner, execution: paused, prompt: stop.prompt, frame: 2};
    for (const change of [{frame: 0}, {frame: 4}, {answer: 'c'}, {owner: 20}]) {
      send({...frameRequest, ...change});
      assert.ok((await read()).rejected);
    }
    send(frameRequest, 'agent');
    assert.ok((await read()).accepted);
    stop = await read();
    assert.equal(stop.scope.frame, 2);
    assert.equal(binding('værdi').sample, '41');
    assert.equal(binding('z'), undefined);
    send(frameRequest);
    assert.ok((await read()).rejected);
    send({owner, execution: paused, prompt: stop.prompt, answer: 'c'});
    assert.ok((await read()).rejected);
    send({...frameRequest, prompt: stop.prompt, frame: 1});
    assert.ok((await read()).accepted);
    stop = await read();
    assert.equal(stop.scope.frame, 1);
    stop = await debugLine('f', 'agent');
    assert.equal(binding('værdi').sample, '42');
    const resumed = await debugLine('c');
    assert.match(resumed.output, /\[1\] 42/);
    await run('debugonce(f);\nf(9)', 17);
    stop = await read();
    assert.equal(stop.kind, 'debug');
    assert.deepEqual(places(stop).at(-1), ['.GlobalEnv', 18, 18]);
    send({owner: owner + 1, execution: stop.id, prompt: stop.prompt, answer: 'c'});
    assert.match((await read()).rejected, /owner|foreign|stale/i);
    send({owner, execution: stop.id, prompt: stop.prompt, interrupt: true});
    assert.ok((await read()).accepted);
    await interrupted(stop.id);
    send('cat(Sys.getpid(), x, touched); x <- 42');
    assert.equal((await read()).output, ready.pid + ' 99 FALSE');
    // The browser can evaluate a promise in its caller's environment. Keep
    // each call frame distinct even when the browser resolves x elsewhere.
    await run(
      'force_arg <- function(z){ x <- 99; z }; caller <- function(){ x <- 41; force_arg({browser(); x}) }; caller()'
    );
    stop = await read();
    assert.deepEqual(
      stop.scope.frames.map((f: Json) => f.name),
      ['force_arg', 'caller', '.GlobalEnv']
    );
    assert.equal(binding('x').sample, '99');
    stop = await debugLine('print(x)');
    assert.match(stop.segment, /\[1\] 41/);
    assert.equal(binding('x').sample, '99');
    assert.match((await debugLine('c')).output, /\[1\] 41/);
    // A stop shows the warnings so far, and none from an earlier command.
    send('for (i in 1:55) warning(i)');
    assert.match((await read()).output, /50/);
    await run('{warning("tidlig"); browser()}');
    stop = await read();
    assert.match(stop.segment, /tidlig/);
    assert.doesNotMatch(stop.segment, /5[0-5]/);
    stop = await debugLine('as.numeric("a")');
    assert.match(stop.segment, /\[1\] NA[^]*NAs introduced/);
    assert.doesNotMatch(stop.segment, /tidlig/);
    assert.doesNotMatch((await debugLine('c')).output, /tidlig[^]*tidlig|NAs[^]*NAs/);
    send('readline("private")', 'agent');
    assert.match((await read()).result.error, /No active Console/);
    async function withSocket(signal: AbortSignal, check: (peer: Socket) => Promise<void>) {
      const server = createServer();
      let peer: Socket | undefined;
      try {
        server.listen(0, '127.0.0.1');
        await once(server, 'listening');
        const connected = once(server, 'connection');
        // Outlast the parent test so a read timeout cannot release a queued Stop.
        send(`s <- socketConnection("127.0.0.1", port = ${(server.address() as AddressInfo).port},
          blocking = TRUE, open = "r+b", timeout = 60)`);
        assert.equal((await read()).result.error, null);
        [peer] = await connected;
        assert.ok(peer);
        signal.addEventListener('abort', () => peer?.destroy());
        await check(peer);
      } finally {
        peer?.destroy();
        server.close();
      }
    }
    await t.test('a caught Stop preserves the socket and a second Stop releases it', async t => {
      await withSocket(t.signal, async peer => {
        const markers = peer[Symbol.asyncIterator]();
        const execution = await run(`local({
          on.exit(close(s))
          writeBin(as.raw(1), s)
          tryCatch(readLines(s, n = 1L), interrupt = function(e) writeBin(as.raw(2), s))
          stopifnot(identical(readLines(s, n = 1L, encoding = "UTF-8"), "svar ø"))
          writeBin(as.raw(3), s)
          readLines(s, n = 1L)
        })`);
        assert.deepEqual((await markers.next()).value, Buffer.from([1]));
        send({execution, owner, interrupt: true}, 'agent');
        assert.ok((await read()).rejected);
        const first = performance.now();
        send({execution, owner, interrupt: true});
        assert.ok((await read()).accepted);
        assert.deepEqual((await markers.next()).value, Buffer.from([2]));
        t.diagnostic('Socket Stop to R handler ' + (performance.now() - first).toFixed(2) + ' ms');
        peer.write('svar ø\n');
        assert.deepEqual((await markers.next()).value, Buffer.from([3]));
        assert.deepEqual(await read(), {v, session, id: execution, owner, running: true});
        const start = performance.now();
        send({execution, owner, interrupt: true});
        assert.ok((await read()).accepted);
        await interrupted(execution);
        t.diagnostic('Socket Stop through R result ' + (performance.now() - start).toFixed(2) + ' ms');
        assert.equal((await markers.next()).done, true);
        send('cat(Sys.getpid(), x)');
        assert.equal((await read()).output, ready.pid + ' 42');
      });
    });
    send('cat(tempdir())');
    const dir: string = (await read()).output;
    async function stopAtMarker(name: string, code: string, signal: AbortSignal) {
      const marker = fileMarker(dir, name, signal);
      const execution = await run(code);
      await marker;
      const start = performance.now();
      send({execution, owner, interrupt: true});
      assert.ok((await read()).accepted);
      return {execution, start};
    }
    await t.test('Stop releases a socket writer when the peer stops reading', async t => {
      await withSocket(t.signal, async () => {
        const {execution, start} = await stopAtMarker(
          'blocked',
          `local({
            on.exit(close(s))
            block <- raw(65536)
            while (socketSelect(list(s), write = TRUE, timeout = 0)) writeBin(block, s)
            file.create(file.path(tempdir(), "blocked"))
            repeat writeBin(block, s)
          })`,
          t.signal
        );
        await interrupted(execution);
        t.diagnostic('Writer Stop through R result ' + (performance.now() - start).toFixed(2) + ' ms');
        send('cat(Sys.getpid(), x, as.integer(s) %in% as.integer(rownames(showConnections())))');
        assert.equal((await read()).output, ready.pid + ' 42 FALSE');
      });
    });
    const loop = await run('step <- 0L; repeat {step <- step + 1L; if (step == 1L) readline("ready?")}');
    assert.equal((await read()).prompt, 1);
    send({...response, execution: loop, answer: 'yes'});
    assert.ok((await read()).accepted);
    send({execution: loop, owner, interrupt: true}, 'agent');
    assert.ok((await read()).rejected);
    const started = performance.now();
    send({execution: loop, owner, interrupt: true});
    assert.ok((await read()).accepted);
    await interrupted(loop);
    t.diagnostic('Loop interrupt through R result: ' + (performance.now() - started).toFixed(2) + ' ms');
    const waiting = await run('ans <- readline("new")');
    assert.equal((await read()).prompt, 1);
    send({execution: loop, owner, interrupt: true});
    assert.ok((await read()).rejected);
    send(response);
    assert.ok((await read()).rejected);
    send({execution: waiting, prompt: 1, owner, interrupt: true});
    assert.ok((await read()).accepted);
    await interrupted(waiting);
    send('cat(Sys.getpid(), x, ans, step >= 1L)');
    assert.equal((await read()).output, ready.pid + ' 42 hej ø TRUE');
    const caught = await run(
      'tryCatch(readline("catch?"), interrupt=function(e) cat("caught", Sys.getpid(), x)); cat(readline("again?"))'
    );
    assert.equal((await read()).prompt, 1);
    send({execution: caught, prompt: 1, owner, interrupt: true});
    assert.ok((await read()).accepted);
    assert.deepEqual(await read(), {v, session, id: caught, owner, running: true});
    assert.deepEqual(await read(), {v, session, id: caught, owner, prompt: 2, kind: 'input', question: 'again?'});
    send({execution: caught, prompt: 1, owner, answer: 'stale'});
    assert.ok((await read()).rejected);
    send({execution: caught, prompt: 2, owner, answer: 'ø'});
    assert.ok((await read()).accepted);
    const handled = await read();
    assert.equal(handled.result.error, null);
    assert.equal(handled.output, 'caught ' + ready.pid + ' 42ø');
    const resumedLoop = await run('tryCatch(readline("wait"), interrupt=function(e) NULL); repeat {}');
    assert.equal((await read()).prompt, 1);
    send({execution: resumedLoop, prompt: 1, owner, interrupt: true});
    assert.ok((await read()).accepted);
    assert.deepEqual(await read(), {v, session, id: resumedLoop, owner, running: true});
    send({execution: resumedLoop, owner, interrupt: true});
    assert.ok((await read()).accepted);
    await interrupted(resumedLoop);
    // Both stops are in the same function and execution. Only the prompt
    // changes when the interrupt handler returns to the next call.
    const executionWithHandler = await run('tryCatch(f(5), interrupt=function(e) cat("caught")); f(40)', 1);
    stop = await read();
    assert.equal(binding('værdi').sample, '6');
    const prior = {owner, execution: executionWithHandler, prompt: stop.prompt};
    send({...prior, interrupt: true});
    assert.ok((await read()).accepted);
    assert.deepEqual(await read(), {v, session, id: executionWithHandler, owner, running: true});
    stop = await read();
    assert.equal(stop.kind, 'debug');
    assert.equal(stop.prompt, prior.prompt + 1);
    assert.match(stop.segment, /caught/);
    assert.equal(binding('værdi').sample, '41');
    send({...prior, answer: 'c'}, 'agent');
    assert.ok((await read()).rejected);
    const privateInput = await debugLine('invisible(readline("private"))');
    assert.equal(privateInput.kind, 'input');
    assert.equal(privateInput.scope, undefined);
    const nested = {owner, execution: executionWithHandler, prompt: privateInput.prompt, answer: 'n'};
    send(nested, 'agent');
    assert.ok((await read()).rejected);
    send({...nested, answer: 'local-only'});
    assert.ok((await read()).accepted);
    stop = await read();
    assert.equal(stop.kind, 'debug');
    assert.doesNotMatch(JSON.stringify(stop), /local-only|private/);
    assert.equal(binding('værdi').sample, '41');
    assert.match((await debugLine('c', 'agent')).output, /\[1\] 42/);
    send('cat(Sys.getpid(), x, touched)');
    assert.equal((await read()).output, ready.pid + ' 42 FALSE');
    await run(
      '# ø\n#line 200 "other.R"\ninner <- function() browser()\nouter <- function() {\n  inner()\n}\nouter()',
      30
    );
    stop = await read();
    assert.deepEqual(places(stop), [
      ['inner', 32, 32],
      ['outer', 34, 34],
      ['.GlobalEnv', 36, 36]
    ]);
    assert.deepEqual(stop.scope.here, {start: 32, text: 'inner <- function() browser()'});
    assert.equal((await debugLine('c')).result.error, null);
    // Functions from an earlier run keep the lines they had there.
    await run('outer()', 80);
    stop = await read();
    assert.deepEqual(places(stop), [
      ['inner', 32, 32],
      ['outer', 34, 34],
      ['.GlobalEnv', 80, 80]
    ]);
    assert.equal((await debugLine('c')).result.error, null);
    await run('wrapper <- function() {\n  tmp <-\n    inner()\n}\nwrapper(\n)', 12);
    stop = await read();
    assert.deepEqual(places(stop), [
      ['inner', 32, 32],
      ['wrapper', 13, 14],
      ['.GlobalEnv', 16, 17]
    ]);
    // A function typed in the Console names no line, and a file's own path follows it.
    assert.equal((await debugLine('c')).result.error, null);
    send({owner, console: 'inner <- function() browser()', sourceLine: 5, sourcePath: 'C:/proj/å.R'});
    while (!(await read()).result);
    await run('outer()', 90);
    stop = await read();
    assert.deepEqual(stop.scope.frames[0], {name: 'inner', path: 'C:/proj/å.R', line: 5, end: 5});
    assert.equal(stop.scope.frames[2].path, null);
    assert.equal((await debugLine('c')).result.error, null);
    await t.test('code built in a folder that is gone keeps the stack and the variables', async () => {
      await run(
        'gone <- local({ code <- c("function(z) {", "  browser()", "  z", "}"); ' +
          'eval(parse(text = code, keep.source = TRUE, srcfile = srcfilecopy("R/gone.R", code, isFile = TRUE))) }); ' +
          'local({ file <- attr(attr(gone, "srcref"), "srcfile"); file$wd <- file.path(tempdir(), "never") }); gone(7)',
        1
      );
      stop = await read();
      assert.equal(stop.scope.frames[0].name, 'gone');
      assert.equal(stop.scope.frames[0].path, null);
      assert.ok(stop.scope.objects.some((o: {name: string}) => o.name === 'z'));
      assert.equal((await debugLine('c')).result.error, null);
      send('rm(gone)');
      assert.equal((await read()).result.error, null);
    });
    await t.test('a breakpoint stops at its own line and the next step follows', async t => {
      const file = path.join(mkdtempSync(path.join(tmpdir(), 'r4vs-bp-')), 'bp å.R');
      t.after(() => rmSync(path.dirname(file), {recursive: true, force: true}));
      writeFileSync(file, '# note\nbp <- function(x) {\n  y <- x + 1\n  y * 2\n}\n');
      const name = file.replaceAll('\\', '/');
      send(`source(${JSON.stringify(name)}, keep.source = TRUE, encoding = "UTF-8")`);
      assert.equal((await read()).result.error, null);
      send({breakpoints: {path: name, lines: [3]}});
      assert.deepEqual((await read()).result.breakpoints, [3]);
      await run('bp(1)', 7);
      stop = await read();
      assert.deepEqual(places(stop), [
        ['bp', 3, 3],
        ['.GlobalEnv', 7, 7]
      ]);
      assert.equal(realpathSync.native(stop.scope.frames[0].path), realpathSync.native(file));
      assert.deepEqual(stop.scope.here, {start: 2, text: 'bp <- function(x) {\n  y <- x + 1\n  y * 2\n}'});
      // A call from the prompt that stops further in is where the user stands, not the breakpoint.
      stop = await debugLine('(function() { nested <- 1; browser(); 0 })()');
      assert.ok(stop.scope.frames.length > 2);
      assert.ok(stop.scope.objects.some((o: {name: string}) => o.name === 'nested'));
      stop = await debugLine('c');
      assert.equal(places(stop)[0][0], 'bp');
      while (stop.kind === 'debug' && places(stop)[0][1] === 3) stop = await debugLine('n');
      assert.deepEqual(places(stop)[0], ['bp', 4, 4]);
      assert.match((await debugLine('c')).output, /\[1\] 4/);
    });
    await t.test('manual Stop rolls back SQLite before returning to the same Console', async t => {
      send('cat(requireNamespace("RSQLite", quietly = TRUE))');
      if ((await read()).output !== 'TRUE') return t.skip('Requires RSQLite');
      send(`library(RSQLite)
        con <- dbConnect(SQLite(), file.path(tempdir(), "test.sqlite"))
        dbExecute(con, "ATTACH DATABASE ? AS other", params = list(file.path(tempdir(), "other.sqlite")))
        dbExecute(con, "CREATE TABLE sums(n INTEGER)")
        dbExecute(con, "CREATE TABLE other.sums(n INTEGER)")
        dbExecute(con, "CREATE TEMP TABLE sentinel AS SELECT 42 AS x")
        dbGetQuery(con, "SELECT load_extension(?, 'sqlite3_r4vs_init')",
          params = list(getLoadedDLLs()[["r4vsview"]][["path"]]))`);
      assert.equal((await read()).result.error, null);
      // CREATE TABLE also writes both journals. Observe only the INSERTs,
      // otherwise Stop can arrive before the first statement starts.
      const writes = new Map(
        ['test.sqlite-journal', 'other.sqlite-journal'].map(name => [name, Promise.withResolvers<void>()])
      );
      const watcher = watch(dir, (_: string, name: string | null) => writes.get(name!)?.resolve());
      const timeout = AbortSignal.any([t.signal, AbortSignal.timeout(10000)]);
      try {
        // Distinct journals prove that both writes started within one execution.
        const execution = await run(`for (schema in c("main", "other"))
          tryCatch(dbExecute(con, paste0("INSERT INTO ", schema, ".sums SELECT 0 UNION ALL
            SELECT (WITH RECURSIVE seq(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000000)
            SELECT SUM(x) FROM seq)")), error = function(e) cat(conditionMessage(e), "\\n"))
          invisible(readline("after rollback"))`);
        for (const {promise} of writes.values()) {
          timeout.throwIfAborted();
          await Promise.race([promise, once(timeout, 'abort').then(() => timeout.throwIfAborted())]);
          const start = performance.now();
          send({execution, owner, interrupt: true});
          const receipt = await read();
          assert.equal(receipt.accepted, true, JSON.stringify(receipt));
          assert.deepEqual(await read(), {v, session, id: execution, owner, running: true});
          t.diagnostic('SQLite Stop to resumed execution ' + (performance.now() - start).toFixed(2) + ' ms');
        }
        assert.deepEqual(await read(), {
          v,
          session,
          id: execution,
          owner,
          prompt: 1,
          kind: 'input',
          question: 'after rollback'
        });
        send({execution, owner, prompt: 1, answer: 'private-sentinel'});
        assert.ok((await read()).accepted);
        const reply = await read();
        assert.equal(reply.result.error, null);
        assert.equal(reply.output.match(/interrupted/gi)?.length, 2);
        assert.doesNotMatch(reply.output, /after rollback|private-sentinel/);
        await run(`cat(Sys.getpid(), unlist(dbGetQuery(con, "WITH RECURSIVE seq(x) AS
          (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000)
          SELECT x, (SELECT SUM(x) FROM seq), (SELECT count(*) FROM sums), (SELECT count(*) FROM other.sums) FROM sentinel")))`);
        assert.equal((await read()).output, ready.pid + ' 42 50005000 0 0');
        await t.test('Stop releases a SQLite writer waiting on another connection', async t => {
          const {execution, start} = await stopAtMarker(
            'locked',
            `source(${JSON.stringify(path.resolve(import.meta.dirname, '../../fixtures/sqlite-lock.R'))}, local = TRUE)$value(con)`,
            t.signal
          );
          const result = await afterStop(execution);
          assert.equal(result.output, 'lock interrupted');
          assert.match(result.result.error, /database is locked/);
          t.diagnostic('SQLite Stop to lock error ' + (performance.now() - start).toFixed(2) + ' ms');
          send(`invisible(dbExecute(con, "INSERT INTO sums VALUES (23)"))
            cat(Sys.getpid(), dbGetQuery(con, "SELECT x FROM sentinel")$x, dbGetQuery(con, "SELECT n FROM sums")$n)`);
          assert.equal((await read()).output, ready.pid + ' 42 23');
        });
      } finally {
        watcher.close();
        send('dbDisconnect(con)');
        await read();
      }
    });
    await run('readline("host closed")');
    assert.equal((await read()).prompt, 1);
  } finally {
    child.stdin.end();
    await exited;
  }
});
