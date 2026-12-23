// Pass the disposable output directory of node runtime/build.mts --callback-test.
// The selected R installation needs DBI and duckdb. No persistent database is opened.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {watch} from 'node:fs';
import path from 'node:path';
import {readReplies, type Reply} from '../extension/src/reply.ts';

const out = process.argv[2];
assert.ok(out, 'Pass the directory containing the supervisor and callback probe.');
const suffix = process.platform === 'win32' ? '.exe' : '';
const runtime = path.resolve(out, 'r4vs-runtime' + suffix);
const probe = path.resolve(out, 'embedded' + suffix);

for (const mode of ['standard', 'callback']) {
  const manual = mode === 'callback';
  const child = spawn(runtime, manual ? ['--callback-test', probe] : [], {
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true
  });
  const closed = once(child, 'close');
  const replies = readReplies(child.stdout);
  async function read(): Promise<Reply> {
    const {value} = await replies.next();
    assert.ok(value, 'R disconnected');
    assert.equal(value.rejected, undefined);
    return value;
  }
  try {
    const {session, ready, v} = await read();
    assert.ok(ready);
    let id = 0;
    function send(command: unknown) {
      child.stdin.write(JSON.stringify({v, session, id: ++id, command, origin: manual ? 'user' : 'agent'}) + '\n');
      return id;
    }
    async function run(code: string) {
      const request = send(code);
      const reply = await read();
      assert.equal(reply.id, request);
      assert.equal(reply.result.error, null);
      return reply.output.trim();
    }
    const dir = await run('cat(tempdir())');
    const version = await run(`library(DBI)
      con <- dbConnect(duckdb::duckdb())
      invisible(dbExecute(con, "SET threads=1"))
      invisible(dbExecute(con, "CREATE TEMP TABLE sentinel AS SELECT 42 AS x"))
      work <- function() dbGetQuery(con, "SELECT sum(nextval('progress')) AS total FROM range(100000000)")$total
      cat(as.character(packageVersion("duckdb")))`);
    console.log({mode, version, r: ready.version});
    const reset = 'invisible(dbExecute(con, "CREATE OR REPLACE TEMP SEQUENCE progress"))';
    await run(reset);
    const start = performance.now();
    assert.equal(await run('cat(sprintf("%.0f", work()))'), '5000000050000000');
    console.log({controlMs: performance.now() - start});

    for (let trial = 1; trial <= 3; trial++) {
      await run(reset);
      const marker = 'submitted' + trial;
      const submitted = Promise.withResolvers<void>();
      const watcher = watch(dir, (_, name) => {
        if (name === marker) submitted.resolve();
      });
      watcher.on('error', submitted.reject);
      const timer = setTimeout(() => submitted.reject(new Error('Missing submission marker')), 30000);
      const code = `invisible(file.create(file.path(tempdir(), "${marker}"))); invisible(work())`;
      const execution = send(manual ? {owner: 1, console: code} : code);
      try {
        if (manual) {
          const [, parsed, running] = await Promise.all([submitted.promise, read(), read()]);
          assert.equal(parsed.continuation, false);
          assert.equal(running.running, true);
        } else await submitted.promise;
      } finally {
        clearTimeout(timer);
        watcher.close();
      }
      const stop = performance.now();
      const request = send(manual ? {owner: 1, execution, interrupt: true} : {interrupt: execution});
      const receipt = await read();
      assert.equal(receipt.id, request);
      if (manual) assert.equal(receipt.accepted, true);
      else assert.equal(receipt.interrupting, execution);
      let result = await read();
      if (result.running) result = await read();
      const stopMs = performance.now() - stop;
      assert.equal(result.id, execution);
      // The marker only proves submission. The next sequence value measures actual work.
      const check = await run(`cat(Sys.getpid(), unlist(dbGetQuery(con,
        "SELECT x, CAST(nextval('progress') AS VARCHAR) AS pos FROM sentinel")))`);
      const match = check.match(/(\d+) 42 (\d+)$/);
      assert.ok(match, check);
      assert.equal(Number(match[1]), ready.pid);
      const sequenceAdvance = Number(match[2]) - 1;
      assert.ok(sequenceAdvance >= 0 && sequenceAdvance <= 100000000);
      console.log({trial, stopMs, sequenceAdvance, error: result.result.error});
    }
    await run('dbDisconnect(con, shutdown = TRUE)');
  } finally {
    child.stdin.end();
    assert.equal((await closed)[0], 0);
  }
}
