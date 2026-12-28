// rstudioapi host compatibility bridge.
// Handles synchronous hostCall RPCs from tools:rstudio in session.R using public VS Code APIs.
// RStudio Addins are permanently excluded per owner decision (2026-12-25).
import * as path from 'node:path';
import * as vscode from 'vscode';
import {hostPath, verifyPathInsideFolder} from './runtime';
import type {Jobs} from './jobs';

export type RStudioDocRange = {
  start: [number | null, number | null];
  end: [number | null, number | null];
};

export type RStudioDocContext = {
  id: string;
  path: string;
  contents: string[];
  selection: {range: {start: [number, number]; end: [number, number]}; text: string}[];
};

export type RStudioApiHost = {
  projectRoot: () => string | undefined;
  activeDocument: (id?: string) => {doc: vscode.TextDocument; context: RStudioDocContext} | undefined;
  openFileAt: (uri: vscode.Uri, line: number, column: number) => Promise<void>;
  setSelection: (id: string, range: vscode.Range) => Promise<void>;
  applyEdit: (doc: vscode.TextDocument, edits: {range: vscode.Range; text: string}[]) => Promise<boolean>;
  deferConsole: (code: string, execute: boolean, focus: boolean) => void;
  deferRestart: (command: string) => void;
  openViewer: (url: string) => Promise<void>;
  jobs: Jobs;
};

function clampPos(doc: vscode.TextDocument, pos: [number | null, number | null]): vscode.Position {
  const maxLine = Math.max(0, doc.lineCount - 1);
  const line =
    pos[0] === null || !Number.isFinite(pos[0]) ? maxLine : Math.max(0, Math.min(maxLine, Math.trunc(pos[0]) - 1));
  const lineText = doc.lineAt(line).text;
  const col =
    pos[1] === null || !Number.isFinite(pos[1])
      ? lineText.length
      : Math.max(0, Math.min(lineText.length, Math.trunc(pos[1]) - 1));
  return new vscode.Position(line, col);
}

function resolveDocById(
  host: RStudioApiHost,
  id?: unknown
): {doc: vscode.TextDocument; context: RStudioDocContext} | undefined {
  const docId = typeof id === 'string' && id.trim() ? id.trim() : undefined;
  return host.activeDocument(docId);
}

function parseFilter(filter: unknown): Record<string, string[]> | undefined {
  if (typeof filter !== 'string' || !filter.trim()) return undefined;
  const match = /\(([^)]+)\)/.exec(filter);
  if (!match) return undefined;
  const exts = match[1]!
    .split(/[;\s,]+/)
    .map(s => s.replace(/^\*\./, '').trim())
    .filter(s => s && s !== '*');
  if (!exts.length) return undefined;
  const label = filter.slice(0, match.index).trim() || 'Files';
  return {[label]: exts, 'All Files': ['*']};
}

