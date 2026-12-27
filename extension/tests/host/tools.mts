import assert from 'node:assert/strict';
import {isDeepStrictEqual} from 'node:util';
import {setImmediate} from 'node:timers/promises';
import * as vscode from 'vscode';

// Each suite asserts the returned JSON fields for its own operation.
export type Json = any;

export async function invoke(name: string, input: object, token?: vscode.CancellationToken) {
  return vscode.lm.invokeTool(name, {input, toolInvocationToken: undefined}, token);
}

export function parse(result: vscode.LanguageModelToolResult): Json {
  const first = result.content[0];
  assert.ok(first instanceof vscode.LanguageModelTextPart, 'Expected a JSON tool response');
  return JSON.parse(first.value);
}

export const isPane = (tab?: vscode.Tab) =>
  tab?.input instanceof vscode.TabInputCustom && tab.input.viewType === 'r4vs.pane';
export const apart = () => vscode.window.tabGroups.all.every(({tabs}) => tabs.every(isPane) || !tabs.some(isPane));
export function tabsOf(uri: vscode.Uri, kind: typeof vscode.TabInputText | typeof vscode.TabInputCustom) {
  return vscode.window.tabGroups.all
    .flatMap(group => group.tabs)
    .filter(({input}) => input instanceof kind && input.uri.toString() === uri.toString());
}

// VS Code updates the tab group and active text editor independently during a move.
export function activeTextFile() {
  const {
    activeTextEditor: editor,
    tabGroups: {activeTabGroup: group}
  } = vscode.window;
  const input = group.activeTab?.input;
  if (
    editor &&
    input instanceof vscode.TabInputText &&
    input.uri.toString() === editor.document.uri.toString() &&
    editor.viewColumn === group.viewColumn &&
    !group.tabs.some(isPane) &&
    apart()
  )
    return editor;
}

const expectedRows = [
  ['R Console', 'Terminal', 'Jobs'],
  ['Environment', 'History', 'Connections', 'Build'],
  ['Plots', 'Packages', 'Help', 'Viewer']
].sort();

export const paneTabs = () =>
  vscode.window.tabGroups.all
    .filter(group => group.tabs.some(isPane))
    .map(group => group.tabs.filter(isPane).map(tab => tab.label.replace('\u2060', '')))
    .sort();

export const panesReady = () =>
  apart() &&
  isDeepStrictEqual(paneTabs(), expectedRows) &&
  vscode.window.tabGroups.all.every(group => group.tabs.every(tab => !isPane(tab) || tab.isPinned));

export async function until(done: () => unknown, message: string, timeoutMs = 15000) {
  const deadline = AbortSignal.timeout(timeoutMs);
  while (!done()) {
    assert.ok(!deadline.aborted, message);
    await setImmediate();
  }
}

export async function sessionStatus() {
  return parse(await invoke('r4vs_session_status', {}));
}

// Poll only status. Never repeat an action when its result arrives late.
export async function waitForStatus(ready: (status: Json) => boolean, message: string, timeoutMs = 25000) {
  const deadline = AbortSignal.timeout(timeoutMs);
  do {
    const current = await sessionStatus();
    if (ready(current)) return current;
    await setImmediate();
  } while (!deadline.aborted);
  throw new Error(message);
}

// Join startup through the public command. An already-running session is usable
// only if the status tool independently resolves the selected project.
export async function waitForSession(ready: (status: Json) => boolean = () => true) {
  if (!vscode.workspace.isTrusted) {
    // The test runner can activate before the workspace trust decision.
    const trust = Promise.withResolvers<void>();
    const granted = vscode.workspace.onDidGrantWorkspaceTrust(() => trust.resolve());
    const timeout = setTimeout(() => trust.reject(new Error('Use a trusted disposable test workspace.')), 90000);
    try {
      if (!vscode.workspace.isTrusted) await trust.promise;
    } finally {
      clearTimeout(timeout);
      granted.dispose();
    }
  }
  try {
    await vscode.commands.executeCommand('r4vs.start');
  } catch (error) {
    try {
      await sessionStatus();
    } catch (cause) {
      throw new AggregateError([error, cause], `Could not start the test session: ${error}`);
    }
  }
  return waitForStatus(
    current => current.session && !current.busy && ready(current),
    'The selected R session did not reach the requested state.'
  );
}
