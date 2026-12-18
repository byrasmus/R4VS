const test = require('node:test');
const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {createInterface} = require('node:readline');
const {join} = require('node:path');
const {mkdtemp, rm, writeFile} = require('node:fs/promises');
const {tmpdir} = require('node:os');

const binary = join(
  process.env.R4VS_TEST_OUT || join(__dirname, '../out'),
  process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime'
);

test('isolated Shiny opens the selected app and closes its loopback listener on Stop', {timeout: 30000}, async t => {
  const child = spawn(binary, ['--shiny'], {
    cwd: join(__dirname, '../../fixtures'),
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
  await assert.rejects(fetch(url, {signal: AbortSignal.timeout(3000)}), e => e.cause?.code === 'ECONNREFUSED');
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
