import assert from 'node:assert/strict';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {homedir, tmpdir} from 'node:os';
import path from 'node:path';
import * as vscode from 'vscode';
import {invoke, paneTabs, panesReady, parse, sessionStatus, until, waitForStatus} from './tools.mts';

// Launch with no editors. In a folder use the disposable addr package from the Build suite.
export async function run() {
  const root = vscode.workspace.workspaceFolders?.[0]?.uri;
  await until(() => vscode.workspace.isTrusted, 'Trust only the synthetic project', 90000);
  const extension = vscode.extensions.all.find(e => e.packageJSON.name === 'r4vs');
  assert.ok(extension);
  await until(() => extension.isActive, 'R4VS did not activate at startup');
  const config = vscode.workspace.getConfiguration('r4vs', root);
  assert.equal(config.inspect('autoStart')?.defaultValue, true);
  if (!config.get('autoStart')) {
    assert.deepEqual(paneTabs(), []);
    await assert.rejects(sessionStatus());
    console.log('R4VS project disabled passed');
    return;
  }
  // Do not invoke Start R here. That would hide a missing automatic start.
  await until(panesReady, 'Expected all pane rows without opening Source', 30000);
  const status = await waitForStatus(st => !st.busy && (!root || st.build?.package === 'addr'), 'Waiting for Build');
  assert.equal(path.relative(root?.fsPath ?? homedir(), status.workingDirectory), '');
  const execute = async (revision: number, code: string) =>
    parse(await invoke('r4vs_execute', {session: status.session, revision, code}));
  if (!root) {
    const script = vscode.Uri.file(path.resolve(import.meta.dirname, '../../../fixtures/muscle.R'));
    await vscode.commands.executeCommand('vscode.open', script, {preview: false});
    const after = await waitForStatus(st => !!st.caret, 'First loose script was detached from the empty window');
    assert.equal(after.session, status.session);
    assert.equal(after.workingDirectory, status.workingDirectory);
    assert.equal(after.directoryChoices.project, undefined);
    assert.equal(path.relative(path.dirname(script.fsPath), after.directoryChoices.source), '');
    await vscode.commands.executeCommand('r4vs.sourceActiveDocument');
    const other = await mkdtemp(path.join(tmpdir(), 'r4vs-loose-'));
    try {
      const second = vscode.Uri.file(path.join(other, 'second.R'));
      await writeFile(second.fsPath, 'answer <- sum(x) + 32\n');
      await vscode.commands.executeCommand('vscode.open', second, {preview: false});
      const selected = await waitForStatus(
        st => st.caret?.document === 'second.R',
        'Second loose script did not attach'
      );
      const source = (revision: number, version: number) =>
        invoke('r4vs_source_action', {
          action: 'sourceDocument',
          session: status.session,
          revision,
          version
        });
      const original = config.inspect<string[]>('sharedSurfaces')?.globalValue;
      try {
        await config.update('sharedSurfaces', ['console'], vscode.ConfigurationTarget.Global);
        const restricted = await sessionStatus();
        assert.equal(restricted.directoryChoices, undefined);
        assert.equal(restricted.caret, undefined);
        await assert.rejects(source(restricted.revision, selected.caret.version));
      } finally {
        await config.update('sharedSurfaces', original, vscode.ConfigurationTarget.Global);
      }
      const restored = await sessionStatus();
      await assert.rejects(source(restored.revision, restored.caret.version + 1));
      const sourced = parse(await source(restored.revision, restored.caret.version));
      assert.ifError(sourced.error);
      const current = await sessionStatus();
      assert.equal(current.session, status.session);
      assert.equal(current.workingDirectory, status.workingDirectory);
      assert.equal(path.relative(other, current.directoryChoices.source), '');
      assert.equal(current.directoryChoices.project, undefined);
      const check = await execute(current.revision, 'stopifnot(is.null(rstudioapi::getActiveProject()), answer == 42)');
      assert.ifError(check.error);
    } finally {
      await rm(other, {recursive: true, force: true});
    }
  } else {
    const script = vscode.Uri.joinPath(root, 'R', 'add.R');
    const doc = await vscode.workspace.openTextDocument(script);
    const edit = new vscode.WorkspaceEdit();
    edit.insert(script, new vscode.Position(0, 0), '# unsaved\n');
    assert.ok(await vscode.workspace.applyEdit(edit));
    const denied = await execute(status.revision, 'devtools::load_all()');
    assert.ok(denied.error);
    assert.ok(doc.isDirty);
    assert.ok(await doc.save());
    const loaded = await execute(
      (await sessionStatus()).revision,
      'stopifnot(!"package:addr" %in% search()); devtools::load_all()'
    );
    assert.ifError(loaded.error);
    const after = await sessionStatus();
    assert.equal(after.session, status.session);
    const result = await execute(after.revision, 'stopifnot(identical(add(10, 32), 42))');
    assert.ifError(result.error);
    await vscode.commands.executeCommand('vscode.open', script);
    assert.equal((await sessionStatus()).session, status.session);
    const outside = vscode.Uri.file(path.resolve(import.meta.dirname, '../../../fixtures/muscle.R'));
    await vscode.commands.executeCommand('vscode.open', outside, {preview: false});
    await assert.rejects(sessionStatus());
    await vscode.commands.executeCommand('vscode.open', script);
    assert.equal((await sessionStatus()).session, status.session);
  }
  console.log('R4VS project startup passed');
}
