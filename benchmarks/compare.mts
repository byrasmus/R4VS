// Run from the repository root after npm --prefix extension run build. Synthetic sessions only.
import assert from 'node:assert/strict';
import {spawn, execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {createRequire} from 'node:module';
import path from 'node:path';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;
type Query = (
  command: Json,
  checkBusy?: boolean
) => Promise<{ms: number; importPreview: Json; table: Json; text?: string; output: string}>;
type Run = (request: Query, pid: number, runtime: number) => Promise<void>;
const require = createRequire(import.meta.url);
const outDir = process.env.R4VS_TEST_OUT
  ? path.resolve(process.env.R4VS_TEST_OUT)
  : path.resolve(import.meta.dirname, '../extension/out');
const {readReplies}: typeof import('../extension/src/reply.ts') = require(path.join(outDir, 'reply.js'));

async function session(run: Run) {
  const runtime = process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime';
  const child = spawn(path.join(outDir, runtime), [], {
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true
  });
  const exit = once(child, 'exit');
  const replies = readReplies(child.stdout);
  async function read() {
    const {value} = await replies.next();
    assert.ok(value, 'Runtime closed during query');
    return value;
  }
  try {
    const {session, ready, v} = await read();
    let id = 0;
    function frame(command: Json) {
      return (
        JSON.stringify({
          v,
          session,
          id: ++id,
          origin: command.table?.full || process.argv[2] === 'import' ? 'agent' : 'user',
          command
        }) + '\n'
      );
    }
    async function request(command: Json, checkBusy = false) {
      const start = performance.now();
      const current = frame(command);
      const queryId = id;
      child.stdin.write(checkBusy ? current + frame('cat(Sys.getpid())') : current);
      if (checkBusy) {
        const refusal = await read();
        assert.equal(refusal.session, session);
        assert.equal(refusal.id, id);
        assert.equal(refusal.rejected, 'R is busy');
      }
      const reply = await read();
      const ms = performance.now() - start;
      assert.equal(reply.session, session);
      assert.equal(reply.id, queryId);
      assert.equal(reply.rejected, undefined);
      assert.equal(reply.result.error, null);
      return {
        ms,
        importPreview: reply.result.importPreview,
        table: reply.result.table,
        text: reply.tableText,
        output: reply.output
      };
    }
    await run(request, ready!.pid, child.pid!);
    assert.equal((await request('cat(Sys.getpid())')).output, String(ready!.pid));
  } finally {
    child.stdin.end();
    assert.equal((await exit)[0], 0);
  }
}

function peakMiB(runtime: number, r: number) {
  const command = `(Get-Process -Id ${runtime},${r} | Measure-Object PeakWorkingSet64 -Sum).Sum`;
  const bytes = Number(
    execFileSync('powershell.exe', ['-NoProfile', '-Command', command], {windowsHide: true, encoding: 'utf8'})
  );
  assert.ok(bytes > 0);
  return bytes / 2 ** 20;
}

function stats(times: number[]) {
  times.sort((a, b) => a - b);
  const middle = Math.floor(times.length / 2);
  const median = (times[middle]! + times[times.length - 1 - middle]!) / 2;
  return [median, times[Math.ceil(times.length * 0.95) - 1]].map(x => +x!.toFixed(2));
}

async function measure(n: number, sort: boolean) {
  await session(async (request, pid, runtime) => {
    const first: number[] = [],
      repeated: number[] = [],
      next: number[] = [];
    const query = {
      table: {
        row: 0,
        col: 0,
        search: '',
        down: false,
        sort: sort ? 0 : null,
        filters: sort ? [] : [{col: 0, name: 'x', min: 0.75, text: '', values: []}]
      }
    };
    let peak;
    await request('set.seed(42)');
    for (let i = 0; i <= 20; ++i) {
      await request(`df <- data.frame(x = runif(${n}), id = seq_len(${n})); View(df)`);
      const before = i === 0 && process.platform === 'win32' ? peakMiB(runtime, pid) : 0;
      const a = await request(query);
      if (!i && process.platform === 'win32') peak = peakMiB(runtime, pid) - before;
      const b = await request(query);
      const check = await request('cat(Sys.getpid())');
      assert.equal(check.output, String(pid));
      assert.deepEqual(b.table, a.table);
      const values = a.table.columns[0].cells.map(Number);
      assert.equal(values.length, 100);
      if (sort) {
        assert.equal(a.table.rows, n);
        assert.deepEqual(
          values,
          values.toSorted((a: Json, b: Json) => a - b)
        );
      } else {
        assert.ok(values.every((x: Json) => x >= 0.75));
      }
      if (i) {
        first.push(a.ms);
        repeated.push(b.ms);
        next.push(check.ms);
      }
    }
    // Expire the cached answer, then submit a second command in the same write.
    await request('df$x[1] <- 0');
    await request(query, true);
    console.log({
      n,
      action: sort ? 'sort' : 'filter',
      peakMiB: peak === undefined ? null : +peak.toFixed(1),
      first: stats(first),
      repeated: stats(repeated),
      next: stats(next)
    });
  });
}

async function measureText(action: string) {
  const sort = action === 'text sort';
  const first: number[] = [],
    repeated: number[] = [],
    changed: number[] = [];
  const query = {
    table: {
      row: 0,
      col: 0,
      search: action === 'search' ? 'needle' : '',
      down: false,
      sort: sort ? 0 : null,
      filters: action === 'filter' ? [{col: 2, name: 'group', text: 'needle', values: []}] : []
    }
  };
  for (let i = 0; i < 10; ++i) {
    await session(async request => {
      await request(`
        set.seed(42 + ${i})
        id <- seq_len(1000000L)
        df <- data.frame(key = sprintf("k%07d", sample(id)), id,
                         group = ifelse(id %% 10000L == 0L, "Needle", "hay"),
                         score = id / 100)
        View(df)`);
      const expected = Array.from({length: 100}, (_, j) =>
        sort ? 'k' + String(j + 1).padStart(7, '0') : String((j + 1) * 10000)
      );
      for (let j = 0; j <= 10; ++j) {
        const {ms, table} = await request(query);
        assert.equal(table.rows, sort ? 1e6 : 100);
        assert.deepEqual(table.columns[sort ? 0 : 1].cells, expected);
        (j ? repeated : first).push(ms);
      }
      if (sort) {
        await request('df$key[df$key == "k0000001"] <- "k0000000"');
        expected[0] = 'k0000000';
      } else {
        await request('df$group[c(1, 1000000)] <- c("Needle", "hay")');
        expected.pop();
        expected.unshift('1');
      }
      const {ms, table} = await request(query);
      assert.equal(table.rows, sort ? 1e6 : 100);
      assert.deepEqual(table.columns[sort ? 0 : 1].cells, expected);
      changed.push(ms);
    });
  }
  console.log({action, first: stats(first), exactRepeat: stats(repeated), afterEdit: stats(changed)});
}

async function measureFacets() {
  await session(async (request, pid, runtime) => {
    const first: number[] = [],
      repeated: number[] = [];
    const query = {table: {row: 0, col: 0, down: false, facet: 0, search: '', filters: []}};
    await request('d <- data.frame(x = rep(sprintf("g%04d", 1:1000), 1000)); View(d)');
    const before = process.platform === 'win32' ? peakMiB(runtime, pid) : 0;
    let peak;
    for (let i = 0; i < 23; ++i) {
      await request('invisible(NULL)');
      const a = await request(query);
      if (!i && process.platform === 'win32') peak = peakMiB(runtime, pid) - before;
      const b = await request(query);
      assert.deepEqual(a.table, b.table);
      assert.equal(a.table.facet.distinct, 1000);
      assert.equal(a.table.facet.values.length, 100);
      assert.deepEqual(a.table.facet.values.at(-1), ['g0100', 1000]);
      if (i >= 3) {
        first.push(a.ms);
        repeated.push(b.ms);
      }
    }
    console.log({
      action: 'facet',
      first: stats(first),
      repeated: stats(repeated),
      peakMiB: peak === undefined ? null : +peak.toFixed(1)
    });
  });
}

// The headers of the seven columns a pane shows, whole and behind a filter.
async function measureSummaries() {
  await session(async request => {
    await request(
      'n <- 1e6; d <- data.frame(a = (1:n) / 3, b = rev(1:n), c = as.numeric((1:n) %% 97), d = rep(sprintf("g%04d", 1:1000), 1000), ' +
        'e = factor(rep(c("x", "y"), n / 2)), f = as.Date("2020-01-01") + (1:n) %% 3000, g = (1:n) %% 2 == 0); View(d)'
    );
    const filters = [{col: 1, name: 'b', min: 1, max: 500_000, text: '', values: []}];
    for (const [action, applied] of [
      ['summaries', []],
      ['summaries, filtered', filters]
    ] as const) {
      const cells: number[] = [],
        first: number[] = [],
        repeated: number[] = [];
      const window = {row: 0, col: 0, down: false, search: '', filters: applied};
      const headers = {table: {...window, summaries: [0, 1, 2, 3, 4, 5, 6]}};
      for (let i = 0; i < 13; ++i) {
        await request('invisible(NULL)');
        const table = await request({table: window});
        const a = await request(headers);
        const b = await request(headers);
        assert.equal(a.table.summaries.length, 7);
        assert.deepEqual(a.table.summaries, b.table.summaries);
        const {bins} = a.table.summaries[0];
        assert.equal(
          bins.reduce((sum: number, bin: {count: number}) => sum + bin.count, 0),
          applied.length ? 500_000 : 1e6
        );
        if (i >= 3) {
          cells.push(table.ms);
          first.push(a.ms);
          repeated.push(b.ms);
        }
      }
      console.log({action, cells: stats(cells), first: stats(first), repeated: stats(repeated)});
    }
  });
}

async function measureFull(numbers: boolean, host?: typeof import('vscode')) {
  await session(async (request, pid, runtime) => {
    const values = numbers ? '(1:1000000) / 1000003 * 1000' : 'rep(sprintf("g%04d", 1:1000), 1000)';
    await request(`d <- data.frame(x = ${values}); View(d)`);
    const query = {table: {row: 0, col: 0, down: false, full: true, search: '', filters: []}};
    const before = !host && process.platform === 'win32' ? peakMiB(runtime, pid) : 0;
    const times: number[] = [];
    let peak;
    let mismatches = 0;
    for (let i = 0; i <= (host ? 0 : 10); ++i) {
      const baseline = host && process.memoryUsage();
      const {text, ms} = await request(query);
      assert.ok(text);
      let table;
      if (host) {
        const decoded = process.memoryUsage();
        const start = performance.now();
        const result = new host.LanguageModelToolResult([new host.LanguageModelTextPart(text)]);
        const partMs = performance.now() - start;
        const wrapped = process.memoryUsage();
        const part = result.content[0];
        assert.ok(part instanceof host.LanguageModelTextPart);
        assert.equal(part.value, text);
        table = JSON.parse(part.value);
        const parsed = process.memoryUsage();
        console.log(
          'R4VS model part',
          JSON.stringify({ms, partMs, bytes: Buffer.byteLength(text), baseline, decoded, wrapped, parsed})
        );
      } else table = JSON.parse(text);
      if (!host && !i && process.platform === 'win32') peak = peakMiB(runtime, pid) - before;
      const cells = table.columns[0].cells;
      assert.equal(table.names.length, 1000000);
      assert.equal(cells.length, 1000000);
      for (let j = 0; j < cells.length; ++j) {
        assert.equal(table.names[j], String(j + 1));
        if (numbers) {
          assert.equal(typeof cells[j], 'string');
          if (Number(cells[j]) !== ((j + 1) / 1000003) * 1000) mismatches++;
        } else assert.equal(cells[j], 'g' + String((j % 1000) + 1).padStart(4, '0'));
      }
      if (i) times.push(ms);
    }
    if (!host)
      console.log({action: process.argv[2], ms: stats(times), peakMiB: peak === undefined ? null : +peak.toFixed(1)});
    assert.equal(mismatches, 0, 'incorrect numeric cells across all full reads');
  });
}

async function measureImport() {
  await session(async request => {
    const file = (
      await request(`local({
      file <- tempfile(fileext = ".rds")
      set.seed(42)
      saveRDS(data.frame(id = seq_len(1e6), value = runif(1e6), label = rep("Å🌊", 1e6)), file, compress = FALSE)
      cat(normalizePath(file, winslash = "/"))
    })`)
    ).output;
    const input = {path: file, name: 'imported', view: false};
    const before: number[] = [],
      after: number[] = [];
    let approved: string | undefined;
    for (let i = 0; i <= 20; i++) {
      for (const plan of i % 2 ? [true, false] : [false, true]) {
        const start = performance.now();
        // Reproduce the former two previews and the current command-only request
        // through the same release binary. The final Console read runs in both.
        const first = await request({importPreview: {...input, scope: plan ? 'plan' : undefined}});
        const command = plan ? first : await request({importPreview: input});
        const code = command.importPreview.code;
        approved ??= code;
        assert.equal(code, approved);
        assert.equal(first.importPreview.code, code);
        await request(code);
        const ms = performance.now() - start;
        if (i) (plan ? after : before).push(ms);
        assert.equal(
          (await request('cat(nrow(imported), imported$id[1e6], imported$label[1e6])')).output,
          '1000000 1000000 Å🌊'
        );
      }
    }
    console.log({action: 'native import runtime', rows: 1e6, before: stats(before), after: stats(after)});
  });
}

async function main() {
  if (process.argv[2] === 'import') return measureImport();
  if (['full', 'doubles'].includes(process.argv[2]!)) return measureFull(process.argv[2] === 'doubles');
  if (process.argv[2] === 'facet') return measureFacets();
  if (process.argv[2] === 'summaries') return measureSummaries();
  if (process.argv[2] === 'text') {
    await measureText('text sort');
    return measureText('search');
  }
  if (process.argv[2] === 'filter') return measureText('filter');
  for (const n of [1e6, 1e7]) for (const sort of [false, true]) await measure(n, sort);
}

// VS Code loads its test entry point with require. Keep provider delivery out of this local measurement.
export async function run() {
  await measureFull(true, require('vscode'));
  console.log('R4VS model part passed');
}

if (import.meta.main)
  main().catch(error => {
    console.error(error);
    process.exitCode = 1;
  });
