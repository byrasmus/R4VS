import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Help search, vignettes & Copilot Help inspection (§23).
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for help.mts');
  const scriptPath = path.join(folder, 'help.R');
  fs.writeFileSync(scriptPath, 'x <- 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();

  // 1. Inspecting help without an open Help page or explicit query is refused clearly.
  await assert.rejects(
    invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'help'}),
    /No Help page is open/
  );

  // 2. Look up an exact installed topic with pkg::topic syntax -> complete Rd2txt + exact package version + exampleCode.
  const lmDoc = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'help',
      help: {topic: 'stats::lm'}
    })
  );
  assert.equal(lmDoc.package, 'stats');
  assert.equal(lmDoc.topic, 'lm');
  assert.equal(lmDoc.found, true);
  assert.equal(lmDoc.hasExamples, true);
  assert.equal(
    lmDoc.exampleCode,
    'utils::example("lm", package = "stats", character.only = TRUE, ask = FALSE, run.donttest = TRUE)'
  );
  assert.match(lmDoc.version, /^\d/);
  assert.match(lmDoc.text, /Fitting Linear Models/);
  assert.ok(lmDoc.text.length > 5000, 'Complete Rd2txt returned without truncation');

  // 3. status.help now reflects the open Help page (including hasExamples), and omitting input.help inspects it implicitly.
  st = await sessionStatus();
  assert.equal(st.help?.package, 'stats');
  assert.equal(st.help?.topic, 'lm');
  assert.equal(st.help?.hasExamples, true);
  const implicit = parse(await invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'help'}));
  assert.equal(implicit.package, 'stats');
  assert.equal(implicit.topic, 'lm');
  assert.match(implicit.text, /lm\(formula/);

  // 3b. Open Help in standalone editor tab (openInEditor: true) and run its R-generated exampleCode in live Console.
  const meanDoc = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'help',
      help: {topic: 'mean', package: 'base', openInEditor: true}
    })
  );
  assert.equal(meanDoc.hasExamples, true);
  assert.equal(meanDoc.openedInEditor, true);
  const meanTab = () => vscode.window.tabGroups.all.flatMap(g => g.tabs).find(t => t.label === 'Help: base::mean');
  assert.ok(meanTab(), 'Expected standalone Help editor tab "Help: base::mean"');
  st = await sessionStatus();
  assert.equal(st.help?.package, 'base');
  assert.equal(st.help?.topic, 'mean');
  const exRes = parse(
    await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: meanDoc.exampleCode})
  );
  assert.match(exRes.output, /mean\(/);
  const tab = meanTab();
  assert.ok(tab, 'Help closed while running examples');
  await vscode.window.tabGroups.close(tab);
  st = await sessionStatus();

  // 4. Package index returns vignettes list and full topic index.
  const gridIdx = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'help',
      help: {package: 'grid'}
    })
  );
  assert.equal(gridIdx.package, 'grid');
  assert.ok(Array.isArray(gridIdx.vignettes) && gridIdx.vignettes.some((v: Json) => v.item === 'grid'));
  assert.match(gridIdx.text, /Vignettes:/);

  // 4b. HTML vignette inspection returns complete source/documentation and updates status.help.
  const htmlVig = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'help',
      help: {package: 'jsonlite', vignette: 'json-apis'}
    })
  );
  assert.equal(htmlVig.package, 'jsonlite');
  assert.equal(htmlVig.vignette, 'json-apis');
  assert.equal(htmlVig.found, true);
  assert.ok(htmlVig.text.length > 200);
  st = await sessionStatus();
  assert.equal(st.help?.package, 'jsonlite');
  assert.equal(st.help?.vignette, 'json-apis');

  // 5. Full-text help.search() returns matching topics.
  const searched = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'help',
      help: {search: 'linear model', package: 'stats'}
    })
  );
  assert.equal(searched.search, 'linear model');
  assert.ok(searched.matches.some((m: Json) => m.package === 'stats' && m.topic === 'lm'));

  // 6. Console ?mean updates status.help; subsequent Help change invalidates prior revision for implicit inspection.
  await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: '?mean'});
  const afterMean = await sessionStatus();
  assert.equal(afterMean.help?.package, 'base');
  assert.equal(afterMean.help?.topic, 'mean');
  await invoke('r4vs_execute', {session: afterMean.session, revision: afterMean.revision, code: '?sum'});
  st = await sessionStatus();
  assert.equal(st.help?.topic, 'sum');
  assert.notEqual(st.revision, afterMean.revision);
  await assert.rejects(
    invoke('r4vs_inspect', {
      session: afterMean.session,
      revision: afterMean.revision,
      surface: 'help'
    }),
    /stale R revision/i
  );

  // 7. User Help pane navigation (bumpRevision) invalidates executionRevision and helpRevisionId.
  const {createRequire} = await import('node:module');
  const wbMod = fs.existsSync(path.resolve(import.meta.dirname, '../out/workbench.js'))
    ? '../out/workbench.js'
    : '../../out/workbench.js';
  const {Workbench}: Json = createRequire(import.meta.url)(wbMod);
  const Trial: Json = class extends Workbench {
    panes = {show: async () => {}, focusFiles: async () => {}, describeConsole: () => {}};
    deliver = async () => {};
  };
  const probeWb = new Trial(
    vscode.Uri.file(folder),
    () => true,
    async () => {},
    async () => ({count: 0}),
    async () => {},
    async () => {},
    {status: () => ({revision: 0})},
    {status: () => ({revision: 0})}
  );
  const revBefore = probeWb.executionRevision;
  const helpRevBefore = probeWb.helpRevisionId;
  await probeWb.showHelp({topic: 'lm', package: 'stats', html: '<p>lm</p>', hasExamples: true}, false, true);
  assert.equal(probeWb.executionRevision, revBefore + 1, 'User Help navigation must bump executionRevision');
  assert.equal(probeWb.helpRevisionId, helpRevBefore + 1, 'showHelp must bump helpRevisionId');

  // 7b. B1/B2/B4 regression: standalone r4vs.helpWindow tab is recognized by connected(), retains context,
  // and wins as activeHelp() / resolveHelpQuery() while focused!
  let ranHelpCmd: Json;
  const probeWinWb = new Trial(
    vscode.Uri.file(folder),
    () => true,
    async () => {},
    async (cmd: Json, _doc: Json, _sess: string, sender: Json) => {
      assert.equal(probeWinWb.connected(sender), true, 'B1: standalone helpWindow must pass connected()');
      ranHelpCmd = cmd;
      if (typeof cmd === 'object' && cmd.help) {
        return {
          count: 0,
          help: {
            topic: 'sum',
            package: 'base',
            html: '<p>sum</p>',
            hasExamples: true,
            exampleCode: 'utils::example("sum")'
          }
        };
      }
      return {count: 0};
    },
    async () => {},
    async () => {},
    {status: () => ({revision: 0})},
    {status: () => ({revision: 0})}
  );
  probeWinWb.status('ready', 'R', 's1');
  await probeWinWb.openHelpWindow({
    topic: 'mean',
    package: 'base',
    html: '<p>mean</p>',
    hasExamples: true,
    exampleCode: 'utils::example("mean", package = "base", character.only = TRUE, ask = FALSE, run.donttest = TRUE)'
  });
  const winPanel: vscode.WebviewPanel = [...probeWinWb.helpWindows.keys()][0];
  assert.ok(winPanel, 'Expected helpWindows entry');
  const winEntry = probeWinWb.helpWindows.get(winPanel);
  winEntry.ready = true;
  assert.equal(probeWinWb.connected(winPanel), true, 'B1: ready helpWindow passes connected()');
  // B4: active standalone Help tab resolves in helpTarget / resolveHelpQuery even when pane shows another page.
  await probeWinWb.showHelp({topic: 'lm', package: 'stats', html: '<p>lm</p>'}, false, false);
  assert.equal(probeWinWb.helpTarget?.topic, 'mean', 'B4: active standalone Help tab takes precedence');
  assert.equal(
    probeWinWb.resolveHelpQuery({topic: '   ', openInEditor: true}).implicit,
    true,
    'whitespace-only topic is implicit'
  );
  winPanel.dispose();
  assert.equal(probeWinWb.helpWindows.size, 0, 'Disposing helpWindow cleans up map');
  assert.equal(ranHelpCmd, undefined);

  // 8. Disabled help sharing in r4vs.sharedSurfaces is refused and hides status.help.
  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update(
      'sharedSurfaces',
      (prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'help', 'jobs']).filter(
        s => s !== 'help'
      ),
      vscode.ConfigurationTarget.Global
    );
    const hiddenStatus = await sessionStatus();
    assert.equal('help' in hiddenStatus, false, 'status.help must be omitted when help sharing is disabled');
    await assert.rejects(
      invoke('r4vs_inspect', {
        session: st.session,
        revision: hiddenStatus.revision,
        surface: 'help',
        help: {topic: 'mean'}
      }),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS help host passed');
}
