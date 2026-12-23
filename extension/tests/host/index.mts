import * as vscode from 'vscode';
import assert from 'node:assert/strict';
import path from 'node:path';
import {tmpdir} from 'node:os';
import {createRequire} from 'node:module';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;
// The tests reach into private state of the same modules the extension runs, so they stay untyped.
// VS Code loads this file with require, which rules out a top-level await.
const require = createRequire(import.meta.url);
const {Workbench}: Json = require('../../out/workbench.js');
const {DocumentPreview}: Json = require('../../out/preview.js');
const {reopenStartupFiles}: Json = require('../../out/extension.js');
const invoke = async (...args: Parameters<typeof vscode.lm.invokeTool>): Promise<Json> => vscode.lm.invokeTool(...args);

export async function run() {
  // R4VS hides the breadcrumbs bar by default, and a user's explicit choice still wins.
  const crumbs = vscode.workspace.getConfiguration('breadcrumbs');
  assert.equal(crumbs.inspect('enabled')!.defaultValue, false);
  await crumbs.update('enabled', true, vscode.ConfigurationTarget.Global);
  try {
    assert.equal(vscode.workspace.getConfiguration('breadcrumbs').get('enabled'), true);
  } finally {
    await crumbs.update('enabled', undefined, vscode.ConfigurationTarget.Global);
  }
  assert.equal(vscode.workspace.getConfiguration('breadcrumbs').get('enabled'), false);
  const fixture = path.resolve(import.meta.dirname, '../../../fixtures/muscle.R');
  const settings = vscode.workspace.getConfiguration('r4vs');
  await settings.update('rPath', fixture + '.missing', vscode.ConfigurationTarget.Global);
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(fixture));
  const {input} = vscode.window.tabGroups.activeTabGroup.activeTab!;
  assert.ok(input instanceof vscode.TabInputCustom, 'R scripts must open in the workbench');
  assert.equal(input.viewType, 'r4vs.workbench');
  // The workbench starts R by itself. This joins that attempt instead of competing with it.
  try {
    await assert.rejects(
      Promise.resolve(vscode.commands.executeCommand('r4vs.start')),
      /R did not start[^]*\(os error 2\)/
    );
  } finally {
    await settings.update('rPath', undefined, vscode.ConfigurationTarget.Global);
  }

  await vscode.commands.executeCommand('r4vs.start');
  const names = vscode.lm.tools
    .map(tool => tool.name)
    .filter(name => name.startsWith('r4vs_'))
    .sort();
  assert.deepEqual(
    names,
    [
      'r4vs_build',
      'r4vs_clear_plots',
      'r4vs_debug',
      'r4vs_execute',
      'r4vs_export_plot',
      'r4vs_inspect',
      'r4vs_remove_plot',
      'r4vs_restart_session',
      'r4vs_session_status',
      'r4vs_shiny'
    ],
    'Check test profile, R and jsonlite. Discovered tools: ' + JSON.stringify(names)
  );
  const status = async () => {
    const result = await invoke('r4vs_session_status', {input: {}, toolInvocationToken: undefined});
    return JSON.parse(result.content[0].value);
  };
  const {session, busy, workingDirectory, directoryChoices} = await status();
  assert.match(session, /^[0-9a-f]{32}$/);
  // Copilot sees where R stands while the Console is shared. Without a workspace R starts in the
  // script's folder, spelled like R's own paths, and the bar offers that folder for both choices.
  assert.equal(path.relative(workingDirectory, path.dirname(fixture)), '');
  if (process.platform === 'win32') assert.match(workingDirectory, /^[A-Z]:\//);
  assert.deepEqual(directoryChoices, {project: workingDirectory, source: workingDirectory});
  assert.equal(busy, false);
  // Hold a real status lookup across revocation. No installation path from the
  // old permission may leave the extension, even if discovery already finished.
  const installs = Workbench.prototype.rInstalls;
  let live: Json;
  const discovery = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  const shared = settings.inspect('sharedSurfaces')!.globalValue;
  try {
    Workbench.prototype.rInstalls = async function () {
      live = this;
      const versions = await installs.call(this);
      discovery.resolve();
      await release.promise;
      return versions;
    };
    const pendingStatus = status();
    await Promise.race([discovery.promise, pendingStatus.then(() => assert.fail('Expected installation lookup'))]);
    await settings.update('sharedSurfaces', [], vscode.ConfigurationTarget.Global);
    release.resolve();
    await assert.rejects(pendingStatus, /Refresh session status/);
    const privateStatus = await status();
    assert.equal(privateStatus.session, session);
    for (const key of ['workingDirectory', 'rVersions', 'view', 'plot', 'page', 'total', 'drawingCodeAvailable'])
      assert.equal(key in privateStatus, false, key);
  } finally {
    release.resolve();
    Workbench.prototype.rInstalls = installs;
    await settings.update('sharedSurfaces', shared, vscode.ConfigurationTarget.Global);
  }
  // Changing what is shared expired the earlier revision.
  const {revision} = await status();
  // VS Code enumerates contributed tools even when their Chat condition is false.
  await assert.rejects(
    invoke('r4vs_debug', {
      input: {session, stop: '1/1/1/1', action: 'next'},
      toolInvocationToken: undefined
    }),
    /original paused Console/
  );
  await assert.rejects(
    invoke('r4vs_execute', {
      input: {session, revision: revision + 1, code: 'stop("wrong target")'},
      toolInvocationToken: undefined
    }),
    /changed R session/
  );
  assert.ok((await vscode.commands.getCommands(true)).includes('workbench.view.explorer'));
  assert.equal(settings.inspect('rstudioKeys')!.defaultValue, true);
  assert.deepEqual(settings.get('rstudioBindings'), {});
  await vscode.commands.executeCommand('r4vs.openShortcuts');
  const editor = vscode.window.activeTextEditor;
  assert.equal(editor?.document.languageId, 'jsonc');
  assert.equal(path.basename(editor.document.uri.path), 'settings.json');
  const userSettings = editor.document.uri;
  if (editor.document.isDirty) await editor.document.save();
  await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  const inspect = (input: Json) => invoke('r4vs_inspect', {input: {session, ...input}, toolInvocationToken: undefined});
  const control = (action: string, revision: Json) =>
    invoke('r4vs_shiny', {
      input: {session, action, revision},
      toolInvocationToken: undefined
    });
  await assert.rejects(inspect({surface: 'console'}), /stale R revision/);
  await assert.rejects(inspect({surface: 'plot', plot: 1}), /changed plot/);
  await assert.rejects(inspect({surface: 'data', view: 1}), /stale Data Viewer/);
  // The fixture folder is not a package, so Build offers nothing and refuses a stale target.
  const {build} = await status();
  assert.equal(build.package, undefined);
  const runBuild = (action: string, revision: Json) =>
    invoke('r4vs_build', {input: {session, action, revision}, toolInvocationToken: undefined});
  await assert.rejects(runBuild('test', build.revision), /Refresh session status/);
  await assert.rejects(runBuild('log', build.revision + 1), /Refresh session status/);
  await assert.rejects(inspect({surface: 'source', source: 1, revision}), /changed Source selection/);
  await assert.rejects(inspect({surface: 'source', feedback: 99999, fixDelimiter: true, revision}), /feedback changed/);
  const report = vscode.Uri.file(path.join(path.dirname(fixture), 'report.qmd'));
  await vscode.commands.executeCommand('vscode.open', report, {preview: false});
  assert.equal((vscode.window.tabGroups.activeTabGroup.activeTab!.input as Json).viewType, 'r4vs.workbench');
  const deadline = Date.now() + 15000;
  let preview;
  do {
    preview = (await status()).preview;
    assert.ok(Date.now() < deadline, 'Missing completed preview in native status');
  } while (!preview?.job || preview.running);
  assert.equal(preview.kind, 'draft');
  assert.equal(preview.artifact, preview.job);
  assert.equal(preview.artifactVersion, preview.version);
  assert.equal(preview.stale, false);
  // A caret in a chunk offers the whole body. A smaller selection or an edit expires that target.
  const reportDoc = await vscode.workspace.openTextDocument(report);
  const reportText = reportDoc.getText().replaceAll('\r\n', '\n');
  const bodyStart = reportText.indexOf('\n', reportText.indexOf('```{r')) + 1;
  const bodyEnd = reportText.indexOf('```', bodyStart);
  const chunks = new Workbench(vscode.Uri.file(path.resolve(import.meta.dirname, '../..')), () => true);
  const caret: Json = {active: true, visible: true};
  const wholeChunk = {version: reportDoc.version, start: bodyStart, end: bodyEnd, chunk: true, whole: true};
  chunks.panels.set(caret, reportDoc);
  chunks.selectSource(caret, wholeChunk);
  assert.equal(chunks.currentChunk(), undefined, 'only a report has chunks');
  // A view can claim a chunk in a file that has none. The host still refuses to run it.
  chunks.panels.set(caret, {uri: vscode.Uri.file(path.join(fixture, 'a.tex')), version: 1});
  chunks.selectSource(caret, {...wholeChunk, version: 1});
  assert.equal(chunks.currentChunk(), undefined);
  Object.defineProperty(chunks, 'sourceId', {value: 1, configurable: true});
  assert.throws(() => chunks.sourceTarget(1, true), /inside a single R chunk/);
  delete chunks.sourceId;
  chunks.panels.set(caret, reportDoc);
  chunks.chunked.add(caret);
  chunks.selectSource(caret, wholeChunk);
  const {id: chunkId, version: chunkVersion} = chunks.currentChunk();
  assert.equal(chunkVersion, reportDoc.version);
  const approvedChunk = chunks.sourceTarget(chunkId, true);
  assert.equal(approvedChunk.code, reportText.slice(bodyStart, bodyEnd));
  assert.equal(approvedChunk.whole, true);
  // Busy status names the waiting chunks and never keeps a queue that ended.
  chunks.setQueued(caret, [3, 9]);
  assert.deepEqual(
    chunks.queuedChunks?.map((q: any) => q.lines),
    [[3, 9]]
  );
  assert.throws(() => chunks.setQueued(caret, [0]), /Invalid chunk queue/);
  chunks.setQueued(caret, []);
  assert.equal(chunks.queuedChunks, undefined);
  // Results under the chunk reach every view of the report, and never expire an approval for it.
  const posted: Json[] = [];
  caret.webview = {postMessage: (message: object) => posted.push(message)};
  chunks.showChunk(reportDoc, {type: 'chunkRun', id: 4}, caret);
  chunks.showChunk({}, {type: 'chunkRun', id: 5});
  assert.deepEqual(posted, [{type: 'chunkRun', id: 4, submitted: true}]);
  // The host keeps results for an editor opened later, also of a run that ends while none is open.
  const held = (id: number, more = {}) => ({at: 0, same: true, folded: false, shows: id, ...more});
  const gave = (id: number) => chunks.chunkResult(reportDoc, {id, output: `svar ${id}`, plots: []});
  const restored = () =>
    chunks.restoredChunks(reportDoc).map((c: any) => [c.shows?.[0], c.pending?.[0], c.result?.output]);
  chunks.keepChunks(reportDoc, [held(1, {shows: undefined, pending: 1})], [[1, 'x']]);
  assert.deepEqual(restored(), [], 'a run that ended without a result leaves nothing');
  chunks.setRunning(1);
  assert.deepEqual(restored(), [[undefined, 1, undefined]]);
  // A report opened again is another document object with the same address.
  chunks.panels.set(caret, {uri: reportDoc.uri, version: 1});
  posted.length = 0;
  gave(1);
  assert.equal((posted[0] as any).type, 'chunkResult');
  chunks.panels.set(caret, reportDoc);
  assert.deepEqual(restored(), [[1, undefined, 'svar 1']]);
  assert.equal(chunks.restoredChunks(reportDoc)[0].result.ended, true, 'no session is running');
  // A report from before the newest result must not drop it. Clearing does.
  gave(2);
  chunks.keepChunks(reportDoc, [held(1)], []);
  chunks.keepChunks(reportDoc, [held(2, {same: false, text: 'nu'})], [[2, 'da']]);
  assert.deepEqual(restored(), [[2, undefined, 'svar 2']]);
  const [changed] = chunks.restoredChunks(reportDoc);
  assert.deepEqual([changed.text, changed.shows], ['nu', [2, 'da']]);
  chunks.keepChunks(reportDoc, [held(2, {same: false})], []);
  assert.deepEqual(restored(), [], 'a broken fence has no place to show it');
  // A window with a result follows its chunk to the next run, and keeps it after a clear.
  const shown: Json[] = [];
  const popped = {webview: {postMessage: (message: object) => shown.push(message)}};
  chunks.resultWindows.set(popped, {
    uri: reportDoc.uri.toString(),
    result: {id: 2, output: 'da', plots: [], session: ''}
  });
  chunks.keepChunks(reportDoc, [held(2, {pending: 3})], [[3, 'nu']]);
  gave(9);
  assert.equal(shown.length, 0, 'another chunk ran');
  gave(3);
  assert.deepEqual([shown[0].type, shown[0].result.id, shown[0].result.ended], ['popout', 3, true]);
  chunks.keepChunks(reportDoc, [held(3)], []);
  // A fast run ends before the view has told which chunk it belongs to.
  gave(4);
  assert.equal(shown.length, 1);
  chunks.keepChunks(reportDoc, [held(3, {pending: 4})], [[4, 'nu']]);
  chunks.keepChunks(reportDoc, [held(4)], []);
  assert.deepEqual([shown.length, shown[1].result.id], [2, 4], 'the window follows a fast run once');
  chunks.resultWindows.clear();
  chunks.keepChunks(reportDoc, [held(9)], [[9, 'x']]);
  chunks.keepChunks(reportDoc, [], []);
  const {results, codes} = chunks.kept.get(reportDoc.uri.toString());
  assert.deepEqual([restored(), results.size, codes.size], [[], 0, 0]);
  assert.throws(() => chunks.keepChunks(reportDoc, [{at: 0}], []), /Invalid chunk results/);
  chunks.running = undefined;
  posted.length = 0;
  chunks.history.push({id: 4, status: 'error', plotPages: 2});
  chunks.selectSource(caret, {...wholeChunk, output: 4, stale: true});
  assert.equal(chunks.currentChunk().output, undefined, 'results follow Console sharing');
  assert.equal(chunks.currentChunk(true).output, undefined, 'Clear Console leaves nothing to share');
  chunks.entries = [{type: 'command', id: 4}];
  assert.deepEqual(chunks.currentChunk(true), {
    id: chunkId,
    version: chunkVersion,
    output: {command: 4, status: 'error', plots: 2, stale: true}
  });
  chunks.selectSource(caret, {...wholeChunk, end: bodyStart + 1, whole: undefined});
  assert.equal(chunks.currentChunk(), undefined, 'a smaller selection never widens to the chunk');
  assert.throws(() => chunks.sourceTarget(chunkId, true), /changed Source selection/);
  chunks.selectSource(caret, {...wholeChunk, version: reportDoc.version - 1});
  assert.equal(chunks.currentChunk(), undefined, 'an edited report needs a fresh target');
  // The caret is lines only, and only for the document as it is now.
  assert.equal(chunks.caret, undefined);
  chunks.setPlace(caret, {version: reportDoc.version, line: 2, part: [1, 3]});
  assert.deepEqual(chunks.caret, {
    // This report lies outside the project folder, so its path stays private.
    document: path.basename(report.fsPath),
    version: reportDoc.version,
    saved: true,
    line: 2,
    part: {firstLine: 1, lastLine: 3}
  });
  assert.throws(() => chunks.setPlace(caret, {version: reportDoc.version, line: 9e6}), /Invalid Source position/);
  assert.throws(() => chunks.setPlace(caret, {version: reportDoc.version, line: 5, part: [1, 3]}), /Invalid/);
  assert.equal(chunks.caret, undefined, 'a refused position leaves no older one');
  chunks.setPlace(caret, {version: reportDoc.version, line: 2});
  assert.equal(chunks.caret.line, 2);
  chunks.panels.set(caret, {uri: reportDoc.uri, version: reportDoc.version + 1, lineCount: 9});
  assert.equal(chunks.caret, undefined, 'an edit expires the position');
  chunks.panels.set(caret, reportDoc);
  caret.active = false;
  assert.equal(chunks.caret, undefined, 'another editor is in front');
  caret.active = true;
  try {
    await settings.update('rPath', fixture + '.missing', vscode.ConfigurationTarget.Global);
    const reset = (await status()).preview;
    assert.equal(reset.document, preview.document);
    assert.equal(reset.stale, true);
    assert.notEqual(reset.id, preview.id);
    await assert.rejects(
      inspect({surface: 'source', revision, preview: preview.id, previewAction: 'data'}),
      /stale report/
    );
  } finally {
    await settings.update('rPath', undefined, vscode.ConfigurationTarget.Global);
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  }
  const runSelection = (input: Json) =>
    invoke('r4vs_execute', {
      input: {session, revision, ...input},
      toolInvocationToken: undefined
    });
  await assert.rejects(runSelection({source: 1}), /changed Source selection/);
  await assert.rejects(runSelection({source: 1, code: 'stop("wrong code")'}), /either a Source selection or code/);
  // The target can change after the tool checked it. Nothing may then reach R.
  const {sourceTarget} = Workbench.prototype;
  const sourceId = Object.getOwnPropertyDescriptor(Workbench.prototype, 'sourceId')!;
  try {
    Workbench.prototype.sourceTarget = () => ({code: 'stop("stale chunk ran")', whole: true});
    Object.defineProperty(Workbench.prototype, 'sourceId', {configurable: true, get: () => 8});
    await assert.rejects(runSelection({source: 7}), /Source changed before execution/);
  } finally {
    Workbench.prototype.sourceTarget = sourceTarget;
    Object.defineProperty(Workbench.prototype, 'sourceId', sourceId);
  }
  assert.equal((await status()).revision, revision, 'a stale chunk is never dispatched');
  // Exercise history and the native image part locally, without a model or a consent prompt.
  const ui = new Workbench(vscode.Uri.file(path.resolve(import.meta.dirname, '../..')));
  let pending = Promise.withResolvers<Json>();
  const viewer = new Workbench(
    ui.root,
    () => true,
    undefined,
    () => pending.promise
  );
  const panel = vscode.window.createWebviewPanel('r4vs.data', 'View: test', vscode.ViewColumn.Beside);
  try {
    const prefix = '# før 🌊\n';
    const code = 'x <- "Æø🧪"\nprint(x)' + ' '.repeat(10000);
    const source = await vscode.workspace.openTextDocument({
      content: (prefix + code + '\nstop()').replaceAll('\n', '\r\n')
    });
    assert.equal(source.eol, vscode.EndOfLine.CRLF);
    viewer.panels.set(panel, source);
    // Hold an interrupt acknowledgement until the next real prompt could have crossed it.
    const receipt = Promise.withResolvers<Json>();
    const trial = new Workbench(
      ui.root,
      () => true,
      undefined,
      undefined,
      undefined,
      () => receipt.promise
    );
    const owner = {panel, doc: source, owner: 3};
    trial.panels.set(panel, source);
    trial.status('busy', 'R', session);
    assert.ok(trial.callback(owner, {id: 5, running: true}));
    const interrupt = trial.respond(trial.active);
    const prompt = {prompt: 1, kind: 'input', question: 'local'};
    assert.ok(trial.callback(owner, {id: 5, ...prompt}));
    receipt.reject(new Error('stale interrupt'));
    await assert.rejects(interrupt, /stale interrupt/);
    assert.deepEqual(trial.panelState(panel).request, prompt);
    assert.equal(trial.panelState(undefined).request, undefined);
    assert.equal(trial.waitingFor, 'input');
    trial.control = async () => {
      throw new Error('answer refused');
    };
    const refused = trial.respond(trial.active, 'example');
    assert.equal(trial.waitingFor, undefined);
    await assert.rejects(refused, /answer refused/);
    assert.equal(trial.waitingFor, 'input');
    trial.control = async () => {};
    await trial.respond(trial.active);
    assert.equal(trial.waitingFor, undefined);
    assert.equal(trial.panelState(panel).phase, 'interrupting');
    assert.ok(trial.callback(owner, {id: 5, running: true}));
    assert.equal(trial.panelState(panel).phase, 'busy');
    assert.equal(trial.callback(owner, {id: 5, ...prompt}), false);
    assert.ok(trial.callback(owner, {id: 5, ...prompt, prompt: 2}));
    assert.equal(trial.panelState(panel).request.prompt, 2);
    trial.panels.delete(panel);
    trial.releaseCallback();
    assert.equal(trial.panelState(undefined).phase, 'interrupting');
    assert.ok(trial.callback(owner, {id: 5, running: true}));
    assert.equal(trial.panelState(undefined).execution, 5);
    assert.ok(trial.callback(owner, {id: 5, ...prompt, prompt: 3}));
    const detached = trial.panelState(undefined);
    assert.equal(detached.phase, 'detached');
    assert.equal(detached.request, undefined);
    assert.equal(detached.interruptPrompt, 3);
    trial.panels.set(panel, source);
    trial.endCallback(5);
    assert.ok(trial.callback(owner, {id: 6, running: true}));
    const scope = {
      frames: [
        {name: 'g', line: 1},
        {name: 'f', line: null}
      ],
      frame: 1,
      objects: []
    };
    assert.ok(
      trial.callback(owner, {id: 6, prompt: 1, kind: 'debug', question: 'Browse[1]>', segment: 'værdi', scope})
    );
    // A stop is shared only from the focused, visible pane, and VS Code moves focus asynchronously.
    const focused = (pane: Json) =>
      pane.active && pane.visible
        ? Promise.resolve()
        : new Promise<void>((resolve, reject) => {
            const timer = setTimeout(() => {
              watch.dispose();
              reject(new Error('The debugger pane did not gain focus within 10 seconds.'));
            }, 10_000);
            const watch = pane.onDidChangeViewState(
              () => pane.active && pane.visible && (clearTimeout(timer), watch.dispose(), resolve())
            );
            pane.reveal(undefined, false);
          });
    await focused(panel);
    const paused = trial.debugStop;
    assert.equal(paused.output, 'værdi');
    assert.equal(trial.panelState(undefined).request, undefined);
    trial.invalidateApprovals();
    assert.notEqual(trial.debugStop.stop, paused.stop);
    assert.throws(() => paused.send('n'), /moved/);
    trial.control = async (command: unknown, origin: string) => {
      assert.equal(origin, 'agent');
      assert.deepEqual(command, {owner: 3, execution: 6, prompt: 1, frame: 2});
    };
    const currentStop = trial.debugStop;
    await currentStop.send(2);
    assert.equal(trial.debugStop, undefined);
    assert.equal(trial.panelState(panel).phase, 'switching');
    assert.ok(
      trial.callback(owner, {
        id: 6,
        prompt: 2,
        kind: 'debug',
        question: 'Browse[1]>',
        segment: '',
        scope: {...scope, frame: 2}
      })
    );
    assert.equal(trial.debugStop.scope.frame, 2);
    assert.equal(trial.debugStop.output, 'værdi');
    assert.throws(() => currentStop.send('n'), /moved/);
    trial.endCallback(6);
    const sourceOwner = {...owner, sourceVersion: source.version};
    assert.ok(trial.callback(sourceOwner, {id: 7, running: true}));
    assert.ok(
      trial.callback(sourceOwner, {id: 7, prompt: 1, kind: 'debug', question: 'Browse[1]>', segment: '42', scope})
    );
    await focused(panel);
    const beforeEdit = trial.debugStop;
    assert.equal(beforeEdit.sourceChanged, false);
    assert.equal(trial.panelState(panel).request.scope.sourceVersion, source.version);
    const edit = trial.editSource(source, new vscode.Range(0, 0, 0, 1), '#', panel);
    assert.equal(trial.debugStop, undefined);
    assert.throws(() => beforeEdit.send('n'), /moved/);
    assert.ok(await edit);
    await focused(panel);
    const selectedStop = trial.debugStop;
    assert.equal(selectedStop.sourceChanged, true);
    assert.equal(selectedStop.sourceVersion, beforeEdit.sourceVersion);
    assert.notEqual(beforeEdit.stop, selectedStop.stop);
    assert.equal(selectedStop.output, '42');
    const surfaces = settings.inspect('sharedSurfaces')!.globalValue;
    try {
      await settings.update('sharedSurfaces', ['console', 'environment'], vscode.ConfigurationTarget.Global);
      assert.equal(trial.debugStop, undefined);
      assert.throws(() => selectedStop.send('n'), /moved/);
    } finally {
      await settings.update('sharedSurfaces', surfaces, vscode.ConfigurationTarget.Global);
      trial.endCallback(7);
    }
    // Clear Environment runs only on the exact, complete Environment the user confirmed.
    const clear = new Workbench(ui.root, () => true);
    clear.panels.set(panel, source);
    clear.status('ready', '', session);
    const listed = {type: 'command', id: 9, origin: 'user', text: 'a <- 1', started: '', status: 'running'};
    clear.log(listed);
    clear.finish(listed, 'completed', 1, {cpuMs: 0});
    clear.update({objects: [{name: 'a'}, {name: '.b'}], count: 2}, undefined, listed);
    const confirmed = {session, command: 9, count: 1};
    assert.equal(clear.clearCode(confirmed, panel, source), 'rm(list = ls())');
    assert.equal(
      clear.clearCode({...confirmed, hidden: true, count: 2}, panel, source),
      'rm(list = ls(all.names = TRUE))'
    );
    for (const stale of [{count: 2}, {command: 8}, {session: 'other'}])
      assert.throws(() => clear.clearCode({...confirmed, ...stale}, panel, source), /Nothing was removed/);
    assert.throws(() => clear.clearCode(confirmed, {}, source), /Nothing was removed/);
    clear.update({objects: [{name: 'a'}], count: 2}, undefined, listed);
    assert.throws(
      () => clear.clearCode(confirmed, panel, source),
      /Nothing was removed/,
      'a partial list is not the Environment'
    );
    clear.status('busy', 'R', session);
    assert.throws(() => clear.clearCode(confirmed, panel, source), /Nothing was removed/);
    // The Console bar sets the working directory with a visible setwd() for the selected session only.
    const folders = new Workbench(ui.root, () => true);
    folders.panels.set(panel, source);
    folders.status('ready', '', session);
    folders.setDirectory('C:/R', 'C:/Users/Ana');
    folders.update({count: 0, wd: 'D:/data'}, undefined, listed);
    assert.equal(folders.workingDirectory, 'D:/data');
    folders.update({count: 0, wd: ''}, undefined, listed);
    assert.equal(folders.workingDirectory, undefined, 'Copilot is not told a folder R cannot read');
    assert.equal(folders.workingDirectoryStale, true);
    folders.update({count: 0}, undefined, listed);
    assert.equal(folders.workingDirectory, undefined, 'a reply without a folder changes nothing');
    folders.update({count: 0, wd: 'D:/data'}, undefined, listed);
    assert.equal(folders.workingDirectory, 'D:/data');
    const named = vscode.Uri.file(path.join(tmpdir(), `r4vs-host-${process.pid} it's æøå.R`));
    await vscode.workspace.fs.writeFile(named, Buffer.from('1\n'));
    try {
      const saved = await vscode.workspace.openTextDocument(named);
      folders.panels.set(panel, saved);
      // R reads the folder as a JSON string. On Windows it gets forward slashes and an upper-case drive.
      const code = await folders.directoryCode('source', session, panel, saved);
      const folder = JSON.parse(code.slice('setwd('.length, -1));
      assert.equal(path.relative(folder, path.dirname(saved.uri.fsPath)), '');
      if (process.platform === 'win32') assert.match(folder, /^[A-Z]:\/[^\\]*$/);
      await assert.rejects(folders.directoryCode('source', 'other', panel, saved), /session changed/);
      await assert.rejects(folders.directoryCode('elsewhere', session, panel, saved), /Unknown/);
      folders.panels.set(panel, source);
      await assert.rejects(folders.directoryCode('source', session, panel, source), /Save the script first/);
      await assert.rejects(folders.directoryCode('project', session, panel, source), /workspace host/);
      folders.status('busy', 'R', session);
      await assert.rejects(folders.directoryCode('project', session, panel, source), /R is busy/);
      folders.status('ready', '', 'next');
      assert.equal(folders.workingDirectory, undefined, 'a new session reports its own folder');
    } finally {
      await vscode.workspace.fs.delete(named);
    }
    // A saved file opens as its own tab in the script's column, keeps one tab and lets go on close.
    const shower = new Workbench(ui.root, () => true);
    const script = vscode.window.createWebviewPanel('r4vs.data', 'script', vscode.ViewColumn.One);
    shower.panels.set(script, source);
    const saved = vscode.Uri.file(path.join(tmpdir(), `r4vs-host-${process.pid}.png`));
    await vscode.workspace.fs.writeFile(saved, Buffer.from('89504e470d0a1a0a', 'hex'));
    try {
      const fileTabs = () =>
        vscode.window.tabGroups.all
          .flatMap(group => group.tabs)
          .filter(tab => tab.input instanceof vscode.TabInputWebview && tab.input.viewType.endsWith('r4vs.file'));
      // Tab groups update after the panel opens or closes.
      const tabs = (count: number) =>
        new Promise<vscode.Tab[]>(resolve => {
          const check = () => fileTabs().length === count && (watch.dispose(), resolve(fileTabs()));
          const watch = vscode.window.tabGroups.onDidChangeTabs(check);
          check();
        });
      shower.showFile(saved, source);
      assert.deepEqual(
        (await tabs(1)).map((tab: Json) => [tab.label, tab.group.viewColumn]),
        [[path.basename(saved.fsPath), script.viewColumn]]
      );
      shower.showFile(saved, source);
      assert.equal(fileTabs().length, 1, 'opening the file again reuses its tab');
      assert.throws(() => shower.showFile(vscode.Uri.file('notes.txt'), source), /PNG, JPEG, SVG, PDF and TIFF/);
      [...shower.fileViews.keys()][0].dispose();
      assert.equal(shower.fileViews.size, 0);
      await tabs(0);
    } finally {
      script.dispose();
      await vscode.workspace.fs.delete(saved);
    }
    const range = {version: source.version, start: prefix.length, end: prefix.length + code.length};
    viewer.selectSource(panel, range);
    assert.equal(viewer.sourceId, undefined, 'a non-Source tab cannot supply a Source selection');
    assert.throws(() => viewer.sourceTarget(viewer.sourceRevision), /changed Source selection/);
    assert.equal(viewer.sourceText(source, range).code, code);
    viewer.selectSource(panel);
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(fixture));
    viewer.viewer = panel;
    viewer.panels.set(panel, doc);
    const selection = {search: 'old', down: false, filters: []};
    const table = {
      title: 'df',
      row: 0,
      col: 0,
      rows: 1,
      cols: 1,
      total: 2,
      names: ['1'],
      columns: [{name: 'x', kind: 'character', cells: ['old']}]
    };
    viewer.applySelection(table, selection);
    const before = viewer.viewId;
    const request = {...selection, row: 0, col: 0, search: 'new'};
    const loading = viewer.refreshTable(panel, doc, request);
    assert.equal(viewer.viewId, undefined);
    pending.reject(new Error('refresh failed'));
    await assert.rejects(loading, /refresh failed/);
    assert.ok(viewer.viewId && viewer.viewId !== before);
    const previous = viewer.inspect('data');
    assert.equal(previous.stale, true);
    assert.throws(() => viewer.fullTableRequest(), /Refresh/);
    assert.equal(previous.search, 'old');
    assert.deepEqual(previous.columns[0].cells, ['old']);
    pending = Promise.withResolvers<Json>();
    pending.resolve({table: {...table, names: ['2'], columns: [{name: 'x', kind: 'character', cells: ['new']}]}});
    await viewer.refreshTable(panel, doc, request);
    const skipped = viewer.generation;
    assert.equal(viewer.viewId, undefined);
    assert.throws(() => viewer.inspect('data'), /No confirmed table/);
    await assert.rejects(viewer.refreshTable(panel, doc, {...request, row: -1}), /Invalid table window/);
    viewer.displayed(panel, skipped);
    assert.equal(viewer.inspect('data').search, 'old');
    assert.equal(viewer.inspect('data').stale, true);
    await viewer.refreshTable(panel, doc, request);
    viewer.displayed(panel, viewer.generation);
    const current = viewer.inspect('data');
    assert.equal(current.stale, false);
    assert.equal(viewer.fullTableRequest().search, 'new');
    assert.equal(current.search, 'new');
    assert.deepEqual(current.columns[0].cells, ['new']);
    pending = Promise.withResolvers<Json>();
    const obsolete = viewer.refreshTable(panel, doc, request);
    viewer.applySelection(table, selection);
    pending.reject(new Error('late failure'));
    await obsolete;
    assert.equal(viewer.inspect('data').stale, false);
    assert.equal(viewer.inspect('data').search, 'old');
  } finally {
    panel.dispose();
  }
  await vscode.commands.executeCommand('workbench.action.focusFirstEditorGroup');
  const owner = {};
  const beforePrompt = ui.executionRevision;
  ui.status('continuation', '', session, {panel: owner, id: 7});
  ui.checkPrompt(owner, 7);
  assert.throws(() => ui.checkPrompt({}, 7), /original tab/);
  assert.throws(() => ui.checkPrompt(owner, 6), /prompt changed/);
  assert.throws(() => ui.checkPrompt(undefined, undefined), /prompt changed/);
  ui.status('ready', '', session);
  assert.notEqual(ui.executionRevision, beforePrompt, 'cancelling must not revive a pending approval');
  assert.throws(() => ui.checkPrompt(owner, 7), /prompt changed/);
  const command = {
    type: 'command',
    id: 1,
    origin: 'user',
    fromSource: true,
    text: 'model <- lm(mpg ~ wt, df)',
    started: '2026-12-14T07:24:00.000Z',
    status: 'running'
  };
  ui.log(command);
  ui.finish(command, 'completed', 12, {cpuMs: 0, pages: ['p1', 'p2'], plot: 'p3'});
  ui.update(
    {
      objects: [
        {name: 'model', kind: 'lm'},
        {name: 'x', kind: 'integer', length: 1, sample: '42'}
      ],
      count: 3
    },
    undefined,
    command
  );
  assert.equal(ui.binding('x').sample, '42');
  assert.ok(!('sample' in ui.inspect('environment').objects[1]));
  assert.equal(ui.binding('model').kind, 'lm');
  const deferred = Promise.withResolvers<Json>();
  const old = ui.expand('model', () => deferred.promise, 'agent');
  assert.equal(ui.inspect('environment').expanded, 'model');
  assert.throws(() => ui.checkObject('unlisted'), /unavailable/);
  ui.invalidateApprovals();
  const detail = {total: 1, fields: [{name: 'coefficients', kind: 'double', preview: '3, 5'}]};
  deferred.resolve({detail});
  await assert.rejects(old, /Object changed/);
  assert.deepEqual(await ui.expand('model', async () => ({detail}), 'agent'), {name: 'model', ...detail});
  assert.throws(() => ui.binding('unlisted'), /incomplete/);
  const failed = {...command, id: 2, origin: 'agent', text: 'stop("ø")', status: 'running', durationMs: undefined};
  ui.log(failed);
  ui.finish(failed, 'error', 45, {cpuMs: 16});
  ui.log({type: 'error', text: 'ø'});
  assert.deepEqual(ui.inspect('history').commands.slice(0, 1), [
    {
      id: 2,
      origin: 'agent',
      fromSource: true,
      started: failed.started,
      durationMs: 45,
      cpuMs: 16,
      plotPages: 0,
      status: 'error'
    }
  ]);
  assert.deepEqual(ui.inspect('console').entries.slice(-2), [
    {type: 'command', id: 2, origin: 'agent', text: 'stop("ø")'},
    {type: 'error', text: 'ø'}
  ]);
  assert.deepEqual(
    ui.inspect('history').commands.map((c: Json) => c.origin),
    ['agent', 'user']
  );
  for (let id = 3; id <= 105; id++) ui.log({...command, id, text: 'x <- ' + id});
  assert.deepEqual(ui.inspect('history').commands.at(-1), {
    id: 1,
    origin: 'user',
    fromSource: true,
    started: command.started,
    durationMs: 12,
    cpuMs: 0,
    plotPages: 3,
    status: 'completed'
  });
  assert.equal(ui.inspect('console').entries[0].text, command.text);
  assert.equal(ui.inspect('history').commands.length, 105);
  ui.reset();
  assert.deepEqual(ui.inspect('history').commands, []);
  assert.equal(ui.binding('model'), undefined);
  for (const title of ['Før', 'Efter']) {
    const entry = {...command, id: ui.executionRevision, text: 'plot(1, main="' + title + '")'};
    ui.log(entry);
    ui.update({count: 0, plot: 'p' + title, render: {width: 1, height: 1}}, Buffer.from(title), entry);
  }
  const latest = ui.plotId;
  const allowed = () => {};
  const before = await ui.inspectPlot('previous', true, allowed);
  assert.ok(before.content[1] instanceof vscode.LanguageModelDataPart);
  assert.equal(Buffer.from(before.content[1].data).toString(), 'Før');
  assert.equal(JSON.parse(before.content[0].value).command, 'plot(1, main="Før")');
  await assert.rejects(ui.inspectPlot('previous', false, allowed), /No such plot/);
  const after = await ui.inspectPlot('next', false, allowed);
  assert.equal(JSON.parse(after.content[0].value).command, undefined);
  assert.notEqual(latest, ui.plotId, 'leaving and returning expires prior approval');
  const selected = ui.plotId;
  ui.log({...command, id: ui.executionRevision, text: 'x <- 42'});
  assert.notEqual(selected, ui.plotId, 'an intervening command expires plot approval');
  try {
    await settings.update('sharedSurfaces', ['plot'], vscode.ConfigurationTarget.Global);
    await assert.rejects(ui.inspectPlot('previous', true, allowed), /no longer shared/);
    assert.equal(ui.plotTarget().page, 2);
    const png = new Uint8Array(1024 * 1024 + 1);
    ui.update({count: 0, plot: 'large', render: {width: 1, height: 1}}, png, command);
    const largePlot = ui.plotId;
    const image = (await ui.inspectPlot(undefined, false, allowed)).content[1].data;
    assert.ok(
      image.buffer === png.buffer && image.byteOffset === png.byteOffset && image.byteLength === png.byteLength,
      'Native image part must reuse the whole approved PNG allocation'
    );
    assert.equal(ui.plotId, largePlot);
    // An earlier page of a run has no image until it is drawn. Sharing draws it first.
    const renders: Json[] = [];
    let draw = Promise.withResolvers<Json>();
    const pages = new Workbench(
      ui.root,
      () => true,
      undefined,
      (command: Json) => {
        renders.push(command.render);
        return draw.promise;
      }
    );
    pages.update(
      {count: 0, pages: ['p1'], plot: 'p2', render: {width: 7, height: 5, scale: 1, colors: null}},
      Buffer.from('p2'),
      command
    );
    await assert.rejects(pages.inspectPlot('previous', false, allowed), /Open Plots to draw this page/);
    assert.equal(pages.plotTarget().page, 2, 'a refused share keeps the selection');
    const pagePanel = vscode.window.createWebviewPanel('r4vs.data', 'Plots: test', vscode.ViewColumn.Beside);
    try {
      pages.panels.set(pagePanel, await vscode.workspace.openTextDocument({content: 'plot(1)'}));
      const shared = pages.inspectPlot('previous', false, allowed);
      draw.resolve({count: 0, image: Buffer.from('p1'), render: {width: 7, height: 5, scale: 1}});
      const drawn = await shared;
      assert.equal(Buffer.from(drawn.content[1].data).toString(), 'p1');
      assert.deepEqual(renders, [{plot: 'p1', width: 7, height: 5, scale: 1, pane: false}]);
      assert.equal(JSON.parse(drawn.content[0].value).page, 1, 'the shared page is now selected');
      draw = Promise.withResolvers<Json>();
      pages.update(
        {count: 0, pages: ['p3'], plot: 'p4', render: {width: 7, height: 5, scale: 1, colors: null}},
        Buffer.from('p4'),
        command
      );
      const stale = pages.inspectPlot('previous', false, allowed);
      pages.update(
        {count: 0, plot: 'p5', render: {width: 7, height: 5, scale: 1, colors: null}},
        Buffer.from('p5'),
        command
      );
      // Returning to p4 must not revive the approval for its previous page.
      await pages.plotAction({action: 'prev', id: pages.plotMessage().id}, pagePanel);
      draw.resolve({count: 0, image: Buffer.from('p3'), render: {width: 7, height: 5, scale: 1}});
      await assert.rejects(stale, /plot has changed. Nothing was shared/);
      assert.equal(pages.currentPlot().id, 'p4');
      assert.equal(pages.plots[2].shared, false);
      const fresh = await pages.inspectPlot('previous', false, allowed);
      assert.equal(Buffer.from(fresh.content[1].data).toString(), 'p3');
      assert.equal(JSON.parse(fresh.content[0].value).total, 5);
      // Sharing, approval or the session can change while drawing. Nothing is shared or selected then.
      draw = Promise.withResolvers<Json>();
      pages.update(
        {count: 0, pages: ['p6'], plot: 'p7', render: {width: 7, height: 5, scale: 1, colors: null}},
        Buffer.from('p7'),
        command
      );
      const revoked = pages.inspectPlot('previous', false, () => {
        throw new Error('Sharing revoked');
      });
      draw.resolve({count: 0, image: Buffer.from('p6'), render: {width: 7, height: 5, scale: 1}});
      await assert.rejects(revoked, /Sharing revoked/);
      assert.equal(pages.plotTarget().page, pages.plotTarget().total, 'a revoked share keeps the selection');
      // A plot keeps the theme R drew it with, so a pane in another theme draws it again.
      assert.deepEqual(pages.plots.at(-1).size, {width: 7, height: 5, scale: 1});
      const colors = [0x1e1e1e, 0xcccccc];
      pages.update({count: 0, plot: 't1', render: {width: 7, height: 5, scale: 1, colors}}, Buffer.from('t1'), command);
      assert.deepEqual(pages.plots.at(-1).size, {width: 7, height: 5, scale: 1, colors});
      // Copilot is told that the image it receives is in the editor theme.
      const themed = await pages.inspectPlot(undefined, false, allowed);
      assert.match(JSON.parse(themed.content[0].value).note, /editor theme.*Saved files keep the plot's colours/);
      assert.equal(JSON.parse(drawn.content[0].value).note, undefined);
      // Remove while Zoom redraws. Neither its cached PNG nor the late reply may return.
      const size = {width: 7, height: 5, scale: 1};
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('zoom', size);
      draw.resolve({image: Buffer.from('cached'), render: size});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.viewMessage('zoom').png.toString(), 'cached');
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('zoom', {...size, width: 8});
      const late = draw;
      draw = Promise.withResolvers<Json>();
      const revision = pages.plotId;
      await assert.rejects(
        pages.removePlots('selected', revision, 'user', async () => {
          throw new Error('R is busy');
        }),
        /R is busy/
      );
      assert.equal(pages.viewMessage('zoom').png.toString(), 'cached');
      const release = Promise.withResolvers<Json>();
      const removal = pages.removePlots('selected', revision, 'agent', (query: Json) => {
        assert.deepEqual(query, {forget: {plot: 't1'}});
        return release.promise;
      });
      assert.equal(pages.currentPlot().id, 't1');
      release.resolve({count: 0});
      await removal;
      await assert.rejects(pages.removePlots('selected', revision, 'agent', assert.fail), /plot has changed/);
      assert.equal(pages.viewMessage('zoom').png, undefined);
      late.resolve({image: Buffer.from('removed'), render: {...size, width: 8}});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.viewMessage('zoom').png, undefined);
      assert.deepEqual(renders.at(-1), {plot: 'p7', ...size, width: 8, pane: false});
      draw.resolve({image: Buffer.from('replacement'), render: {...size, width: 8}});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.viewMessage('zoom').png.toString(), 'replacement');
      // An obsolete error must not strand the next render.
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('zoom', size);
      const obsolete = draw;
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('zoom', {...size, colors});
      obsolete.reject(new Error('Previous theme failed'));
      await new Promise(resolve => setImmediate(resolve));
      assert.deepEqual(renders.at(-1), {plot: 'p7', ...size, colors, pane: false});
      draw.resolve({image: Buffer.from('new theme'), render: {...size, colors}});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.viewMessage('zoom').png.toString(), 'new theme');
      pages.resizePlot('zoom', undefined);
      const pendingRemoval = Promise.withResolvers<Json>();
      const previous = pages.removePlots('selected', pages.plotId, 'user', () => pendingRemoval.promise);
      await pages.plotAction({action: 'prev', id: pages.plotMessage().id}, pagePanel);
      pendingRemoval.resolve({count: 0});
      await previous;
      assert.equal(pages.currentPlot().id, 'p6');
      assert.equal(pages.plotTarget().total, 6);
      // Navigation to an undrawn page can be refused while removal is pending.
      const failedRemoval = Promise.withResolvers<Json>();
      const removing = pages.removePlots('selected', pages.plotId, 'user', () => failedRemoval.promise);
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('zoom', size);
      draw.reject(new Error('R is busy'));
      await new Promise(resolve => setImmediate(resolve));
      draw = Promise.withResolvers<Json>();
      failedRemoval.reject(new Error('Removal refused'));
      await assert.rejects(removing, /Removal refused/);
      draw.resolve({image: Buffer.from('recovered'), render: size});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.viewMessage('zoom').png.toString(), 'recovered');
      pages.resizePlot('zoom', undefined);
      // The first PNG can arrive at R's default size and colours before the pane redraw.
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('pane', {...size, colors});
      draw.resolve({image: Buffer.from('initial'), render: {...size, colors}});
      await new Promise(resolve => setImmediate(resolve));
      draw = Promise.withResolvers<Json>();
      pages.update({count: 0, plot: 'first', render: {...size, colors: null}}, Buffer.from('white'), command);
      assert.equal(pages.plotMessage().png, undefined, 'never flash the white fallback');
      const currentTheme = pages.inspectPlot(undefined, false, allowed);
      pages.resizePlot('pane', {...size, colors});
      draw.resolve({image: Buffer.from('dark'), render: {...size, colors}});
      const visible = await currentTheme;
      assert.equal(pages.plotMessage().png.toString(), 'dark');
      assert.equal(visible.content[1].data.buffer, pages.plotMessage().png.buffer);
      assert.equal(visible.content[1].data.byteOffset, pages.plotMessage().png.byteOffset);
      assert.equal(Buffer.from(visible.content[1].data).toString(), 'dark');
      assert.equal(pages.plotMessage().shared, true);
      // A new theme supersedes a pending image, including a cached historical page.
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('pane', size);
      const outdated = pages.inspectPlot(undefined, false, allowed);
      pages.resizePlot('pane', {...size, colors});
      pages.resizePlot('pane', size);
      assert.equal(pages.plotMessage().shared, false);
      const previousTheme = draw;
      draw = Promise.withResolvers<Json>();
      previousTheme.resolve({image: Buffer.from('obsolete'), render: size});
      await assert.rejects(outdated, /theme changed/);
      assert.equal(pages.plotMessage().png, undefined);
      draw.resolve({image: Buffer.from('light'), render: size});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(pages.plotMessage().shared, false);
      assert.equal(pages.plotMessage().png.toString(), 'light');
      draw = Promise.withResolvers<Json>();
      const wrongTheme = pages.inspectPlot('previous', false, allowed);
      draw.resolve({image: Buffer.from('wrong'), render: {...size, colors}});
      await assert.rejects(wrongTheme, /no matching plot image/);
      assert.equal(pages.plotMessage().png.toString(), 'light');
      draw = Promise.withResolvers<Json>();
      const historical = pages.inspectPlot('previous', false, allowed);
      draw.resolve({image: Buffer.from('history in light'), render: size});
      const updated = await historical;
      assert.equal(Buffer.from(updated.content[1].data).toString(), 'history in light');
      assert.equal(pages.plotMessage().png.toString(), 'history in light');
      // Changing back before the reply must also finish Drawing plot in the webview.
      const displayed: Json[] = [];
      pages.broadcast = (message: Json) => {
        if (message.type === 'plot') displayed.push(message.png?.toString());
      };
      draw = Promise.withResolvers<Json>();
      pages.update({count: 0, plot: 'return', render: {...size, colors}}, Buffer.from('original'), command);
      pages.resizePlot('pane', {...size, colors});
      draw.resolve({image: Buffer.from('obsolete'), render: size});
      await new Promise(resolve => setImmediate(resolve));
      assert.deepEqual(displayed, [undefined, 'original']);
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('pane', size);
      draw.reject(new Error('Device unavailable'));
      await new Promise(resolve => setImmediate(resolve));
      pages.resizePlot('pane', {...size, colors});
      draw = Promise.withResolvers<Json>();
      pages.resizePlot('pane', size);
      draw.resolve({image: Buffer.from('retry'), render: size});
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(displayed.at(-1), 'retry');
    } finally {
      pagePanel.dispose();
      // Status requires the workbench. VS Code may have shown an edited draft in front of it.
      await vscode.commands.executeCommand('workbench.action.focusFirstEditorGroup');
      await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(fixture));
      // The active tab is reported after the panel closes.
      const settled = Date.now() + 5000;
      while ((vscode.window.tabGroups.activeTabGroup.activeTab?.input as Json)?.viewType !== 'r4vs.workbench') {
        assert.ok(Date.now() < settled, 'The workbench tab did not become active');
        await new Promise(resolve => setImmediate(resolve));
      }
    }
    // Both origins remove a real recording. Close the submitting panel before R replies.
    const script = await vscode.workspace.openTextDocument(vscode.Uri.file(fixture));
    const created = await live.run('plot(1); plot(2)', script, session);
    const settledPlots = async () => {
      const deadline = Date.now() + 10000;
      while (live.rendering) {
        assert.ok(Date.now() < deadline, 'Plot rendering did not settle');
        await new Promise(resolve => setImmediate(resolve));
      }
      return status();
    };
    const pair = await settledPlots();
    assert.equal(pair.total, 2);
    const sender = vscode.window.createWebviewPanel('r4vs.data', 'Removal test', {
      viewColumn: vscode.ViewColumn.Beside,
      preserveFocus: true
    });
    live.panels.set(sender, script);
    const removed = live.removePlots('selected', pair.plot, 'user', (query: Json) =>
      live.run(query, script, session, sender)
    );
    live.panels.delete(sender);
    sender.dispose();
    await removed;
    const remaining = await settledPlots();
    assert.equal(remaining.total, 1);
    // Plots can start a redraw at any moment, and a busy R refuses without queueing anything.
    const remove = async (plot: number) => {
      const deadline = Date.now() + 10000;
      for (;;) {
        try {
          return await invoke('r4vs_remove_plot', {input: {session, plot}, toolInvocationToken: undefined});
        } catch (error) {
          if (!/R is busy/.test(String(error)) || Date.now() > deadline) throw error;
          await settledPlots();
        }
      }
    };
    await assert.rejects(remove(pair.plot), /changed plot/);
    await remove(remaining.plot);
    const empty = await status();
    assert.equal(empty.session, session);
    assert.equal(empty.plot, undefined);
    for (const plot of [...created.pages, created.plot])
      await assert.rejects(
        live.run({render: {plot, width: 300, height: 200, scale: 1, pane: false}}, script, session),
        /no longer available/
      );
    const clearPlots = (plot: number) =>
      invoke('r4vs_clear_plots', {input: {session, plot}, toolInvocationToken: undefined});
    const plotHistory = await live.run('plot(3); plot(4); plot(5)', script, session);
    const beforeClear = await settledPlots();
    assert.equal(beforeClear.total, 3);
    assert.match(live.plotRemoval('history').detail, /all 3 plots/);
    await assert.rejects(clearPlots(remaining.plot), /changed plot/);
    await clearPlots(beforeClear.plot);
    const cleared = await status();
    assert.equal(cleared.session, session);
    assert.equal(cleared.plot, undefined);
    for (const plot of [...plotHistory.pages, plotHistory.plot])
      await assert.rejects(
        live.run({render: {plot, width: 300, height: 200, scale: 1, pane: false}}, script, session),
        /no longer available/
      );
    const newPlot = await live.run('plot(6)', script, session);
    assert.notEqual(newPlot.plot, created.pages[0]);
    const replacement = await settledPlots();
    assert.equal(replacement.total, 1);
    await settings.update('sharedSurfaces', [], vscode.ConfigurationTarget.Global);
    await assert.rejects(clearPlots(replacement.plot), /Sharing disabled/);
    const current = await status();
    assert.equal(current.session, session);
    assert.equal(current.workingDirectory, undefined, 'an unshared Console keeps the folder private');
    assert.equal(current.rVersions, undefined, 'and the paths of installed R');
    assert.notEqual(current.revision, revision);
    await assert.rejects(
      invoke('r4vs_execute', {
        input: {session, revision: current.revision, create: 'new_model', code: 'new_model <- 42'},
        toolInvocationToken: undefined
      }),
      /Environment sharing disabled/
    );
    await assert.rejects(inspect({surface: 'console'}), /Sharing disabled/);
    await assert.rejects(inspect({surface: 'history', revision: current.revision}), /Sharing disabled/);
    await assert.rejects(inspect({surface: 'source', source: 1, revision: current.revision}), /Sharing disabled/);
    await assert.rejects(
      inspect({surface: 'source', feedback: 1, fixDelimiter: true, revision: current.revision}),
      /Sharing disabled/
    );
    await assert.rejects(runSelection({source: 1, revision: current.revision}), /Sharing disabled/);
    await assert.rejects(inspect({surface: 'plot', plot: 1}), /Sharing disabled/);
    await assert.rejects(
      invoke('r4vs_remove_plot', {input: {session, plot: 1}, toolInvocationToken: undefined}),
      /Sharing disabled/
    );
    await assert.rejects(
      invoke('r4vs_export_plot', {
        input: {session, plot: 1, format: 'png', width: 800, height: 600, path: 'figures/plot.png'},
        toolInvocationToken: undefined
      }),
      /Sharing disabled/
    );
    await assert.rejects(control('start', 1), /Sharing disabled/);
  } finally {
    await settings.update('sharedSurfaces', undefined, vscode.ConfigurationTarget.Global);
  }
  await assert.rejects(Promise.resolve(vscode.commands.executeCommand('r4vs.start')), /already running/);
  const app = vscode.Uri.file(path.join(path.dirname(fixture), 'app.R'));
  await vscode.commands.executeCommand('vscode.open', app, {preview: false});
  const idle = (await status()).shiny;
  assert.equal(idle.action, 'start');
  const source = vscode.window.tabGroups.activeTabGroup;
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(fixture), {viewColumn: vscode.ViewColumn.Beside});
  const other = vscode.window.tabGroups.activeTabGroup;
  assert.notEqual(source, other);
  await vscode.commands.executeCommand('workbench.action.focusFirstEditorGroup');
  const confirmed = (await status()).shiny;
  assert.notEqual(confirmed.revision, idle.revision);
  await vscode.commands.executeCommand('workbench.action.focusSecondEditorGroup');
  await vscode.commands.executeCommand('workbench.action.focusFirstEditorGroup');
  await assert.rejects(control('start', confirmed.revision), /refresh Shiny status/);
  const groups = new Set(vscode.window.tabGroups.all);
  const placement = () => vscode.workspace.getConfiguration('workbench.browser').get('newTabPlacement');
  const beforeLaunch = placement();
  const launch = async () => {
    await vscode.commands.executeCommand('r4vs.runApp');
    assert.equal(placement(), beforeLaunch);
    assert.ok(source.tabs.some(tab => (tab.input as Json)?.uri?.toString() === app.toString()));
    const browser = vscode.window.tabGroups.all.find(
      g => !groups.has(g) && g.tabs.length === 1 && g.tabs[0]!.input == null
    );
    assert.ok(browser, 'expected a separate browser group');
    return browser;
  };
  const expectWindowClosed = async (close: () => Thenable<unknown>) => {
    const closed = Promise.withResolvers<void>();
    const listener = vscode.window.tabGroups.onDidChangeTabGroups(() => {
      if (vscode.window.tabGroups.all.length === groups.size) closed.resolve();
    });
    const timeout = setTimeout(() => closed.reject(new Error('Browser group did not close')), 10000);
    try {
      await close();
      await closed.promise;
    } finally {
      clearTimeout(timeout);
      listener.dispose();
    }
  };
  try {
    const browser = await launch();
    await expectWindowClosed(() => vscode.window.tabGroups.close(browser));
    await vscode.commands.executeCommand('workbench.action.focusSecondEditorGroup');
    assert.equal((vscode.window.tabGroups.activeTabGroup.activeTab?.input as Json)?.uri?.fsPath, fixture);
    assert.equal((await status()).shiny.action, undefined, 'unrelated scripts cannot control a running app');
    await vscode.commands.executeCommand('workbench.action.focusFirstEditorGroup');
    assert.equal((vscode.window.tabGroups.activeTabGroup.activeTab?.input as Json)?.uri?.toString(), app.toString());
    const live = await status();
    assert.equal(live.session, session);
    assert.equal(live.busy, false);
    assert.equal(live.shiny.phase, 'running');
    assert.equal(live.shiny.action, 'stop');
    assert.ok(!JSON.stringify(live).includes('127.0.0.1'));
    await assert.rejects(control('stop', idle.revision), /refresh Shiny status/);
    await assert.rejects(Promise.resolve(vscode.commands.executeCommand('r4vs.runApp')), /Stop the current Shiny/);
  } finally {
    await vscode.commands.executeCommand('r4vs.stopApp');
  }
  assert.equal((await status()).shiny.phase, 'idle');
  try {
    await launch();
    await expectWindowClosed(() => vscode.commands.executeCommand('r4vs.stopApp'));
    assert.ok(source.tabs.some(tab => (tab.input as Json)?.uri?.toString() === app.toString()));
    assert.ok(other.tabs.some(tab => (tab.input as Json)?.uri?.fsPath === fixture));
  } finally {
    await vscode.commands.executeCommand('r4vs.stopApp');
  }
  // A preview runs in its own process, so Copilot can read it while the Console runs code.
  await vscode.commands.executeCommand('vscode.open', report, {preview: false});
  const reopened = Date.now() + 15000;
  let viewed;
  do {
    viewed = (await status()).preview;
    assert.ok(Date.now() < reopened, 'Missing reopened preview');
  } while (!viewed?.job || viewed.running);
  const sleeping = invoke('r4vs_execute', {
    input: {session, revision: (await status()).revision, code: 'Sys.sleep(3)'},
    toolInvocationToken: undefined
  });
  try {
    const started = Date.now() + 5000;
    while (!(await status()).busy) assert.ok(Date.now() < started, 'R never became busy');
    const shared = await inspect({surface: 'source', preview: (await status()).preview.id, previewAction: 'inspect'});
    assert.match(shared.content[0].value, /"kind":"draft"/);
  } finally {
    await sleeping;
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  }
  // Stop in Chat cancels Copilot's tool call, which interrupts that call's own R request.
  const stop = new vscode.CancellationTokenSource();
  const interrupted = invoke(
    'r4vs_execute',
    {
      input: {session, revision: (await status()).revision, code: '#' + 'x'.repeat(1_000_000) + '\nSys.sleep(60)'},
      toolInvocationToken: undefined
    },
    stop.token
  ).then(
    result => result.content.map((part: Json) => part.value).join('\n'),
    error => String(error)
  );
  try {
    const started = Date.now() + 5000;
    while (!(await status()).busy) assert.ok(Date.now() < started, 'R never became busy');
    const cancelled = Date.now();
    stop.cancel();
    const answer = await interrupted;
    assert.ok(Date.now() - cancelled < 5000, 'the cancelled call returned promptly: ' + answer);
    // VS Code can settle invokeTool before R acknowledges cancellation.
    let after;
    do {
      after = await status();
      assert.equal(after.session, session);
      assert.ok(
        Date.now() - cancelled < 5000,
        'R did not return to idle after Stop: ' + JSON.stringify(after.operations)
      );
    } while (after.busy);
    const next = await invoke('r4vs_execute', {
      input: {session, revision: after.revision, code: 'cat("after interrupt")'},
      toolInvocationToken: undefined
    });
    assert.match(next.content.map((part: Json) => part.value).join('\n'), /after interrupt/);
    await assert.rejects(inspect({surface: 'history', revision: after.revision}), /stale R revision/);
    const history = await inspect({surface: 'history', revision: (await status()).revision});
    const [latest] = JSON.parse(history.content[0].value).commands;
    assert.equal(latest.origin, 'agent');
    assert.equal(latest.fromSource, false);
    assert.equal(latest.status, 'completed');
    assert.ok(Number.isSafeInteger(latest.cpuMs) && latest.cpuMs >= 0);
    assert.ok(!('text' in latest));
  } finally {
    stop.dispose();
  }
  // An edit during a data run cancels it and says so, instead of only marking the page stale.
  const slow = vscode.Uri.file(path.join(path.dirname(fixture), 'r4vs-slow-' + process.pid + '.qmd'));
  await vscode.workspace.fs.writeFile(slow, Buffer.from('# Slow\n\n```{r}\nSys.sleep(60)\n```\n'));
  try {
    await vscode.commands.executeCommand('vscode.open', slow, {preview: false});
    const waitFor = async (check: (preview: Json) => boolean, message: string) => {
      const deadline = Date.now() + 15000;
      for (;;) {
        const current = (await status()).preview;
        if (current && check(current)) return current;
        assert.ok(Date.now() < deadline, message);
      }
    };
    const draft = await waitFor(p => p.job && !p.running, 'Missing draft of the slow report');
    await inspect({surface: 'source', preview: draft.id, previewAction: 'data'});
    await waitFor(p => p.running, 'The data run did not start');
    const edit = new vscode.WorkspaceEdit();
    edit.insert(slow, new vscode.Position(0, 0), 'x');
    assert.ok(await vscode.workspace.applyEdit(edit));
    const cancelled = await waitFor(p => !p.running && p.failed, 'The edit did not cancel the data run');
    const shown = await inspect({surface: 'source', preview: cancelled.id, previewAction: 'inspect'});
    assert.match(shown.content[0].value, /Data run cancelled because the document changed/);
  } finally {
    try {
      await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor');
    } finally {
      await vscode.workspace.fs.delete(slow);
    }
  }
  // The form and Copilot give values for one run. Neither changes the report, and a password is not kept.
  const given = vscode.Uri.file(path.join(path.dirname(fixture), 'r4vs-given-' + process.pid + '.Rmd'));
  const declared = '---\nparams:\n  n: 5\n  kode: {value: "", input: password}\n---\n\n`r params$n * 6` slut\n';
  await vscode.workspace.fs.writeFile(given, Buffer.from(declared));
  // The written page must not open outside the test.
  const {show} = DocumentPreview.prototype;
  DocumentPreview.prototype.show = async () => {};
  try {
    await vscode.commands.executeCommand('vscode.open', given, {preview: false});
    const settled = async (check: (preview: Json) => boolean) => {
      const deadline = Date.now() + 30000;
      for (;;) {
        const current = (await status()).preview;
        if (current?.job && !current.running && check(current)) return current;
        assert.ok(Date.now() < deadline, 'The report did not settle: ' + JSON.stringify(current));
      }
    };
    await settled(() => true);
    const shown = live.report;
    assert.equal(shown.doc.uri.path, given.path);
    await shown.act('parameters');
    await settled(() => shown.secret.size > 0);
    const {version} = shown.doc;
    await assert.rejects(shown.knit('html', version - 1, []), /changed while the form was open/);
    await assert.rejects(shown.knit('data', version, []), /Invalid parameters/);
    const written = async (number: string) => {
      const {file} = await settled(p => p.file || p.failed);
      assert.ok(file, shown.error);
      const page = await vscode.workspace.fs.readFile(vscode.Uri.file(given.fsPath.replace(/Rmd$/, 'html')));
      assert.match(Buffer.from(page).toString(), new RegExp(number + ' slut'));
      return file.parameters;
    };
    const values = [
      ['n', 7],
      ['kode', 'hemmelig']
    ];
    await shown.knit('html', version, values);
    assert.deepEqual(await written('42'), ['n', 'kode']);
    assert.deepEqual(shown.chosen, {n: 7});
    assert.doesNotMatch(JSON.stringify(await status()), /hemmelig/);
    const agent = async (input: Json) => inspect({surface: 'source', preview: (await status()).preview.id, ...input});
    await assert.rejects(agent({previewAction: 'parameters'}), /Read params in the document/);
    await assert.rejects(agent({previewAction: 'refresh', parameters: {n: 9}}), /Pass parameters as an object/);
    await assert.rejects(agent({previewAction: 'html', parameters: [9]}), /Pass parameters as an object/);
    await agent({previewAction: 'html', parameters: {n: 9}});
    assert.deepEqual(await written('54'), ['n']);
    assert.equal(shown.doc.getText(), declared);
    // Run Chunk defines them first, as in RStudio.
    const target = {owner: live.nextOwner, console: 'stopifnot(params$n == 5)', sourceLine: 7};
    const ran = await live.run(target, shown.doc, (await status()).session, shown.panel);
    assert.equal(ran.error, null);
  } finally {
    Object.assign(DocumentPreview.prototype, {show});
    try {
      await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor');
    } finally {
      await vscode.workspace.fs.delete(given);
      try {
        await vscode.workspace.fs.delete(vscode.Uri.file(given.fsPath.replace(/Rmd$/, 'html')));
      } catch {}
    }
  }
  // Sweave and LaTeX compile only on request. Opening and saving run nothing, and a page is refused.
  for (const [name, kind] of [
    ['.Rnw', 'sweave'],
    ['.tex', 'latex']
  ]) {
    const file = vscode.Uri.file(path.join(path.dirname(fixture), 'r4vs-kind-' + process.pid + name));
    await vscode.workspace.fs.writeFile(file, Buffer.from('<<a>>=\n1\n@\n'));
    // Only the running workbench knows what it opened.
    const {connect} = Workbench.prototype;
    let chunked;
    Workbench.prototype.connect = function (doc: vscode.TextDocument, panel: vscode.WebviewPanel, ...rest: unknown[]) {
      connect.call(this, doc, panel, ...rest);
      if (doc.uri.path === file.path) chunked = this.chunked.has(panel);
    };
    try {
      await vscode.commands.executeCommand('vscode.open', file, {preview: false});
      let opened;
      const deadline = Date.now() + 15000;
      while ((opened = (await status()).preview)?.documentKind !== kind)
        assert.ok(Date.now() < deadline, 'Missing compile status');
      assert.equal(chunked, kind === 'sweave');
      const edit = new vscode.WorkspaceEdit();
      edit.insert(file, new vscode.Position(0, 0), '% x\n');
      assert.ok(await vscode.workspace.applyEdit(edit));
      assert.ok(await (await vscode.workspace.openTextDocument(file)).save());
      opened = (await status()).preview;
      assert.deepEqual([opened.job, opened.running, opened.failed, opened.saved], [undefined, false, false, true]);
      await assert.rejects(
        inspect({surface: 'source', preview: opened.id, previewAction: 'refresh'}),
        /only compiles to PDF/
      );
    } finally {
      Workbench.prototype.connect = connect;
      try {
        await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor');
      } finally {
        await vscode.workspace.fs.delete(file);
      }
    }
  }
  // The bar's restart runs only for the session, count and listed R the user confirmed. Choosing the
  // default R clears r4vs.rPath, so R4VS follows PATH and the registry again.
  const restarts = new Workbench(ui.root, () => true);
  restarts.status('ready', '', session);
  restarts.count = 1;
  restarts.listed = [
    {version: '4.4.2', path: 'C:/R/R-4.4.2/bin/x64/Rterm.exe', default: true, current: false},
    {version: '4.6.2', path: 'C:/R/R-4.6.2/bin/x64/Rterm.exe', default: false, current: true}
  ];
  assert.deepEqual(restarts.restartTarget({session, count: 1}), {});
  assert.deepEqual(restarts.restartTarget({session, count: 1, path: 'C:/R/R-4.4.2/bin/x64/Rterm.exe'}), {
    rPath: null,
    version: '4.4.2'
  });
  assert.deepEqual(restarts.restartTarget({session, path: 'C:/R/R-4.6.2/bin/x64/Rterm.exe'}), {
    rPath: 'C:/R/R-4.6.2/bin/x64/Rterm.exe',
    version: '4.6.2'
  });
  assert.throws(() => restarts.restartTarget({session, count: 2}), /Environment changed/);
  assert.throws(() => restarts.restartTarget({session, path: 'C:/R/R-4.5.0/bin/x64/Rterm.exe'}), /no longer listed/);
  assert.throws(() => restarts.restartTarget({session: 'other', count: 1}), /session changed/);
  // Restart R ends the selected session and starts another in the same project, also while R runs.
  // Copilot's restart is refused for an old session and verified through a new one in status.
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(fixture), {preview: false});
  const running = await status();
  assert.ok(
    Array.isArray(running.rVersions) && running.rVersions.filter((r: Json) => r.current).length === 1,
    JSON.stringify(running.rVersions)
  );
  await invoke('r4vs_execute', {
    input: {session: running.session, revision: running.revision, code: 'restart_marker <- 1'},
    toolInvocationToken: undefined
  });
  const long = invoke('r4vs_execute', {
    input: {session: running.session, revision: (await status()).revision, code: 'Sys.sleep(60)'},
    toolInvocationToken: undefined
  }).then(
    () => 'returned',
    error => error.message
  );
  const busyUntil = Date.now() + 5000;
  while (!(await status()).busy) assert.ok(Date.now() < busyUntil, 'R never became busy');
  const restartTool = (input: Json) => invoke('r4vs_restart_session', {input, toolInvocationToken: undefined});
  await assert.rejects(restartTool({session: 'other'}), /session changed/);
  await assert.rejects(restartTool({session: running.session, path: fixture}), /no longer listed/);
  const restarted = JSON.parse((await restartTool({session: running.session})).content[0].value);
  assert.match(await long, /closed/);
  const fresh = await status();
  assert.equal(fresh.session, restarted.session);
  assert.notEqual(fresh.session, running.session);
  assert.deepEqual(
    fresh.rVersions.find((r: Json) => r.current)?.path,
    running.rVersions.find((r: Json) => r.current)?.path
  );
  await assert.rejects(restartTool({session: running.session}), /session changed/);
  const environment = await invoke('r4vs_inspect', {
    input: {session: fresh.session, revision: fresh.revision, surface: 'environment'},
    toolInvocationToken: undefined
  });
  assert.doesNotMatch(environment.content[0].value, /restart_marker/);
  // History keeps the command that the restart stopped, marked as such.
  const kept = await invoke('r4vs_inspect', {
    input: {session: fresh.session, revision: fresh.revision, surface: 'history'},
    toolInvocationToken: undefined
  });
  assert.match(kept.content[0].value, /stopped/);
  // VS Code saves no setting while settings.json has unsaved changes. The switch is refused and R runs on.
  const currentR = fresh.rVersions.find((r: Json) => r.current).path;
  // Selecting the default R clears this value, so there is something to save.
  await settings.update('rPath', currentR, vscode.ConfigurationTarget.Global);
  const settingsFile = await vscode.workspace.openTextDocument(userSettings);
  const unsaved = async (change: (edit: vscode.WorkspaceEdit) => void) => {
    const edit = new vscode.WorkspaceEdit();
    change(edit);
    assert.ok(await vscode.workspace.applyEdit(edit));
  };
  await unsaved(edit => edit.insert(userSettings, new vscode.Position(0, 0), ' '));
  try {
    await assert.rejects(restartTool({session: fresh.session, path: currentR}), /could not save[^]*not restarted/);
    assert.equal((await status()).session, fresh.session, 'a refused switch keeps the session');
  } finally {
    await unsaved(edit => edit.delete(userSettings, new vscode.Range(0, 0, 0, 1)));
    await settingsFile.save();
    await settings.update('rPath', undefined, vscode.ConfigurationTarget.Global);
  }
  // An R that cannot start leaves R stopped and retries nothing. Start R recovers.
  try {
    await settings.update('rPath', fixture + '.missing', vscode.ConfigurationTarget.Global);
    await assert.rejects(restartTool({session: fresh.session}), /did not restart/);
    await assert.rejects(status(), /unavailable/);
  } finally {
    await settings.update('rPath', undefined, vscode.ConfigurationTarget.Global);
  }
  await vscode.commands.executeCommand('r4vs.start');
  assert.match((await status()).session, /^[0-9a-f]{32}$/);
  // A script that VS Code opened as text at startup moves to the workbench, unless the user associated
  // its type with another editor or pinned the tab.
  const analysis = vscode.Uri.file(path.join(path.dirname(fixture), 'analysis.R'));
  const shinyApp = vscode.Uri.file(path.join(path.dirname(fixture), 'app.R'));
  const tabsOf = (uri: Json, kind: Json) =>
    vscode.window.tabGroups.all
      .flatMap(group => group.tabs)
      .filter(tab => tab.input instanceof kind && (tab.input as Json).uri.toString() === uri.toString());
  const workbenchConfig = vscode.workspace.getConfiguration('workbench');
  const associations = workbenchConfig.inspect('editorAssociations')!.globalValue;
  try {
    await vscode.window.showTextDocument(analysis, {preview: false});
    await workbenchConfig.update('editorAssociations', {'*.[rR]': 'default'}, vscode.ConfigurationTarget.Global);
    await reopenStartupFiles();
    assert.equal(tabsOf(analysis, vscode.TabInputText).length, 1, 'a chosen text editor stays');
    await workbenchConfig.update('editorAssociations', associations, vscode.ConfigurationTarget.Global);
    await vscode.commands.executeCommand('workbench.action.pinEditor');
    await reopenStartupFiles();
    assert.equal(tabsOf(analysis, vscode.TabInputText).length, 1, 'a pinned tab stays');
    await vscode.commands.executeCommand('workbench.action.unpinEditor');
    await reopenStartupFiles();
    assert.equal(tabsOf(analysis, vscode.TabInputText).length, 0);
    assert.equal(tabsOf(analysis, vscode.TabInputCustom).length, 1, 'the script opens in the workbench');
    await vscode.window.tabGroups.close(tabsOf(analysis, vscode.TabInputCustom), true);
    // A background tab moves too, and the tab the user was looking at stays in front.
    await vscode.window.showTextDocument(analysis, {preview: false});
    await vscode.window.showTextDocument(shinyApp, {preview: false});
    await reopenStartupFiles();
    for (const uri of [analysis, shinyApp]) assert.equal(tabsOf(uri, vscode.TabInputCustom).length, 1, uri.path);
    const front = vscode.window.tabGroups.activeTabGroup.activeTab;
    assert.ok(
      front?.input instanceof vscode.TabInputCustom && front.input.uri.toString() === shinyApp.toString(),
      'app.R stays in front'
    );
    for (const uri of [analysis, shinyApp])
      await vscode.window.tabGroups.close(tabsOf(uri, vscode.TabInputCustom), true);
    // The same with the front tab first and a background tab after it.
    await vscode.window.showTextDocument(shinyApp, {preview: false});
    await vscode.window.showTextDocument(analysis, {preview: false});
    await vscode.window.showTextDocument(shinyApp, {preview: false});
    await reopenStartupFiles();
    const first = vscode.window.tabGroups.activeTabGroup.activeTab;
    assert.ok(
      first?.input instanceof vscode.TabInputCustom && first.input.uri.toString() === shinyApp.toString(),
      'the front tab stays in front when it comes first'
    );
  } finally {
    await workbenchConfig.update('editorAssociations', associations, vscode.ConfigurationTarget.Global);
    for (const uri of [analysis, shinyApp])
      for (const kind of [vscode.TabInputText, vscode.TabInputCustom])
        await vscode.window.tabGroups.close(tabsOf(uri, kind), true);
  }
  const foreign = vscode.Uri.file(path.resolve(import.meta.dirname, '../../../runtime/src/session.R'));
  await vscode.commands.executeCommand('vscode.open', foreign);
  await assert.rejects(invoke('r4vs_session_status', {input: {}, toolInvocationToken: undefined}), /original project/);
  const broken = await vscode.workspace.openTextDocument({content: '# før 🌊\r\nsum(2]] + 1'});
  const offset = '# før 🌊\nsum(2'.length;
  const finding = {version: broken.version, fix: {offset, found: ']', replacement: ')'}};
  await viewer.replaceDelimiter(broken, finding);
  assert.equal(broken.getText(), '# før 🌊\r\nsum(2)] + 1');
  await assert.rejects(viewer.replaceDelimiter(broken, finding), /changed before/);
  await viewer.replaceDelimiter(broken, {
    version: broken.version,
    fix: {offset: offset + 1, found: ']', replacement: ''}
  });
  assert.equal(broken.getText(), '# før 🌊\r\nsum(2) + 1');
  console.log('R4VS host passed: workbench editor, failed start, live session, native tools, isolated Shiny');
}
