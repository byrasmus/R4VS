import assert from 'node:assert/strict';
import fs from 'node:fs';
import {createRequire} from 'node:module';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, until, waitForSession, waitForStatus, type Json} from './tools.mts';

// End-to-end Extension Host test for package Build actions (Install + restart + library(),
// failed Install preserving live session, Clean and Install, Source/Binary archives, and refusals).
// Open a saved one-folder workspace so adding a folder does not relaunch the Extension Host.
// R_LIBS_USER must point to a disposable library.
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable R package workspace folder for build.mts');
  const script = vscode.Uri.file(path.join(folder, 'R', 'add.R'));
  await vscode.commands.executeCommand('vscode.open', script, {preview: false});
  let st = await waitForSession(st => st.build?.package === 'addr');
  assert.ok(st.build.loadAll.includes('devtools::load_all('), st.build.loadAll);
  assert.equal(st.build.installCommand, `R CMD INSTALL --no-multiarch --with-keep.source ${path.basename(folder)}`);
  assert.equal(
    st.build.cleanInstallCommand,
    `R CMD INSTALL --preclean --no-multiarch --with-keep.source ${path.basename(folder)}`
  );
  const oldSession = st.session;
  const config = vscode.workspace.getConfiguration('r4vs');
  const original = config.inspect<string[]>('sharedSurfaces')?.globalValue;
  try {
    await config.update('sharedSurfaces', ['build'], vscode.ConfigurationTarget.Global);
    await assert.rejects(
      invoke('r4vs_build', {session: oldSession, revision: st.build.revision, action: 'install'}),
      /Sharing disabled/
    );
  } finally {
    await config.update('sharedSurfaces', original, vscode.ConfigurationTarget.Global);
  }

  // 1. Stale revision and cancellation are refused before starting.
  await assert.rejects(
    invoke('r4vs_build', {session: oldSession, revision: st.build.revision + 99, action: 'install'}),
    /Refresh session status/
  );
  const cts = new vscode.CancellationTokenSource();
  cts.cancel();
  try {
    await assert.rejects(
      invoke('r4vs_build', {session: oldSession, revision: st.build.revision, action: 'install'}, cts.token),
      /Cancel+ed/
    );
  } finally {
    cts.dispose();
  }

  // 2. A failed Install keeps the live R session and its Global Environment objects untouched.
  // Changing what is shared ends every earlier approval.
  st = await sessionStatus();
  await invoke('r4vs_execute', {session: oldSession, revision: st.revision, code: 'keep_me <- 99L'});
  const originalSource = fs.readFileSync(script.fsPath, 'utf8');
  const doc = await vscode.workspace.openTextDocument(script);
  const replaceDoc = async (text: string, save: boolean) => {
    const edit = new vscode.WorkspaceEdit();
    const full = new vscode.Range(doc.positionAt(0), doc.positionAt(doc.getText().length));
    edit.replace(script, full, text);
    assert.ok(await vscode.workspace.applyEdit(edit));
    if (save) assert.ok(await doc.save());
  };
  await replaceDoc('add <- function(a, b) {\n', true);
  const beforeFail = await sessionStatus();
  const failed = parse(
    await invoke('r4vs_build', {session: oldSession, revision: beforeFail.build.revision, action: 'install'})
  );
  assert.equal(failed.phase, 'failed', JSON.stringify(failed));
  assert.equal(failed.restarted, false);
  const afterFail = await sessionStatus();
  assert.equal(afterFail.session, oldSession, 'Failed Install must never restart R');
  const kept = parse(
    await invoke('r4vs_execute', {session: afterFail.session, revision: afterFail.revision, code: 'keep_me'})
  );
  assert.match(kept.output, /99/);

  // 3. Dirty unsaved file is refused on Copilot build until saved.
  await replaceDoc(originalSource, false);
  await assert.rejects(
    invoke('r4vs_build', {session: oldSession, revision: afterFail.build.revision, action: 'install'}),
    /Unsaved changes/
  );
  assert.ok(await doc.save());

  // Each install can finish on disk, but must leave the original session alive.
  const interruptRestart = async (change: () => Promise<void>, reason: RegExp) => {
    const revision = (await sessionStatus()).build.revision;
    const pending = assert.rejects(invoke('r4vs_build', {session: oldSession, revision, action: 'install'}), reason);
    await waitForStatus(current => current.build?.phase === 'running', 'Install did not start');
    await change();
    await pending;
    const preserved = await sessionStatus();
    assert.equal(preserved.session, oldSession);
    assert.equal(preserved.build.phase, 'passed');
    const value = parse(
      await invoke('r4vs_execute', {session: oldSession, revision: preserved.revision, code: 'keep_me'})
    );
    assert.match(value.output, /99/);
  };
  const description = vscode.Uri.file(path.join(folder, 'DESCRIPTION'));
  await interruptRestart(() => fs.promises.appendFile(description.fsPath, '\n'), /package or build changed/);
  const metadata = await vscode.workspace.openTextDocument(description);
  await interruptRestart(async () => {
    const edit = new vscode.WorkspaceEdit();
    edit.insert(description, new vscode.Position(0, 0), 'Encoding: UTF-8\n');
    assert.ok(await vscode.workspace.applyEdit(edit));
    assert.ok(metadata.isDirty);
  }, /Unsaved changes/);
  assert.ok(await metadata.save());
  const previous = config.inspect<string>('rPath')?.globalValue;
  try {
    await interruptRestart(async () => {
      await config.update('rPath', path.join(folder, 'missing-R'), vscode.ConfigurationTarget.Global);
    }, /configured R changed/);
  } finally {
    await config.update('rPath', previous, vscode.ConfigurationTarget.Global);
  }
  // A pane action has no agent approval to invalidate when the project changes.
  const {Workbench}: Json = createRequire(import.meta.url)('../../out/workbench.js');
  const installs = Workbench.prototype.rInstalls;
  let live: Json;
  try {
    Workbench.prototype.rInstalls = function () {
      live = this;
      return installs.call(this);
    };
    await sessionStatus();
  } finally {
    Workbench.prototype.rInstalls = installs;
  }
  assert.ok(vscode.workspace.workspaceFile, 'Run build.mts with a saved one-folder workspace');
  const revision = (await sessionStatus()).build.revision;
  const pending = assert.rejects(live.runBuild('install', oldSession, revision), /project changed/);
  await waitForStatus(current => current.build?.phase === 'running', 'Pane install did not start');
  assert.ok(vscode.workspace.updateWorkspaceFolders(1, 0, {uri: vscode.Uri.file(path.join(folder, 'R'))}));
  await until(() => vscode.workspace.workspaceFolders?.length === 2, 'Second folder did not open');
  try {
    await pending;
  } finally {
    assert.ok(vscode.workspace.updateWorkspaceFolders(1, 1));
    await until(() => vscode.workspace.workspaceFolders?.length === 1, 'Second folder did not close');
  }
  const preserved = await sessionStatus();
  assert.equal(preserved.session, oldSession);
  const value = parse(
    await invoke('r4vs_execute', {session: oldSession, revision: preserved.revision, code: 'keep_me'})
  );
  assert.match(value.output, /99/);
  const changed = await sessionStatus();

  // 4. Successful Install runs R CMD INSTALL, restarts R, runs library("addr"), and preserves the Install log.
  const installed = parse(
    await invoke('r4vs_build', {session: oldSession, revision: changed.build.revision, action: 'install'})
  );
  assert.equal(installed.phase, 'passed', JSON.stringify(installed));
  assert.equal(installed.restarted, true);
  assert.equal(installed.attached, true);
  assert.notEqual(installed.session, oldSession, 'Install must restart R to a new session');

  const installLog = parse(
    await invoke('r4vs_build', {session: installed.session, revision: installed.revision, action: 'log'})
  );
  assert.match(installLog.log, /^==> R CMD INSTALL --no-multiarch --with-keep\.source /);
  assert.match(installLog.log, /\* DONE \(addr\)/);

  const fresh = await waitForStatus(st => !st.busy, 'R did not become idle after attaching the installed package');
  assert.equal(fresh.session, installed.session);
  const exec = parse(
    await invoke('r4vs_execute', {session: fresh.session, revision: fresh.revision, code: 'add(10, 32)'})
  );
  assert.match(exec.output, /42/);

  // 5. Clean and Install also runs --preclean, restarts R, and preserves its log.
  const clean = parse(
    await invoke('r4vs_build', {session: fresh.session, revision: fresh.build.revision, action: 'cleanInstall'})
  );
  assert.equal(clean.phase, 'passed', JSON.stringify(clean));
  assert.equal(clean.restarted, true);
  assert.notEqual(clean.session, fresh.session);
  const cleanLog = parse(await invoke('r4vs_build', {session: clean.session, revision: clean.revision, action: 'log'}));
  assert.match(cleanLog.log, /^==> R CMD INSTALL --preclean --no-multiarch --with-keep\.source /);

  // 6. Build Source Package and Build Binary Package write archives without restarting R.
  const afterClean = await sessionStatus();
  const src = parse(
    await invoke('r4vs_build', {
      session: afterClean.session,
      revision: afterClean.build.revision,
      action: 'sourcePackage'
    })
  );
  assert.equal(src.phase, 'passed', JSON.stringify(src));
  const srcLog = parse(
    await invoke('r4vs_build', {session: afterClean.session, revision: src.revision, action: 'log'})
  );
  assert.match(srcLog.log, /Source package written to .*addr_0\.1\.0\.tar\.gz/);
  assert.ok(fs.existsSync(path.join(path.dirname(folder), 'addr_0.1.0.tar.gz')));

  const bin = parse(
    await invoke('r4vs_build', {session: afterClean.session, revision: src.revision, action: 'binaryPackage'})
  );
  assert.equal(bin.phase, 'passed', JSON.stringify(bin));
  const binLog = parse(
    await invoke('r4vs_build', {session: afterClean.session, revision: bin.revision, action: 'log'})
  );
  assert.match(binLog.log, /Binary package written to /);
  const finalStatus = await sessionStatus();
  assert.equal(finalStatus.session, afterClean.session, 'Source/Binary build must not restart R');

  console.log('R4VS build host passed');
}
