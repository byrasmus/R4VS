import * as vscode from 'vscode';
import * as path from 'node:path';
import {realpath} from 'node:fs/promises';
import {documentKind, errorMessage, hostPath, isOutsideRelative} from './runtime';

export const isRProjectFile = (name: string) => name.toLowerCase().endsWith('.rproj');

export function watchProjectFiles(currentRuntime: () => object | undefined) {
  const tabs = vscode.window.tabGroups;
  const pending = new WeakSet<vscode.Tab>();
  async function openProject(tab: vscode.Tab, uri: vscode.Uri) {
    const folder = vscode.Uri.joinPath(uri, '..');
    const roots = vscode.workspace.workspaceFolders ?? [];
    if (roots.length === 1 && roots[0]?.uri.toString() === folder.toString()) return;
    const runtime = currentRuntime();
    if (runtime) {
      const answer = await vscode.window.showWarningMessage(
        'Switch R project in this window?',
        {
          modal: true,
          detail: `Opening ${folder.fsPath} closes the current R session. Running work will stop and in-memory objects will be lost.`
        },
        'Switch Project'
      );
      if (!answer) return;
      const current = vscode.workspace.workspaceFolders ?? [];
      if (
        runtime !== currentRuntime() ||
        !vscode.workspace.isTrusted ||
        current.length !== roots.length ||
        current.some((root, index) => root.uri.toString() !== roots[index]?.uri.toString()) ||
        tabs.activeTabGroup.activeTab !== tab ||
        tab.isDirty ||
        !(tab.input instanceof vscode.TabInputText) ||
        tab.input.uri.toString() !== uri.toString()
      )
        throw new Error('The session, workspace or selected project file changed. Open the project again.');
    }
    // VS Code can still cancel the window change, for example to keep an unsaved file.
    // Let deactivation stop R only after VS Code accepts the switch.
    await vscode.commands.executeCommand('vscode.openFolder', folder, {forceReuseWindow: true});
  }
  // VS Code exposes tab state, not Explorer clicks. Keep Preview and edits local.
  // With previews disabled a single open also counts, as does a file opened by command.
  function consider(tab: vscode.Tab) {
    if (!(tab.input instanceof vscode.TabInputText)) return;
    const {uri} = tab.input;
    if (uri.scheme !== 'file' || !isRProjectFile(uri.path) || tab.isDirty || !tab.group.isActive) return;
    if (!tab.isActive || tab.isPreview) {
      pending.add(tab);
      return;
    }
    void openProject(tab, uri).catch(error =>
      vscode.window.showErrorMessage('R4VS could not open the project folder. ' + errorMessage(error))
    );
  }
  // A file passed to VS Code can already be open when onStartupFinished fires.
  // Never follow restored project tabs out of an existing workspace.
  const active = tabs.activeTabGroup.activeTab;
  if (!vscode.workspace.workspaceFolders?.length && active) consider(active);
  return tabs.onDidChangeTabs(({opened, changed}) => {
    for (const tab of opened) consider(tab);
    for (const tab of changed) if (pending.delete(tab)) consider(tab);
  });
}

export type ProjectSymbol = {
  kind: 'file' | 'function';
  name: string;
  file: string;
  uri: vscode.Uri;
  line: number; // 0-based
  column: number; // 0-based
  signature?: string;
};

export type ProjectUsage = {
  file: string;
  uri: vscode.Uri;
  line: number; // 0-based
  column: number; // 0-based
  preview: string;
  isDefinition: boolean;
};

// Follow the same selectors that VS Code uses to open Source, including mixed-case reports.
export function sourceGlob(extension: vscode.Extension<unknown>) {
  type Editor = {viewType: string; selector: {filenamePattern: string}[]};
  const editors: Editor[] = extension.packageJSON.contributes.customEditors;
  const source = editors.find(editor => editor.viewType === 'r4vs.workbench');
  if (!source) throw new Error('R4VS Source editor registration is unavailable.');
  return `**/{${source.selector.map(s => s.filenamePattern).join(',')}}`;
}
export type ProjectQuery = {project: {files: {path: string; text?: string}[]; symbol?: string}};
export type ScriptIndex = {
  error?: string;
  definitions?: Omit<ProjectSymbol, 'kind' | 'uri' | 'file'>[];
  usages?: Omit<ProjectUsage, 'uri' | 'file'>[];
};

