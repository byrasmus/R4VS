import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, tabsOf, until, waitForStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Source-Editor RStudio Code Commands & r4vs_source_action.
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for source_commands.mts');
  const scriptPath = path.join(folder, 'analysis.R');
  const initial = [
    '# Setup ----',
    'setup_ran <- 111',
    '# Analysis ----',
    'res <- compute_bmi(75, 1.80)',
    'compute_bmi <- function(vægt, højde = 1.8) {',
    '  inner <- function(vægt) vægt + 1',
    '  list(vægt = vægt, bmi = vægt / højde^2, check = inner(vægt))',
    '}',
    '# En meget lang kommentar med danske tegn æøå som overskrider firs kolonner og bør ombrydes pænt i kildekoden.',
    ''
  ].join('\n');
  fs.writeFileSync(scriptPath, initial, 'utf8');
  const uri = vscode.Uri.file(scriptPath);
  await vscode.commands.executeCommand('vscode.open', uri, {preview: false});

  let st = await waitForSession(st => st.caret?.version);
  assert.ok(st.caret?.version >= 1, 'Expected active R4VS Source caret status');
  const doc = vscode.workspace.textDocuments.find(d => d.uri.toString() === uri.toString());
  assert.ok(doc, 'Expected open analysis.R TextDocument');

  const waitCaretVersion = (version: number) =>
    waitForStatus(current => current.caret?.version === version, `Source did not reach version ${version}`);

  // 1. Insert Section at current caret (line 1) via r4vs_source_action.
  const secRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'insertSection',
      title: 'Indlæsning æøå'
    })
  );
  assert.equal(secRes.changed, true);
  assert.equal(secRes.version, doc.version);
  assert.match(doc.getText(), /# Indlæsning æøå ----/);
  st = await waitCaretVersion(doc.version);

  // 2. Stale document version is refused cleanly.
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version - 1,
      action: 'insertSection',
      title: 'Stale'
    }),
    /version changed/i
  );

  // 3. Place caret on a function line by using a focused helper file for exact line 1 targeting:
  const fnPath = path.join(folder, 'funcs.R');
  const fnInitial = [
    'compute_bmi <- function(vægt, højde = 1.8) {',
    '  inner <- function(vægt) vægt + 1',
    '  list(vægt = vægt, bmi = vægt / højde^2, check = inner(vægt))',
    '}',
    'ans <- compute_bmi(80, 1.8)'
  ].join('\n');
  fs.writeFileSync(fnPath, fnInitial, 'utf8');
  const fnUri = vscode.Uri.file(fnPath);
  await vscode.commands.executeCommand('vscode.open', fnUri, {preview: false});
  const fnDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === fnUri.toString());
  assert.ok(fnDoc, 'Expected open funcs.R');
  const waitDocStatus = (name: string) =>
    waitForStatus(current => current.caret?.document?.endsWith(name), `Expected a Source caret in ${name}`);
  st = await waitDocStatus('funcs.R');
  assert.equal(st.caret.line, 1);

  // 3a. Rename function in scope (caret is at col 0 of `compute_bmi <- ...` -> renames def + call!).
  const renRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'renameInScope',
      newName: 'calc_bmi'
    })
  );
  assert.equal(renRes.changed, true);
  assert.equal(renRes.count, 2);
  assert.equal(renRes.name, 'compute_bmi');
  assert.match(fnDoc.getText(), /^calc_bmi <- function/);
  assert.match(fnDoc.getText(), /ans <- calc_bmi\(80, 1\.8\)/);
  st = await waitCaretVersion(fnDoc.version);

  // 3b. Invalid / colliding renameInScope is refused cleanly.
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'renameInScope',
      newName: '123bad'
    }),
    /valid R name/i
  );
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'renameInScope',
      newName: 'ans'
    }),
    /already/i
  );

  // 3c. Insert Roxygen Skeleton above calc_bmi, then refuse duplicate insertion.
  const roxRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'insertRoxygen'
    })
  );
  assert.equal(roxRes.changed, true);
  assert.match(
    fnDoc.getText(),
    /#' Title\n#'\n#' @param vægt\n#' @param højde\n#'\n#' @returns\n#' @export\n#'\n#' @examples\ncalc_bmi <- function/
  );
  st = await waitCaretVersion(fnDoc.version);

  // Move caret onto `calc_bmi` (line 10 after 9 roxygen lines) via goToDefinition? Currently caret is on line 1 (`#' Title`),
  // so test reflowComment on a long comment file, and goToDefinition + runSection on a section script!

  // 4. Reflow Comment on a file starting with a long comment block.
  const cmtPath = path.join(folder, 'comment.R');
  fs.writeFileSync(
    cmtPath,
    '# En meget lang dansk kommentar med æøå som overskrider tres kolonner og skal ombrydes.\nx <- 1\n',
    'utf8'
  );
  const cmtUri = vscode.Uri.file(cmtPath);
  await vscode.commands.executeCommand('vscode.open', cmtUri, {preview: false});
  const cmtDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === cmtUri.toString());
  assert.ok(cmtDoc, 'Expected open comment.R');
  st = await waitDocStatus('comment.R');
  const reflowRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'reflowComment',
      width: 50
    })
  );
  assert.equal(reflowRes.changed, true);
  const lines = cmtDoc
    .getText()
    .split('\n')
    .filter(l => l.startsWith('#'));
  assert.ok(lines.length >= 2, 'Expected comment to wrap into multiple lines');
  for (const line of lines) assert.ok(line.length <= 50, `Expected <= 50 cols, got ${line.length}: ${line}`);
  st = await waitCaretVersion(cmtDoc.version);
  // Running reflowComment again is an idempotent no-op.
  const reflowAgain = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'reflowComment',
      width: 50
    })
  );
  assert.equal(reflowAgain.changed, false);

  // 5. Go to Definition + Run Current Section on a two-section script.
  const secPath = path.join(folder, 'sections.R');
  fs.writeFileSync(
    secPath,
    ['helper_fn <- function(n) n * 2', 'val_one <- helper_fn(21)', '# Other Section ----', 'val_two <- 999', ''].join(
      '\n'
    ),
    'utf8'
  );
  const secUri = vscode.Uri.file(secPath);
  await vscode.commands.executeCommand('vscode.open', secUri, {preview: false});
  st = await waitDocStatus('sections.R');

  // Run Current Section (caret at line 1, before `# Other Section ----`): executes lines 1-2 only!
  const staleRev = st.revision;
  const runSec = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'runSection'
    })
  );
  assert.equal(runSec.firstLine, 1);
  assert.equal(runSec.lastLine, 2);
  assert.equal(runSec.error ?? null, null);
  // Verify val_one == 42 and val_two does NOT exist in live R!
  st = await sessionStatus();
  const checkR = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'c(val_one = val_one, has_two = exists("val_two"))'
    })
  );
  assert.match(checkR.output, /42/);
  assert.match(checkR.output, /0|FALSE/);

  // Stale revision on runSection is refused.
  st = await sessionStatus();
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: staleRev,
      action: 'runSection'
    }),
    /stale R session revision/i
  );

  // Go to Definition on a file whose line 1 starts with a call to a function defined on line 3.
  const defPath = path.join(folder, 'goto.R');
  fs.writeFileSync(defPath, 'target_fn(1)\nx <- 2\ntarget_fn <- function(a) a + 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(defPath), {preview: false});
  st = await waitDocStatus('goto.R');
  const goRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'goToDefinition'
    })
  );
  assert.equal(goRes.found, true);
  assert.equal(goRes.local, true);
  assert.equal(goRes.name, 'target_fn');
  assert.equal(goRes.line, 3);
  assert.equal(goRes.column, 1);
  await waitForStatus(current => current.caret?.line === 3, 'Expected Source caret to jump to definition on line 3');

  // 5b. VS Code Command Palette command (`r4vs.reflowComment`) routes via sendSourceCommand.
  const palPath = path.join(folder, 'palette.R');
  fs.writeFileSync(
    palPath,
    '# En meget lang kommentar til kommandopaletten med danske tegn æøå som er langt over firs kolonner og bør ombrydes pænt her.\n',
    'utf8'
  );
  const palUri = vscode.Uri.file(palPath);
  await vscode.commands.executeCommand('vscode.open', palUri, {preview: false});
  const palDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === palUri.toString());
  assert.ok(palDoc, 'Expected open palette.R');
  st = await waitDocStatus('palette.R');
  const palBeforeVersion = palDoc.version;
  await vscode.commands.executeCommand('r4vs.reflowComment');
  await waitCaretVersion(palBeforeVersion + 1);
  assert.ok(
    palDoc
      .getText()
      .split('\n')
      .filter(l => l.startsWith('#')).length >= 2,
    'Command palette reflowComment should wrap comment'
  );

  // 5c. CRLF + non-ASCII + emoji document edit via r4vs_source_action (end-to-end sourcePosition CRLF check).
  const crlfPath = path.join(folder, 'crlf_emoji.R');
  fs.writeFileSync(crlfPath, 'f_æøå <- function(x) {\r\n  msg <- "Æø🧪"\r\n  x + 1\r\n}\r\nf_æøå(5)\r\n', 'utf8');
  const crlfUri = vscode.Uri.file(crlfPath);
  await vscode.commands.executeCommand('vscode.open', crlfUri, {preview: false});
  const crlfDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === crlfUri.toString());
  assert.ok(crlfDoc && crlfDoc.eol === vscode.EndOfLine.CRLF, 'Expected CRLF document');
  st = await waitDocStatus('crlf_emoji.R');
  const crlfRen = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'renameInScope',
      newName: 'g_æøå'
    })
  );
  assert.equal(crlfRen.changed, true);
  assert.equal(crlfRen.count, 2);
  assert.match(crlfDoc.getText(), /^g_æøå <- function\(x\)/);
  assert.match(crlfDoc.getText(), /g_æøå\(5\)/);
  assert.match(crlfDoc.getText(), /"Æø🧪"/);

  // 5d. Literate .qmd runSection defines YAML params:, skips eval=FALSE, and stops on chunk error.
  const qmdPath = path.join(folder, 'report.qmd');
  fs.writeFileSync(
    qmdPath,
    [
      '---',
      'title: "Section Test"',
      'params:',
      '  scale: 7',
      '---',
      '```{r}',
      'qmd_a <- params$scale * 6',
      '```',
      '```{r eval=FALSE}',
      'qmd_skipped <- 999',
      '```',
      '```{r}',
      'qmd_b <- qmd_a + 1',
      '```',
      '# Second Section',
      '```{r}',
      'qmd_other <- 123',
      '```',
      ''
    ].join('\n'),
    'utf8'
  );
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(qmdPath), {preview: false});
  st = await waitDocStatus('report.qmd');
  const qmdRun = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'runSection'
    })
  );
  assert.equal(qmdRun.chunks, 2);
  assert.equal(qmdRun.chunksRan, 2);
  assert.equal(qmdRun.error ?? null, null);
  st = await sessionStatus();
  const qmdCheck = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'c(a = qmd_a, b = qmd_b, skip = exists("qmd_skipped"), other = exists("qmd_other"))'
    })
  );
  assert.match(qmdCheck.output, /42/);
  assert.match(qmdCheck.output, /43/);
  assert.match(qmdCheck.output, /skip[\s\S]*0|FALSE/);
  assert.match(qmdCheck.output, /other[\s\S]*0|FALSE/);

  // A parameter default runs R before the chunk. Revoke sharing while it is evaluating.
  const failingReport = path.join(folder, 'failing.qmd');
  fs.writeFileSync(
    failingReport,
    [
      '---',
      'params:',
      '  scale: !r local({file.create("param.started"); deadline <- Sys.time() + 30; while (!file.exists("param.release") && Sys.time() < deadline) Sys.sleep(0.01); stop("PRIVATE_PARAM_SENTINEL")})',
      '---',
      '```{r}',
      'file.create("chunk.ran")',
      '```',
      ''
    ].join('\n')
  );
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(failingReport), {preview: false});
  const runFailingReport = (current: Json) =>
    invoke('r4vs_source_action', {
      session: current.session,
      version: current.caret.version,
      revision: current.revision,
      action: 'runSection'
    });
  const reportConfig = vscode.workspace.getConfiguration('r4vs');
  const surfaces = reportConfig.inspect('sharedSurfaces')!.globalValue;
  const deniedDefault = assert.rejects(runFailingReport(await waitDocStatus('failing.qmd')), (error: Error) => {
    assert.doesNotMatch(error.message, /PRIVATE_PARAM_SENTINEL/);
    assert.match(error.message, /sharing|changed/i);
    return true;
  });
  try {
    try {
      await until(() => fs.existsSync(path.join(folder, 'param.started')), 'Parameter default did not start');
      await reportConfig.update('sharedSurfaces', [], vscode.ConfigurationTarget.Global);
    } finally {
      fs.writeFileSync(path.join(folder, 'param.release'), '');
    }
    await deniedDefault;
  } finally {
    await reportConfig.update('sharedSurfaces', surfaces, vscode.ConfigurationTarget.Global);
  }
  await assert.rejects(runFailingReport(await waitDocStatus('failing.qmd')), /PRIVATE_PARAM_SENTINEL/);
  assert.ok(!fs.existsSync(path.join(folder, 'chunk.ran')));

  // 5e. reformatCode & reindent via real live R styler + runFunction / runToLine / runFromLine.
  const fmtPath = path.join(folder, 'format_me.R');
  fs.writeFileSync(fmtPath, 'f<-function(x,y=1){\nz<-x+y # dansk æøå\nz*2\n}\n', 'utf8');
  const fmtUri = vscode.Uri.file(fmtPath);
  await vscode.commands.executeCommand('vscode.open', fmtUri, {preview: false});
  const fmtDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === fmtUri.toString());
  assert.ok(fmtDoc, 'Expected open format_me.R');
  st = await waitDocStatus('format_me.R');

  const fmtRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'reformatCode'
    })
  );
  assert.equal(fmtRes.changed, true);
  assert.match(fmtRes.formatter, /^styler /);
  assert.equal(fmtDoc.getText(), 'f <- function(x, y = 1) {\n  z <- x + y # dansk æøå\n  z * 2\n}\n');
  st = await waitCaretVersion(fmtDoc.version);
  // Idempotent on second run.
  const fmtAgain = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'reformatCode'
    })
  );
  assert.equal(fmtAgain.changed, false);

  // Command palette r4vs.reformatCode routes through real R styler too.
  const fmtPalPath = path.join(folder, 'format_palette.R');
  fs.writeFileSync(fmtPalPath, 'k<-1+2\n', 'utf8');
  const fmtPalUri = vscode.Uri.file(fmtPalPath);
  await vscode.commands.executeCommand('vscode.open', fmtPalUri, {preview: false});
  const fmtPalDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === fmtPalUri.toString());
  assert.ok(fmtPalDoc, 'Expected open format_palette.R');
  st = await waitDocStatus('format_palette.R');
  const fmtPalVer = fmtPalDoc.version;
  await vscode.commands.executeCommand('r4vs.reformatCode');
  await waitCaretVersion(fmtPalVer + 1);
  assert.equal(fmtPalDoc.getText(), 'k <- 1 + 2\n');

  // Reindent on unspaced code preserves spacing (`I("indention")`) while fixing indentation.
  const reindPath2 = path.join(folder, 'reindent_space.R');
  fs.writeFileSync(reindPath2, '    x<-1+2\n', 'utf8');
  const reindUri2 = vscode.Uri.file(reindPath2);
  await vscode.commands.executeCommand('vscode.open', reindUri2, {preview: false});
  const reindDoc2 = vscode.workspace.textDocuments.find(d => d.uri.toString() === reindUri2.toString());
  assert.ok(reindDoc2, 'Expected open reindent_space.R');
  st = await waitDocStatus('reindent_space.R');
  const reindRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'reindent'
    })
  );
  assert.equal(reindRes.changed, true);
  assert.equal(reindDoc2.getText(), 'x<-1+2\n', 'reindent must fix indentation without rewriting spacing');

  // Reindent + runFunction / runFromLine / runToLine.
  const execPath = path.join(folder, 'exec_ranges.R');
  fs.writeFileSync(execPath, 'fn_block11 <- function(a) {\n  a * 3\n}\nafter_fn <- fn_block11(14)\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(execPath), {preview: false});
  st = await waitDocStatus('exec_ranges.R');
  // Caret on line 1 -> runFunction runs only fn_block11 definition (NOT after_fn!).
  const runFn = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'runFunction'
    })
  );
  assert.equal(runFn.firstLine, 1);
  assert.equal(runFn.lastLine, 3);
  assert.equal(runFn.error ?? null, null);
  st = await sessionStatus();
  const checkFn = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'c(fn_ok = exists("fn_block11"), after_ok = exists("after_fn"))'
    })
  );
  assert.match(checkFn.output, /fn_ok[\s\S]*TRUE|1/);
  assert.match(checkFn.output, /after_ok[\s\S]*FALSE|0/);

  // runToLine on line 1 of a 2-line script executes line 1 only (not line 2).
  const toLinePath = path.join(folder, 'to_line.R');
  fs.writeFileSync(toLinePath, 'line_one_val <- 77\nline_two_val <- 88\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(toLinePath), {preview: false});
  st = await waitDocStatus('to_line.R');
  const runTo = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'runToLine'
    })
  );
  assert.equal(runTo.firstLine, 1);
  assert.equal(runTo.lastLine, 1);
  st = await sessionStatus();
  const checkTo = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'c(one = line_one_val, two = exists("line_two_val"))'
    })
  );
  assert.match(checkTo.output, /77/);
  assert.match(checkTo.output, /two[\s\S]*FALSE|0/);

  // runFromLine from line 1 runs the whole file (lines 1-2), defining line_two_val = 88.
  st = await sessionStatus();
  const runFrom = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'runFromLine'
    })
  );
  assert.equal(runFrom.firstLine, 1);
  assert.equal(runFrom.lastLine, 2);
  st = await sessionStatus();
  const checkAfter = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'line_two_val'
    })
  );
  assert.match(checkAfter.output, /88/);

  // extractVariable without selection is refused cleanly.
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'extractVariable',
      newName: 'tmp_v'
    }),
    /Select an R expression/i
  );

  // 5f. Blocks 12-16 end-to-end in real VS Code Extension Host:
  // Cross-file Go to Definition, Find Usages, Project Symbols, Source Active Document,
  // Snippets, Breakpoints, Error Mode, renvStatus, haven refusal, and Plumber status.
  const libPath = path.join(folder, 'helpers_b12.R');
  fs.writeFileSync(libPath, 'dansk_hjælper <- function(tal) {\n  tal * 3\n}\n', 'utf8');
  const callerPath = path.join(folder, 'caller_b12.R');
  fs.writeFileSync(callerPath, 'dansk_hjælper(14)\nres_b12 <- 1\n', 'utf8');
  const callerUri = vscode.Uri.file(callerPath);
  await vscode.commands.executeCommand('vscode.open', callerUri, {preview: false});
  const callerDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === callerUri.toString());
  assert.ok(callerDoc, 'Expected open caller_b12.R');
  st = await waitDocStatus('caller_b12.R');

  // A file index and definition search must not stop at the old 500-file or 1 MiB cutoffs.
  const large = fs.mkdtempSync(path.join(folder, 'symbols-'));
  try {
    for (const name of ['mixed.Snw', 'report.TeX', 'report.QmD']) fs.writeFileSync(path.join(large, name), '');
    for (let i = 0; i < 501; i++) fs.writeFileSync(path.join(large, `report-${i}.qmd`), '');
    fs.writeFileSync(path.join(large, 'last.R'), '# comment\n'.repeat(110000) + 'after_limit <- function() 42\n');
    const index = parse(
      await invoke('r4vs_source_action', {
        session: st.session,
        action: 'findProjectSymbols',
        title: path.basename(large)
      })
    );
    assert.equal(index.symbols.filter((item: Json) => item.kind === 'file').length, 505);
    assert.ok(index.symbols.some((item: Json) => item.name === 'after_limit' && item.line === 110001));
  } finally {
    fs.rmSync(large, {recursive: true, force: true});
  }

  // findProjectSymbols discovers helpers_b12.R and dansk_hjælper.
  const syms = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      action: 'findProjectSymbols',
      title: 'dansk_hjælper'
    })
  );
  assert.ok(
    syms.symbols.some((s: any) => s.kind === 'function' && s.name === 'dansk_hjælper' && s.file === 'helpers_b12.R'),
    `Expected dansk_hjælper in symbols: ${JSON.stringify(syms)}`
  );

  // findUsages finds both definition in helpers_b12.R and call in caller_b12.R.
  const usages = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'findUsages'
    })
  );
  assert.equal(usages.symbol, 'dansk_hjælper');
  assert.equal(usages.count, 2);
  assert.ok(usages.usages.some((u: any) => u.file === 'helpers_b12.R' && u.isDefinition === true));
  assert.ok(usages.usages.some((u: any) => u.file === 'caller_b12.R' && u.isDefinition === false));

  // Cross-file goToDefinition jumps to helpers_b12.R:1.
  const crossDef = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'goToDefinition'
    })
  );
  assert.equal(crossDef.workspace, true);
  assert.equal(crossDef.file, 'helpers_b12.R');
  assert.equal(crossDef.line, 1);
  st = await waitDocStatus('helpers_b12.R');

  // sourceDocument sources helpers_b12.R into live R so dansk_hjælper is callable.
  const srcRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      revision: st.revision,
      action: 'sourceDocument',
      echo: true
    })
  );
  assert.equal(srcRes.error ?? null, null);
  st = await sessionStatus();
  const checkSrc = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'dansk_hjælper(14)'
    })
  );
  assert.match(checkSrc.output, /42/);

  // insertSnippet expands RStudio `lib` snippet cleanly.
  const snipPath = path.join(folder, 'snippet_b13.R');
  fs.writeFileSync(snipPath, '  \n', 'utf8');
  const snipUri = vscode.Uri.file(snipPath);
  await vscode.commands.executeCommand('vscode.open', snipUri, {preview: false});
  const snipDoc = vscode.workspace.textDocuments.find(d => d.uri.toString() === snipUri.toString());
  assert.ok(snipDoc, 'Expected open snippet_b13.R');
  st = await waitDocStatus('snippet_b13.R');
  const snipRes = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'insertSnippet',
      snippet: 'lib'
    })
  );
  assert.equal(snipRes.changed, true);
  assert.match(snipDoc.getText(), /library\(package\)/);

  // toggleBreakpoint, status.breakpoints, clearBreakpoints, and setErrorMode.
  st = await waitCaretVersion(snipDoc.version);
  const bpSet = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'toggleBreakpoint',
      line: 1
    })
  );
  assert.equal(bpSet.requested, true);
  assert.equal(bpSet.active, false);
  assert.deepEqual(bpSet.installed, []);
  assert.deepEqual(bpSet.breakpoints, [1]);
  st = await sessionStatus();
  assert.ok(
    Array.isArray(st.breakpoints) && st.breakpoints.some((b: any) => b.file === 'snippet_b13.R' && b.lines.includes(1)),
    `Expected breakpoint in status: ${JSON.stringify(st.breakpoints)}`
  );
  const bpClear = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'clearBreakpoints'
    })
  );
  assert.equal(bpClear.removed, 1);
  assert.deepEqual(bpClear.breakpoints, []);

  // setErrorMode toggles options(error = ...), logs with origin 'agent' (B4), and resets on restart (B2).
  st = await sessionStatus();
  const errTrace = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      revision: st.revision,
      action: 'setErrorMode',
      errorMode: 'trace'
    })
  );
  assert.equal(errTrace.errorMode, 'trace');
  st = await sessionStatus();
  assert.equal(st.errorMode, 'trace');
  const trace = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      // R stores the handler as a call to the function.
      code: 'eval(getOption("error")); cat("handler returned")'
    })
  );
  assert.ifError(trace.error);
  assert.match(trace.output, /handler returned/);
  st = await sessionStatus();
  const histAfterErr = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'history',
      includeCode: true,
      historyFilter: {origin: 'agent', query: 'traceback'}
    })
  );
  assert.ok(histAfterErr.commands?.length >= 1, 'Expected setErrorMode to be recorded with origin "agent" in History');
  // Verify sourceDocument also returned echoed output (N5).
  assert.equal(typeof srcRes.output, 'string');
  assert.match(srcRes.output, /dansk_hjælper/);
  await invoke('r4vs_source_action', {
    session: st.session,
    revision: st.revision,
    action: 'setErrorMode',
    errorMode: 'default'
  });

  // renvStatus via r4vs_packages (read-only).
  st = await sessionStatus();
  const renvSt = parse(
    await invoke('r4vs_packages', {
      session: st.session,
      revision: st.revision,
      action: 'renvStatus'
    })
  );
  assert.equal(typeof renvSt.installed, 'boolean');
  assert.equal(renvSt.lockfile, false);

  // A failed import keeps R's file and parser diagnostics out of the agent response.
  const savPath = path.join(folder, 'survey.sav');
  fs.writeFileSync(savPath, 'stub', 'utf8');
  st = await sessionStatus();
  await assert.rejects(
    invoke('r4vs_import_data', {
      session: st.session,
      revision: st.revision,
      action: 'preview',
      path: 'survey.sav',
      format: 'sav'
    }),
    /R could not complete this query/
  );

  const plumberPath = path.join(folder, 'plumber.R');
  fs.writeFileSync(plumberPath, '#* @get /echo\nfunction(msg = "") list(msg = msg)\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(plumberPath), {preview: false});
  st = await waitDocStatus('plumber.R');
  assert.equal(st.plumber?.action, 'start');
  assert.equal(st.plumber?.phase, 'idle');

  // 5g. Blocks 17-18 in real VS Code Extension Host: live DBI/RSQLite Connections via r4vs_inspect + Import colTypes.
  st = await sessionStatus();
  await invoke('r4vs_execute', {
    session: st.session,
    revision: st.revision,
    code: 'db_con <- DBI::dbConnect(RSQLite::SQLite(), ":memory:"); DBI::dbWriteTable(db_con, "salg", data.frame(id = 1:5, beløb = c(10, 20, 30, 40, 50)))'
  });
  st = await sessionStatus();
  assert.ok(
    Array.isArray(st.connections) &&
      st.connections.some((c: any) => c.name === 'db_con' && c.driver === 'SQLiteConnection'),
    'r4vs_session_status must surface live DBI connections when connections sharing is enabled'
  );
  const dbList = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'connections',
      connection: {action: 'list'}
    })
  );
  assert.equal(dbList.available, true);
  assert.ok(dbList.connections.some((c: any) => c.name === 'db_con' && c.driver === 'SQLiteConnection' && c.valid));
  const dbPrev = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'connections',
      connection: {action: 'preview', name: 'db_con', table: 'salg', limit: 2}
    })
  );
  assert.equal(dbPrev.totalShown, 2);
  assert.equal(dbPrev.rows.length, 2);
  await invoke('r4vs_execute', {
    session: st.session,
    revision: st.revision,
    code: 'DBI::dbDisconnect(db_con); rm(db_con)'
  });

  // Import Dataset with colTypes override (character + skip) via r4vs_import_data.
  const typedCsv = path.join(folder, 'typed_b18.csv');
  fs.writeFileSync(typedCsv, 'kode,beløb,ignorer\n001,99.5,x\n002,12.0,y\n', 'utf8');
  st = await sessionStatus();
  const impTyped = parse(
    await invoke('r4vs_import_data', {
      session: st.session,
      revision: st.revision,
      action: 'preview',
      path: 'typed_b18.csv',
      colTypes: {kode: 'character', ignorer: 'skip'}
    })
  );
  assert.deepEqual(
    impTyped.cols.map((c: any) => [c.name, c.kind]),
    [
      ['kode', 'character'],
      ['beløb', 'numeric']
    ]
  );
  assert.equal(impTyped.rows[0][0], '001');

  // 5h. Blocks 20-22 in real VS Code Extension Host: rstudioapi live RPC, Visual Markdown mode, Env change tracking & smart stats.
  st = await sessionStatus();
  assert.equal(st.rstudioapi, true);
  const apiExec = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'c(avail = rstudioapi::isAvailable(), proj = !is.null(rstudioapi::getActiveProject()), dark = is.logical(rstudioapi::getThemeInfo()$dark), doc = !is.null(rstudioapi::getActiveDocumentContext()))'
    })
  );
  assert.equal(apiExec.error ?? null, null);
  assert.match(apiExec.output, /avail[\s\S]*TRUE/);
  assert.match(apiExec.output, /proj[\s\S]*TRUE/);
  assert.match(apiExec.output, /dark[\s\S]*TRUE/);
  assert.match(apiExec.output, /doc[\s\S]*TRUE/);

  // Agent-origin rstudioapi::askForPassword() must be cleanly refused (never expose passwords to agent).
  st = await sessionStatus();
  const pwdRefused = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'rstudioapi::askForPassword("secret")'
    })
  );
  assert.match(pwdRefused.error ?? '', /refused|agent/i);

  // Visual Markdown Editor mode switch via r4vs_source_action on .qmd.
  const qmdVisPath = path.join(folder, 'visual_b21.qmd');
  fs.writeFileSync(qmdVisPath, '---\ntitle: "Vis"\n---\n\n# Intro\n\n```{r}\n1 + 1\n```\n', 'utf8');
  const delayed = invoke('r4vs_execute', {
    session: st.session,
    revision: (await sessionStatus()).revision,
    code: 'local({ deadline <- Sys.time() + 20; while (!file.exists("editor.changed") && Sys.time() < deadline) Sys.sleep(0.02); rstudioapi::getActiveDocumentContext() })'
  });
  try {
    await waitForStatus(current => current.busy, 'R did not start the delayed document request');
    await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(qmdVisPath), {preview: false});
    await until(
      () => tabsOf(vscode.Uri.file(qmdVisPath), vscode.TabInputCustom).some(tab => tab.isActive),
      'Report did not become active'
    );
  } finally {
    fs.writeFileSync(path.join(folder, 'editor.changed'), '');
  }
  assert.match(parse(await delayed).error ?? '', /active document or sharing changed/);
  st = await waitDocStatus('visual_b21.qmd');
  assert.equal(st.editorMode, 'source');
  await assert.rejects(
    invoke('r4vs_source_action', {
      session: st.session,
      action: 'setEditorMode',
      editorMode: 'visual',
      version: st.caret.version + 1
    }),
    /document changed/i
  );
  assert.equal((await sessionStatus()).editorMode, 'source');
  const toVis = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      action: 'setEditorMode',
      editorMode: 'visual'
    })
  );
  assert.equal(toVis.editorMode, 'visual');
  st = await sessionStatus();
  assert.equal(st.editorMode, 'visual');
  await invoke('r4vs_source_action', {
    session: st.session,
    action: 'setEditorMode',
    editorMode: 'source'
  });

  // Live Environment Change Tracking + Smart Stats Inspector via r4vs_execute / r4vs_inspect.
  st = await sessionStatus();
  const lmRun = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'b22_fit <- lm(mpg ~ wt, data = mtcars)'
    })
  );
  assert.ok(lmRun.changes?.created?.includes('b22_fit'), 'r4vs_execute must report created object in changes');
  st = await sessionStatus();
  const lmInsp = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'environment',
      object: 'b22_fit'
    })
  );
  assert.ok(
    lmInsp.stats?.metrics?.some((m: any) => m.label === 'R²'),
    'Model inspect must expose R² metric'
  );
  assert.equal(lmInsp.stats?.terms?.length, 2);
  st = await sessionStatus();
  const histInsp = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'history'
    })
  );
  assert.ok(
    histInsp.commands.some((c: any) => c.changes?.created?.includes('b22_fit')),
    'History inspection must include attributed environment changes'
  );

  // 6. Environment-origin goToDefinition respects 'environment' sharing, and disabled 'source' refuses r4vs_source_action.
  st = await sessionStatus();
  await invoke('r4vs_execute', {
    session: st.session,
    revision: st.revision,
    code: 'env_only_fn <- function(k) k + 1'
  });
  const envCallPath = path.join(folder, 'env_call.R');
  fs.writeFileSync(envCallPath, 'env_only_fn(3)\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(envCallPath), {preview: false});
  st = await waitDocStatus('env_call.R');
  const envGoOk = parse(
    await invoke('r4vs_source_action', {
      session: st.session,
      version: st.caret.version,
      action: 'goToDefinition'
    })
  );
  assert.equal(envGoOk.local, false);
  assert.equal(envGoOk.origin, 'Environment');

  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update('sharedSurfaces', ['source'], vscode.ConfigurationTarget.Global);
    st = await sessionStatus();
    await assert.rejects(
      invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'stop("private")'}),
      /Sharing disabled/
    );
    for (const action of ['runSection', 'sourceDocument']) {
      await assert.rejects(
        invoke('r4vs_source_action', {session: st.session, version: st.caret.version, revision: st.revision, action}),
        /Sharing disabled/
      );
    }
    assert.equal((await sessionStatus()).revision, st.revision);
    await config.update(
      'sharedSurfaces',
      (prevShared ?? ['source', 'data', 'console', 'environment', 'connections']).filter(s => s !== 'environment'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_source_action', {
        session: st.session,
        version: st.caret.version,
        action: 'goToDefinition'
      }),
      /Sharing disabled for this surface/
    );
    // Disabling 'environment' alone must NOT block 'connections' inspection.
    st = await sessionStatus();
    const connWhileEnvOff = parse(
      await invoke('r4vs_inspect', {
        session: st.session,
        revision: st.revision,
        surface: 'connections',
        connection: {action: 'list'}
      })
    );
    assert.equal(connWhileEnvOff.available, true);
    st = await sessionStatus();
    await config.update(
      'sharedSurfaces',
      (prevShared ?? ['source', 'data', 'console', 'environment', 'connections']).filter(s => s !== 'connections'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_inspect', {
        session: st.session,
        revision: st.revision,
        surface: 'connections',
        connection: {action: 'list'}
      }),
      /Sharing disabled for this surface/
    );
    await config.update(
      'sharedSurfaces',
      (prevShared ?? ['source', 'data', 'console', 'environment']).filter(s => s !== 'source'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_source_action', {
        session: st.session,
        version: st.caret.version,
        action: 'goToDefinition'
      }),
      /Sharing disabled for this surface/
    );
    st = await sessionStatus();
    const refused = parse(
      await invoke('r4vs_execute', {
        session: st.session,
        revision: st.revision,
        code: 'rstudioapi::getActiveDocumentContext()'
      })
    );
    assert.match(refused.error ?? '', /Sharing disabled for this surface/);
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  // B2 regression: restart resets errorMode back to 'default'.
  st = await sessionStatus();
  await invoke('r4vs_source_action', {
    session: st.session,
    revision: st.revision,
    action: 'setErrorMode',
    errorMode: 'trace'
  });
  st = await sessionStatus();
  assert.equal(st.errorMode, 'trace');
  const restarted = parse(await invoke('r4vs_restart_session', {session: st.session}));
  assert.equal(restarted.restarted, true);
  const afterRestart = await sessionStatus();
  assert.equal(afterRestart.errorMode, 'default', 'Restarting R must reset errorMode to default');

  console.log('R4VS source commands host passed');
}
