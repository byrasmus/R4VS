import test, {type TestContext} from 'node:test';
import {binary, out as build, runningProcess} from '../../runtime/tests/processes.mts';
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import {tmpdir} from 'node:os';
import {pathToFileURL} from 'node:url';

/** Starts a preview worker in its own folder and ends it with the test. */
function worker(t: TestContext, env = process.env) {
  const cwd = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-report-'));
  const child = spawn(binary, ['--preview'], {cwd, env, stdio: ['pipe', 'pipe', 'inherit']});
  const exited = once(child, 'close');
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
  return {cwd, send, render};
}

test.suite('report previews', {concurrency: 4}, () => {
  test(
    'report preview skips code, reuses only matching results and recovers after failure and stop',
    {
      timeout: 120000
    },
    async t => {
      const {cwd, send, render} = worker(t);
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
        fs.writeFileSync(file, '\uFEFF' + text.replaceAll('\n', '\r\n'));
        const page = await render('html', name + '\n{}\n' + text, 'html');
        assert.match(fs.readFileSync(page, 'utf8'), /42 støj/);
        assert.equal(path.dirname(page), fs.realpathSync.native(cwd));
        const word = await render('word', name + '\n{}\n' + text, 'word');
        assert.equal(fs.readFileSync(word).subarray(0, 2).toString(), 'PK');
        // Only the approved text may run, and only it may be reported as written.
        assert.match(await render('html', name + '\n{}\n' + text + 'nyt', 'error'), /not the version that was started/);
        assert.match(
          await render('html', name + '\n{}\n' + text.trimEnd(), 'error'),
          /not the version that was started/
        );
        fs.writeFileSync(file, text.replace('6 * 7', '6\r * 7'));
        assert.match(await render('html', name + '\n{}\n' + text, 'error'), /not the version that was started/);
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
      const running = runningProcess(cwd);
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
      const {pid} = await running;
      assert.ok(process.kill(pid, 0));
      send('stop');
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
  if (process.argv.includes('-file-line-error')) console.log('./kid.tex:1: Not here.\\n./' + file + ':3: Undefined control sequence.');
  fail('! Undefined control sequence.\\nl.3 \\\\fejl\\n                \\n');
}
if (text.includes('tavs')) {
  fs.writeFileSync(base + '.log', Buffer.from('Package: slut \\xe6\\n\\n', 'latin1'));
  process.exit(1);
}
if (/nobib|warned/.test(text)) fs.writeFileSync(base + '.blg', 'I found no database files\\n');
if (text.includes('biblatex')) fs.writeFileSync(base + '.bcf', String(Date.now()));
if (text.includes('vent')) {
  fs.writeFileSync('running-' + process.pid, '');
  setInterval(() => {}, 1000);
} else {
  fs.writeFileSync(base + '.log', text.includes('biblatex') ? 'LaTeX Warning: Citation x undefined\\n' : '');
  fs.writeFileSync(base + '.pdf', process.env.STAND_IN + text);
}
`;

  // R4VS reads the written file and the failed line from messages, so this holds their real wording.
  test('the installed Quarto names the file it wrote and the chunk that failed', {timeout: 60000}, async t => {
    const rmarkdown = 'quit(status=as.integer(!requireNamespace("rmarkdown",quietly=TRUE)))';
    // The runtime can start another R than the one on PATH.
    const [r] = JSON.parse(spawnSync(binary, ['--find-r'], {encoding: 'utf8'}).stdout) as {path: string}[];
    const probe = r && spawnSync(r.path, ['--vanilla', '--slave', '-e', rmarkdown]);
    if (probe?.status !== 0) return t.skip('rmarkdown is required.');
    const {cwd, render} = worker(t);
    const produce = (format: string, code: string, expected: string) => {
      const text = '---\ntitle: x\nformat: html\n---\n\n```{r}\n#| label: a\n' + code + '\n```\n';
      fs.writeFileSync(path.join(cwd, 'ud æ.qmd'), text);
      return render(format, 'ud æ.qmd\n{}\n' + text, expected);
    };
    const failed = await produce('html', 'stop("kaboom")', 'error');
    if (failed.includes('Install Quarto')) return t.skip('Quarto is required.');
    assert.match(failed, /^Line 6 · [^]*kaboom/);
    // Word is not among the formats of the document.
    assert.equal(await produce('word', '1', 'word'), path.join(fs.realpathSync.native(cwd), 'ud æ.docx'));
  });

  function texWorker(t: TestContext, bibliography = false) {
    for (const program of bibliography ? ['Rscript', 'pdflatex', 'bibtex'] : ['Rscript', 'pdflatex'])
      if (spawnSync(program, ['--version']).error) {
        t.skip(program + ' is required.');
        return;
      }
    const {cwd, render} = worker(t);
    const compile = (body: string, expected: string) => {
      const text = `\\documentclass{article}\n\\begin{document}\n${body}\n\\end{document}\n`;
      fs.writeFileSync(path.join(cwd, 'rapport æ.tex'), text);
      return render('pdf', 'rapport æ.tex\n{}\n' + text, expected);
    };
    return {cwd, render, compile};
  }

  test('TeX identifies errors in the main file and included files', {timeout: 120000}, async t => {
    const tex = texWorker(t);
    if (!tex) return;
    const {cwd, render, compile} = tex;
    // The included file fails first, and its line is no line of the document.
    fs.writeFileSync(path.join(cwd, 'kid.tex'), 'a\n\n\\ukendt\n');
    assert.match(await compile('\\input{kid}\nx \\fejl', 'error'), /^Line 4 · /);
    assert.match(await compile('\\input{kid}', 'error'), /^Render failed/);
    // Long file names (> 70 bytes) still report their exact error line without wrapping before ":line:".
    const longName = 'r'.repeat(85) + '.tex';
    const longText = '\\documentclass{article}\n\\begin{document}\n\\fejl\n\\end{document}\n';
    fs.writeFileSync(path.join(cwd, longName), longText);
    assert.match(await render('pdf', longName + '\n{}\n' + longText, 'error'), /^Line 3 · /);
  });

  test('LaTeX supplies the outline of each successive PDF', {timeout: 120000}, async t => {
    const tex = texWorker(t);
    if (!tex) return;
    const {cwd, render} = tex;
    // LaTeX itself reports the document's true sections (starred, custom macros, multiline titles,
    // non-ASCII titles, colons in titles) and excludes verbatim blocks and included files.
    fs.writeFileSync(path.join(cwd, 'sub.tex'), '\\section{Included}\n');
    const secDoc = [
      '\\documentclass{article}',
      '\\newcommand{\\mysec}[1]{\\section{#1}}',
      '\\begin{document}',
      '\\section{Opgørelse æøå}',
      '\\section*{Case A:1:2:B}',
      '\\subsection[Short]{Long',
      'Title}',
      '\\input{sub}',
      '\\mysec{Custom}',
      '\\begin{verbatim}',
      '\\section{Not a section}',
      '\\end{verbatim}',
      '\\end{document}',
      ''
    ].join('\n');
    fs.writeFileSync(path.join(cwd, 'sections æ.tex'), secDoc);
    await render('pdf', 'sections æ.tex\n{}\n' + secDoc, 'pdf');
    const sections = JSON.parse(await render('sections', '', 'sections')) as [number, number, string][];
    assert.deepEqual(sections, [
      [3, 3, 'Opgørelse æøå'],
      [4, 3, 'Case A:1:2:B'],
      [5, 4, 'Long Title'],
      [8, 3, 'Custom']
    ]);
    // A .tex document with only a verbatim \section reports [] (confirmed 0 sections, not null).
    const emptySecDoc = [
      '\\documentclass{article}',
      '\\begin{document}',
      '\\begin{verbatim}',
      '\\section{Fake}',
      '\\end{verbatim}',
      '\\end{document}',
      ''
    ].join('\n');
    fs.writeFileSync(path.join(cwd, 'empty.tex'), emptySecDoc);
    await render('pdf', 'empty.tex\n{}\n' + emptySecDoc, 'pdf');
    assert.deepEqual(JSON.parse(await render('sections', '', 'sections')), []);
  });

  test('BibTeX distinguishes a missing reference from invalid bibliography syntax', {timeout: 120000}, async t => {
    const tex = texWorker(t, true);
    if (!tex) return;
    const {cwd, compile} = tex;
    const cites = (keys: string) => `\\cite{${keys}}\n\\bibliographystyle{plain}\n\\bibliography{b}`;
    fs.writeFileSync(path.join(cwd, 'b.bib'), '@misc{a, author = {A}, title = {T}}\n');
    await compile(cites('a,missing'), 'pdf');
    fs.appendFileSync(path.join(cwd, 'b.bib'), '@misc{c author = }\n');
    const bibErr = await compile(cites('a,c'), 'error');
    assert.match(bibErr, /bibliography failed/);
    assert.doesNotMatch(bibErr, /You've used/);
  });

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
    // On Windows, R's Sys.which() prefers any .exe anywhere on PATH over a .bat earlier on PATH,
    // so remove real TeX bin folders from the stand-in test's PATH.
    const basePath =
      process.platform === 'win32'
        ? (process.env[key] ?? '')
            .split(path.delimiter)
            .filter(
              dir =>
                dir && !['pdflatex.exe', 'xelatex.exe', 'texify.exe'].some(exe => fs.existsSync(path.join(dir, exe)))
            )
            .join(path.delimiter)
        : process.env[key];
    const env: NodeJS.ProcessEnv = {...process.env, [key]: bin + path.delimiter + basePath};
    if (process.platform !== 'win32') env.R_TEXI2DVICMD = 'emulation';
    const {cwd, send, render} = worker(t, env);
    const compile = (name: string, text: string, expected = 'pdf') => {
      fs.writeFileSync(path.join(cwd, name), text);
      return render('pdf', name + '\n{}\n' + text, expected);
    };
    const tex = '\\documentclass{article}\n\\begin{document}\nÆ\n\\end{document}\n';
    const pdf = await compile('artikel æ.tex', tex);
    assert.equal(pdf, path.join(fs.realpathSync.native(cwd), 'artikel æ.pdf'));
    assert.match(fs.readFileSync(pdf, 'utf8'), /^pdflatex[^]*Æ/);
    assert.deepEqual(fs.readdirSync(cwd).sort(), ['artikel æ.pdf', 'artikel æ.tex'], 'only the PDF is left');
    // TeX rejects undeclared parameter overrides immediately and accepts whitespace empty JSON.
    assert.match(await render('pdf', 'artikel æ.tex\n{"m":1}\n' + tex, 'error'), /declares no parameter named m/);
    await render('pdf', 'artikel æ.tex\n{ }\n' + tex, 'pdf');
    await compile('artikel æ.tex', '% !TeX program = XeLaTeX\n' + tex);
    assert.match(fs.readFileSync(pdf, 'utf8'), /^xelatex/);
    // With TeX installed, an error in the report's own code is no reason to install it.
    const rmarkdown = 'quit(status=as.integer(!requireNamespace("rmarkdown",quietly=TRUE)))';
    if (spawnSync('Rscript', ['--vanilla', '-e', rmarkdown]).status === 0) {
      const failed = await compile('fejl.Rmd', '```{r}\nstop("kaboom")\n```\n', 'error');
      // The real knitr names the chunk only in its message, so this shows that its wording still holds.
      assert.match(failed, /^Line 1 · [^]*kaboom/);
      assert.doesNotMatch(failed, /install_tinytex/);
      fs.rmSync(path.join(cwd, 'fejl.Rmd'));
    }
    // Names that look like patterns are only names, and files from before stay.
    fs.writeFileSync(path.join(cwd, 'b1.aux'), 'mine');
    fs.writeFileSync(path.join(cwd, 'b[1].log'), 'mine');
    await compile('b[1].tex', tex);
    assert.deepEqual(
      fs.readdirSync(cwd).filter(name => name.startsWith('b')),
      ['b1.aux', 'b[1].log', 'b[1].pdf', 'b[1].tex']
    );
    // A failed run leaves a PDF behind, so only the answer tells that it failed.
    assert.match(
      await compile('artikel æ.tex', tex.replace('Æ', '\\fejl'), 'error'),
      /^Line 3 · [^]*Undefined control/
    );

    // TeX can stop without an error line, and its log is not always UTF-8.
    assert.match(await compile('t.tex', tex.replace('Æ', 'tavs'), 'error'), /TeX log ends with:\s+Package: slut/);
    // Without its references a PDF is not what was asked for. Only the status of BibTeX tells.
    const program = (name: string, log: string, status = 0) => {
      if (process.platform === 'win32')
        fs.writeFileSync(path.join(bin, name + '.bat'), `@echo ${log}> "%~n1.blg"\r\n@exit /b ${status}\r\n`);
      else
        fs.writeFileSync(
          path.join(bin, name),
          `#!/bin/sh\necho '${log}' > "$(basename "$1" .aux).blg"\nexit ${status}\n`,
          {mode: 0o755}
        );
    };
    program('bibtex', 'a warning');
    await compile('w.tex', tex.replace('Æ', 'warned'));
    program('bibtex', 'found no database', 2);
    assert.match(await compile('n.tex', tex.replace('Æ', 'nobib'), 'error'), /bibliography failed[^]*no database/);
    if (spawnSync('biber', ['--version']).error) {
      const cites = tex.replace('Æ', 'biblatex');
      assert.match(await compile('l.tex', cites, 'error'), /needs biber/);
      // An unknown citation must not let BibTeX replace what biber wrote.
      program('biber', 'fine');
      await compile('l.tex', cites);
    }
    // What another run left says nothing about this one.
    fs.writeFileSync(path.join(cwd, 'o.bcf'), '');
    fs.writeFileSync(path.join(cwd, 'o.blg'), 'I found no database files\n');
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
    const running = runningProcess(cwd);
    send('pdf', 'v.tex\n{}\n' + waits);
    const {pid} = await running;
    assert.ok(process.kill(pid, 0));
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
    for (const value of [null, [1, 2], {a: 1}])
      assert.match(await knit({n: value}, 'error'), /given for n does not fit/);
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

  test('Quarto omits --execute-params for whitespace-empty JSON and forces NO_COLOR', {timeout: 30000}, async t => {
    const bin = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-quarto-'));
    t.after(() => fs.rmSync(bin, {recursive: true, force: true}));
    const script = path.join(bin, 'quarto.mts');
    fs.writeFileSync(
      script,
      `import fs from 'node:fs';
import path from 'node:path';
const args = process.argv.slice(2);
const doc = args[1]!;
const out = path.parse(doc).name + '.html';
fs.writeFileSync(
  path.join(path.dirname(doc), out),
  JSON.stringify({
    args,
    noColor: process.env.NO_COLOR ?? null,
    forceColor: process.env.FORCE_COLOR ?? null,
    clicolorForce: process.env.CLICOLOR_FORCE ?? null
  })
);
console.error('Output created: ' + out);
`
    );
    const standIn = path.join(bin, process.platform === 'win32' ? 'quarto.bat' : 'quarto');
    if (process.platform === 'win32') fs.writeFileSync(standIn, `@"${process.execPath}" "${script}" %*\r\n`);
    else fs.writeFileSync(standIn, `#!/bin/sh\nexec "${process.execPath}" "${script}" "$@"\n`, {mode: 0o755});
    const env = {...process.env, QUARTO_PATH: standIn, FORCE_COLOR: '1', CLICOLOR_FORCE: '1'};
    const {cwd, render} = worker(t, env);
    const report = '---\nparams:\n  n: 5\n---\n\nHi\n';
    fs.writeFileSync(path.join(cwd, 'q.qmd'), report);
    const emptyOut = await render('html', 'q.qmd\n{ }\n' + report, 'html');
    const emptyInfo = JSON.parse(fs.readFileSync(emptyOut, 'utf8'));
    assert.equal(emptyInfo.args.includes('--execute-params'), false);
    assert.equal(emptyInfo.noColor, '1');
    assert.equal(emptyInfo.forceColor, null);
    assert.equal(emptyInfo.clicolorForce, null);
    const withParamsOut = await render('html', 'q.qmd\n{"n":7}\n' + report, 'html');
    const withParamsInfo = JSON.parse(fs.readFileSync(withParamsOut, 'utf8'));
    assert.equal(withParamsInfo.args.includes('--execute-params'), true);
  });

  test('frontMatterText matches knitr::knit_params on parameter detection', async t => {
    const rscript = process.env.R_HOME
      ? path.join(process.env.R_HOME, 'bin', process.platform === 'win32' ? 'Rscript.exe' : 'Rscript')
      : 'Rscript';
    const probe = spawnSync(rscript, [
      '--no-init-file',
      '-e',
      'quit(status=as.integer(!requireNamespace("knitr",quietly=TRUE)))'
    ]);
    if (probe.status !== 0) return t.skip('knitr is required.');
    const {frontMatterText} = (await import(pathToFileURL(path.join(build, 'runtime.js')).href)) as {
      frontMatterText: (
        kind: 'script' | 'latex' | 'sweave' | 'markdown' | undefined,
        text: string
      ) => string | undefined;
    };
    const cases = [
      '---\nparams:\n  n: 1\n---\nbody\n',
      '\n \n---  \nparams:\n  n: 1\n...  \n',
      '---\n---\nparams:\n  n: 1\n---\n',
      '---\n...\nparams:\n  n: 1\n---\n',
      '  ---\nparams:\n  n: 1\n---\n',
      '---\nparams :\n  n: 1\n---\n',
      'body\n---\nparams:\n  n: 1\n---\n',
      '---\ntitle: Hi\n---\n'
    ];
    const rCode =
      "d <- strsplit(paste(readLines(file('stdin'), encoding = 'UTF-8', warn = FALSE), collapse = '\\n'), '\\x1e', fixed = TRUE)[[1]]; " +
      "cat(vapply(d, function(x) as.character(length(knitr::knit_params(strsplit(x, '\\n', fixed = TRUE)[[1]], evaluate = FALSE)) > 0L), ''), sep = '\\n')";
    const res = spawnSync(rscript, ['--no-init-file', '-e', rCode], {
      input: cases.join('\x1e'),
      encoding: 'utf8'
    });
    assert.equal(res.status, 0, res.stderr);
    const expected = res.stdout.trim().split(/\r?\n/);
    assert.equal(expected.length, cases.length);
    for (let i = 0; i < cases.length; i++) {
      const hasParams = expected[i] === 'TRUE';
      assert.equal(Boolean(frontMatterText('markdown', cases[i]!)), hasParams, `mismatch vs knitr for case ${i}`);
    }
  });
});
