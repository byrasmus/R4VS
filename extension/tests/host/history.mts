import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Complete History (§28): metadata-only default inspection,
// origin/status filtering, refusal of query without includeCode, explicit includeCode + query search.
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for history.mts');
  const scriptPath = path.join(folder, 'work.R');
  fs.writeFileSync(scriptPath, 'x <- 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();

  // Execute a completed command and a failing command through r4vs_execute so History has distinct entries.
  await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'værdi_æøå <- 42L'});
  st = await sessionStatus();
  await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'stop("hist_boom")'});
  st = await sessionStatus();

  // 1. Default history inspection omits command code (privacy boundary).
  const metaOnly = parse(
    await invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'history'})
  );
  assert.ok(metaOnly.commands.length >= 2);
  assert.equal('text' in metaOnly.commands[0], false, 'Default history inspection must not expose command text');

  // 2. Origin and status filters work on metadata without exposing code.
  const onlyErrors = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'history',
      historyFilter: {origin: 'agent', status: 'error'}
    })
  );
  assert.equal(onlyErrors.commands.length, 1);
  assert.equal(onlyErrors.commands[0].status, 'error');
  assert.equal('text' in onlyErrors.commands[0], false);

  // 3. Query without includeCode: true is refused so unapproved command text cannot be probed.
  await assert.rejects(
    invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'history',
      historyFilter: {query: 'æøå'}
    }),
    /includeCode: true/
  );

  // 4. With includeCode: true, query searches Unicode command text and returns exact complete code.
  const withCode = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'history',
      includeCode: true,
      historyFilter: {query: 'ÆØÅ'}
    })
  );
  assert.equal(withCode.commands.length, 1);
  assert.equal(withCode.commands[0].text, 'værdi_æøå <- 42L');

  // 5. Stale revision is refused.
  await assert.rejects(
    invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision - 1,
      surface: 'history'
    }),
    /stale R revision/i
  );

  // 6. Disabled history sharing in r4vs.sharedSurfaces is refused.
  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update('sharedSurfaces', ['history'], vscode.ConfigurationTarget.Global);
    st = await sessionStatus();
    const history = parse(
      await invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'history'})
    );
    assert.ok(history.commands.length >= 2);
    assert.ok(history.commands.every((command: Json) => !('changes' in command)));
    await config.update(
      'sharedSurfaces',
      (prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'jobs']).filter(
        s => s !== 'history'
      ),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'history'}),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS history host passed');
}
