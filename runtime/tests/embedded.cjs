const test = require('node:test');
const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {createInterface} = require('node:readline');
const {mkdtempSync, readdirSync, rmSync} = require('node:fs');
const {tmpdir} = require('node:os');
const path = require('node:path');

const runtime = process.env.R4VS_RUNTIME;
const owner = 19;

test('a late interrupt already in the pipe cannot stop the next execution', {timeout: 10000}, async t => {
  // Hold the real C front end between two evaluations. The normal supervisor
  // refuses this stale request before it reaches the pipe.
  const start = `local({
    .Call("r4vs_console", TRUE)
    .Call("r4vs_console", FALSE)
    cat("ended\\n")
    flush(stdout())
    input <- file("stdin", "r")
    stopifnot(readLines(input, n = 1L) == "continue")
    .Call("r4vs_console", TRUE)
    cat(readline("next"), "\\n", sep = "")
    .Call("r4vs_console", FALSE)
  })`;
  const child = spawn(process.env.R4VS_PROBE, ['--vanilla', '--slave', '-e', start], {
    env: {...process.env, R4VS_CALLBACK: 'a'.repeat(32)},
    windowsHide: true
  });
  const exited = once(child, 'close');
  t.signal.addEventListener('abort', () => child.kill());
  const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
  function control(epoch, line = '') {
    const bytes = Buffer.from(line);
    const header = Buffer.alloc(8);
    header.writeUInt32LE(epoch, 0);
    header.writeUInt32LE(bytes.length, 4);
    child.stderr.write(header);
    if (bytes.length) child.stderr.write(bytes);
  }
  async function until(pattern) {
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

test('absent and incompatible callback hosts fail before ready and remove the private session', async () => {
  const tmp = mkdtempSync(path.join(tmpdir(), 'r4vs-missing-'));
  try {
    // Node starts but refuses R's --vanilla argument.
    for (const host of [path.join(tmp, 'absent'), process.execPath]) {
      const child = spawn(runtime, ['--callback-test', host], {
        env: {...process.env, TMPDIR: tmp, TEMP: tmp, TMP: tmp},
        windowsHide: true
      });
      const records = [];
      child.stdout.on('data', chunk => records.push(chunk));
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
  const child = spawn(runtime, ['--callback-test', process.env.R4VS_PROBE], {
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
    let id = 0;
    function send(command, origin = 'user', target = session) {
      child.stdin.write(JSON.stringify({v, id: ++id, session: target, command, origin}) + '\n');
      return id;
    }
    async function run(console) {
      const execution = send({owner, console});
      assert.equal((await read()).continuation, false);
      assert.deepEqual(await read(), {v, session, id: execution, owner, running: true});
      return execution;
    }
    const execution = await run(
      'x <- 42; cat("Browse[1]> \\n"); ans <- readline("Ø\\nSpørgsmål? "); browser(); cat(ans)'
    );
    const input = await read();
    assert.deepEqual(input, {v, session, id: execution, owner, prompt: 1, kind: 'input', question: 'Ø\nSpørgsmål? '});
    const response = {owner, execution, prompt: 1, answer: 'hej ø'};
    for (const args of [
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
    ]) {
      send(...args);
      assert.ok((await read()).rejected);
    }
    send(response);
    assert.ok((await read()).accepted);
    const debug = await read();
    assert.equal(debug.kind, 'code');
    assert.equal(debug.prompt, 2);
    send(response);
    assert.ok((await read()).rejected);
    send({...response, prompt: 2, answer: 'c'});
    assert.ok((await read()).accepted);
    const result = await read();
    assert.equal(result.result.error, null);
    assert.match(result.output, /^Browse\[1\]> [\r\n]/);
    assert.match(result.output, /hej ø$/);
    send('readline("private")', 'agent');
    assert.match((await read()).result.error, /No active Console/);
    const loop = await run('step <- 0L; repeat {step <- step + 1L; if (step == 1L) readline("ready?")}');
    assert.equal((await read()).prompt, 1);
    send({...response, execution: loop, answer: 'yes'});
    assert.ok((await read()).accepted);
    send({execution: loop, owner, interrupt: true}, 'agent');
    assert.ok((await read()).rejected);
    const started = performance.now();
    send({execution: loop, owner, interrupt: true});
    assert.ok((await read()).accepted);
    assert.equal((await read()).result.error, 'Interrupted');
    t.diagnostic('Loop interrupt through R result: ' + (performance.now() - started).toFixed(2) + ' ms');
    const waiting = await run('ans <- readline("new")');
    assert.equal((await read()).prompt, 1);
    send({execution: loop, owner, interrupt: true});
    assert.ok((await read()).rejected);
    send(response);
    assert.ok((await read()).rejected);
    send({execution: waiting, prompt: 1, owner, interrupt: true});
    assert.ok((await read()).accepted);
    assert.equal((await read()).result.error, 'Interrupted');
    send('cat(Sys.getpid(), x, ans, step >= 1L)');
    assert.equal((await read()).output, ready.pid + ' 42 hej ø TRUE');
    const caught = await run('tryCatch(readline("catch?"), interrupt=function(e) cat("caught", Sys.getpid(), x))');
    assert.equal((await read()).prompt, 1);
    send({execution: caught, prompt: 1, owner, interrupt: true});
    assert.ok((await read()).accepted);
    const handled = await read();
    assert.equal(handled.result.error, null);
    assert.equal(handled.output, 'caught ' + ready.pid + ' 42');
    await run('readline("host closed")');
    assert.equal((await read()).prompt, 1);
  } finally {
    child.stdin.end();
    await exited;
  }
});
