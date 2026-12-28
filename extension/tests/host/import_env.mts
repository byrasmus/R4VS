import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Environment search-path switcher and Import Dataset wizard (§13, §14).
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for import_env.mts');
  const scriptPath = path.join(folder, 'imp.R');
  fs.writeFileSync(scriptPath, 'seed <- 1L\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();

  // 1. B4 regression: searchPath is already populated on startup ready BEFORE any user code runs!
  const globalEnv = parse(
    await invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'environment'})
  );
  assert.ok(Array.isArray(globalEnv.searchPath) && globalEnv.searchPath.includes('package:datasets'));

  const dsEnv = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'environment',
      env: 'package:datasets'
    })
  );
  assert.equal(dsEnv.env, 'package:datasets');
  assert.ok(dsEnv.count > 50);
  assert.ok(dsEnv.objects.some((o: Json) => o.name === 'mtcars'));

  // 2. r4vs_import_data(preview + import) on European semicolon CSV2 with Danish UTF-8 and decimal comma.
  const dataDir = path.join(folder, 'data');
  fs.mkdirSync(dataDir, {recursive: true});
  fs.writeFileSync(path.join(dataDir, 'salg_æøå.csv'), 'vare;pris\nKaffe;42,5\nTe;27,5\n', 'utf8');

  const preview = parse(
    await invoke('r4vs_import_data', {
      session: st.session,
      revision: st.revision,
      action: 'preview',
      path: 'data/salg_æøå.csv',
      format: 'csv2',
      name: 'salg',
      view: false
    })
  );
  assert.equal(preview.format, 'csv2');
  assert.equal(preview.name, 'salg');
  assert.equal(preview.exists, false);
  assert.deepEqual(preview.rows[0], ['Kaffe', '42.5']);
  assert.match(preview.code, /^salg <- utils::read\.csv2\(/);

  const imported = parse(
    await invoke('r4vs_import_data', {
      session: st.session,
      revision: st.revision,
      action: 'import',
      path: 'data/salg_æøå.csv',
      format: 'csv2',
      name: 'salg',
      view: false
    })
  );
  assert.equal(imported.imported, 'salg');
  const staleRev = st.revision;
  st = await sessionStatus();
  const sumOut = parse(
    await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'cat(sum(salg$pris))'})
  );
  assert.equal(sumOut.output.trim(), '70');

  // 3. Refusals: unattached env, outside-workspace path, stale revision, disabled environment sharing.
  st = await sessionStatus();
  await assert.rejects(
    invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'environment',
      env: 'package:nonexistent_r4vs'
    }),
    /not on the R search path/i
  );
  await assert.rejects(
    invoke('r4vs_import_data', {
      session: st.session,
      revision: st.revision,
      action: 'preview',
      path: '../outside.csv'
    }),
    /outside|project folder/i
  );
  await assert.rejects(
    invoke('r4vs_import_data', {
      session: st.session,
      revision: staleRev,
      action: 'preview',
      path: 'data/salg_æøå.csv'
    }),
    /Busy or stale R session/i
  );

  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update('sharedSurfaces', ['environment'], vscode.ConfigurationTarget.Global);
    const privateConsole = await sessionStatus();
    await assert.rejects(
      invoke('r4vs_import_data', {
        session: st.session,
        revision: privateConsole.revision,
        action: 'import',
        path: 'data/salg_æøå.csv'
      }),
      /Sharing disabled/
    );
    await config.update(
      'sharedSurfaces',
      (
        prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'help', 'packages', 'jobs']
      ).filter(s => s !== 'environment'),
      vscode.ConfigurationTarget.Global
    );
    const hiddenSt = await sessionStatus();
    await assert.rejects(
      invoke('r4vs_import_data', {
        session: hiddenSt.session,
        revision: hiddenSt.revision,
        action: 'preview',
        path: 'data/salg_æøå.csv'
      }),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS import env host passed');
}