export type ProjectSearch = {
  root: vscode.Uri | undefined;
  glob: string;
  token: vscode.CancellationToken;
  run: (query: ProjectQuery) => Promise<{project?: ScriptIndex[]}>;
};

// VS Code owns file discovery and unsaved buffers. Send saved files by path in
// one request so only R reads their contents, even in a remote workspace.
async function index({root, glob, token, run}: ProjectSearch, symbol?: string, exclude?: vscode.Uri) {
  if (root?.scheme !== 'file') throw new Error('Select a project on the R workspace host before searching.');
  const uris = await vscode.workspace.findFiles(new vscode.RelativePattern(root, glob), undefined, undefined, token);
  if (token.isCancellationRequested) throw new vscode.CancellationError();
  const documents = new Map(vscode.workspace.textDocuments.map(doc => [doc.uri.toString(), doc]));
  const files = uris
    .filter(uri => uri.toString() !== exclude?.toString())
    .sort((a, b) => a.path.localeCompare(b.path))
    .map(uri => ({
      uri,
      file: path.posix.relative(root.path, uri.path),
      index: undefined as ScriptIndex | undefined
    }));
  const scripts = files.filter(({uri}) => documentKind(uri.path) === 'script');
  if (!scripts.length) return files;
  const versions = new Map<vscode.TextDocument, number>();
  const folder = await realpath(root.fsPath);
  const request = await Promise.all(
    scripts.map(async ({uri}) => {
      const resolved = await realpath(uri.fsPath);
      if (isOutsideRelative(path.relative(folder, resolved)))
        throw new Error('Cannot read scripts outside the selected project.');
      const doc = documents.get(uri.toString());
      if (doc) versions.set(doc, doc.version);
      return {path: hostPath(resolved), text: doc?.isDirty ? doc.getText() : undefined};
    })
  );
  if (token.isCancellationRequested) throw new vscode.CancellationError();
  const {project} = await run({project: {files: request, symbol}});
  if (token.isCancellationRequested) throw new vscode.CancellationError();
  for (const [doc, version] of versions)
    if (doc.isClosed || doc.version !== version) throw new Error('A project document changed. Search again.');
  if (project?.length !== scripts.length) throw new Error('R returned an incomplete project index.');
  scripts.forEach((script, i) => {
    const result = project[i]!;
    if (result.error) throw new Error(`${script.file}: ${result.error}`);
    script.index = result;
  });
  return files;
}

export async function findProjectSymbols(
  search: ProjectSearch,
  query?: string,
  exclude?: vscode.Uri
): Promise<ProjectSymbol[]> {
  const q = query?.trim().toLowerCase() ?? '';
  const items: ProjectSymbol[] = [];
  for (const {file, uri, index: script} of await index(search, undefined, exclude)) {
    const includeFile = !q || file.toLowerCase().includes(q);
    if (includeFile) items.push({kind: 'file', name: path.posix.basename(uri.path), file, uri, line: 0, column: 0});
    for (const fn of script?.definitions ?? [])
      if (includeFile || fn.name.toLowerCase().includes(q)) items.push({kind: 'function', file, uri, ...fn});
  }
  return items;
}

export async function findProjectDefinition(search: ProjectSearch, symbol: string, exclude?: vscode.Uri) {
  const symbols = await findProjectSymbols(search, symbol, exclude);
  return symbols.find(item => item.kind === 'function' && item.name === symbol);
}

export async function findProjectUsages(search: ProjectSearch, symbol: string): Promise<ProjectUsage[]> {
  const usages: ProjectUsage[] = [];
  for (const {file, uri, index: script} of await index(search, symbol))
    for (const hit of script?.usages ?? []) usages.push({...hit, file, uri});
  return usages;
}
