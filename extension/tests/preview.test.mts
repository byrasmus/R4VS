import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import {tmpdir} from 'node:os';

const build = process.env.R4VS_TEST_OUT || path.join(import.meta.dirname, '../out');
const binary = path.join(build, process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');

test(
  'report preview skips code, reuses only matching results and recovers after failure and stop',
  {
    timeout: 120000
  },
  async t => {
    const cwd = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-report-'));
    const child = spawn(binary, ['--preview'], {cwd, stdio: ['pipe', 'pipe', 'inherit']});
    const exited = once(child, 'close');
    // Hooks run in order: end a chunk's leftover process before waiting for the worker.
    let pid = 0;
    t.after(() => {
      try {
        if (pid) process.kill(pid);
      } catch {}
    });
    t.after(async () => {
      try {
        child.stdin.end();
        assert.deepEqual(await exited, [0, null]);
      } finally {
        fs.rmSync(cwd, {recursive: true, force: true});
      }
    });
    const stream = child.stdout.setEncoding('utf8')[Symbol.asyncIterator]();
    let id = 0;
    function send(mode: string, text = '') {
      child.stdin.write(++id + ' ' + mode + ' ' + Buffer.byteLength(text) + '\n' + text);
    }
    async function render(mode: string, text: string, expected: string) {
      send(mode, text);
      let response = '';
      while (!response.endsWith('\0')) {
        const part = await stream.next();
        assert.equal(part.done, false, 'Preview closed early');
        response += part.value;
      }
      const header = response.slice(0, response.indexOf('\n'));
      const output = response.slice(header.length + 1, -1);
      if (header !== id + ' ' + expected) throw Error(header + ' ' + output);
      return output;
    }
    const doc = fs.readFileSync(path.resolve(import.meta.dirname, '../../fixtures/report.qmd'), 'utf8');
    if (
      (spawnSync('pandoc', ['--version']).error as NodeJS.ErrnoException | undefined)?.code === 'ENOENT' &&
      !process.env.QUARTO_PANDOC &&
      !process.env.RSTUDIO_PANDOC
    )
      return t.skip('Pandoc is required on the workspace host.');
    const sample = 'print(6 * 7)';
    assert.ok(doc.includes(sample), 'The report must contain the sample expression being replaced');
    const draft = await render('draft', doc.replace(sample, 'stop("should not run")'), 'draft');
    assert.match(draft, /Opgørelse/);
    assert.match(draft, /<mfrac>/);
    assert.doesNotMatch(draft, /data:image/);
    const dataProbe = spawnSync('Rscript', [
      '--vanilla',
      '-e',
      'quit(status=as.integer(!requireNamespace("knitr",quietly=TRUE)))'
    ]);
    if (dataProbe.status === 1) return t.skip('Install knitr for the clean data run.');
    const output = await render('data', doc, 'data');
    assert.match(output, /\[1\] 42/);
    assert.match(output, /data:image\/png;base64,/);
    const cached = await render('reuse', doc.replace('Resultater', 'Ny tekst'), 'cached');
    assert.match(cached, /Ny tekst/);
    assert.match(cached, /\[1\] 42/);
    for (const changed of [doc.replace(sample, 'print(13 * 8)'), doc.replace('Opgørelse', 'Anden titel')])
      assert.doesNotMatch(await render('reuse', changed, 'changed'), /data:image|\[1\] 42/);
    const error = await render('data', doc.replace(sample, 'stop("quiet please")'), 'error');
    assert.match(error, /Line 9.*sample[^]*quiet please/);
    assert.doesNotMatch(error, /Opgørelse/);
    // Knit to a file reads the saved document, also with a name outside ASCII.
    if (dataProbe.status !== 1) {
      const name = 'rapport æ 2026-12.Rmd';
      const file = path.join(cwd, name);
      // What a child process prints must not end up in the path.
      const shell = process.platform === 'win32' ? 'cmd /c echo hej' : 'echo hej';
      let text = '---\ntitle: Øl\n---\n\n```{r}\ninvisible(system("' + shell + '"))\ncat(6 * 7, "støj")\n```\n';
      fs.writeFileSync(file, text);
      const page = await render('html', name + '\n' + text, 'html');
      assert.match(fs.readFileSync(page, 'utf8'), /42 støj/);
      assert.equal(path.dirname(page), fs.realpathSync.native(cwd));
      const word = await render('word', name + '\n' + text, 'word');
      assert.equal(fs.readFileSync(word).subarray(0, 2).toString(), 'PK');
      // Only the approved text may run, and only it may be reported as written.
      assert.match(await render('html', name + '\n' + text + 'nyt', 'error'), /not the version that was started/);
      const edits = text + '\n```{r}\ncat("x", file = "' + name + '", append = TRUE)\n```\n';
      fs.writeFileSync(file, edits);
      assert.match(await render('html', name + '\n' + edits, 'error'), /not the version that was started/);
      text += '\n```{r}\nstop("ikke i dag")\n```\n';
      fs.writeFileSync(file, text);
      assert.match(await render('html', name + '\n' + text, 'error'), /^Line \d+ · Render failed[^]*ikke i dag/);
      // Last, because rmarkdown then leaves its copy of a name with spaces behind.
      const quits = '```{r}\nquit(save = "no")\n```\n';
      fs.writeFileSync(file, quits);
      assert.match(await render('html', name + '\n' + quits, 'error'), /stopped before the file was written/);
    }
    const inline = 'Value `r 6*7`';
    assert.match(await render('data', inline, 'data'), /Value 42/);
    assert.doesNotMatch(await render('reuse', 'New ' + inline, 'changed'), /Value 42/);
    const processx = spawnSync('Rscript', [
      '--vanilla',
      '-e',
      'quit(status=as.integer(!requireNamespace("processx",quietly=TRUE)))'
    ]);
    if (processx.status === 1) return t.skip('Install processx to test Stop with a child process.');
    const watcher = fs.watch(cwd);
    try {
      const started = once(watcher, 'change', {signal: AbortSignal.timeout(15000)});
      // A process the chunk starts holds the output pipes. Stop must end it too.
      send(
        'data',
        doc.replace(
          sample,
          'rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript"); ' +
            'child <- processx::process$new(rscript, c("-e", "Sys.sleep(600)"), stdout = "", cleanup = FALSE); ' +
            'file.create(paste0("running-", child$get_pid())); Sys.sleep(600)'
        )
      );
      // The file name carries the process ID, so it is complete when the event arrives.
      const [, name] = await started;
      pid = Number(String(name).slice('running-'.length));
      assert.ok(pid > 0);
      send('stop');
    } finally {
      watcher.close();
    }
    // A process left holding the output would block this render until the test times out.
    assert.match(await render('draft', doc, 'draft'), /Opgørelse/);
    assert.throws(() => process.kill(pid, 0), {code: 'ESRCH'}, 'Stop left the chunk process running');
  }
);
