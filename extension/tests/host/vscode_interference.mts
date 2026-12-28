import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {
  activeTextFile,
  apart,
  isPane,
  panesReady,
  paneTabs,
  tabsOf,
  until,
  sessionStatus,
  waitForStatus,
  waitForSession,
  type Json
} from './tools.mts';

async function expectPlainText(uri: vscode.Uri, message: string) {
  await until(() => activeTextFile()?.document.uri.toString() === uri.toString(), message);
  assert.equal(tabsOf(uri, vscode.TabInputCustom).length, 0, message);
}

export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for vscode_interference.mts');
  const {tabGroups} = vscode.window;

  const scriptUri = vscode.Uri.file(path.join(folder, 'main.R'));
  const extraUri = vscode.Uri.file(path.join(folder, 'extra.py'));
  fs.writeFileSync(scriptUri.fsPath, 'x <- 42\n', 'utf8');
  fs.writeFileSync(extraUri.fsPath, 'print(42)\n', 'utf8');

  await vscode.commands.executeCommand('vscode.open', scriptUri, {preview: false});
  const initial = await waitForSession();
  const session: string = initial.session;

  await until(panesReady, 'all pane rows open in order with each tab pinned');

  // 1. r4vs.focusSource returns focus from Console back to the files group.
  await vscode.commands.executeCommand('r4vs.focusConsole');
  await until(() => isPane(tabGroups.activeTabGroup.activeTab), 'Console gains focus');
  await vscode.commands.executeCommand('r4vs.focusSource');
  await until(() => !tabGroups.activeTabGroup.tabs.some(isPane), 'r4vs.focusSource returns focus to files');

  // 2. New untitled file (Ctrl+N) opened while Console has focus moves cleanly to the files group
  // without losing unsaved edits, and keeps the live workspace session reachable by Copilot.
  await vscode.commands.executeCommand('r4vs.focusConsole');
  await until(() => isPane(tabGroups.activeTabGroup.activeTab), 'Console gains focus before Ctrl+N');
  await vscode.commands.executeCommand('workbench.action.files.newUntitledFile');
  await until(
    () => activeTextFile()?.document.uri.scheme === 'untitled',
    'untitled file moves out of Console to files'
  );
  const untitledEditor = activeTextFile()!;
  await untitledEditor.edit(eb => eb.insert(new vscode.Position(0, 0), 'draft_val <- 99\n'));
  assert.equal(
    untitledEditor.document.getText().replaceAll('\r\n', '\n'),
    'draft_val <- 99\n',
    'untitled draft edits are preserved'
  );
  assert.ok(panesReady(), 'all panes stay after Ctrl+N');
  const statusOnUntitled = await sessionStatus();
  assert.equal(statusOnUntitled.session, session, 'session stays reachable while an untitled draft is active');

  // 3. Saving an untitled draft as a new .R file via VS Code's real untitled-to-file save path
  // upgrades the plain text tab to r4vs.workbench, respects workbench.editorAssociations, and never
  // overrides an explicit plain-text reopen of an existing .R file.
  const savedScriptUri = vscode.Uri.file(path.join(folder, 'from_untitled.R'));
  const workbenchConfig = vscode.workspace.getConfiguration('workbench');
  const prevAssociations = workbenchConfig.inspect('editorAssociations')?.globalValue;
  try {
    // Discard the earlier unassociated Untitled-1 buffer cleanly before testing associated untitled save.
    await vscode.window.showTextDocument(untitledEditor.document, {viewColumn: untitledEditor.viewColumn});
    await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor');
    await until(
      () =>
        !tabGroups.all
          .flatMap(g => g.tabs)
          .some(t => t.input instanceof vscode.TabInputText && t.input.uri.scheme === 'untitled'),
      'initial untitled draft closes'
    );
    const untitledDoc = await vscode.workspace.openTextDocument(savedScriptUri.with({scheme: 'untitled'}));
    const ed = await vscode.window.showTextDocument(untitledDoc, {preview: false});
    await ed.edit(eb => eb.insert(new vscode.Position(0, 0), 'draft_val <- 99\n'));
    const saved = await vscode.workspace.save(untitledDoc.uri);
    assert.equal(saved?.toString(), savedScriptUri.toString(), 'real VS Code untitled save writes from_untitled.R');
    await until(
      () =>
        tabsOf(savedScriptUri, vscode.TabInputCustom).some(
          ({input}) => input instanceof vscode.TabInputCustom && input.viewType === 'r4vs.workbench'
        ) && !tabsOf(savedScriptUri, vscode.TabInputText).length,
      'real untitled .R save upgrades to r4vs.workbench'
    );

    // Explicit Reopen With -> Text Editor on an existing .R file must stay plain text even after edit + save.
    const existingTextUri = vscode.Uri.file(path.join(folder, 'explicit_text.R'));
    fs.writeFileSync(existingTextUri.fsPath, 'keep_text <- 1\n', 'utf8');
    await vscode.commands.executeCommand('vscode.openWith', existingTextUri, 'default', {preview: false});
    const existingDoc = await vscode.workspace.openTextDocument(existingTextUri);
    const existingEdit = new vscode.WorkspaceEdit();
    existingEdit.insert(existingDoc.uri, new vscode.Position(1, 0), 'keep_text <- 2\n');
    assert.ok(await vscode.workspace.applyEdit(existingEdit));
    assert.ok(await existingDoc.save());
    await expectPlainText(existingTextUri, 'explicit plain-text .R editor is never hijacked on save');
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');

    // Respect user's explicit workbench.editorAssociations override on a real untitled save.
    const textOnlyUri = vscode.Uri.file(path.join(folder, 'stay_text.R'));
    await workbenchConfig.update('editorAssociations', {'*.[rR]': 'default'}, vscode.ConfigurationTarget.Global);
    const stayUntitled = await vscode.workspace.openTextDocument(textOnlyUri.with({scheme: 'untitled'}));
    const stayEd = await vscode.window.showTextDocument(stayUntitled, {preview: false});
    await stayEd.edit(eb => eb.insert(new vscode.Position(0, 0), 'stay <- 1\n'));
    const savedStay = await vscode.workspace.save(stayUntitled.uri);
    assert.equal(savedStay?.toString(), textOnlyUri.toString(), 'second real untitled save writes stay_text.R');
    await expectPlainText(textOnlyUri, 'explicit default editor association is respected on real untitled save');
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  } finally {
    await workbenchConfig.update('editorAssociations', prevAssociations, vscode.ConfigurationTarget.Global);
  }

  // 4. Dragging/moving a pane tab (Plots) into the files group moves ONLY Plots back to its row
  // without evicting the user's open files or creating an extra group.
  const fileGroupBefore = tabGroups.all.find(g => !g.tabs.some(isPane))!;
  assert.ok(fileGroupBefore, 'files group exists before drag test');
  const groupsBeforeDrag = tabGroups.all.length;
  await vscode.commands.executeCommand('r4vs.focusPlots');
  await until(() => tabGroups.activeTabGroup.activeTab?.label === 'Plots', 'Plots gains focus');
  await vscode.commands.executeCommand('moveActiveEditor', {
    to: 'position',
    by: 'group',
    value: fileGroupBefore.viewColumn
  });
  await until(
    () =>
      panesReady() &&
      tabGroups.all.some(
        g => !g.tabs.some(isPane) && g.tabs.some(tab => (tab.input as Json)?.uri?.toString() === scriptUri.toString())
      ),
    'dragged Plots tab returns to its pane row in canonical order while files stay intact'
  );
  assert.equal(tabGroups.all.length, groupsBeforeDrag, 'dragging a pane tab does not spawn extra groups');

  // 5. View -> Editor Layout -> Single and Two Columns both recover the full 4-pane grid
  // (left column vertical: Files over Console; right column vertical: Env over Plots).
  const activePaneLabels = () =>
    tabGroups.all
      .filter(g => g.tabs.some(isPane))
      .map(g => g.activeTab?.label.replace('\u2060', ''))
      .sort();
  const assertFourPaneGeometry = async (label: string) => {
    const layout: Json = await vscode.commands.executeCommand('vscode.getEditorLayout');
    const info = `${label} layout=${JSON.stringify(layout)} groups=${JSON.stringify(tabGroups.all.map(g => ({col: g.viewColumn, tabs: g.tabs.map(t => t.label)})))}`;
    assert.equal(layout.orientation, 0, `${info}: top-level layout must be two columns`);
    assert.equal(layout.groups?.length, 2, `${info}: expected left and right columns`);
    assert.equal(layout.groups[0]?.groups?.length, 2, `${info}: left column must stack Files over Console`);
    assert.equal(layout.groups[1]?.groups?.length, 2, `${info}: right column must stack Environment over Plots`);
    // Neither left leaf may nest a horizontal split containing R Console beside Files.
    assert.equal(layout.groups[0].groups[0].groups, undefined, `${info}: top-left files slot must not nest panes`);
    assert.equal(layout.groups[0].groups[1].groups, undefined, `${info}: bottom-left Console slot must be a leaf`);
  };
  for (const [cmd, label] of [
    ['workbench.action.editorLayoutSingle', 'Editor Layout: Single'],
    ['workbench.action.editorLayoutTwoColumns', 'Editor Layout: Two Columns']
  ] as const) {
    await vscode.commands.executeCommand(cmd);
    try {
      await until(
        () =>
          tabGroups.all.length === 4 &&
          panesReady() &&
          JSON.stringify(activePaneLabels()) === JSON.stringify(['Environment', 'Plots', 'R Console']),
        `${label} is repaired back into 4 groups with all 11 pinned panes and primary tabs in front`
      );
    } catch (error) {
      throw new Error(
        `${(error as Error).message} | groups=${tabGroups.all.length} apart=${apart()} panes=${JSON.stringify(paneTabs())} active=${JSON.stringify(activePaneLabels())}`
      );
    }
    await assertFourPaneGeometry(label);
    const fileGroupAfter = tabGroups.all.find(g => !g.tabs.some(isPane));
    assert.ok(
      fileGroupAfter?.tabs.some(tab => (tab.input as Json)?.uri?.toString() === scriptUri.toString()),
      `open R script remains in the files group after ${label} recovery`
    );
    assert.deepEqual(
      activePaneLabels(),
      ['Environment', 'Plots', 'R Console'],
      `primary pane tabs stay in front after ${label} recovery`
    );
  }

  // 6. r4vs.closeFile refuses to close an r4vs-pane: URI and, when run with focus on Console,
  // closes the active file tab instead of closing Console.
  await vscode.commands.executeCommand('vscode.open', extraUri, {preview: false});
  await expectPlainText(extraUri, 'extra.py opens in files group');
  await vscode.commands.executeCommand('r4vs.focusConsole');
  await until(() => tabGroups.activeTabGroup.activeTab?.label === 'R Console', 'Console gains focus');
  await vscode.commands.executeCommand('r4vs.closeFile', vscode.Uri.parse('r4vs-pane:/R Console'));
  assert.equal(paneTabs().flat().length, 11, 'r4vs.closeFile refuses r4vs-pane: URI');
  await vscode.commands.executeCommand('r4vs.closeFile');
  await until(
    () => !tabGroups.all.flatMap(g => g.tabs).some(tab => (tab.input as Json)?.uri?.toString() === extraUri.toString()),
    'r4vs.closeFile from Console closes the active file tab instead of Console'
  );
  assert.equal(paneTabs().flat().length, 11, 'all 11 panes stay open after r4vs.closeFile from Console');

  // 7. Report preview under files.autoSave = "afterDelay" skips redundant renders and debounces cleanly.
  const filesConfig = vscode.workspace.getConfiguration('files');
  const prevAutoSave = filesConfig.inspect('autoSave')?.globalValue;
  const reportUri = vscode.Uri.file(path.join(folder, 'auto.qmd'));
  fs.writeFileSync(reportUri.fsPath, '---\ntitle: "Auto"\n---\n\nHello\n', 'utf8');
  try {
    await filesConfig.update('autoSave', 'afterDelay', vscode.ConfigurationTarget.Global);
    await vscode.commands.executeCommand('vscode.open', reportUri, {preview: false});
    const first = await waitForStatus(
      st => st.preview?.job && !st.preview.running && !st.preview.stale,
      'Expected the initial preview'
    );
    const firstJob = first.preview.job;
    // Saving an already-rendered unchanged version must not spawn a redundant render job.
    const reportDoc = await vscode.workspace.openTextDocument(reportUri);
    assert.ok(await reportDoc.save());
    const afterUnchangedSave = await sessionStatus();
    assert.equal(afterUnchangedSave.preview.job, firstJob, 'unchanged save does not trigger a redundant render');
    // Editing and saving under afterDelay debounces and still produces a fresh completed preview.
    const edit = new vscode.WorkspaceEdit();
    edit.insert(reportUri, new vscode.Position(5, 0), 'Updated line\n');
    assert.ok(await vscode.workspace.applyEdit(edit));
    await until(() => !reportDoc.isDirty, 'VS Code auto-saves the report');
    const updated = await waitForStatus(
      st => st.preview?.job && st.preview.job !== firstJob && !st.preview.running && !st.preview.stale,
      'Expected an updated preview after auto-save'
    );
    assert.equal(updated.preview.artifactVersion, reportDoc.version, 'debounced afterDelay save renders updated doc');
  } finally {
    await filesConfig.update('autoSave', prevAutoSave, vscode.ConfigurationTarget.Global);
  }

  // 8. IsolatedApp (Run App) launched while R Console has focus awaits panes.focusFiles() so the
  // Integrated Browser opens in its own window without fighting panes.ts settle().
  const appUri = vscode.Uri.file(path.join(folder, 'app.R'));
  fs.writeFileSync(
    appUri.fsPath,
    'library(shiny)\nshinyApp(fluidPage("r4vs-interference-test"), function(input, output) {})\n',
    'utf8'
  );
  await vscode.commands.executeCommand('vscode.open', appUri, {preview: false});
  await until(
    () =>
      apart() &&
      tabGroups.activeTabGroup.activeTab?.input instanceof vscode.TabInputCustom &&
      tabGroups.activeTabGroup.activeTab.input.uri.toString() === appUri.toString(),
    'app.R opens in r4vs.workbench'
  );
  await vscode.commands.executeCommand('r4vs.focusConsole');
  await until(() => tabGroups.activeTabGroup.activeTab?.label === 'R Console', 'Console focused before Run App');
  try {
    await vscode.commands.executeCommand('r4vs.runApp');
    const running = await waitForSession(st => st.shiny?.phase === 'running');
    assert.equal(running.shiny.phase, 'running', 'Shiny launches cleanly while Console had focus');
    assert.equal(paneTabs().flat().length, 11, 'all 11 panes stay intact after Run App');
    assert.equal(apart(), true, 'no browser or file tab stays mixed inside pane groups');
  } finally {
    await vscode.commands.executeCommand('r4vs.stopApp');
  }
  const stopped = await waitForSession(st => st.shiny?.phase === 'idle');
  assert.equal(stopped.shiny.phase, 'idle', 'Shiny stops cleanly');

  console.log('R4VS vscode interference host passed');
}
