import test, {type TestContext} from 'node:test';
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import {tmpdir} from 'node:os';

const build = process.env.R4VS_TEST_OUT || path.join(import.meta.dirname, '../out');
const binary = path.join(build, process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');

/** Starts a preview worker in its own folder and ends it with the test. */
function worker(t: TestContext, env = process.env) {
  const cwd = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-report-'));
  const child = spawn(binary, ['--preview'], {cwd, env, stdio: ['pipe', 'pipe', 'inherit']});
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
  return {cwd, send, render, watch: (leftover: number) => (pid = leftover)};
}

test(
  'report preview skips code, reuses only matching results and recovers after failure and stop',
  {
    timeout: 120000
  },
  async t => {
    const {cwd, send, render, watch} = worker(t);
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
      const page = await render('html', name + '\n{}\n' + text, 'html');
      assert.match(fs.readFileSync(page, 'utf8'), /42 støj/);
      assert.equal(path.dirname(page), fs.realpathSync.native(cwd));
      const word = await render('word', name + '\n{}\n' + text, 'word');
      assert.equal(fs.readFileSync(word).subarray(0, 2).toString(), 'PK');
      // Only the approved text may run, and only it may be reported as written.
      assert.match(await render('html', name + '\n{}\n' + text + 'nyt', 'error'), /not the version that was started/);
      const edits = text + '\n```{r}\ncat("x", file = "' + name + '", append = TRUE)\n```\n';
      fs.writeFileSync(file, edits);
      assert.match(await render('html', name + '\n{}\n' + edits, 'error'), /not the version that was started/);
      text += '\n```{r}\nstop("ikke i dag")\n```\n';
      fs.writeFileSync(file, text);
      assert.match(await render('html', name + '\n{}\n' + text, 'error'), /^Line \d+ · Render failed[^]*ikke i dag/);
      // Last, because rmarkdown then leaves its copy of a name with spaces behind.
      const quits = '```{r}\nquit(save = "no")\n```\n';
      fs.writeFileSync(file, quits);
      assert.match(await render('html', name + '\n{}\n' + quits, 'error'), /stopped before the file was written/);
    }
    // The code sees the report's parameters, also when inline code marks the whole report.
    const given = '---\nparams:\n  n: 6\n  navn: Åse\n  dato: !r as.Date("2026-01-02")\n---\n\n';
    const uses = '```{r}\ncat(params$n * 7, params$navn, format(params$dato, "%Y"))\n```\n';
    assert.match(await render('data', given + uses, 'data'), /42 Åse 2026/);
    assert.match(await render('data', given + 'Value `r params$n * 7`\n', 'data'), /Value 42/);
    // Only the front matter declares parameters, not a block further down.
    const later = 'Tekst\n\n---\nparams:\n  n: 1\n---\n\nFindes: `r exists("params")`\n';
    assert.match(await render('data', later, 'data'), /Findes: FALSE/);
    const inline = 'Value `r 6*7`';
    assert.match(await render('data', inline, 'data'), /Value 42/);
    assert.doesNotMatch(await render('reuse', 'New ' + inline, 'changed'), /Value 42/);
    const processx = spawnSync('Rscript', [
      '--vanilla',
      '-e',
      'quit(status=as.integer(!requireNamespace("processx",quietly=TRUE)))'
    ]);
    if (processx.status === 1) return t.skip('Install processx to test Stop with a child process.');
    let pid = 0;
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
      watch(pid);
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

// Stands in for a TeX engine. It proves what R4VS starts and reads, not that TeX accepts the document.
const engine = `
import fs from 'node:fs';
import path from 'node:path';
const file = process.argv.at(-1)!;
const base = path.parse(file).name;
const text = fs.readFileSync(file, 'utf8');
const inputs = (process.env.TEXINPUTS ?? '').split(path.delimiter);
fs.writeFileSync(base + '.aux', '');
const fail = (line: string) => {
  fs.writeFileSync(base + '.log', line);
  process.exit(1);
};
if (text.includes('{Sweave}') && !inputs.some(d => d && fs.existsSync(path.join(d, 'Sweave.sty'))))
  fail('! LaTeX Error: File Sweave.sty not found.\\n\\nl.2 x\\n');
// TeX also writes a page after most errors.
if (text.includes('fejl')) {
  fs.writeFileSync(base + '.pdf', 'half');
  fail('! Undefined control sequence.\\nl.3 \\\\fejl\\n                \\n');
}
if (text.includes('tavs')) {
  fs.writeFileSync(base + '.log', Buffer.from('Package: slut \\xe6\\n\\n', 'latin1'));
  process.exit(1);
}
if (text.includes('nobib')) fs.writeFileSync(base + '.blg', 'I found no database files\\n(There was 1 error message)\\n');
if (text.includes('biblatex')) fs.writeFileSync(base + '.bcf', String(Date.now()));
if (text.includes('vent')) {
  fs.writeFileSync('running-' + process.pid, '');
  setInterval(() => {}, 1000);
} else {
  fs.writeFileSync(base + '.log', text.includes('biblatex') ? 'LaTeX Warning: Citation x undefined\\n' : '');
  fs.writeFileSync(base + '.pdf', process.env.STAND_IN + text);
}
`;

test('Sweave and LaTeX become a PDF, and a failure or Stop claims none', {timeout: 120000}, async t => {
  if (spawnSync('Rscript', ['--vanilla', '-e', 'q()']).error) return t.skip('Rscript is required.');
  const bin = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-tex-'));
  t.after(() => fs.rmSync(bin, {recursive: true, force: true}));
  fs.writeFileSync(path.join(bin, 'engine.mts'), engine);
  const script = path.join(bin, 'engine.mts');
  for (const name of ['pdflatex', 'xelatex'])
    if (process.platform === 'win32')
      fs.writeFileSync(
        path.join(bin, name + '.bat'),
        `@set STAND_IN=${name}\r\n@"${process.execPath}" "${script}" %*\r\n`
      );
    else
      fs.writeFileSync(
        path.join(bin, name),
        `#!/bin/sh\nSTAND_IN=${name} exec "${process.execPath}" "${script}" "$@"\n`,
        {mode: 0o755}
      );
  const key = Object.keys(process.env).find(name => name.toUpperCase() === 'PATH')!;
  // MiKTeX's own driver hides errors from R, so it must not be used. Elsewhere R's setting decides.
  const hides = path.join(bin, 'texify.bat');
  if (process.platform === 'win32') fs.writeFileSync(hides, '@echo half> "%~n3.pdf"\r\n');
  const env: NodeJS.ProcessEnv = {...process.env, [key]: bin + path.delimiter + process.env[key]};
  if (process.platform !== 'win32') env.R_TEXI2DVICMD = 'emulation';
  const {cwd, send, render, watch} = worker(t, env);
  const compile = (name: string, text: string, expected = 'pdf') => {
    fs.writeFileSync(path.join(cwd, name), text);
    return render('pdf', name + '\n{}\n' + text, expected);
  };
  const tex = '\\documentclass{article}\n\\begin{document}\nÆ\n\\end{document}\n';
  const pdf = await compile('artikel æ.tex', tex);
  assert.equal(pdf, path.join(fs.realpathSync.native(cwd), 'artikel æ.pdf'));
  assert.match(fs.readFileSync(pdf, 'utf8'), /^pdflatex[^]*Æ/);
  assert.deepEqual(fs.readdirSync(cwd).sort(), ['artikel æ.pdf', 'artikel æ.tex'], 'only the PDF is left');
  await compile('artikel æ.tex', '% !TeX program = XeLaTeX\n' + tex);
  assert.match(fs.readFileSync(pdf, 'utf8'), /^xelatex/);
  // Names that look like patterns are only names, and files from before stay.
  fs.writeFileSync(path.join(cwd, 'b1.aux'), 'mine');
  fs.writeFileSync(path.join(cwd, 'b[1].log'), 'mine');
  await compile('b[1].tex', tex);
  assert.deepEqual(
    fs.readdirSync(cwd).filter(name => name.startsWith('b')),
    ['b1.aux', 'b[1].log', 'b[1].pdf', 'b[1].tex']
  );
  // A failed run leaves a PDF behind, so only the answer tells that it failed.
  assert.match(await compile('artikel æ.tex', tex.replace('Æ', '\\fejl'), 'error'), /^Line 3 · [^]*Undefined control/);

  // TeX can stop without an error line, and its log is not always UTF-8.
  assert.match(await compile('t.tex', tex.replace('Æ', 'tavs'), 'error'), /TeX log ends with:\s+Package: slut/);
  // Without its references a PDF is not what was asked for.
  assert.match(await compile('n.tex', tex.replace('Æ', 'nobib'), 'error'), /bibliography failed[^]*no database/);
  if (spawnSync('biber', ['--version']).error) {
    const cites = tex.replace('Æ', 'biblatex');
    assert.match(await compile('l.tex', cites, 'error'), /needs biber/);
    // An unknown citation must not let BibTeX replace what biber wrote.
    for (const [name, log] of Object.entries({biber: 'fine', bibtex: '(There was 1 error message)'}))
      if (process.platform === 'win32') fs.writeFileSync(path.join(bin, name + '.bat'), `@echo ${log}> "%~n1.blg"\r\n`);
      else
        fs.writeFileSync(path.join(bin, name), `#!/bin/sh\necho '${log}' > "$(basename "$1" .aux).blg"\n`, {
          mode: 0o755
        });
    await compile('l.tex', cites);
  }
  // What another run left says nothing about this one.
  fs.writeFileSync(path.join(cwd, 'o.bcf'), '');
  fs.writeFileSync(path.join(cwd, 'o.blg'), '(There was 1 error message)\n');
  await compile('o.tex', tex);

  const chunk = '<<a, echo=FALSE>>=\nfile.create("ran")\ncat("støj", 6 * 7)\n@\n';
  const sweave = tex.replace('Æ\n', chunk);
  assert.match(fs.readFileSync(await compile('s.Rnw', sweave), 'utf8'), /\{Sweave\}[^]*støj 42/);
  const knitr = await compile('k.Rnw', '% !Rnw weave = knitr\n' + sweave);
  assert.match(fs.readFileSync(knitr, 'utf8'), /\{knitrout\}[^]*støj 42/);
  const plots = tex.replace('Æ\n', '<<>>=\nplot(1)\n@\n<<fig=TRUE, echo=FALSE>>=\nplot(2)\n@\n');
  assert.match(fs.readFileSync(await compile('s.Rnw', plots), 'utf8'), /includegraphics\{s-002\}/);
  assert.ok(fs.statSync(path.join(cwd, 's-002.pdf')).size > 0);
  assert.equal(fs.existsSync(path.join(cwd, 'Rplots.pdf')), false);
  assert.match(
    await compile('s.Rnw', sweave.replace('cat(', 'stop("av") #'), 'error'),
    /^Render failed\n\D*chunk 1 [^]*av/
  );
  fs.rmSync(path.join(cwd, 'ran'));
  // A document names a program to run. Only a TeX engine is accepted, and before any code runs.
  assert.match(await compile('s.Rnw', '% !TeX program = cmd\n' + sweave, 'error'), /instead of cmd/);
  assert.equal(fs.existsSync(path.join(cwd, 'ran')), false);

  const waits = tex.replace('Æ', 'vent');
  fs.writeFileSync(path.join(cwd, 'v.tex'), waits);
  const changes = fs.promises.watch(cwd, {signal: AbortSignal.timeout(15000)});
  send('pdf', 'v.tex\n{}\n' + waits);
  let pid = 0;
  for await (const {filename} of changes) {
    pid = Number(/^running-(\d+)$/.exec(filename ?? '')?.[1] ?? 0);
    if (pid) break;
  }
  watch(pid);
  send('stop');
  await compile('artikel æ.tex', tex);
  assert.throws(() => process.kill(pid, 0), {code: 'ESRCH'}, 'Stop left the engine running');
});

test('A report is written with the parameters the user chose', {timeout: 120000}, async t => {
  const probe = 'quit(status=as.integer(!requireNamespace("rmarkdown",quietly=TRUE)))';
  if (spawnSync('Rscript', ['--vanilla', '-e', probe]).status !== 0) return t.skip('rmarkdown is required.');
  const {cwd, render} = worker(t);
  const front = `---
params:
  n: 5
  andel: 0.5
  navn: Åse
  tom: x
  dato: !r 'as.Date({file.create("ran"); "2026-01-02"})'
  til: true
  by:
    label: Vælg by
    value: aarhus
    choices: {Århus: aarhus, Vejle: vejle}
  flere: {value: [a, b], multiple: true, choices: [a, b, c], input: select}
  kode: {value: "", input: password}
  tal: [1, 2]
---
`;
  const code = '\n```{r, echo=FALSE, comment=""}\ncat(params$n, class(params$n), "slut")\n```\n';
  const all =
    '\n```{r, echo=FALSE, comment=""}\nwriteLines(as.character(jsonlite::toJSON(c(params, klasser = list(lapply(params, function(p) class(p)[1]))), auto_unbox = TRUE)), "svar.json")\n```\n';

  // Reading the declarations runs none of the report's code.
  const fields = JSON.parse(await render('parameters', front + all, 'parameters'));
  assert.equal(fs.existsSync(path.join(cwd, 'ran')), false);
  assert.deepEqual(
    fields.map((f: {name: string; input: string}) => f.name + ' ' + f.input),
    'n numeric,andel numeric,navn text,tom text,dato date,til checkbox,by select,flere select,kode password,tal none'.split(
      ','
    )
  );
  assert.equal(fields[0].value, 5);
  assert.match(fields[4].code, /as\.Date/);
  assert.equal(fields[4].value, null);
  assert.equal(fields[6].label, 'Vælg by');
  assert.deepEqual(fields[6].choices[0], {label: 'Århus', value: 'aarhus'});
  assert.deepEqual(JSON.parse(await render('parameters', 'Ingen\n', 'parameters')), []);
  // Code in a limit or a choice, and values without a control, leave the rest of the form usable.
  const odd = `---
params:
  n: {value: 5, min: !r file.create("ran"), max: 9, label: !r file.create("ran")}
  by: {value: a, choices: !r 'c("a", "b")'}
  valg: {value: a, choices: [a, !r file.create("ran")]}
  kort: {value: {a: 1, b: 2}}
  uden: {value: .na.real, input: numeric}
  uendelig: .inf
  skyder: {value: 5, min: 1, max: 9, step: 2}
  fil: {value: a.csv, input: file, label: [x, y]}
---
`;
  const strange = JSON.parse(await render('parameters', odd, 'parameters'));
  assert.equal(fs.existsSync(path.join(cwd, 'ran')), false);
  assert.deepEqual(
    strange.map((f: {name: string; input: string}) => f.name + ' ' + f.input),
    'n numeric,by none,valg none,kort none,uden numeric,uendelig numeric,skyder slider,fil file'.split(',')
  );
  assert.deepEqual([strange[0].min, strange[0].max, strange[0].label], [null, 9, 'n']);
  assert.deepEqual([strange[3].value, strange[4].value, strange[5].value], [null, null, null]);
  assert.equal(strange[6].step, 2);
  assert.equal(strange[7].label, 'fil');

  const file = path.join(cwd, 'r.Rmd');
  const knit = (values: object, expected = 'html', text = front + all) => {
    fs.writeFileSync(file, text);
    return render('html', 'r.Rmd\n' + JSON.stringify(values) + '\n' + text, expected);
  };
  const answer = () => JSON.parse(fs.readFileSync(path.join(cwd, 'svar.json'), 'utf8'));
  await knit({});
  assert.equal(answer().n, 5);
  const chosen = {
    n: 7,
    andel: 2,
    navn: 'Bo "Ø" \\ \'x\'\nny linje',
    tom: '',
    dato: '2025-12-31',
    til: false,
    by: 'vejle',
    flere: ['c'],
    kode: 'hemmelig'
  };
  await knit(chosen);
  const {klasser, tal, ...rest} = answer();
  assert.deepEqual(rest, {...chosen, flere: 'c'});
  assert.deepEqual(tal, [1, 2]);
  assert.deepEqual([klasser.n, klasser.andel, klasser.dato, klasser.til].join(), 'integer,numeric,Date,logical');

  // Nothing runs with a name the report does not declare, and a refusal never repeats the value.
  fs.rmSync(path.join(cwd, 'svar.json'));
  assert.match(await knit({m: 1}, 'error'), /declares no parameter named m/);
  const refused = await knit({n: 'hemmelig'}, 'error');
  assert.match(refused, /given for n does not fit/);
  assert.doesNotMatch(refused, /hemmelig/);
  // R reads a Danish date as a day in the year 31.
  for (const value of ['31-12-2025', '2026-02-31', null, ['2026-01-02', '2026-01-03']])
    assert.match(await knit({dato: value}, 'error'), /given for dato does not fit/);
  for (const value of [null, [1, 2], {a: 1}]) assert.match(await knit({n: value}, 'error'), /given for n does not fit/);
  assert.equal(fs.existsSync(path.join(cwd, 'svar.json')), false);
  const clock = `---
params:
  tid: !r as.POSIXct("2026-01-01 08:00", tz = "UTC")
---

\`r format(params$tid, "%H:%M", tz = "UTC")\` slut
`;
  assert.match(fs.readFileSync(await knit({tid: '2026-01-02T10:00'}, 'html', clock), 'utf8'), /10:00 slut/);
  await knit({n: 6}, 'html', odd + all);
  assert.equal(answer().n, 6);

  // Quarto takes the same values.
  const report = '---\nparams:\n  n: 5\n---\n' + code;
  fs.writeFileSync(path.join(cwd, 'q.qmd'), report);
  const response = await render('html', 'q.qmd\n{"n":7}\n' + report, 'html').catch(String);
  if (response.includes('Install Quarto')) return t.diagnostic('Quarto is not installed.');
  assert.match(fs.readFileSync(response, 'utf8'), /7 integer slut/);
});