export async function handleRStudioApiCall(
  origin: 'user' | 'agent',
  method: string,
  args: Record<string, unknown>,
  host: RStudioApiHost
): Promise<unknown> {
  if (!vscode.workspace.isTrusted) throw new Error('Trust this workspace before using rstudioapi.');

  switch (method) {
    case 'getThemeInfo': {
      const kind = vscode.window.activeColorTheme.kind;
      const dark = kind === vscode.ColorThemeKind.Dark || kind === vscode.ColorThemeKind.HighContrast;
      const name =
        kind === vscode.ColorThemeKind.HighContrast
          ? 'VS Code High Contrast'
          : kind === vscode.ColorThemeKind.HighContrastLight
            ? 'VS Code High Contrast Light'
            : dark
              ? 'VS Code Dark'
              : 'VS Code Light';
      return {
        editor: name,
        global: name,
        dark,
        foreground: dark ? 'rgb(204, 204, 204)' : 'rgb(30, 30, 30)',
        background: dark ? 'rgb(31, 31, 31)' : 'rgb(255, 255, 255)'
      };
    }

    case 'getActiveProject': {
      const root = host.projectRoot();
      return root ? hostPath(root) : null;
    }

    case 'getActiveDocumentContext':
    case 'getSourceEditorContext': {
      const found = resolveDocById(host, args.id);
      if (!found) return null;
      return found.context;
    }

    case 'insertText': {
      const found = resolveDocById(host, args.id);
      if (!found) throw new Error('No open editor document to edit.');
      const {doc, context} = found;
      const rawTexts = Array.isArray(args.text) ? args.text.map(v => String(v ?? '')) : [];
      const rawLocs = Array.isArray(args.location) ? (args.location as RStudioDocRange[]) : [];
      const edits: {range: vscode.Range; text: string}[] = [];
      if (rawLocs.length) {
        for (let i = 0; i < rawLocs.length; i++) {
          const loc = rawLocs[i]!;
          const range = new vscode.Range(clampPos(doc, loc.start), clampPos(doc, loc.end));
          const txt = rawTexts.length ? rawTexts[Math.min(i, rawTexts.length - 1)]! : '';
          edits.push({range, text: txt});
        }
      } else {
        const sel = context.selection[0];
        if (!sel) throw new Error('No current Source selection.');
        const range = new vscode.Range(clampPos(doc, sel.range.start), clampPos(doc, sel.range.end));
        edits.push({range, text: rawTexts[0] ?? ''});
      }
      if (!(await host.applyEdit(doc, edits))) throw new Error('Could not apply rstudioapi edit.');
      return null;
    }

    case 'setSelectionRanges': {
      const found = resolveDocById(host, args.id);
      if (!found) throw new Error('No open editor document.');
      const rawRanges = Array.isArray(args.ranges) ? (args.ranges as RStudioDocRange[]) : [];
      if (rawRanges.length !== 1) throw new Error('Select one range in Source.');
      const {start, end} = rawRanges[0]!;
      await host.setSelection(found.context.id, new vscode.Range(clampPos(found.doc, start), clampPos(found.doc, end)));
      return null;
    }

    case 'documentSave': {
      const found = resolveDocById(host, args.id);
      if (!found) return false;
      return found.doc.save();
    }

    case 'documentSaveAll':
      // devtools requests Save All even when there is nothing to write.
      if (origin === 'agent') {
        if (
          vscode.workspace.textDocuments.some(doc => doc.isDirty) ||
          vscode.workspace.notebookDocuments.some(doc => doc.isDirty) ||
          vscode.window.tabGroups.all.some(group => group.tabs.some(tab => tab.isDirty))
        )
          throw new Error('Save All is unavailable during agent execution. Save your changes first.');
        return true;
      }
      return vscode.workspace.saveAll(false);

    case 'navigateToFile': {
      const file = typeof args.file === 'string' ? args.file.trim() : '';
      if (!file) throw new Error('Specify a file path for navigateToFile.');
      const root = host.projectRoot();
      const abs = path.isAbsolute(file) ? path.normalize(file) : root ? path.resolve(root, file) : path.resolve(file);
      if (origin === 'agent') {
        if (!root) throw new Error('Agent navigateToFile requires an open project.');
        verifyPathInsideFolder(root, abs, {
          message: 'Agent navigateToFile cannot open files outside the project.'
        });
      }
      const line = typeof args.line === 'number' && args.line > 0 ? Math.trunc(args.line) - 1 : 0;
      const col = typeof args.column === 'number' && args.column > 0 ? Math.trunc(args.column) - 1 : 0;
      await host.openFileAt(vscode.Uri.file(abs), line, col);
      return null;
    }

    case 'sendToConsole': {
      const code = typeof args.code === 'string' ? args.code : '';
      if (!code.trim()) return null;
      if (origin === 'agent') throw new Error('Use r4vs_execute for approved Console commands.');
      if (args.execute !== false && args.echo === false)
        throw new Error('R4VS always shows executed commands in the Console.');
      host.deferConsole(code, args.execute !== false, args.focus !== false);
      return null;
    }

    case 'viewer': {
      const url = typeof args.url === 'string' ? args.url.trim() : '';
      if (!url) throw new Error('Specify a URL or local HTML path for rstudioapi::viewer().');
      if (origin === 'agent') throw new Error('Open the Viewer directly from the live R Console.');
      await host.openViewer(url);
      return null;
    }

    case 'showDialog': {
      if (origin === 'agent') throw new Error('Interactive dialogs are unavailable during agent execution.');
      const title = typeof args.title === 'string' ? args.title : 'R4VS';
      const message = typeof args.message === 'string' ? args.message : '';
      await vscode.window.showInformationMessage(title, {modal: true, detail: message});
      return null;
    }

    case 'showQuestion': {
      if (origin === 'agent') throw new Error('Interactive dialogs are unavailable during agent execution.');
      const title = typeof args.title === 'string' ? args.title : 'R4VS';
      const message = typeof args.message === 'string' ? args.message : '';
      const okLabel = typeof args.ok === 'string' && args.ok.trim() ? args.ok.trim() : 'OK';
      const cancelLabel = typeof args.cancel === 'string' && args.cancel.trim() ? args.cancel.trim() : 'Cancel';
      const choice = await vscode.window.showInformationMessage(
        title,
        {modal: true, detail: message},
        {title: okLabel, accepted: true},
        {title: cancelLabel, accepted: false, isCloseAffordance: true}
      );
      return choice?.accepted === true;
    }

    case 'showPrompt': {
      if (origin === 'agent') throw new Error('Interactive prompts are unavailable during agent execution.');
      const title = typeof args.title === 'string' ? args.title : undefined;
      const prompt = typeof args.message === 'string' ? args.message : undefined;
      const value = typeof args.default === 'string' ? args.default : undefined;
      const res = await vscode.window.showInputBox({title, prompt, value});
      return res ?? null;
    }

    case 'askForPassword': {
      if (origin === 'agent') throw new Error('rstudioapi::askForPassword() is refused during agent execution.');
      const prompt = typeof args.prompt === 'string' ? args.prompt : 'Please enter your password';
      const res = await vscode.window.showInputBox({prompt, password: true});
      return res ?? null;
    }

    case 'selectFile': {
      if (origin === 'agent') throw new Error('Interactive file dialogs are unavailable during agent execution.');
      const caption = typeof args.caption === 'string' ? args.caption : 'Select File';
      const label = typeof args.label === 'string' ? args.label : 'Select';
      const basePath = typeof args.path === 'string' && args.path.trim() ? args.path.trim() : host.projectRoot();
      const defaultUri = basePath ? vscode.Uri.file(basePath) : undefined;
      const filters = parseFilter(args.filter);
      if (args.existing === false) {
        const uri = await vscode.window.showSaveDialog({title: caption, saveLabel: label, defaultUri, filters});
        return uri?.scheme === 'file' ? hostPath(uri.fsPath) : null;
      }
      const picked = await vscode.window.showOpenDialog({
        title: caption,
        openLabel: label,
        defaultUri,
        filters,
        canSelectMany: false
      });
      return picked?.[0]?.scheme === 'file' ? hostPath(picked[0].fsPath) : null;
    }

    case 'selectDirectory': {
      if (origin === 'agent') throw new Error('Interactive directory dialogs are unavailable during agent execution.');
      const caption = typeof args.caption === 'string' ? args.caption : 'Select Directory';
      const label = typeof args.label === 'string' ? args.label : 'Select';
      const basePath = typeof args.path === 'string' && args.path.trim() ? args.path.trim() : host.projectRoot();
      const defaultUri = basePath ? vscode.Uri.file(basePath) : undefined;
      const picked = await vscode.window.showOpenDialog({
        title: caption,
        openLabel: label,
        defaultUri,
        canSelectFiles: false,
        canSelectFolders: true,
        canSelectMany: false
      });
      return picked?.[0]?.scheme === 'file' ? hostPath(picked[0].fsPath) : null;
    }

    case 'restartSession': {
      if (origin === 'agent') throw new Error('Use r4vs_restart_session for confirmed agent session restarts.');
      const command = typeof args.command === 'string' ? args.command : '';
      host.deferRestart(command);
      return null;
    }

    case 'runScriptJob': {
      if (origin === 'agent') throw new Error('Use r4vs_job for approved background jobs.');
      if (args.importEnv) throw new Error('Background jobs do not support importing the live Environment.');
      const script = typeof args.path === 'string' ? args.path.trim() : '';
      if (!script) throw new Error('Specify a script path for jobRunScript.');
      const exportEnv = typeof args.exportEnv === 'string' ? args.exportEnv.trim() : '';
      const resultsMode = exportEnv === 'R_GlobalEnv' ? 'global' : exportEnv ? 'env' : 'none';
      const job = await host.jobs.start(
        {
          script,
          name: typeof args.name === 'string' && args.name.trim() ? args.name.trim() : undefined,
          workingDirectory:
            typeof args.workingDir === 'string' && args.workingDir.trim() ? args.workingDir.trim() : undefined,
          resultsMode,
          resultsName: resultsMode === 'env' ? exportEnv : undefined
        },
        origin
      );
      return job.id;
    }

    default:
      throw new Error(`Unsupported rstudioapi call: ${method}`);
  }
}
