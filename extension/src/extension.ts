import * as vscode from 'vscode';
import {isDeepStrictEqual} from 'node:util';
import {IsolatedApp} from './shiny';
import {Build, type BuildAction, buildActions, isInstallAction} from './build';
import {Jobs, jobResultsModes, type StartJobOptions} from './jobs';
import {
  buildAttachCall,
  buildDetachCall,
  buildInstallCall,
  buildRemoveCall,
  buildRenvCall,
  buildUpdateCall,
  packageActions,
  packageFile,
  parsePackageNames,
  type PackageAction
} from './packages';
import {documentKind, formatOf, isPreviewAction, frontMatter, isParameters} from './preview';
import {
  findProjectDefinition,
  findProjectSymbols,
  findProjectUsages,
  sourceGlob,
  watchProjectFiles,
  type ProjectSearch
} from './project';
import {BusyError, type Mark, readReplies, protocolVersion, Reply} from './reply';
import {collectDiagnostics, showDiagnosticsPicker} from './diagnostics';
import {handleRStudioApiCall} from './rstudioapi';
import {fileGroup, fileTab, type Pane} from './panes';
import {buildSourceCall, errorMessage, fileIdentity, hostPath, runtimeBinary, verifyPathInsideFolder} from './runtime';
import {spawn} from 'node:child_process';
import {statSync} from 'node:fs';
import {homedir} from 'node:os';
import * as path from 'node:path';
import {
  Workbench,
  ConsoleInput,
  ConsoleOwner,
  ConsoleResponse,
  Surface,
  Query,
  Selection,
  HelpQuery,
  HistoryFilter,
  tableSelection,
  PlotFormat,
  plotFormats,
  checkPlotFile,
  fileState,
  verifyFile,
  checkPlotResolution,
  DataFormat,
  dataFormats,
  checkDataFile,
  ImportOptions,
  ImportPreviewResult,
  importTarget,
  SourceCommandOptions,
  SourceActionKind,
  errorModeCode,
  sourceActionKinds,
  SourceActionPlan,
  ErrorMode,
  RSTUDIO_SNIPPETS
} from './workbench';

type Execution = {session: string; revision: number; code?: string; source?: number; create?: string};

const settings = () => vscode.workspace.getConfiguration('r4vs');
const toolResult = (data: object | string) =>
  new vscode.LanguageModelToolResult([
    new vscode.LanguageModelTextPart(typeof data === 'string' ? data : JSON.stringify(data))
  ]);

function activeFile() {
  const input = fileTab()?.input;
  return input instanceof vscode.TabInputCustom || input instanceof vscode.TabInputText
    ? input.uri
    : vscode.window.activeTextEditor?.document.uri;
}

async function setupLayout(applyLayout: () => Promise<void>) {
  let uri = activeFile();
  if (!uri || !documentKind(uri.path)) {
    const files = await vscode.window.showOpenDialog({
      canSelectMany: false,
      filters: {'R script or report': ['r', 'R', 'qmd', 'Rmd', 'rmd', 'Rnw', 'rnw', 'Snw', 'snw', 'tex']}
    });
    uri = files?.[0];
  }
  if (!uri) return;
  await openInWorkbench(uri, fileTab());
  await applyLayout();
}

// Open a script or report in the workbench and close the text tab it replaces.
async function openInWorkbench(uri: vscode.Uri, previous: vscode.Tab | undefined, preserveFocus = false) {
  const group = previous?.group ?? fileGroup();
  await vscode.commands.executeCommand('vscode.openWith', uri, 'r4vs.workbench', {
    preview: false,
    preserveFocus,
    viewColumn: group?.viewColumn
  });
  if (
    previous?.input instanceof vscode.TabInputText &&
    !previous.isDirty &&
    !previous.isPinned &&
    previous.input.uri.toString() === uri.toString() &&
    group &&
    vscode.window.tabGroups.all.includes(group) &&
    group.tabs.includes(previous) &&
    group.tabs.some(
      ({input}) =>
        input instanceof vscode.TabInputCustom &&
        input.viewType === 'r4vs.workbench' &&
        input.uri.toString() === uri.toString()
    )
  ) {
    await vscode.window.tabGroups.close(previous, true);
  }
}

function isAssociatedElsewhere(doc: vscode.TextDocument) {
  const associations =
    vscode.workspace.getConfiguration('workbench', doc).get<Record<string, string>>('editorAssociations') ?? {};
  return Object.entries(associations).some(
    ([pattern, editor]) =>
      editor !== 'r4vs.workbench' &&
      vscode.languages.match({pattern: pattern.includes('/') ? pattern : '**/' + pattern}, doc) > 0
  );
}

// VS Code opens files from the command line before it knows the workbench editor, so they start as
// text even though the workbench is the default. R4VS activates once at startup and reopens those
// local project files, unless the user associated the file type with another editor. The extension
// API cannot tell such a tab from a text tab restored from the previous session.
export async function reopenStartupFiles() {
  const failed: string[] = [];
  // Opening a workbench brings it to the front of its group, so each group's active tab goes last.
  // Only the tab the user was looking at takes focus, after all others.
  const groups = vscode.window.tabGroups.all;
  const tabs = [...groups.filter(group => !group.isActive), ...groups.filter(group => group.isActive)].flatMap(
    group => [...group.tabs.filter(tab => !tab.isActive), ...group.tabs.filter(tab => tab.isActive)]
  );
  for (const tab of tabs) {
    if (!(tab.input instanceof vscode.TabInputText) || tab.isDirty || tab.isPinned) continue;
    const uri = tab.input.uri;
    if (!documentKind(uri.path) || uri.scheme !== 'file') continue;
    if (vscode.workspace.workspaceFolders?.length && !vscode.workspace.getWorkspaceFolder(uri)) continue;
    // VS Code loads only the visible tab of each group. Load the others too, so every file given at
    // startup moves. Match associations the way VS Code does: a pattern without a slash applies to
    // the file name. One unreadable file must not keep the others as text.
    try {
      const doc = await vscode.workspace.openTextDocument(uri);
      if (!tab.group.tabs.includes(tab) || tab.isPinned || doc.isDirty || doc.isClosed || isAssociatedElsewhere(doc))
        continue;
      await openInWorkbench(uri, tab, !(tab.isActive && tab.group.isActive));
    } catch (error) {
      // VS Code already marks a tab whose file was deleted since the last session.
      const deleted = await vscode.workspace.fs.stat(uri).then(
        () => false,
        (missing: unknown) => missing instanceof vscode.FileSystemError && missing.code === 'FileNotFound'
      );
      if (!deleted) failed.push(`${vscode.workspace.asRelativePath(uri)}: ${errorMessage(error)}`);
    }
  }
  if (failed.length) throw new Error(failed.join('; '));
}

// When the user creates an untitled text buffer (Ctrl+N) and saves it as an R script or report,
// VS Code keeps it open as a plain text tab. Reopen it in the workbench once both the untitled
// tab closes in the same group and the saved file event arrives, without overriding explicit
// Reopen Editor With -> Text Editor choices or user editorAssociations.
function watchSavedUntitled(): vscode.Disposable {
  // VS Code has no Save As event linking both URIs. Only consider adjacent
  // events in the same group. Expire both orders and retain no closed documents.
  const windowMs = 2000;
  const closedAt = new WeakMap<vscode.TabGroup, number>();
  const pendingClose = new WeakMap<vscode.TabGroup, {tab: vscode.Tab; at: number}>();
  const savedAt = new WeakMap<vscode.TextDocument, number>();
  // Files edited in place as plain text must never be mistaken for an untitled Save As.
  const editedFiles = new WeakSet<vscode.TextDocument>();
  // Iterate only pending replacements on input, never all open tabs.
  const pendingSave = new Map<vscode.Tab, {key: string; at: number}>();
  const isUntitled = (tab: vscode.Tab) =>
    tab.input instanceof vscode.TabInputText && tab.input.uri.scheme === 'untitled';
  const isCandidate = (tab: vscode.Tab) =>
    tab.input instanceof vscode.TabInputText &&
    !tab.isPinned &&
    tab.input.uri.scheme === 'file' &&
    !!documentKind(tab.input.uri.path);
  const upgrade = (tab: vscode.Tab, doc: vscode.TextDocument) => {
    closedAt.delete(tab.group);
    pendingClose.delete(tab.group);
    // Check doc.isDirty rather than tab.isDirty because onDidSaveTextDocument fires before tab state flushes.
    if (!isCandidate(tab) || !tab.group.tabs.includes(tab) || doc.isDirty || doc.isClosed) return;
    if (vscode.workspace.workspaceFolders && !vscode.workspace.getWorkspaceFolder(doc.uri)) return;
    if (isAssociatedElsewhere(doc)) return;
    void openInWorkbench(doc.uri, tab, !(tab.isActive && tab.group.isActive)).catch(error =>
      vscode.window.showErrorMessage(errorMessage(error))
    );
  };
  const ready = (tab: vscode.Tab, now: number) => {
    if (!tab.group.tabs.includes(tab) || !isCandidate(tab) || !(tab.input instanceof vscode.TabInputText)) return;
    const key = tab.input.uri.toString();
    const doc = vscode.workspace.textDocuments.find(doc => doc.uri.toString() === key);
    const saved = doc && savedAt.get(doc);
    if (doc && saved !== undefined && now - saved <= windowMs) {
      savedAt.delete(doc);
      upgrade(tab, doc);
    } else pendingSave.set(tab, {key, at: now});
  };
  return vscode.Disposable.from(
    // Editing an already-opened plain-text file cancels any pending untitled-save upgrade for it.
    vscode.workspace.onDidChangeTextDocument(event => {
      if (!event.contentChanges.length || event.document.uri.scheme !== 'file') return;
      editedFiles.add(event.document);
      savedAt.delete(event.document);
      if (!pendingSave.size) return;
      const key = event.document.uri.toString();
      const now = Date.now();
      for (const [tab, pending] of pendingSave)
        if (pending.key === key || now - pending.at > windowMs) pendingSave.delete(tab);
    }),
    vscode.workspace.onDidSaveTextDocument(doc => {
      if (doc.uri.scheme !== 'file' || !documentKind(doc.uri.path)) return;
      if (editedFiles.delete(doc)) return;
      const now = Date.now();
      const key = doc.uri.toString();
      for (const [tab, pending] of pendingSave) {
        if (pending.key !== key) continue;
        pendingSave.delete(tab);
        if (now - pending.at <= windowMs) return upgrade(tab, doc);
      }
      savedAt.set(doc, now);
    }),
    vscode.window.tabGroups.onDidChangeTabs(({opened, closed}) => {
      const now = Date.now();
      for (const tab of closed) {
        pendingSave.delete(tab);
        if (!isUntitled(tab)) continue;
        const waiting = pendingClose.get(tab.group);
        pendingClose.delete(tab.group);
        if (waiting && now - waiting.at <= windowMs) ready(waiting.tab, now);
        else closedAt.set(tab.group, now);
      }
      for (const tab of opened) {
        if (isUntitled(tab)) {
          closedAt.delete(tab.group);
          pendingClose.delete(tab.group);
          continue;
        }
        if (!isCandidate(tab)) continue;
        if (tab.group.tabs.some(isUntitled)) {
          pendingClose.set(tab.group, {tab, at: now});
        } else {
          const at = closedAt.get(tab.group);
          if (at !== undefined && now - at <= windowMs) {
            closedAt.delete(tab.group);
            ready(tab, now);
          }
        }
      }
    })
  );
}

export {verifyPathInsideFolder};

// VS Code does not await asynchronous subscription disposals.
let shutdown: (() => Promise<void>) | undefined;

export function deactivate() {
  return shutdown?.();
}

// VS Code's tab line stands in for the buttons of a pane. Each command presses the pane's own button.
const tabLineButtons: [command: string, pane: Pane, button: string][] = [
  ['r4vs.debugContinue', 'console', 'debug-continue'],
  ['r4vs.debugNext', 'console', 'debug-next'],
  ['r4vs.debugStepInto', 'console', 'debug-in'],
  ['r4vs.debugFinish', 'console', 'debug-finish'],
  ['r4vs.interruptR', 'console', 'interrupt'],
  ['r4vs.cancelInput', 'console', 'cancel-input'],
  ['r4vs.workingDirectory', 'console', 'wd'],
  ['r4vs.rVersion', 'console', 'r-version'],
  ['r4vs.clearFinishedJobs', 'jobs', 'job-clear']
];

export function activate(context: vscode.ExtensionContext) {
  // A command's title is fixed, so each R release has a command of its own.
  const versionCommand = 'r4vs.rVersion.';
  const labelledVersions = (context.extension.packageJSON.contributes.commands as {command: string}[])
    .filter(({command}) => command.startsWith(versionCommand))
    .map(({command}) => command.slice(versionCommand.length));
  const binary = runtimeBinary(context.extensionUri);
  let runtime: ReturnType<typeof spawn> | undefined;
  let closed: Promise<void> | undefined;
  let starting: Promise<void> | undefined;
  let session = '';
  let label = '';
  let id = 0;
  let readCapacity = 0;
  let approvalRevision = 0;
  type Operation = 'read' | 'update' | 'define' | 'wait' | 'execute' | 'cancel' | 'respond' | 'hostReply' | 'interrupt';
  // Reads, such as a plot redraw, never change R state. Only other requests make R busy.
  const busy = () => [...pending.values()].some(p => p.operation !== 'read');
  const pending = new Map<
    number,
    {
      operation: Operation;
      origin: 'user' | 'agent';
      editor?: ReturnType<typeof editorContext>;
      target?: ConsoleOwner;
      segments?: {output: string; marks?: Mark[]}[];
      done: Promise<void>;
      resolve: (value: Reply) => void;
      reject: (error: Error) => void;
      parsed?: () => void;
    }
  >();
  let project: string | undefined;
  let looseFolder: string | undefined;
  function belongsToSession(doc?: Pick<vscode.TextDocument, 'uri'>) {
    if (
      !vscode.workspace.isTrusted ||
      (vscode.workspace.workspaceFolders?.length ?? 0) > 1 ||
      project !== vscode.workspace.workspaceFolders?.[0]?.uri.toString()
    )
      return false;
    if (!doc) return true;
    return project
      ? vscode.workspace.getWorkspaceFolder(doc.uri)?.uri.toString() === project
      : doc.uri.scheme === 'file' && (!looseFolder || path.dirname(doc.uri.fsPath) === looseFolder);
  }
  function activeWorkbench() {
    const tab = fileTab()?.input;
    if (session && tab instanceof vscode.TabInputCustom && tab.viewType === 'r4vs.workbench' && belongsToSession(tab))
      return tab.uri;
  }
  const focusFiles = () => ui.panes.focusFiles();
  const shiny = new IsolatedApp(context, activeWorkbench, 'Shiny', focusFiles, id => ui.shinyChanged(id));
  const plumber = new IsolatedApp(context, activeWorkbench, 'Plumber', focusFiles);
  let selectedR: string | undefined;
  const build: Build = new Build(
    binary,
    message => ui.buildChanged(message),
    async text => (await run({description: {text}}, 'user')).result.packageName
  );
  const jobs = new Jobs(
    binary,
    message => ui.jobsChanged(message),
    () => activeWorkbench() ?? activeFile()
  );
  function runApp(app: IsolatedApp, verify: () => void, token?: vscode.CancellationToken) {
    if (!vscode.workspace.isTrusted) throw new Error(`Trust this workspace before running a ${app.label}.`);
    const target = session;
    const doc = app.document();
    if (!doc || doc.isDirty) throw new Error(`Open and save the selected ${app.label} before running it.`);
    const disk = scriptState(doc);
    const version = doc.version;
    return vscode.window.withProgress(
      {location: vscode.ProgressLocation.Window, title: `Starting isolated ${app.label}…`},
      () =>
        app.start(
          doc,
          binary,
          selectedR,
          () => {
            if (!target || target !== session || ui.awaitingInput || busy())
              throw new Error(`${app.kind} requires the original idle R session.`);
            if (doc.version !== version || !isDeepStrictEqual(disk, scriptState(doc)))
              throw new Error('The saved script changed. Review it before starting the app.');
            verify();
          },
          token
        )
    );
  }
  function runSelectedApp(app: IsolatedApp, uri?: vscode.Uri) {
    return runApp(app, () => {
      if (uri && uri.toString() !== activeWorkbench()?.toString())
        throw new Error(`Select the intended ${app.label} first.`);
    });
  }
  const sourceFiles = sourceGlob(context.extension);
  const ui: Workbench = new Workbench(
    context.extensionUri,
    belongsToSession,
    doc => start(doc?.uri ?? activeFile()),
    async (command, doc, target, sender, token, verify) => {
      const cancel = typeof command === 'object' && 'cancel' in command;
      if (target !== session || (!cancel && doc && !belongsToSession(doc)))
        throw new Error('The active file or session is outside the R project.');
      const reply = await run(command, 'user', token, doc, sender, undefined, verify);
      return {...reply.result, image: reply.image};
    },
    () => shiny.stop(),
    async (command, origin) => {
      if (pending.get(command.execution)?.target?.owner !== command.owner) throw new Error('R execution has ended.');
      const reply = await dispatch(command, origin, 'respond');
      if (!reply.accepted) throw new Error(reply.rejected ?? 'R input was refused.');
      if (origin === 'agent' && !('interrupt' in command)) {
        const action = 'frame' in command ? 'select frame #' + command.frame : command.answer;
        ui.log({type: 'output', text: 'Copilot · R debugger · ' + action});
      }
    },
    build,
    jobs,
    sourceFiles,
    () => ++id,
    rPath => restart(rPath),
    (action, targetSession, revision, count) =>
      runBuild(action, 'user', targetSession, revision, {...restartTarget(), count: count ?? ui.objectCount}),
    (id, targetSession, target, envName) => importJobResults(id, 'user', targetSession, target, envName),
    (action, targetSession, code, doc, sender) => handleUserProfile(action, targetSession, code, doc, sender)
  );
  ui.rVersions = new Set(labelledVersions);
  const profBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 10);
  profBar.text = '$(pulse) R Profiling…';
  profBar.tooltip = 'Click to stop Rprof() and open the Flame Graph';
  profBar.command = 'r4vs.stopProfiler';
  function updateProfBar() {
    if (ui.profileStatus.active) profBar.show();
    else profBar.hide();
  }
  context.subscriptions.push(
    profBar,
    ui.diagnostics,
    vscode.window.registerCustomEditorProvider('r4vs.workbench', ui, {
      webviewOptions: {retainContextWhenHidden: true},
      supportsMultipleEditorsPerDocument: false
    }),
    ui.panes.register(),
    ui.registerExport()
  );

  function selectedProject() {
    const folders = vscode.workspace.workspaceFolders ?? [];
    if (folders.length > 1) throw new Error('Open one project per window for this build.');
    return folders[0]?.uri.toString();
  }

  // A restart keeps the Console's lines, History and draft. So does a restart whose R fails to start.
  async function stop(keep?: 'restart' | 'failed', keepBuild = false) {
    const stopped = Promise.all([shiny.stop(), plumber.stop()]);
    const built = keepBuild ? Promise.resolve() : build.select(undefined);
    const endedJobs = keepBuild ? Promise.resolve() : jobs.select(undefined);
    runtime?.stdin?.end();
    runtime = undefined;
    session = '';
    clearConfirmations();
    for (const request of pending.values()) request.reject(new Error('R session closed. No code was retried.'));
    pending.clear();
    ui.reset(keep);
    updateProfBar();
    void vscode.commands.executeCommand('setContext', 'r4vs.embedded', false);
    void vscode.commands.executeCommand('setContext', 'r4vs.active', false);
    void vscode.commands.executeCommand('setContext', 'r4vs.inProject', false);
    await Promise.all([closed, stopped, built, endedJobs]);
  }

  // Like RStudio's Restart R: a new R in the same project, after the Console bar or Copilot's
  // confirmation. rPath selects the R to start from now on, null the default R, undefined the same.
  let restarting = false;
  async function restart(rPath?: string | null, keepBuild = false) {
    if (restarting) throw new Error('R is already restarting.');
    if (!runtime || !session) throw new Error('R is not running. Nothing was restarted.');
    const target = session;
    const previous = settings().inspect<string>('rPath')?.globalValue;
    const select = (value?: string) => settings().update('rPath', value, vscode.ConfigurationTarget.Global);
    restarting = true;
    try {
      // VS Code can refuse to save, for example when settings.json has an error. R still runs then.
      if (rPath !== undefined) {
        try {
          await select(rPath ?? undefined);
        } catch (error) {
          throw new Error('VS Code could not save r4vs.rPath. R was not restarted. ' + errorMessage(error));
        }
        if (session !== target) {
          await select(previous);
          throw new Error('The R session changed. R was not restarted.');
        }
      }
      try {
        await stop('restart', keepBuild);
        await start(undefined, true, keepBuild);
      } catch (error) {
        // R stays stopped with the R that worked selected again, so Start R continues from here.
        let back = '';
        if (rPath !== undefined)
          back = await select(previous).then(
            () => ` R4VS selected ${previous ?? 'the default R'} again.`,
            () => ' VS Code could not save r4vs.rPath, so check it first.'
          );
        if (!runtime) ui.reset('failed');
        ui.log({type: 'error', text: `${errorMessage(error)}${back} Start R to continue.`});
        throw new Error(`R did not restart.${back} ${errorMessage(error)}`);
      }
    } finally {
      restarting = false;
    }
  }

  // Shared by the Build pane, RStudio shortcuts and r4vs_build. Install actions restart the live
  // R session on success (preserving the Install log) and run library(<pkg>) in the fresh Console.
  type RestartTarget = {count: number; revision: number};
  function restartTarget(): RestartTarget {
    return {count: ui.objectCount, revision: ui.executionRevision};
  }

  async function runBuild(
    action: BuildAction,
    origin: 'user' | 'agent',
    targetSession: string,
    revision: number,
    target: RestartTarget,
    token?: vscode.CancellationToken,
    approval?: number
  ) {
    if (isInstallAction(action)) {
      if (restarting) throw new Error('R is already restarting.');
      if (!session || session !== targetSession || !belongsToSession())
        throw new Error('The R session or project changed. Start the build again.');
      if (settings().get<string>('rPath') !== selectedR)
        throw new Error('The configured R changed. Review the selected R before installing.');
      if (!isDeepStrictEqual(target, restartTarget()))
        throw new Error('The Environment changed. Review the Environment and confirm again.');
    }
    const result = await build.run(action, origin, revision, token);
    if (!isInstallAction(action) || result.phase !== 'passed')
      return {
        ...result,
        restarted: false,
        session: undefined as string | undefined,
        attached: undefined as boolean | undefined,
        attachError: undefined as string | undefined
      };
    if (token?.isCancellationRequested || (approval !== undefined && approval !== approvalRevision))
      throw new Error('Install succeeded, but sharing or cancellation changed. R was not restarted.');
    if (!session || session !== targetSession || !belongsToSession())
      throw new Error('Install succeeded, but the R session or project changed. R was not restarted.');
    if (settings().get<string>('rPath') !== selectedR)
      throw new Error('Install succeeded, but the configured R changed. R was not restarted.');
    if (!isDeepStrictEqual(target, restartTarget()))
      throw new Error('Install succeeded, but the Environment changed. Restart R manually to load the package.');
    await restart(undefined, true);
    let attached: boolean | undefined;
    let attachError: string | undefined;
    if (
      result.package &&
      !token?.isCancellationRequested &&
      (approval === undefined || approval === approvalRevision)
    ) {
      const loaded = await run(buildAttachCall(result.package), origin, token);
      attached = !loaded.result.error;
      attachError = loaded.result.error;
    }
    return {...result, restarted: true, session, attached, attachError};
  }

  // Shared by the Jobs pane and r4vs_job so imported results run through the live R session
  // and refresh Global Environment automatically.
  async function importJobResults(
    id: string,
    origin: 'user' | 'agent',
    targetSession: string,
    target?: 'global' | 'env',
    envName?: string,
    token?: vscode.CancellationToken,
    approval?: number,
    revision = ui.executionRevision,
    jobRevision = jobs.currentRevision
  ) {
    if (!session || session !== targetSession) throw new Error('The R session changed. Refresh status and try again.');
    if (ui.awaitingInput || busy()) throw new Error('R is busy. Wait until R is ready before importing job results.');
    const checkRevision = () => {
      if (revision !== ui.executionRevision) throw new Error('The Environment changed. Confirm job import again.');
      if (jobRevision !== jobs.currentRevision) throw new Error('Background jobs changed. Confirm job import again.');
      if (origin === 'agent') checkSharing('jobs');
    };
    checkRevision();
    const prepared = jobs.prepareImport(id, target, envName);
    const reply = await run(prepared.call, origin, token, undefined, undefined, undefined, () => {
      if (token?.isCancellationRequested || (approval !== undefined && approval !== approvalRevision))
        throw new Error('Cancelled or changed sharing. Job results were not imported.');
      if (!session || session !== targetSession)
        throw new Error('The R session changed. Job results were not imported.');
      checkRevision();
      jobs.prepareImport(id, target, envName);
    });
    if (!reply.result.error) jobs.markImported(id, prepared.targetLabel);
    return {
      imported: !reply.result.error,
      target: prepared.targetLabel,
      objects: prepared.objects,
      skipped: prepared.skipped,
      error: reply.result.error,
      revision: jobs.currentRevision
    };
  }

  // A restart starts R again in the same project or loose folder, whichever editor is active.
  async function start(file?: vscode.Uri, same = false, keepBuild = false) {
    if (!vscode.workspace.isTrusted) throw new Error('R requires a trusted workspace.');
    // The active editor must not decide where a confirmed restart starts R.
    if (restarting && !same) throw new Error('R is restarting.');
    if (runtime && !session) return starting;
    if (runtime) throw new Error('An R session is already running. Check the selected project.');
    if (closed) throw new Error('The previous R session is still closing. Wait for it to finish.');
    if (same && project !== selectedProject()) throw new Error('The project changed. R was not started.');
    if (!same) {
      project = selectedProject();
      if (file && project && vscode.workspace.getWorkspaceFolder(file)?.uri.toString() !== project)
        throw new Error('Open the script in its own project before starting R.');
      looseFolder = !project && file?.scheme === 'file' ? path.dirname(file.fsPath) : undefined;
    }
    // Install must restart the R that built the package, even if settings change during teardown.
    const r = keepBuild ? selectedR : settings().get<string>('rPath');
    if (r && !path.isAbsolute(r)) throw new Error('Set r4vs.rPath to an absolute path.');
    selectedR = r;
    const child = spawn(binary, r ? [r] : [], {
      cwd: hostPath(vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? looseFolder ?? homedir()),
      windowsHide: true,
      stdio: 'pipe'
    });
    runtime = child;
    const startup = Promise.withResolvers<void>();
    starting = startup.promise;
    let stderr = '';
    child.stderr.setEncoding('utf8').on('data', (text: string) => {
      stderr = (stderr + text).slice(-2048);
    });
    ui.status('starting', '', '');
    function disconnected() {
      // The caller of start() reports a failed start. Only a lost live session is logged here.
      startup.reject(new Error(`R did not start. Check r4vs.rPath and jsonlite.\n${stderr}`.trim()));
      if (runtime !== child) return;
      const live = session;
      stop(restarting ? 'failed' : undefined);
      if (live) ui.log({type: 'error', text: 'R disconnected. In-memory objects may have been lost.'});
    }
    child.on('error', disconnected);
    child.stdin.on('error', disconnected);
    // A descendant can inherit stderr beyond the supervisor's lifetime. Only
    // wait for its drain when collecting diagnostics for a failed startup.
    closed = new Promise<void>(resolve =>
      child.once(child.pid === undefined ? 'close' : 'exit', () => {
        closed = undefined;
        resolve();
        if (runtime === child && session) disconnected();
      })
    );
    child.once('close', disconnected);
    const receive = (reply: Reply) => {
      if (reply.ready) {
        if (session || !reply.readCapacity) return disconnected();
        readCapacity = reply.readCapacity;
        const embedded = !!reply.ready.embedded;
        ui.embedded = embedded;
        session = reply.session;
        ui.rVersion = reply.ready.version;
        label = `R ${reply.ready.version}  ·  PID ${reply.ready.pid}`;
        ui.status('ready', label, session);
        ui.setDirectory(reply.ready.wd, reply.ready.home);
        ui.setSearchPath(reply.ready.searchPath);
        ui.rPath = selectedR ?? '';
        startup.resolve();
        const root = projectRoot();
        ui.setSessionFolder(root);
        void (keepBuild ? build.rebind(root, selectedR) : build.select(root, selectedR)).catch(error =>
          vscode.window.showWarningMessage('Cannot read package DESCRIPTION. ' + errorMessage(error))
        );
        void (keepBuild ? jobs.rebind(root, selectedR) : jobs.select(root, selectedR));
        void vscode.commands.executeCommand('setContext', 'r4vs.embedded', embedded);
        void vscode.commands.executeCommand('setContext', 'r4vs.active', true);
        updateProjectContext();
        return;
      }
      const request = pending.get(reply.id);
      if (!request || reply.session !== session) return disconnected();
      if (reply.hostCall !== undefined && reply.payload) {
        const call = reply.hostCall;
        // Only the pending host request can grant the privileges of a user action.
        const {origin: callOrigin, done} = request;
        const payload = reply.payload;
        const callSession = session;
        function afterRequest(action: () => Promise<void>) {
          void done
            .then(async () => {
              if (
                session === callSession &&
                runtime === child &&
                vscode.workspace.isTrusted &&
                project === selectedProject()
              )
                await action();
            })
            .catch(error => vscode.window.showErrorMessage(errorMessage(error)));
        }
        void (async () => {
          let hostReply: {call: number; ok: boolean; value?: unknown; error?: string};
          try {
            const value = await handleRStudioApiCall(
              callOrigin,
              String(payload.method ?? ''),
              (payload.args && typeof payload.args === 'object' ? payload.args : {}) as Record<string, unknown>,
              {
                projectRoot: () => (project ? vscode.Uri.parse(project).fsPath : looseFolder),
                activeDocument: docId => {
                  if (callOrigin === 'agent') {
                    checkSharing('source');
                    const editor = request.editor;
                    if (!editor || editor.approval !== approvalRevision || callSession !== toolSession())
                      throw new Error('Editor access expired. Review the current Source again.');
                    checkEditor(editor);
                    if (docId && docId !== editor.doc?.uri.toString())
                      throw new Error('Select the requested document before running this command.');
                  }
                  const found = ui.rstudioDocument(docId);
                  if (callOrigin === 'agent' && found) {
                    if (found.doc !== request.editor?.doc) throw new Error('The approved document changed.');
                    verifySourceFile(found.doc);
                  }
                  return found;
                },
                openFileAt: (uri, line, col) => ui.openFileAt(uri, line, col),
                setSelection: (docId, range) => ui.setDocumentSelection(docId, range),
                applyEdit: async (doc, edits) => {
                  const we = new vscode.WorkspaceEdit();
                  for (const e of edits) we.replace(doc.uri, e.range, e.text);
                  return vscode.workspace.applyEdit(we);
                },
                deferConsole: (code, execute, focus) =>
                  afterRequest(async () => {
                    if (session !== callSession) throw new Error('The original R session closed.');
                    if (!execute) return ui.recallConsole(code, focus);
                    if (focus) await ui.revealConsole();
                    if (session !== callSession) throw new Error('The original R session closed.');
                    await run(code, 'user');
                  }),
                deferRestart: command =>
                  afterRequest(async () => {
                    await restart(undefined, true);
                    if (command.trim() && session) await run(command, 'user');
                  }),
                openViewer: url => ui.openRStudioViewer(url),
                jobs
              }
            );
            hostReply = {call, ok: true, value};
          } catch (error) {
            hostReply = {call, ok: false, error: errorMessage(error)};
          }
          if (session === callSession && runtime === child) {
            try {
              await dispatch({hostReply}, callOrigin, 'hostReply');
            } catch {}
          }
        })();
        return;
      }
      if (reply.running || reply.prompt !== undefined) {
        const target = request.target;
        if (!ui.embedded || request.parsed || !target || target.owner !== reply.owner || !ui.callback(target, reply))
          return disconnected();
        if (reply.segment) (request.segments ??= []).push({output: reply.segment, marks: reply.marks});
        return;
      }
      if (reply.continuation !== undefined) {
        if (!request.parsed) return disconnected();
        if (!reply.continuation) {
          request.parsed();
          request.parsed = undefined;
          return;
        }
      } else if (!reply.rejected) {
        if (
          request.parsed ||
          !!reply.turn !== (request.operation === 'wait') ||
          !!reply.accepted !== (request.operation === 'respond' || request.operation === 'hostReply') ||
          !!reply.cancelled !== (request.operation === 'cancel') ||
          (reply.interrupting !== undefined) !== (request.operation === 'interrupt') ||
          (reply.result && reply.origin !== request.origin)
        )
          return disconnected();
      }
      if (request.target) ui.endCallback(reply.id);
      if (request.segments && reply.result) {
        request.segments.push({output: reply.output, marks: reply.marks});
        let output = '';
        reply.marks = request.segments.flatMap(part => {
          const at = output.length;
          output += part.output;
          return (part.marks ?? []).map(([start, end, warning]): Mark => [at + start, at + end, warning]);
        });
        reply.output = output;
      }
      // A new plot comes only from code. A render belongs to a read.
      if (reply.result && (reply.result.plot != null) !== (request.operation === 'execute' && !!reply.image))
        return disconnected();
      pending.delete(reply.id);
      request.resolve(reply);
    };
    void (async () => {
      try {
        for await (const reply of readReplies(child.stdout)) {
          if (runtime !== child) return;
          receive(reply);
        }
      } catch {
        if (runtime === child) disconnected();
      }
    })();
    return startup.promise;
  }

  // Stops the request R is evaluating. Rust refuses a finished request and an agent target it does not own.
  async function interrupt(target: number, origin: 'user' | 'agent') {
    const reply = await dispatch({interrupt: target}, origin, 'interrupt');
    if (reply.rejected) throw new Error(reply.rejected);
  }
  ui.interrupter = target => interrupt(target, 'user');
  // A cancelled tool or project search can interrupt only its own request.
  function interruptOnCancel(origin: 'user' | 'agent', token?: vscode.CancellationToken) {
    const target = id;
    if (!token) return undefined;
    return token.onCancellationRequested(() => {
      if (pending.has(target)) void interrupt(target, origin).catch(() => undefined);
    });
  }

  function editorContext() {
    const doc = ui.activeSourceDocument() ?? vscode.window.activeTextEditor?.document;
    return {doc, version: doc?.version, source: ui.sourceId, approval: approvalRevision};
  }

  function checkEditor(expected: ReturnType<typeof editorContext>) {
    const current = editorContext();
    if (
      expected.doc !== current.doc ||
      expected.version !== current.version ||
      expected.source !== current.source ||
      expected.approval !== current.approval
    )
      throw new Error('The active document or sharing changed. Review the current Source again.');
  }

  function dispatch(
    command:
      | string
      | Query
      | ConsoleInput
      | ConsoleResponse
      | {wait: true}
      | {interrupt: number}
      | {hostReply: {call: number; ok: boolean; value?: unknown; error?: string}},
    origin: 'user' | 'agent',
    operation: Operation,
    parsed?: () => void,
    target?: ConsoleOwner
  ) {
    const input = runtime?.stdin;
    if (!input || !session || !vscode.workspace.isTrusted) throw new Error('Start R in a trusted window first.');
    // A small targeted interrupt must be able to follow a large write immediately.
    if (
      (input.writableNeedDrain && operation !== 'interrupt') ||
      (operation === 'read' && pending.size >= readCapacity)
    )
      throw new Error('R request buffer full. Try again when the current request finishes.');
    const pane = operation === 'execute' ? ui.plotPane : undefined;
    const request = JSON.stringify({v: protocolVersion, session, id: ++id, origin, pane, command});
    const {promise, resolve, reject} = Promise.withResolvers<Reply>();
    const done = promise.then(
      () => undefined,
      () => undefined
    );
    const editor =
      origin === 'agent' && (operation === 'execute' || operation === 'define') ? editorContext() : undefined;
    pending.set(id, {operation, origin, done, resolve, reject, parsed, target, editor});
    input.write(request + '\n');
    return promise;
  }

  async function run(
    input: string | Query | ConsoleInput,
    origin: 'user' | 'agent',
    token?: vscode.CancellationToken,
    source?: vscode.TextDocument,
    sender?: Surface,
    approvedSource?: number,
    beforeDispatch?: () => void,
    chunkStart?: number
  ): Promise<Reply> {
    const target = session;
    const selection = typeof input === 'object' && 'console' in input && input.sourceLine !== undefined;
    const fromSource = origin === 'agent' ? !!source : !!selection;
    const {chunk: submittedChunk, ...sent} = selection ? input : {chunk: undefined};
    const command = selection ? (ui.embedded ? (sent as ConsoleInput) : input.console) : input;
    const cancel = typeof command === 'object' && 'cancel' in command;
    const forget = typeof command === 'object' && 'forget' in command;
    const changing =
      typeof command === 'object' &&
      (forget ||
        'breakpoints' in command ||
        'profile' in command ||
        'connections' in command ||
        'export' in command ||
        ('table' in command && !!command.table.export));
    const consoleInput = typeof command === 'object' && 'console' in command;
    if (pending.size) {
      if (cancel || busy()) throw new BusyError('R is busy. Nothing was queued.');
      if (changing) {
        let onCancel: vscode.Disposable | undefined;
        try {
          const cancelled = token
            ? new Promise<void>(resolve => {
                if (token.isCancellationRequested) return resolve();
                onCancel = token.onCancellationRequested(() => resolve());
              })
            : undefined;
          while (pending.size) {
            if (busy()) throw new BusyError('R is busy. Nothing was queued.');
            if (session !== target || token?.isCancellationRequested) throw new Error('Cancelled or stale R session.');
            const wait = Promise.all([...pending.values()].map(p => p.done));
            await (cancelled ? Promise.race([wait, cancelled]) : wait);
          }
          if (session !== target || token?.isCancellationRequested) throw new Error('Cancelled or stale R session.');
        } finally {
          onCancel?.dispose();
        }
      } else if (typeof command === 'string' || consoleInput) {
        const version = source?.version;
        const turn = await dispatch({wait: true}, origin, 'wait');
        if (!turn.turn) throw new Error(turn.rejected ?? 'No execution turn granted.');
        if (source?.version !== version) throw new Error('Source changed while waiting. Review and submit again.');
      }
    }
    if (session !== target || token?.isCancellationRequested) throw new Error('Cancelled or stale R session.');
    beforeDispatch?.();
    if (approvedSource !== undefined && approvedSource !== ui.sourceId)
      throw new Error('Source changed before execution. Review the current target again.');
    if (sender && !cancel && !ui.connected(sender, source))
      throw new Error('The submitting tab closed or changed project.');
    // Releasing an orphaned prompt only drops a token in Rust. It never writes to R.
    if (!cancel && project !== selectedProject()) throw new Error('Workspace changed. Select the original R project.');
    const prompt = cancel ? command.cancel : consoleInput ? command.continuation : undefined;
    ui.checkPrompt(sender, prompt);
    const showPrompt = async (id: number) => {
      if (!sender || !(consoleInput || cancel)) throw new Error('Missing Console owner.');
      ui.status('continuation', label, session, {panel: sender, id});
      if (!ui.connected(sender, source) && !cancel)
        await run({owner: command.owner, cancel: id}, 'user', undefined, source, sender);
    };
    if (cancel) {
      const answer = dispatch(command, origin, 'cancel');
      ui.status('cancelling', label, session);
      const reply = await answer;
      if (!reply.cancelled) {
        await showPrompt(command.cancel);
        throw new Error(reply.rejected ?? 'Could not cancel the Console expression.');
      }
      ui.status('ready', label, session);
      return reply;
    }
    if (typeof command !== 'string' && !consoleInput) {
      const answer = dispatch(command, origin, changing ? 'update' : 'read');
      const cancellation = changing && !('export' in command) ? undefined : interruptOnCancel(origin, token);
      const reply = await answer.finally(() => cancellation?.dispose());
      if (
        session !== target ||
        // R has already dropped the plots of a confirmed removal, whatever changed since.
        (!forget &&
          (project !== selectedProject() ||
            !vscode.workspace.isTrusted ||
            (source && (!belongsToSession(source) || (sender && !ui.connected(sender, source))))))
      )
        throw new Error('Read target changed. Result withheld.');
      if (reply.rejected) throw new (reply.busy ? BusyError : Error)(reply.rejected);
      if (reply.result.error) {
        // A driver or user-defined method can put credentials in its condition text.
        if (origin === 'agent') throw new Error('R could not complete this query. Check the target in R4VS.');
        throw new Error(reply.result.error);
      }
      return reply;
    }
    const declared =
      source && (selection || approvedSource !== undefined || chunkStart !== undefined)
        ? frontMatter(source)
        : undefined;
    if (source && declared !== undefined) {
      const {version} = source;
      const answer = dispatch({parameters: declared}, origin, 'define');
      ui.setRunning(id);
      ui.status('busy', label, session);
      const cancellation = interruptOnCancel(origin, token);
      try {
        const reply = await answer.finally(() => cancellation?.dispose());
        if (reply.output) ui.log({type: 'output', text: reply.output, marks: reply.marks});
        if (
          session !== target ||
          source.version !== version ||
          project !== selectedProject() ||
          !vscode.workspace.isTrusted ||
          (sender && !ui.connected(sender, source)) ||
          token?.isCancellationRequested ||
          (approvedSource !== undefined && approvedSource !== ui.sourceId)
        )
          throw new Error('Source or session changed before execution. Review the current target again.');
        // Defining report parameters may itself run R code and outlive approval.
        beforeDispatch?.();
        const failure = reply.rejected ?? reply.result.error;
        if (failure)
          throw new Error('The parameters of the report could not be defined. The code did not run.\n' + failure);
      } catch (error) {
        if (session === target) ui.status('ready', label, session);
        throw error;
      }
    }
    const start = performance.now();
    const text = typeof command === 'string' ? command : command.console;
    // Results of a report's code also show under its chunk, in every view of that document.
    let chunk: number | undefined;
    const accepted = () => {
      ui.log(entry, sender);
      chunk = chunkStart ?? (approvedSource === undefined ? submittedChunk : ui.sourceStart);
      if (source && chunk !== undefined)
        ui.showChunk(source, {type: 'chunkRun', id: entry.id, version: source.version, start: chunk}, sender);
      ui.setRunning(entry.id);
      ui.status('busy', label, session);
    };
    const owner =
      consoleInput && sender && origin === 'user'
        ? {
            owner: command.owner,
            panel: ui.consoleSurface(sender),
            doc: source,
            fromSource: selection
          }
        : undefined;
    const answer = dispatch(command, origin, 'execute', consoleInput ? accepted : undefined, owner);
    const entry = {
      type: 'command',
      id,
      origin,
      fromSource,
      text,
      started: new Date().toISOString(),
      status: 'running'
    } as const;
    const cancellation = interruptOnCancel(origin, token);
    if (consoleInput) {
      ui.status('checking', label, session);
    } else accepted();
    const reply = await answer.finally(() => cancellation?.dispose());
    if (consoleInput && reply.rejected) {
      if (prompt !== undefined) await showPrompt(prompt);
      else ui.status('ready', label, session);
      throw new Error(reply.rejected);
    }
    if (reply.continuation) {
      await showPrompt(reply.id);
      return reply;
    }
    ui.finish(
      entry,
      reply.rejected ? 'rejected' : reply.result.error != null ? 'error' : 'completed',
      Math.round(performance.now() - start),
      reply.result
    );
    if (reply.rejected) {
      ui.status('ready', label, session);
      throw new Error(reply.rejected);
    }
    if (reply.output) ui.log({type: 'output', text: reply.output, marks: reply.marks});
    if (reply.result.error) ui.log({type: 'error', text: reply.result.error});
    if (source && chunk !== undefined)
      ui.chunkResult(source, {
        id: entry.id,
        output: reply.output ?? '',
        marks: reply.marks,
        error: reply.result.error ?? undefined,
        plots: [...(reply.result.pages ?? []), ...(reply.result.plot ? [reply.result.plot] : [])]
      });
    try {
      ui.update(reply.result, reply.image, entry, source);
    } finally {
      ui.status('ready', label, session);
    }
    return reply;
  }

  // Installation paths can name the user's folders, so they follow the Console like the working directory.
  const rVersions = (sharedSurfaces?: string[]) =>
    sharedSurfaces?.includes('console') ? ui.rInstalls().catch((error: Error) => error.message) : undefined;
  const confirmedRestart = new Map<string, {target: RestartTarget; path?: string}>();
  const confirmedExecution = new Map<string, {input: Execution; editor: ReturnType<typeof editorContext>}>();
  const confirmedJob = new Map<
    string,
    {input: JobRequest; start?: ReturnType<Jobs['resolveStart']>; bytes?: number; revision?: number}
  >();
  const confirmedBuild = new Map<string, {target: RestartTarget; action: string; revision: number}>();
  const confirmedPackages = new Map<string, Awaited<ReturnType<typeof packagePlan>>>();
  const confirmedHelp = new Map<string, number>();
  type FileState = Awaited<ReturnType<typeof fileState>>;
  const confirmedExport = new Map<string, {input: PlotExport | DataExport; state: FileState}>();
  type ImportPlan = {
    input: ImportDataRequest;
    plan: ReturnType<typeof planImport>;
    command?: Pick<ImportPreviewResult, 'code' | 'name' | 'format'>;
  };
  const confirmedImport = new Map<string, ImportPlan>();
  function verifySourceFile(doc: vscode.TextDocument) {
    const root = projectRoot();
    if (doc.uri.scheme !== 'file' || (root && root.scheme !== 'file') || !belongsToSession(doc))
      throw new Error('Select a local file in this R session.');
    if (root) {
      verifyPathInsideFolder(root.fsPath, doc.uri.fsPath, {message: 'Source must stay inside the R project.'});
    } else if (doc !== ui.activeSourceDocument()) {
      throw new Error('Select the approved loose script again.');
    }
  }
  function scriptState(doc: vscode.TextDocument) {
    verifySourceFile(doc);
    return {disk: fileIdentity(statSync(doc.uri.fsPath, {bigint: true})), dirty: doc.isDirty};
  }
  const confirmedSourceAction = new Map<
    string,
    {
      doc: vscode.TextDocument;
      input: SourceActionInput;
      plan?: SourceActionPlan;
      disk?: ReturnType<typeof scriptState>;
      revision?: number;
    }
  >();
  // True while the active editor belongs to the session's project (R4VS Source, Data Viewer,
  // or a native editor such as .py/.sql/diff/image in the same project beside the panes).
  function inSessionProject() {
    if (activeWorkbench() || ui.viewerActive || ui.plotActive || ui.helpActive || ui.profileActive) return true;
    if (!ui.hasPanes) return false;
    const tab = fileTab()?.input;
    if (!tab || (tab instanceof vscode.TabInputText && tab.uri.scheme === 'untitled'))
      return !looseFolder && belongsToSession();
    if (tab instanceof vscode.TabInputText) return belongsToSession(tab);
    if (tab instanceof vscode.TabInputTextDiff) return belongsToSession({uri: tab.modified});
    if (tab instanceof vscode.TabInputCustom) return belongsToSession(tab);
    return false;
  }
  function updateProjectContext() {
    void vscode.commands.executeCommand('setContext', 'r4vs.inProject', !!session && inSessionProject());
  }
  function toolSession() {
    if (!vscode.workspace.isTrusted) throw new Error('Live R tools require a trusted workspace.');
    if (!settings().get('agentTools')) throw new Error('Live R tools are disabled in R4VS settings.');
    if (!session) throw new Error('Start R before using live R tools.');
    if (project !== selectedProject()) throw new Error('Return to the original project to use live R tools.');
    if (!inSessionProject()) throw new Error('Select the R workbench or Data Viewer in the original project.');
    return session;
  }
  function checkSharing(surface: string) {
    const shared = settings().get<string[]>('sharedSurfaces');
    if (!Array.isArray(shared) || !shared.includes(surface)) throw new Error('Sharing disabled for this surface.');
  }
  function checkExecution(input: Execution): {code: string; doc?: vscode.TextDocument; whole?: boolean} {
    if (input.session !== toolSession() || input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
      throw new Error('Busy or changed R session or plot. Refresh status and confirm the target again.');
    if (input.create !== undefined) {
      if (!settings().get<string[]>('sharedSurfaces')?.includes('environment'))
        throw new Error('Environment sharing disabled. Cannot verify object creation.');
      if (ui.binding(input.create))
        throw new Error('Object already exists. Choose a new name or ask before replacing it.');
    }
    checkSharing('console');
    if (input.source !== undefined) {
      if (input.code !== undefined) throw new Error('Provide either a Source selection or code.');
      checkSharing('source');
      const target = ui.sourceTarget(input.source, true);
      if (!target.code.trim()) throw new Error('Select nonempty R code to run.');
      return target;
    }
    if (typeof input.code !== 'string' || !input.code.trim())
      throw new Error('Provide R code or the current Source selection.');
    return {code: input.code};
  }
  type Inspect = {
    preview?: number;
    previewAction?: import('./preview').PreviewAction;
    parameters?: import('./preview').Parameters;
    feedback?: number;
    fixDelimiter?: boolean;
    session: string;
    surface:
      'source' | 'data' | 'console' | 'environment' | 'history' | 'plot' | 'help' | 'connections' | 'diagnostics';
    object?: string;
    env?: string;
    full?: boolean;
    source?: number;
    revision?: number;
    view?: number;
    plot?: number;
    apply?: Selection;
    move?: 'previous' | 'next';
    includeCode?: boolean;
    historyFilter?: HistoryFilter;
    help?: HelpQuery;
    connection?: {
      action: 'list' | 'tables' | 'fields' | 'preview';
      name?: string;
      table?: string;
      limit?: number;
    };
  };
  function checkInspection(input: Inspect, phase: 'start' | 'result' = 'start') {
    // A document preview runs in its own process, so a busy Console does not block it.
    const sessionTarget = input.previewAction === undefined;
    if (input.session !== toolSession() || (sessionTarget && ((phase === 'start' && busy()) || ui.awaitingInput)))
      throw new Error('Busy or stale R session.');
    checkSharing(input.surface);
    if (input.surface === 'connections') {
      const c = input.connection ?? {action: 'list' as const};
      if (!['list', 'tables', 'fields', 'preview'].includes(c.action))
        throw new Error('Connection action must be list, tables, fields or preview.');
      if (c.action !== 'list' && (typeof c.name !== 'string' || !c.name))
        throw new Error('Specify connection.name for tables, fields or preview.');
      if ((c.action === 'fields' || c.action === 'preview') && (typeof c.table !== 'string' || !c.table))
        throw new Error('Specify connection.table for fields or preview.');
      if (c.limit !== undefined && (!Number.isInteger(c.limit) || c.limit < 1))
        throw new Error('connection.limit must be a positive integer.');
    } else if (input.connection !== undefined) {
      throw new Error('Only surface connections accepts connection.');
    }
    if (input.preview !== undefined || input.previewAction !== undefined) {
      if (
        input.surface !== 'source' ||
        input.source !== undefined ||
        input.feedback !== undefined ||
        input.fixDelimiter !== undefined ||
        !isPreviewAction(input.previewAction) ||
        !input.preview ||
        ui.report?.status.id !== input.preview
      )
        throw new Error('Missing or stale report. Refresh status and select the intended document.');
      if (input.previewAction === 'parameters')
        throw new Error('Read params in the document and pass parameters with html, pdf or word.');
      if (
        input.parameters !== undefined &&
        (!isParameters(input.parameters) ||
          !formatOf(input.previewAction) ||
          documentKind(ui.report.doc.uri.path) !== 'markdown')
      )
        throw new Error('Pass parameters as an object with html, pdf or word of an .Rmd or .qmd document.');
      if (!ui.report.accepts(input.previewAction))
        throw new Error('This kind of document only compiles to PDF. Use pdf, inspect, open or cancel.');
    }
    if (input.feedback !== undefined || input.fixDelimiter !== undefined) {
      if (
        input.surface !== 'source' ||
        input.source !== undefined ||
        typeof input.feedback !== 'number' ||
        (input.fixDelimiter !== undefined && typeof input.fixDelimiter !== 'boolean')
      )
        throw new Error('Request Source feedback separately from the selection.');
      const {feedback} = ui.feedbackTarget(input.feedback, input.fixDelimiter);
      if (feedback.environment) checkSharing('environment');
    }
    if (input.full !== undefined && (typeof input.full !== 'boolean' || input.surface !== 'data' || input.apply))
      throw new Error('Request the full table separately after applying any changes.');
    if (input.source !== undefined && input.surface !== 'source')
      throw new Error('Only Source accepts a selection identifier.');
    // A preview action is bound to the preview ID instead, which changes with the document and its job.
    if (
      sessionTarget &&
      input.surface !== 'plot' &&
      input.surface !== 'data' &&
      input.revision !== ui.executionRevision
    )
      throw new Error('Missing or stale R revision. Refresh session status and confirm the target again.');
    if (input.env !== undefined) {
      if (input.surface !== 'environment' || typeof input.env !== 'string' || !input.env.trim())
        throw new Error('Only Environment accepts an environment name.');
      if (ui.envSearchPath.length && !ui.envSearchPath.includes(input.env))
        throw new Error(`Environment "${input.env}" is not on the R search path.`);
    }
    if (input.object !== undefined) {
      if (input.surface !== 'environment' || typeof input.object !== 'string')
        throw new Error('Only Environment accepts an object name.');
      ui.checkObject(input.object, input.env);
    }
    if (input.surface === 'data' && (!ui.viewId || ui.viewId !== input.view))
      throw new Error('Closed or stale Data Viewer. Refresh session status.');
    if (input.surface === 'plot' && (!ui.plotId || ui.plotId !== input.plot))
      throw new Error('Missing or changed plot. Refresh session status and confirm the intended target.');
    if (input.move && input.surface !== 'plot') throw new Error('Only Plots supports navigation.');
    if (input.includeCode && input.surface !== 'plot' && input.surface !== 'history')
      throw new Error('Only Plots and History support includeCode.');
    if (input.historyFilter !== undefined) {
      if (input.surface !== 'history' || !input.historyFilter || typeof input.historyFilter !== 'object')
        throw new Error('Only History accepts historyFilter.');
      const {origin, status, query} = input.historyFilter;
      if (origin !== undefined && origin !== 'user' && origin !== 'agent')
        throw new Error('historyFilter.origin must be user or agent.');
      if (status !== undefined && !['running', 'completed', 'error', 'rejected', 'stopped', 'loaded'].includes(status))
        throw new Error('Invalid historyFilter.status.');
      if (query !== undefined) {
        if (typeof query !== 'string') throw new Error('historyFilter.query must be a string.');
        if (!input.includeCode) throw new Error('Pass includeCode: true to search command text in History.');
      }
    }
    if (input.help !== undefined) {
      if (input.surface !== 'help' || !input.help || typeof input.help !== 'object')
        throw new Error('Only Help accepts help query parameters.');
    }
    if (input.surface === 'help') {
      ui.resolveHelpQuery(input.help);
    }
    if (input.apply !== undefined) {
      if (input.surface !== 'data' || !input.apply) throw new Error('Only Data Viewer accepts filters.');
      tableSelection(input.apply);
    }
  }
  function clearConfirmations() {
    confirmedExecution.clear();
    confirmedSourceAction.clear();
    confirmedImport.clear();
    confirmedExport.clear();
    confirmedHelp.clear();
    confirmedBuild.clear();
    confirmedJob.clear();
    confirmedRestart.clear();
    confirmedPackages.clear();
  }

  function invalidateApprovals() {
    approvalRevision++;
    clearConfirmations();
    ui.invalidateApprovals();
    shiny.invalidate();
    plumber.invalidate();
  }
  type ShinyAction = {session: string; revision: number; action: 'start' | 'stop'; kind?: 'shiny' | 'plumber'};
  const debugCommands = {continue: 'c', next: 'n', stepIn: 's', finish: 'f'};
  type DebugAction = {
    session: string;
    stop: string;
    action: keyof typeof debugCommands | 'inspect' | 'locals' | 'stack' | 'select';
    frame?: number;
  };
  function debugActions(scope: Reply['scope']) {
    const actions = ['inspect'];
    if (!scope || scope.frame === 1) actions.push(...Object.keys(debugCommands));
    if (scope && settings().get<string[]>('sharedSurfaces')?.includes('environment')) {
      actions.push('stack', 'locals');
      if (scope.frames.length > 1) actions.push('select');
    }
    return actions;
  }
  function checkDebug(input: DebugAction) {
    checkSharing('console');
    const target = ui.debugStop;
    if (
      input.session !== toolSession() ||
      !target ||
      target.stop !== input.stop ||
      !debugActions(target.scope).includes(input.action) ||
      (input.action === 'select'
        ? !input.frame || !Number.isInteger(input.frame) || input.frame < 1 || input.frame > target.scope!.frames.length
        : input.frame !== undefined)
    )
      throw new Error('Select the original paused Console and refresh session status.');
    return target;
  }
  type PackageRequest = {
    session: string;
    revision: number;
    action: PackageAction;
    packages?: string[];
    archive?: string;
    dependencies?: boolean;
    repos?: string;
    filter?: string;
  };
  type BuildRequest = {session: string; revision: number; action: string};
  type JobRequest = Partial<StartJobOptions> & {
    session: string;
    revision: number;
    action: 'start' | 'stop' | 'log' | 'import' | 'remove';
    jobId?: string;
    target?: 'global' | 'env';
  };
  function jobOptions(input: JobRequest): StartJobOptions {
    return {...input, script: input.script ?? ''};
  }
  function checkJob(input: JobRequest) {
    checkSharing('jobs');
    if (input.action === 'import') checkSharing('console');
    if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
    if (input.revision !== jobs.currentRevision) throw new Error('Background jobs changed. Refresh session status.');
  }
  type PlotRequest = {session: string; plot: number};
  type PlotExport = PlotRequest & {
    format: PlotFormat;
    width: number;
    height: number;
    dpi?: number;
    path: string;
    open?: boolean;
  };
  function checkPlot(input: PlotRequest) {
    if (input.session !== toolSession() || busy() || ui.awaitingInput) throw new Error('Busy or stale R session.');
    checkSharing('plot');
    if (!ui.plotId || ui.plotId !== input.plot)
      throw new Error('Missing or changed plot. Refresh session status and confirm the intended target.');
  }
  function projectFile(raw: string, validate?: (parts: string[]) => void) {
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri;
    if (folder?.scheme !== 'file' || typeof raw !== 'string' || !raw.trim() || path.win32.isAbsolute(raw))
      throw new Error('Give a file path relative to the project folder.');
    const parts = raw.split(/[\\/]+/).filter(Boolean);
    validate?.(parts);
    const file = vscode.Uri.joinPath(folder, ...parts);
    const relative = verifyPathInsideFolder(folder.fsPath, file.fsPath, {
      message: validate ? 'Export inside the project folder.' : 'Import inside the project folder.'
    });
    return {file, relative};
  }
  // Resolve the export inside the open project. The plot must still be the one the user sees.
  function checkPlotExport(input: PlotExport) {
    checkPlot(input);
    if (!Object.hasOwn(plotFormats, input.format)) throw new Error('Use png, jpeg, tiff, svg or pdf.');
    const size = checkPlotResolution(input.width, input.height, input.dpi);
    const destination = projectFile(input.path, parts => checkPlotFile(parts, input.format));
    return {plot: ui.currentPlot(), target: ui.plotTarget(), size, ...destination};
  }
  type DataExport = {
    session: string;
    view: number;
    format: DataFormat;
    path: string;
    open?: boolean;
  };
  function checkDataExport(input: DataExport) {
    if (input.session !== toolSession() || busy() || ui.awaitingInput) throw new Error('Busy or stale R session.');
    checkSharing('data');
    if (!ui.viewId || ui.viewId !== input.view) throw new Error('Closed or stale Data Viewer. Refresh session status.');
    if (!Object.hasOwn(dataFormats, input.format)) throw new Error('Use csv or xlsx.');
    const target = ui.dataExportTarget();
    const destination = projectFile(input.path, parts => checkDataFile(parts, input.format));
    return {target, ...destination};
  }
  async function prepareExport(input: PlotExport | DataExport, file: vscode.Uri) {
    const approval = approvalRevision;
    const state = await fileState(file);
    if (approval !== approvalRevision || input.session !== toolSession())
      throw new Error('The session changed. Review the export again.');
    confirmedExport.set(file.toString(), {input, state});
    const openNote = !input.open
      ? ''
      : ui.staysInCode(file)
        ? '\nOpens the file in VS Code.'
        : '\nOpens the file in the system viewer.';
    return {exists: !!state, openNote};
  }

  async function exportFile(
    input: PlotExport | DataExport,
    destination: {file: vscode.Uri; relative: string},
    token: vscode.CancellationToken,
    requiresConfirmation: boolean,
    checkTarget: () => void,
    save: (execute: (command: Query) => Promise<Reply['result']>) => Promise<object>
  ) {
    const {file, relative} = destination;
    const key = file.toString();
    const confirmed = confirmedExport.get(key);
    confirmedExport.delete(key);
    const approval = approvalRevision;
    const check = () => {
      if (approval !== approvalRevision || input.session !== toolSession() || token.isCancellationRequested)
        throw new Error('Export request changed. Check the destination before retrying.');
      checkTarget();
    };
    check();
    if ((requiresConfirmation || confirmed) && !isDeepStrictEqual(confirmed?.input, input))
      throw new Error('Export request changed. Confirm again.');
    const result = await save(async command => {
      return (
        await run(command, 'agent', token, undefined, undefined, undefined, () => {
          check();
          if (confirmed) verifyFile(file, confirmed.state);
        })
      ).result;
    });
    check();
    let opened: true | string | undefined;
    if (input.open === true) {
      try {
        await ui.showFile(file);
        opened = true;
      } catch (error) {
        opened = errorMessage(error);
      }
      if (approval !== approvalRevision || session !== input.session || token.isCancellationRequested)
        throw new Error('Export completed, but the request changed. Refresh status.');
    }
    return toolResult({...result, path: relative, opened});
  }
  type ImportDataRequest = ImportOptions & {
    session: string;
    revision: number;
    action: 'preview' | 'import';
    allRows?: boolean;
  };
  function checkImportData(input: ImportDataRequest) {
    if (input.session !== toolSession() || input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
      throw new Error('Busy or stale R session. Refresh session status and confirm again.');
    checkSharing('environment');
    if (input.action === 'import') checkSharing('console');
    if (input.action !== 'preview' && input.action !== 'import') throw new Error('Use action preview or import.');
    if (input.allRows !== undefined && (input.action !== 'preview' || typeof input.allRows !== 'boolean'))
      throw new Error('allRows must be a boolean on a preview request.');
    return projectFile(input.path);
  }
  // Profiling is session-wide, never tied to one editor tab's lifetime (B2).
  async function startProfiling(
    origin: 'user' | 'agent',
    targetSession: string,
    interval?: number,
    token?: vscode.CancellationToken,
    beforeDispatch?: () => void
  ) {
    if (!session || session !== targetSession) throw new Error('The R session changed. Refresh status.');
    if (ui.profileStatus.active) throw new Error('Profiler is already running. Stop it first.');
    if (busy() || ui.awaitingInput) throw new Error('R is busy. Wait until R is ready before starting profiler.');
    let dispatched = false;
    try {
      const reply = await run(
        {profile: {action: 'start', ...(interval !== undefined ? {interval} : {})}},
        origin,
        token,
        undefined,
        undefined,
        undefined,
        () => {
          beforeDispatch?.();
          dispatched = true;
        }
      );
      if (reply.result.error || !reply.result.profile?.active)
        throw new Error(reply.result.error ?? 'Could not start R profiler.');
      ui.setProfiling(true);
      updateProfBar();
      return reply.result.profile;
    } catch (error) {
      if (dispatched && session === targetSession) {
        await discardProfiling(origin, targetSession);
      }
      throw error;
    }
  }

  async function stopProfiling(
    origin: 'user' | 'agent',
    targetSession: string,
    open = true,
    token?: vscode.CancellationToken,
    beforeDispatch?: () => void
  ) {
    if (!session || session !== targetSession) throw new Error('The R session changed. Refresh status.');
    if (busy() || ui.awaitingInput) throw new Error('R is busy. Wait until R is ready before stopping profiler.');
    let dispatched = false;
    try {
      const reply = await run({profile: {action: 'stop'}}, origin, token, undefined, undefined, undefined, () => {
        beforeDispatch?.();
        dispatched = true;
      });
      if (reply.result.error || !reply.result.profile)
        throw new Error(reply.result.error ?? 'Could not stop R profiler.');
      ui.recordProfile(reply.result.profile);
      updateProfBar();
      if (open) await ui.openProfileWindow(reply.result.profile);
      return reply.result.profile;
    } catch (error) {
      if (dispatched && session === targetSession) {
        ui.setProfiling(false);
        updateProfBar();
      }
      throw error;
    }
  }

  async function discardProfiling(origin: 'user' | 'agent', targetSession: string) {
    if (!session || session !== targetSession) return;
    await run({profile: {action: 'discard'}}, origin);
    if (session !== targetSession) return;
    ui.setProfiling(false);
    updateProfBar();
  }

  // Both entry points own exactly one start, execution and stop. A stale selection
  // before dispatch must discard that recording, never a later session's profile.
  async function profileCode(
    origin: 'user' | 'agent',
    targetSession: string,
    code: string,
    doc?: vscode.TextDocument,
    sender?: Surface,
    agent?: {token: vscode.CancellationToken; source?: number; interval?: number; verify: () => void}
  ) {
    const version = doc?.version;
    const approval = approvalRevision;
    await startProfiling(origin, targetSession, agent?.interval, agent?.token, agent?.verify);
    let dispatched = false;
    let recorded;
    let reply: Reply;
    try {
      reply = await run(code, origin, agent?.token, doc, sender, agent?.source, () => {
        if (session !== targetSession || doc?.version !== version || doc?.isClosed)
          throw new Error('Source or session changed before profiling started.');
        if (agent) {
          if (approval !== approvalRevision || agent.token.isCancellationRequested || targetSession !== toolSession())
            throw new Error('Cancelled or changed R session or sharing. Profiled code was not run.');
          checkSharing('profile');
          checkSharing('console');
          if (agent.source !== undefined && ui.sourceTarget(agent.source, true).code !== code)
            throw new Error('Selected Source code changed before profiling started.');
        }
        dispatched = true;
      });
    } finally {
      if (session === targetSession && ui.profileStatus.active) {
        if (dispatched) recorded = await stopProfiling(origin, targetSession, origin === 'user');
        else await discardProfiling(origin, targetSession);
      }
    }
    if (!recorded) throw new Error('Profile did not record results.');
    return {recorded, output: reply.output, error: reply.result.error};
  }

  async function handleUserProfile(
    action: 'run' | 'start' | 'stop',
    targetSession: string,
    code?: string,
    doc?: vscode.TextDocument,
    sender?: Surface
  ) {
    if (action === 'start') return startProfiling('user', targetSession);
    if (action === 'stop') return stopProfiling('user', targetSession);
    if (!code?.trim()) throw new Error('Select R code to profile.');
    return profileCode('user', targetSession, code, doc, sender);
  }

  type ProfileRequest = {
    session: string;
    revision: number;
    action: 'run' | 'start' | 'stop' | 'inspect';
    code?: string;
    source?: number;
    interval?: number;
    open?: boolean;
  };
  function checkProfile(input: ProfileRequest) {
    if (input.session !== toolSession() || input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
      throw new Error('Busy or stale R session. Refresh session status and confirm again.');
    checkSharing('profile');
    if (!['run', 'start', 'stop', 'inspect'].includes(input.action))
      throw new Error('Use action run, start, stop or inspect.');
    if (
      input.interval !== undefined &&
      (!Number.isFinite(input.interval) || input.interval < 0.001 || input.interval > 1.0)
    )
      throw new Error('interval must be between 0.001 and 1.0 seconds.');
    if (input.action === 'run') {
      checkSharing('console');
      if (ui.profileStatus.active)
        throw new Error('Profiler is already running. Stop it before starting a new profile.');
      if (input.source !== undefined) {
        if (input.code !== undefined) throw new Error('Provide either code or source, not both.');
        checkSharing('source');
        const target = ui.sourceTarget(input.source, true);
        if (!target.code.trim()) throw new Error('Select nonempty R code to profile.');
        return {code: target.code, doc: target.doc};
      }
      if (typeof input.code !== 'string' || !input.code.trim())
        throw new Error('Provide code or source for profile action run.');
      return {code: input.code};
    }
    if (input.action === 'start' && ui.profileStatus.active)
      throw new Error('Profiler is already running. Stop it before starting a new profile.');
    if (input.action === 'stop' && !ui.profileStatus.active) throw new Error('Profiler is not running.');
    if (input.action === 'inspect' && !ui.latestProfile) throw new Error('No profile has been recorded yet.');
    return {};
  }

  function projectRoot() {
    return project ? vscode.Uri.parse(project) : looseFolder ? vscode.Uri.file(looseFolder) : undefined;
  }
  type SourceActionInput = SourceCommandOptions & {
    session: string;
    version?: number;
    action: SourceActionKind;
    revision?: number;
    errorMode?: ErrorMode;
    editorMode?: 'source' | 'visual';
  };
  function checkSourceAction(input: SourceActionInput) {
    if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
    if (!sourceActionKinds.includes(input.action)) throw new Error(`Unsupported Source action '${input.action}'.`);
    if (input.action === 'setErrorMode') {
      checkSharing('console');
      if (input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
        throw new Error('Busy or stale R session revision. Refresh status before changing error mode.');
      if (!input.errorMode || !Object.hasOwn(errorModeCode, input.errorMode))
        throw new Error("Pass errorMode 'default', 'trace', or 'recover'.");
    } else {
      checkSharing('source');
    }
  }

  function editorTarget(input: SourceActionInput) {
    if (input.editorMode !== 'source' && input.editorMode !== 'visual')
      throw new Error("Pass editorMode 'source' or 'visual'.");
    const doc = ui.activeSourceDocument();
    if (!doc || !ui.activeEditorMode) throw new Error('Select a Markdown report first.');
    if (input.version !== undefined && input.version !== doc.version)
      throw new Error('Source document changed. Select the report again.');
    return doc;
  }

  function agentSearch(input: SourceActionInput, token: vscode.CancellationToken): ProjectSearch {
    const approval = approvalRevision;
    const root = projectRoot();
    const verify = () => {
      checkSharing('source');
      if (
        token.isCancellationRequested ||
        approval !== approvalRevision ||
        input.session !== toolSession() ||
        root?.toString() !== projectRoot()?.toString()
      )
        throw new Error('Project or sharing changed. Search again.');
    };
    return {
      root,
      glob: sourceFiles,
      token,
      run: async query => {
        const reply = await run(query, 'agent', token, undefined, undefined, undefined, verify);
        verify();
        return reply.result;
      }
    };
  }
  async function planSource(input: SourceActionInput, token: vscode.CancellationToken) {
    const approval = approvalRevision;
    if (input.version === undefined || !Number.isSafeInteger(input.version) || input.version < 1)
      throw new Error('Pass the current caret.version from r4vs_session_status.');
    if (input.width !== undefined && (!Number.isInteger(input.width) || input.width < 20 || input.width > 200))
      throw new Error('width must be an integer between 20 and 200.');
    const isRun =
      input.action === 'runSection' ||
      input.action === 'runToLine' ||
      input.action === 'runFromLine' ||
      input.action === 'runFunction';
    const isFormat = input.action === 'reformatCode' || input.action === 'reindent';
    if (isRun || input.action === 'sourceDocument') {
      checkSharing('console');
      if (input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
        throw new Error('Busy or stale R session revision. Refresh status before running code.');
    }
    if (isFormat && (busy() || ui.awaitingInput))
      throw new Error('R is busy. Wait until R is ready before formatting code.');
    const {panel, doc, plan} = await ui.planSourceAction(input.action, input.version, input, token);
    checkSharing('source');
    if (input.action === 'goToDefinition' && plan.origin === 'Environment') checkSharing('environment');
    let workspaceDef: Awaited<ReturnType<typeof findProjectDefinition>> | undefined;
    if (input.action === 'goToDefinition' && plan.origin === 'Workspace' && plan.name) {
      workspaceDef = await findProjectDefinition(agentSearch(input, token), plan.name, doc.uri);
      if (!workspaceDef) throw new Error(`No definition found for '${plan.name}' in this file or workspace.`);
      plan.topic = workspaceDef.file;
      plan.targetLine = workspaceDef.line;
      plan.targetColumn = workspaceDef.column;
      plan.summary = `Jump to definition of '${plan.name}' in ${workspaceDef.file}:${workspaceDef.line + 1}`;
    }
    if (isFormat) {
      if (plan.from === undefined || plan.to === undefined || typeof plan.code !== 'string')
        throw new Error('Could not determine code range to format.');
      const fmtReply = await run(
        {
          format: {
            code: plan.code,
            mode: input.action === 'reindent' ? 'reindent' : 'reformat',
            indent: ui.formatIndent(doc),
            ...(plan.baseIndent ? {baseIndent: plan.baseIndent} : {}),
            ...(plan.firstLine !== undefined ? {firstLine: plan.firstLine} : {}),
            ...(plan.lastLine !== undefined ? {lastLine: plan.lastLine} : {})
          }
        },
        'agent',
        token
      );
      checkSharing('source');
      if (fmtReply.result.error || typeof fmtReply.result.formatted?.text !== 'string')
        throw new Error(fmtReply.result.error ?? 'Formatter returned no text.');
      const current = ui.sourceSlice(doc, plan.from, plan.to);
      plan.replacement = fmtReply.result.formatted.text;
      plan.changed = plan.replacement !== current;
      plan.origin = fmtReply.result.formatted.formatter;
    }
    if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
      throw new Error('Cancelled or changed R session or sharing. Refresh status.');

    if (doc.version !== input.version || ui.activeSourceDocument() !== doc)
      throw new Error('Source document changed during planning. Refresh session status and try again.');
    return {panel, doc, plan, workspaceDef, isRun, isFormat};
  }

  function checkPackageRequest(input: PackageRequest) {
    checkSharing('packages');
    if (input.session !== toolSession() || input.revision !== ui.executionRevision || busy() || ui.awaitingInput)
      throw new Error('Busy or changed R session. Refresh status and confirm the target again.');
    if (!packageActions.includes(input.action)) throw new Error('Choose a supported package action.');
    if (input.action !== 'list' && input.action !== 'outdated' && input.action !== 'renvStatus')
      checkSharing('console');
  }

  // Both phases derive the exact command and its target. Re-resolve the library
  // from R on dispatch, even if the package name in the pane has not changed.
  async function packagePlan(input: PackageRequest, token: vscode.CancellationToken, preparing: boolean) {
    const {action, repos, dependencies} = input;
    const names = input.packages?.length ? parsePackageNames(input.packages) : [];
    const scope = names.join(', ');
    if (action === 'renvSnapshot' || action === 'renvRestore') {
      const project = projectPath();
      const {result} = await run({renvStatus: {project, resolveOnly: true}}, 'agent', token);
      const status = result.renvStatus;
      if (!status || !('lockPath' in status)) throw new Error('R did not resolve the project lockfile.');
      const restore = action === 'renvRestore';
      return {
        title: restore ? 'Restore R packages from the lockfile' : 'Update the project lockfile',
        effect: restore ? 'May download, compile and install packages.' : 'Writes the lockfile on disk.',
        call: buildRenvCall(action, project, status.lockPath),
        disk: packageFile(status.lockPath, restore, project)
      };
    }
    if (action === 'install') {
      const raw = input.archive?.trim();
      const archive = raw && path.resolve(projectPath(), raw);
      const call = buildInstallCall({packages: names, archive, dependencies, repos});
      return {
        title: 'Install ' + (archive || scope),
        effect: 'Updates your R library and may use the network and compile code.',
        call,
        disk: archive ? packageFile(archive, true, projectPath()) : undefined
      };
    }
    if (action === 'update')
      return {
        title: 'Update ' + (scope || 'all outdated packages'),
        effect: 'May download and install package updates in your R library.',
        call: buildUpdateCall({packages: names, repos})
      };
    const [name] = names;
    if (!name || names.length !== 1) throw new Error(`Specify exactly one package name to ${action}.`);
    if (action === 'remove') {
      const pkg = preparing
        ? ui.installedPackage(name)
        : (await run({packages: {}}, 'agent', token)).result.packages?.find(p => p.name === name);
      if (!pkg?.libPath) throw new Error('Refresh the list of installed packages before removing a package.');
      return {
        title: `Remove ${name} (${pkg.version}) from ${pkg.libPath}`,
        effect: "Detaches the package if loaded and deletes it permanently. This can't be undone.",
        call: buildRemoveCall(name, {priority: pkg.priority, lib: pkg.libPath})
      };
    }
    if (action !== 'attach' && action !== 'detach') throw new Error('Choose a supported package action.');
    return {
      title: (action === 'attach' ? 'Load ' : 'Detach ') + name,
      effect: 'Changes the packages attached to your live session.',
      call: action === 'attach' ? buildAttachCall(name) : buildDetachCall(name)
    };
  }

  // Bind even a preview to the original file and sharing scope. An approved
  // import reuses only the command shown in the confirmation, never its rows.
  function planImport(input: ImportDataRequest) {
    const {file, relative} = checkImportData(input);
    const approval = approvalRevision;
    const target = importTarget(file, input, input.action === 'import' ? 'plan' : input.allRows ? 'all' : 'preview');
    const verify = () => {
      if (approval !== approvalRevision || checkImportData(input).file.toString() !== file.toString())
        throw new Error('Import target changed. Confirm again.');
      target.verify();
    };
    return {relative, verify, query: target.query};
  }
  async function readImport(plan: ReturnType<typeof planImport>, token: vscode.CancellationToken) {
    const {result} = await run(plan.query, 'agent', token, undefined, undefined, undefined, plan.verify);
    if (token.isCancellationRequested) throw new vscode.CancellationError();
    plan.verify();
    if (!result.importPreview?.code) throw new Error('Could not preview dataset.');
    return result.importPreview;
  }

  function checkApp(input: ShinyAction) {
    const app = input.kind === 'plumber' ? plumber : shiny;
    if (input.session !== toolSession() || ui.awaitingInput || busy())
      throw new Error(`Busy or stale ${app.kind} session.`);
    checkSharing('shiny');
    return {app, doc: app.target(input.action, input.revision)};
  }
  async function createTemplateFile(defaultName: string, content: string, filters?: Record<string, string[]>) {
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri;
    const dest = await vscode.window.showSaveDialog({
      defaultUri: folder ? vscode.Uri.joinPath(folder, defaultName) : undefined,
      filters,
      saveLabel: `Create ${defaultName}`
    });
    if (!dest) return;
    await vscode.workspace.fs.writeFile(dest, new TextEncoder().encode(content));
    const viewColumn = fileGroup()?.viewColumn;
    if (documentKind(dest.path)) {
      await vscode.commands.executeCommand('vscode.openWith', dest, 'r4vs.workbench', {
        preview: false,
        viewColumn
      });
    } else {
      const doc = await vscode.workspace.openTextDocument(dest);
      await vscode.window.showTextDocument(doc, {preview: false, viewColumn});
    }
  }
  function userSession() {
    if (!session || !belongsToSession() || !inSessionProject())
      throw new Error('Select the active R workbench in the original trusted project.');
    return session;
  }

  // Bind commands before they open a picker or change focus. Revealing the
  // Console and waiting for pending reads can both outlive the selected target.
  function consoleTarget() {
    const target = userSession();
    const revision = ui.executionRevision;
    const verify = () => {
      if (target !== userSession() || revision !== ui.executionRevision)
        throw new Error('The R session changed. Review the command again.');
      if (busy() || ui.awaitingInput) throw new BusyError('Wait until R is ready and try again.');
    };
    verify();
    return verify;
  }

  async function runInConsole(code: string, verify = consoleTarget()) {
    await ui.revealConsole();
    await run(code, 'user', undefined, undefined, undefined, undefined, verify);
  }

  function projectPath() {
    const root = projectRoot();
    if (root?.scheme !== 'file') throw new Error('Select a project folder on the R workspace host.');
    return hostPath(root.fsPath);
  }

  function sourceTarget() {
    const doc = ui.activeSourceDocument();
    if (!doc) throw new Error('Select an R script or report in the R4VS editor first.');
    const {version} = doc;
    const selection = ui.sourceId;
    return () => {
      if (doc !== ui.activeSourceDocument() || version !== doc.version || selection !== ui.sourceId)
        throw new Error('The active document or selection changed. Start the command again.');
    };
  }

  async function namedEdit(
    action: 'insertSection' | 'extractFunction' | 'extractVariable',
    prompt: string,
    value: string
  ) {
    const verify = sourceTarget();
    const name = await vscode.window.showInputBox({prompt, placeHolder: value, value});
    if (name === undefined) return;
    verify();
    return ui.sendSourceCommand(action, action === 'insertSection' ? {title: name} : {newName: name});
  }

  async function renvStatus(origin: 'user' | 'agent', token?: vscode.CancellationToken) {
    const reply = await run({renvStatus: {project: projectPath()}}, origin, token);
    if (!reply.result.renvStatus || 'lockPath' in reply.result.renvStatus)
      throw new Error('R returned no renv status for this project.');
    return reply.result.renvStatus;
  }

  async function diagnostics(origin: 'user' | 'agent', token: vscode.CancellationToken) {
    const target = session;
    const project = selectedProject();
    const revision = ui.executionRevision;
    const verify = () => {
      if (token.isCancellationRequested) throw new vscode.CancellationError();
      if (
        target !== session ||
        project !== selectedProject() ||
        revision !== ui.executionRevision ||
        (target && !belongsToSession())
      )
        throw new Error('The project or R session changed. Check diagnostics again.');
    };
    verify();
    const report = await collectDiagnostics({
      sessionState: !target ? 'stopped' : busy() || ui.awaitingInput ? 'busy' : 'ready',
      embeddedKernel: !!target && ui.embedded,
      folder: vscode.workspace.workspaceFolders?.[0]?.uri,
      listR: () => ui.findR(target ? ui.rPath : (settings().get<string>('rPath') ?? '')),
      queryLive: async packages => {
        const {result} = await run({diagnostics: {packages}}, origin, token);
        if (!result.diagnostics) throw new Error('R did not return environment diagnostics.');
        return result.diagnostics;
      }
    });
    verify();
    return {report, verify};
  }

  function removalTool(scope: 'selected' | 'history'): vscode.LanguageModelTool<PlotRequest> {
    return {
      prepareInvocation({input}) {
        checkPlot(input);
        const {title, detail} = ui.plotRemoval(scope);
        return {
          confirmationMessages: {
            title,
            message: new vscode.MarkdownString().appendText(detail)
          }
        };
      },
      async invoke({input}, token) {
        checkPlot(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        // After dispatch cancellation cannot undo the removal. Reconcile the UI before withholding results.
        await ui.removePlots(
          scope,
          input.plot,
          'agent',
          async command =>
            (
              await run(command, 'agent', token, undefined, undefined, undefined, () => {
                if (approval !== approvalRevision || token.isCancellationRequested)
                  throw new Error('Cancelled or changed R session or sharing. Nothing was removed.');
                checkPlot(input);
              })
            ).result
        );
        if (approval !== approvalRevision || input.session !== toolSession() || token.isCancellationRequested)
          throw new Error('Removal dispatched. Refresh session status before taking any further action.');
        return toolResult({
          removed: scope === 'history' ? 'history' : input.plot,
          verification: 'Refresh session status and check the remaining page count.'
        });
      }
    };
  }
  shutdown = async () => {
    ui.closeReports();
    await stop();
  };
  context.subscriptions.push(
    watchSavedUntitled(),
    vscode.window.onDidChangeActiveTextEditor(updateProjectContext),
    vscode.window.tabGroups.onDidChangeTabs(updateProjectContext),
    vscode.window.tabGroups.onDidChangeTabGroups(updateProjectContext),
    vscode.workspace.onDidGrantWorkspaceTrust(updateProjectContext),
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      ui.resetReports();
      invalidateApprovals();
      updateProjectContext();
      void shiny.stop();
      void plumber.stop();
    }),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rPath')) {
        ui.resetReports();
        ui.clearRInstalls();
      }
      if (['r4vs.agentTools', 'r4vs.sharedSurfaces'].some(key => event.affectsConfiguration(key)))
        invalidateApprovals();
    }),
    vscode.commands.registerCommand('r4vs.setupLayout', () => setupLayout(() => ui.applyLayout())),
    vscode.commands.registerCommand('r4vs.openWalkthrough', () =>
      vscode.commands.executeCommand('workbench.action.openWalkthrough', `${context.extension.id}#r4vs.gettingStarted`)
    ),
    vscode.commands.registerCommand('r4vs.diagnostics', async () => {
      const {report, verify} = await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: 'Checking R4VS environment and toolchain…',
          cancellable: true
        },
        (_, token) => diagnostics('user', token)
      );
      await showDiagnosticsPicker(report, {
        startR: async () => {
          verify();
          await start(activeFile());
        },
        installPackage: async code => {
          const check = () => {
            verify();
            if (!session || busy() || ui.awaitingInput) throw new BusyError('Wait until R is ready and try again.');
          };
          check();
          await runInConsole(code, check);
        }
      });
    }),
    vscode.commands.registerCommand('r4vs.clearPlots', async () => {
      const target = session;
      const revision = ui.plotId;
      if (!inSessionProject() || !target || !revision || busy() || ui.awaitingInput || !vscode.workspace.isTrusted)
        throw new Error('Select an idle, trusted R workbench with plots.');
      const {title, detail} = ui.plotRemoval('history');
      const answer = await vscode.window.showWarningMessage(title, {modal: true, detail}, 'Clear All');
      if (answer !== 'Clear All') return;
      if (session !== target || !inSessionProject() || !vscode.workspace.isTrusted)
        throw new Error('The original R workbench is no longer active.');
      await ui.removePlots('history', revision, 'user', async command => (await run(command, 'user')).result);
    }),
    // VS Code hides the pin and the cross of every tab or of none. Without them a pane cannot close by accident.
    vscode.commands.registerCommand('r4vs.closeFile', (...target) => {
      if (target[0] instanceof vscode.Uri && target[0].scheme === 'r4vs-pane') return;
      if (!target[0]) {
        const active = vscode.window.tabGroups.activeTabGroup.activeTab;
        if (active?.input instanceof vscode.TabInputCustom && active.input.viewType === 'r4vs.pane') {
          const tab = fileTab();
          return tab ? vscode.window.tabGroups.close(tab) : undefined;
        }
      }
      return vscode.commands.executeCommand('workbench.action.closeActiveEditor', ...target);
    }),
    vscode.commands.registerCommand('r4vs.focusSource', () => ui.routeTo('source', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusConsole', () => ui.routeTo('console', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusTerminal', () => ui.routeTo('terminal', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusJobs', () => ui.routeTo('jobs', undefined, true)),
    vscode.commands.registerCommand('r4vs.startBackgroundJob', () => ui.routeTo('jobs', 'job-start', true)),
    vscode.commands.registerCommand('r4vs.profileSelection', () => {
      const current = userSession();
      const editor = vscode.window.activeTextEditor;
      if (editor && belongsToSession(editor.document)) {
        if (documentKind(editor.document.uri.path) !== 'script')
          throw new Error('Select R code in Source or open an R script to profile it.');
        return handleUserProfile(
          'run',
          current,
          editor.document.getText(editor.selection.isEmpty ? undefined : editor.selection),
          editor.document
        );
      }
      return ui.routeTo('source', 'profile-run', true);
    }),
    vscode.commands.registerCommand('r4vs.startProfiler', () => handleUserProfile('start', userSession())),
    vscode.commands.registerCommand('r4vs.stopProfiler', () => handleUserProfile('stop', userSession())),
    vscode.commands.registerCommand('r4vs.insertSection', () => namedEdit('insertSection', 'Section label', 'Section')),
    vscode.commands.registerCommand('r4vs.insertRoxygenSkeleton', () => ui.sendSourceCommand('insertRoxygen')),
    vscode.commands.registerCommand('r4vs.reflowComment', () => ui.sendSourceCommand('reflowComment')),
    vscode.commands.registerCommand('r4vs.executeCurrentSection', () => ui.sendSourceCommand('runSection')),
    vscode.commands.registerCommand('r4vs.executeToCurrentLine', () => ui.sendSourceCommand('runToLine')),
    vscode.commands.registerCommand('r4vs.executeFromCurrentLine', () => ui.sendSourceCommand('runFromLine')),
    vscode.commands.registerCommand('r4vs.executeCurrentFunction', () => ui.sendSourceCommand('runFunction')),
    vscode.commands.registerCommand('r4vs.goToDefinition', () => ui.sendSourceCommand('goToDefinition')),
    vscode.commands.registerCommand('r4vs.renameInScope', () => ui.sendSourceCommand('renameInScope')),
    vscode.commands.registerCommand('r4vs.extractFunction', () =>
      namedEdit('extractFunction', 'Function name', 'extracted_fn')
    ),
    vscode.commands.registerCommand('r4vs.extractLocalVariable', () =>
      namedEdit('extractVariable', 'Variable name', 'value')
    ),
    vscode.commands.registerCommand('r4vs.reformatCode', () => ui.sendSourceCommand('reformatCode')),
    vscode.commands.registerCommand('r4vs.reindentLines', () => ui.sendSourceCommand('reindent')),
    vscode.commands.registerCommand('r4vs.goToFileFunction', () => ui.goToFileFunction()),
    vscode.commands.registerCommand('r4vs.findUsages', () => ui.sendSourceCommand('findUsages')),
    vscode.commands.registerCommand('r4vs.sourceActiveDocument', () =>
      ui.sourceDocument(undefined, false, false, userSession())
    ),
    vscode.commands.registerCommand('r4vs.sourceActiveDocumentWithEcho', () =>
      ui.sourceDocument(undefined, true, false, userSession())
    ),
    vscode.commands.registerCommand('r4vs.sourceFile', () => ui.sourceDocument(undefined, false, true, userSession())),
    vscode.commands.registerCommand('r4vs.moveLinesUp', () => ui.sendSourceCommand('moveLinesUp')),
    vscode.commands.registerCommand('r4vs.moveLinesDown', () => ui.sendSourceCommand('moveLinesDown')),
    vscode.commands.registerCommand('r4vs.copyLinesDown', () => ui.sendSourceCommand('copyLinesDown')),
    vscode.commands.registerCommand('r4vs.removeLine', () => ui.sendSourceCommand('removeLine')),
    vscode.commands.registerCommand('r4vs.joinLines', () => ui.sendSourceCommand('joinLines')),
    vscode.commands.registerCommand('r4vs.jumpToMatching', () => ui.sendSourceCommand('jumpToMatching')),
    vscode.commands.registerCommand('r4vs.expandSelection', () => ui.sendSourceCommand('expandSelection')),
    vscode.commands.registerCommand('r4vs.shrinkSelection', () => ui.sendSourceCommand('shrinkSelection')),
    vscode.commands.registerCommand('r4vs.insertSnippet', async () => {
      const verify = sourceTarget();
      const picked = await vscode.window.showQuickPick(
        RSTUDIO_SNIPPETS.map(s => ({label: s.trigger, description: s.description})),
        {placeHolder: 'Insert built-in RStudio R snippet…'}
      );
      if (!picked) return;
      verify();
      return ui.sendSourceCommand('insertSnippet', {snippet: picked.label});
    }),
    vscode.commands.registerCommand('r4vs.toggleBreakpoint', () => ui.sendSourceCommand('toggleBreakpoint')),
    vscode.commands.registerCommand('r4vs.clearBreakpoints', () => ui.clearBreakpoints(undefined, session)),
    vscode.commands.registerCommand('r4vs.debugOnError', async () => {
      const current = userSession();
      const verify = consoleTarget();
      const picked = await vscode.window.showQuickPick(
        [
          {label: 'Message Only (Default)', description: 'options(error = NULL)', mode: 'default' as ErrorMode},
          {
            label: 'Error Inspector (Traceback)',
            description: 'Print traceback(2) on error',
            mode: 'trace' as ErrorMode
          },
          {
            label: 'Break in Code (utils::recover)',
            description: 'Enter browser/recover frame selector on error',
            mode: 'recover' as ErrorMode
          }
        ],
        {placeHolder: `On Error (current: ${ui.errorMode})`}
      );
      if (!picked) return;
      verify();
      await ui.setErrorMode(picked.mode, current);
    }),
    vscode.commands.registerCommand('r4vs.focusHelp', () => ui.routeTo('help', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusHistory', () => ui.routeTo('history', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusPlots', () => ui.routeTo('plots', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusPackages', () => ui.routeTo('packages', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusEnvironment', () => ui.routeTo('environment', undefined, true)),
    vscode.commands.registerCommand('r4vs.focusConnections', () => ui.routeTo('connections', undefined, true)),
    vscode.commands.registerCommand('r4vs.toggleVisualMode', () => ui.setEditorMode()),
    vscode.commands.registerCommand('r4vs.focusViewer', () => ui.routeTo('viewer', undefined, true)),
    vscode.commands.registerCommand('r4vs.publishDocument', async () => {
      const verify = consoleTarget();
      const root = projectPath();
      const doc = ui.activeSourceDocument() ?? vscode.window.activeTextEditor?.document;
      const file = doc?.uri.scheme === 'file' && belongsToSession(doc) ? doc : undefined;
      const picked = await vscode.window.showQuickPick(
        [
          {label: 'Posit Connect / shinyapps.io — Deploy App Directory', description: root, mode: 'app' as const},
          ...(file
            ? [
                {
                  label: `Deploy ${path.basename(file.uri.fsPath)}`,
                  description: 'rsconnect::deployDoc()',
                  mode: 'document' as const
                }
              ]
            : []),
          {
            label: 'Quarto Publish (Terminal)',
            description: 'quarto publish (requires Quarto CLI)',
            mode: 'quarto' as const
          }
        ],
        {placeHolder: 'Choose publishing target…'}
      );
      if (!picked) return;
      verify();
      if (picked.mode === 'quarto') {
        await ui.routeTo('terminal', undefined, true);
        void vscode.window.showInformationMessage(
          'Run `quarto publish` in the R4VS Terminal after checking its working directory.'
        );
        return;
      }
      const document = picked.mode === 'document' ? file : undefined;
      const destination = document ? hostPath(document.uri.fsPath) : root;
      const version = document?.version;
      const disk = document && scriptState(document);
      const verifyPublish = () => {
        verify();
        if (root !== projectPath()) throw new Error('The project changed. Nothing was deployed.');
        if (document) {
          if (
            document.isClosed ||
            document.isDirty ||
            document.version !== version ||
            document.uri.toString() !== activeFile()?.toString() ||
            !isDeepStrictEqual(disk, scriptState(document))
          )
            throw new Error('Select and save the original document before publishing.');
        } else if (vscode.workspace.textDocuments.some(open => open.isDirty && belongsToSession(open))) {
          throw new Error('Save project changes before deploying the app directory.');
        }
      };
      verifyPublish();
      const call = document
        ? `rsconnect::deployDoc(doc = ${JSON.stringify(destination)})`
        : `rsconnect::deployApp(appDir = ${JSON.stringify(root)})`;
      const code = `if (!requireNamespace("rsconnect", quietly = TRUE)) stop('Install rsconnect with install.packages("rsconnect") to publish.') else ${call}`;
      const confirm = await vscode.window.showWarningMessage(
        'Publish to an external server via rsconnect?',
        {
          modal: true,
          detail: `${document ? 'The document and its dependencies may include .Rprofile.' : 'The deployment can include files throughout the project directory.'}\n\n${call}`
        },
        'Publish'
      );
      if (confirm === 'Publish') await runInConsole(code, verifyPublish);
    }),
    vscode.commands.registerCommand('r4vs.pythonConfig', () => runInConsole('reticulate::py_config()')),
    vscode.commands.registerCommand('r4vs.startPythonRepl', () => {
      if (!ui.embedded)
        throw new Error(
          'The Python REPL requires interactive R. Use the Terminal or reticulate::py_run_file() instead.'
        );
      return runInConsole('reticulate::repl_python()');
    }),
    vscode.commands.registerCommand('r4vs.clearConsole', () => {
      if (session && vscode.workspace.isTrusted && inSessionProject()) ui.clearConsole();
    }),
    vscode.commands.registerCommand('r4vs.restartR', () => {
      if (session && vscode.workspace.isTrusted && inSessionProject()) return ui.routeTo('console', 'restart', true);
    }),
    ...[
      ...tabLineButtons,
      ...labelledVersions.map((version): (typeof tabLineButtons)[number] => [
        versionCommand + version,
        'console',
        'r-version'
      ])
    ].map(([command, pane, button]) =>
      vscode.commands.registerCommand(command, () => {
        if (session && vscode.workspace.isTrusted && inSessionProject()) return ui.routeTo(pane, button, true);
      })
    ),
    vscode.commands.registerCommand('r4vs.openShortcuts', async () => {
      await vscode.commands.executeCommand('workbench.action.openApplicationSettingsJson', {
        revealSetting: {key: 'r4vs.rstudioBindings', edit: true}
      });
    }),
    vscode.commands.registerCommand('r4vs.runApp', (uri?: vscode.Uri) => runSelectedApp(shiny, uri)),
    vscode.commands.registerCommand('r4vs.stopApp', () => shiny.stop()),
    vscode.commands.registerCommand('r4vs.runPlumber', (uri?: vscode.Uri) => runSelectedApp(plumber, uri)),
    vscode.commands.registerCommand('r4vs.stopPlumber', () => plumber.stop()),
    vscode.commands.registerCommand('r4vs.loadWorkspace', () => ui.workspaceFile('load', userSession())),
    vscode.commands.registerCommand('r4vs.saveWorkspace', () => ui.workspaceFile('save', userSession())),
    vscode.commands.registerCommand('r4vs.freeUnusedMemory', () => ui.freeUnusedMemory(userSession())),
    vscode.commands.registerCommand('r4vs.renvStatus', async () => {
      const target = userSession();
      const st = await renvStatus('user');
      if (target !== userSession()) throw new Error('The active R session changed.');
      void vscode.window.showInformationMessage(
        st.summary || (st.synchronized ? 'renv library is synchronized.' : 'renv status checked.')
      );
    }),
    vscode.commands.registerCommand('r4vs.renvSnapshot', () =>
      runInConsole(buildRenvCall('renvSnapshot', projectPath()))
    ),
    vscode.commands.registerCommand('r4vs.renvRestore', () =>
      runInConsole(buildRenvCall('renvRestore', projectPath()))
    ),
    vscode.commands.registerCommand('r4vs.newRScript', () =>
      createTemplateFile('script.R', '# New R Script\n\n', {'R Script': ['R', 'r']})
    ),
    vscode.commands.registerCommand('r4vs.newQuartoDoc', () =>
      createTemplateFile(
        'report.qmd',
        '---\ntitle: "Untitled"\nformat: html\n---\n\n## Quarto\n\n```{r}\n1 + 1\n```\n',
        {'Quarto Document': ['qmd']}
      )
    ),
    vscode.commands.registerCommand('r4vs.newRMarkdownDoc', () =>
      createTemplateFile(
        'report.Rmd',
        '---\ntitle: "Untitled"\noutput: html_document\n---\n\n```{r setup, include=FALSE}\nknitr::opts_chunk$set(echo = TRUE)\n```\n\n## R Markdown\n\n```{r}\nsummary(cars)\n```\n',
        {'R Markdown': ['Rmd', 'rmd']}
      )
    ),
    vscode.commands.registerCommand('r4vs.newShinyApp', () =>
      createTemplateFile(
        'app.R',
        'library(shiny)\n\nui <- fluidPage(\n  titlePanel("Shiny App"),\n  sidebarLayout(\n    sidebarPanel(\n      sliderInput("bins", "Number of bins:", min = 1, max = 50, value = 30)\n    ),\n    mainPanel(\n      plotOutput("distPlot")\n    )\n  )\n)\n\nserver <- function(input, output, session) {\n  output$distPlot <- renderPlot({\n    hist(faithful$eruptions, breaks = input$bins)\n  })\n}\n\nshinyApp(ui, server)\n',
        {'Shiny Web App': ['R', 'r']}
      )
    ),
    vscode.commands.registerCommand('r4vs.start', () => start(activeFile())),
    vscode.commands.registerCommand('r4vs.stop', async () => {
      const target = runtime;
      if (
        !target ||
        !(await vscode.window.showWarningMessage('Stop R and discard in-memory objects?', {modal: true}, 'Stop R'))
      )
        return;
      if (runtime !== target) throw new Error('The original R process has closed. No other session was stopped.');
      await stop();
    }),
    vscode.lm.registerTool('r4vs_session_status', {
      invoke: async (_, token) => {
        const session = toolSession();
        const approval = approvalRevision;
        // A build and a document preview run in their own processes, so their state is current
        // even while R is busy.
        const sharedSurfaces = settings().get<string[]>('sharedSurfaces');
        const shareBuild = sharedSurfaces?.includes('build');
        const [versions] = await Promise.all([
          ui.waitingFor ? undefined : rVersions(sharedSurfaces),
          shareBuild && !busy() && !ui.awaitingInput ? build.refresh() : undefined
        ]);
        const packageBuild = shareBuild ? build.status() : undefined;
        const backgroundJobs = sharedSurfaces?.includes('jobs') ? jobs.status() : undefined;
        // Discovery can outlive a permission change or a session switch. Read
        // all live targets together after the last await.
        if (token.isCancellationRequested || approval !== approvalRevision || session !== toolSession())
          throw new Error('R session or sharing changed. Refresh session status.');
        const preview = sharedSurfaces?.includes('source') ? ui.report?.status : undefined;
        if (ui.waitingFor) {
          const target = sharedSurfaces?.includes('console') ? ui.debugStop : undefined;
          const actions = target ? debugActions(target.scope) : undefined;
          return toolResult({
            session,
            busy: true,
            waitingFor: ui.waitingFor,
            stop: target?.stop,
            frame: actions?.includes('stack') ? target?.scope?.frame : undefined,
            actions,
            queuedChunks: sharedSurfaces?.includes('source') ? ui.queuedChunks : undefined,
            build: packageBuild,
            jobs: backgroundJobs,
            profile: sharedSurfaces?.includes('profile') ? ui.profileStatus : undefined,
            preview
          });
        }
        if (busy())
          return toolResult({
            session,
            busy: true,
            operations: [...pending.values()].map(({operation, origin}) => ({operation, origin})),
            queuedChunks: sharedSurfaces?.includes('source') ? ui.queuedChunks : undefined,
            // A restart is how a user leaves code that never returns, so it stays available.
            rVersions: versions,
            build: packageBuild,
            jobs: backgroundJobs,
            profile: sharedSurfaces?.includes('profile') ? ui.profileStatus : undefined,
            preview
          });
        const plot = sharedSurfaces?.includes('plot') ? ui.plotId : undefined;
        const selected = plot ? ui.plotTarget() : undefined;
        const chunk = sharedSurfaces?.includes('source')
          ? ui.currentChunk(sharedSurfaces.includes('console'))
          : undefined;
        return toolResult({
          session,
          revision: ui.executionRevision,
          // A manual submission can wait behind a read. Rust refuses an agent turn until it finishes.
          busy: pending.size > 0,
          view: sharedSurfaces?.includes('data') ? ui.viewId : undefined,
          rVersions: versions,
          workingDirectory: sharedSurfaces?.includes('console') ? ui.workingDirectory : undefined,
          // R can no longer read its folder, for example after it was removed.
          workingDirectoryStale: sharedSurfaces?.includes('console') ? ui.workingDirectoryStale : undefined,
          directoryChoices: sharedSurfaces?.includes('console')
            ? ui.directoryChoices(sharedSurfaces.includes('source'))
            : undefined,
          plot,
          help: sharedSurfaces?.includes('help') ? ui.helpTarget : undefined,
          shiny: sharedSurfaces?.includes('shiny') ? shiny.status() : undefined,
          plumber: sharedSurfaces?.includes('shiny') ? plumber.status() : undefined,
          build: packageBuild,
          jobs: backgroundJobs,
          connections: sharedSurfaces?.includes('connections') ? ui.connectionObjects : undefined,
          rstudioapi: true,
          profile: sharedSurfaces?.includes('profile') ? ui.profileStatus : undefined,
          source: sharedSurfaces?.includes('source') && !chunk ? ui.sourceId : undefined,
          chunk,
          caret: sharedSurfaces?.includes('source') ? ui.caret : undefined,
          editorMode: sharedSurfaces?.includes('source') ? ui.activeEditorMode : undefined,
          breakpoints: sharedSurfaces?.includes('source') ? ui.breakpointsStatus : undefined,
          errorMode: sharedSurfaces?.includes('console') ? ui.errorMode : undefined,
          feedback: sharedSurfaces?.includes('source') ? ui.feedbackStatus : undefined,
          preview,
          page: selected?.page,
          total: selected?.total,
          drawingCodeAvailable: selected && !!selected.code,
          sharedSurfaces
        });
      }
    }),
    vscode.lm.registerTool<{session: string; path?: string}>('r4vs_restart_session', {
      async prepareInvocation({input}) {
        if (toolSession() !== input.session) throw new Error('The R session changed. Refresh status.');
        const {version} = ui.restartTarget(input);
        confirmedRestart.set(input.session, {target: restartTarget(), path: input.path});
        return {
          confirmationMessages: {
            title: version ? `Restart R in R ${version}?` : 'Restart R?',
            message: new vscode.MarkdownString().appendText(
              `${label}\nEnds this R session and starts a new one in the same project. ${ui.objectCount ? `Removes ${ui.objectCount} ${ui.objectCount === 1 ? 'object' : 'objects'} from Global Environment and unloads packages.` : 'Unloads packages.'} Running code, a Shiny app and a package build stop. This can't be undone.` +
                (version ? `\nR ${version} becomes the R that R4VS starts.` : '')
            )
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        if (toolSession() !== input.session) throw new Error('The R session changed. R was not restarted.');
        if (token.isCancellationRequested) {
          confirmedRestart.delete(input.session);
          throw new Error('Cancelled.');
        }
        const confirmed = confirmedRestart.get(input.session);
        confirmedRestart.delete(input.session);
        if (
          (toolInvocationToken || confirmed) &&
          !isDeepStrictEqual(confirmed, {target: restartTarget(), path: input.path})
        )
          throw new Error('The Environment or R version changed. Confirm the restart again.');
        await restart(ui.restartTarget({...input, count: confirmed?.target.count}).rPath);
        // Copilot verifies the new session and its empty Environment through status.
        return toolResult({restarted: true, session, version: ui.rVersion});
      }
    }),
    vscode.lm.registerTool<DebugAction>('r4vs_debug', {
      prepareInvocation({input}) {
        const target = checkDebug(input);
        const frame = target.scope?.frame;
        const message =
          input.action === 'stack'
            ? 'Share function names and the source file and lines each frame has reached. No arguments or local values.'
            : input.action === 'locals'
              ? 'Share every binding name, kind and available plain scalar display value in frame #' +
                frame +
                '. This may include private values. Larger objects are described by name and kind only.'
              : input.action === 'select'
                ? 'Show frame #' +
                  input.frame +
                  ' in Environment. Execution stays paused. Sharing the locals requires separate approval.'
                : input.action === 'inspect'
                  ? 'Share all Console output since the previous debugger stop or start of this command. It may include private values.'
                  : 'Run ' +
                    debugCommands[input.action] +
                    ' in the R browser. This can resume project code with your account permissions. Output stays local.';
        return {
          confirmationMessages: {
            title: 'R debugger · ' + input.action,
            message: new vscode.MarkdownString().appendText(message)
          }
        };
      },
      async invoke({input}, token) {
        const target = checkDebug(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        if (input.action === 'inspect') return toolResult({stop: input.stop, output: target.output});
        if (input.action === 'stack')
          return toolResult({
            stop: input.stop,
            frame: target.scope!.frame,
            frames: target.scope!.frames,
            sourceChanged: target.sourceChanged
          });
        if (input.action === 'locals')
          return toolResult({
            stop: input.stop,
            frame: target.scope!.frame,
            bindings: target.scope!.objects,
            scope: 'Selected call only. The R browser can evaluate lazy arguments in a different environment.'
          });
        await target.send(input.action === 'select' ? input.frame! : debugCommands[input.action]);
        return toolResult({delivered: true, instruction: 'Refresh session status to verify progress.'});
      }
    }),
    vscode.lm.registerTool<ShinyAction>('r4vs_shiny', {
      prepareInvocation({input}) {
        const {doc, app} = checkApp(input);
        const start = input.action === 'start';
        const name = app.label;
        return {
          confirmationMessages: {
            title: start ? `Run the saved ${name} in an isolated R process?` : `Stop this isolated ${name}?`,
            message: new vscode.MarkdownString().appendText(
              doc.uri.fsPath +
                '\n' +
                (start
                  ? `Run project code with your account permissions and open the local ${app === plumber ? 'API documentation' : 'app'} in a separate VS Code browser window. Share with Agent requires separate consent.`
                  : `Stop the ${name}, close its browser tab and discard its in-memory state. The interactive R Console stays running.`)
            )
          }
        };
      },
      async invoke({input}, token) {
        const {app} = checkApp(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        if (input.action === 'start') await runApp(app, () => checkApp(input), token);
        else await app.stop();
        if (approval !== approvalRevision || session !== input.session || token.isCancellationRequested)
          throw new Error(`${app.kind} result withheld. Refresh status before taking any further action.`);
        return toolResult({
          session,
          kind: input.kind ?? 'shiny',
          action: input.action,
          phase: app.status()?.phase ?? 'idle'
        });
      }
    }),
    vscode.lm.registerTool<BuildRequest>('r4vs_build', {
      async prepareInvocation({input}) {
        checkSharing('build');
        if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
        const status = build.status();
        if (input.action === 'log') {
          build.checkRevision(input.revision);
          confirmedBuild.set(input.session, {target: restartTarget(), action: input.action, revision: input.revision});
          return {
            invocationMessage: 'Reading the build log',
            confirmationMessages: {
              title: `Share the complete ${status.action ? buildActions[status.action].label : 'build'} log with Copilot?`,
              message: new vscode.MarkdownString().appendText(
                `${label} · ${status.package} · ${status.phase}\nShare every line R, make and compilers wrote, including file paths and environment details.`
              )
            }
          };
        }
        const approval = approvalRevision;
        const action = await build.target(input.action, input.revision);
        if (approval !== approvalRevision || input.session !== toolSession())
          throw new Error('The session or sharing changed. Refresh the build target.');
        if (isInstallAction(action)) checkSharing('console');
        const {label: name, kind, effect} = buildActions[action];
        const call = build.commandLine(action);
        const pkg = build.status().package;
        if (!pkg) throw new Error('The package changed. Refresh session status.');
        confirmedBuild.set(input.session, {target: restartTarget(), action, revision: input.revision});
        if (isInstallAction(action)) {
          const lost = ui.objectCount
            ? `Removes ${ui.objectCount} ${ui.objectCount === 1 ? 'object' : 'objects'} from Global Environment and unloads packages.`
            : 'Unloads packages.';
          return {
            invocationMessage: `Running ${name} for ${pkg}`,
            confirmationMessages: {
              title: `${name} ${pkg} and restart R?`,
              message: new vscode.MarkdownString()
                .appendText(
                  `${label} · Runs project code with your account permissions and installs into the selected R library.\n` +
                    `On success, ends this R session, ${lost.charAt(0).toLowerCase() + lost.slice(1)} Running code and any Shiny app stop. This can't be undone. Then starts a new R session and runs ${buildAttachCall(pkg)}. Shares any attachment error. On failure, the current R session stays running.\n`
                )
                .appendCodeblock(call, 'sh')
            }
          };
        }
        return {
          invocationMessage: `Running ${name} for ${pkg}`,
          confirmationMessages: {
            title: `Run ${name} for ${pkg} in a separate R process?`,
            message: new vscode.MarkdownString()
              .appendText(`${label} · Runs project code with your account permissions. ${effect}\n`)
              .appendCodeblock(call, kind === 'cmd' ? 'sh' : 'r')
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        checkSharing('build');
        if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
        const confirmed = confirmedBuild.get(input.session);
        confirmedBuild.delete(input.session);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        if (
          (toolInvocationToken || confirmed) &&
          (confirmed?.action !== input.action || confirmed.revision !== input.revision)
        )
          throw new Error('Confirm the build target again.');
        if (input.action === 'log') return toolResult(build.log(input.revision));
        const approval = approvalRevision;
        const action = await build.target(input.action, input.revision);
        checkSharing('build');
        if (isInstallAction(action)) checkSharing('console');
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Cancelled or changed R session or sharing. Refresh status.');
        const {
          revision,
          phase,
          exitCode,
          durationMs,
          restarted,
          session: nextSession,
          attached,
          attachError
        } = await runBuild(
          action,
          'agent',
          input.session,
          input.revision,
          confirmed?.target ?? restartTarget(),
          token,
          approval
        );
        checkSharing('build');
        if (
          token.isCancellationRequested ||
          approval !== approvalRevision ||
          (restarted ? nextSession : input.session) !== toolSession()
        )
          throw new Error(
            'Build finished, but sharing or session changed. Refresh status before taking any further action.'
          );
        if (isInstallAction(action))
          return toolResult({
            revision,
            action,
            phase,
            exitCode,
            durationMs,
            restarted,
            session: nextSession ?? session,
            attached,
            attachError,
            verification: restarted
              ? 'Refresh r4vs_session_status to verify the new session and read the log with action log, the new session and this revision.'
              : 'Read the log with action log and this revision to see why the install did not complete.'
          });
        return toolResult({
          revision,
          action,
          phase,
          exitCode,
          durationMs,
          verification:
            'Read the log with action log and this revision. The exit status alone does not show which checks ran.'
        });
      }
    }),
    vscode.lm.registerTool<PackageRequest>('r4vs_packages', {
      async prepareInvocation({input}, token) {
        checkPackageRequest(input);
        if (input.action === 'renvStatus') {
          return {
            invocationMessage: 'Checking renv project status',
            confirmationMessages: {
              title: 'Check renv lockfile status (read-only)?',
              message: new vscode.MarkdownString().appendText(
                `${label}\nRuns renv::status() for ${projectPath()} and shares whether renv.lock is synchronized. Does not modify your library.`
              )
            }
          };
        }
        if (input.action === 'list') {
          const scope = input.filter?.trim() ? ` matching "${input.filter.trim()}"` : '';
          return {
            invocationMessage: 'Listing installed R packages',
            confirmationMessages: {
              title: 'Share installed R packages with Copilot?',
              message: new vscode.MarkdownString().appendText(
                `${label}\nShare installed package names, versions, titles, priorities, library paths and attached state${scope}.`
              )
            }
          };
        }
        if (input.action === 'outdated') {
          return {
            invocationMessage: 'Checking for outdated R packages',
            confirmationMessages: {
              title: 'Check configured repositories for R package updates?',
              message: new vscode.MarkdownString().appendText(
                `${label}\nQueries ${input.repos?.trim() || 'your configured R repositories (defaulting @CRAN@ to cloud.r-project.org)'} over the network and shares outdated package names and versions. Does not install anything.`
              )
            }
          };
        }
        const approval = approvalRevision;
        const plan = await packagePlan(input, token, true);
        checkPackageRequest(input);
        if (approval !== approvalRevision || token.isCancellationRequested)
          throw new Error('Cancelled or changed sharing. Confirm the package target again.');
        confirmedPackages.set(input.session, plan);
        return {
          invocationMessage: plan.title,
          confirmationMessages: {
            title: plan.title + '?',
            message: new vscode.MarkdownString()
              .appendText(
                `${label} · Runs in the live R session with your permissions. ${plan.effect} Shares the complete Console output and errors with the model.\n`
              )
              .appendCodeblock(plan.call, 'r')
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        checkPackageRequest(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        const guard = () => {
          checkSharing('packages');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Package operation result withheld.');
        };
        if (input.action === 'list') {
          const reply = await run({packages: {}}, 'agent', token);
          guard();
          if (reply.result.error) throw new Error(reply.result.error);
          const all = reply.result.packages ?? [];
          if (all.length) ui.publishPackages(input.session, all);
          const q = input.filter?.trim().toLowerCase();
          const attached = new Set(ui.attachedPackages);
          const filtered = (
            q ? all.filter(p => p.name.toLowerCase().includes(q) || (p.title ?? '').toLowerCase().includes(q)) : all
          ).map(p => ({...p, attached: attached.has(p.name)}));
          return toolResult({total: all.length, count: filtered.length, packages: filtered});
        }
        if (input.action === 'renvStatus') {
          const status = await renvStatus('agent', token);
          guard();
          return toolResult(status);
        }
        if (input.action === 'outdated') {
          const reply = await run({outdated: {repos: input.repos?.trim() || undefined}}, 'agent', token);
          guard();
          if (reply.result.error) throw new Error(reply.result.error);
          const outdated = reply.result.outdated ?? [];
          return toolResult({count: outdated.length, outdated});
        }
        const confirmed = confirmedPackages.get(input.session);
        confirmedPackages.delete(input.session);
        const requested = input.packages?.length ? parsePackageNames(input.packages) : [];
        if (requested.length) {
          await run({packageNames: requested}, 'agent', token);
        }
        guard();
        const plan = await packagePlan(input, token, false);
        guard();
        if ((toolInvocationToken || confirmed) && !isDeepStrictEqual(confirmed, plan))
          throw new Error('Package target changed. Review the command and confirm again.');
        const execReply = await run(plan.call, 'agent', token, undefined, undefined, undefined, () => {
          guard();
          checkPackageRequest(input);
          if (plan.disk && !isDeepStrictEqual(plan.disk, packageFile(plan.disk.file, false, projectPath())))
            throw new Error('The package file changed. Review the file again.');
        });
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Result withheld. Package command already ran.');
        checkSharing('packages');
        checkSharing('console');
        const refreshed = await run({packages: {}}, 'agent', token);
        guard();
        const packages = refreshed.result.packages;
        if (!packages) throw new Error('The package command ran, but R did not return an updated package list.');
        ui.publishPackages(input.session, packages);
        const installed = new Map(packages.map(pkg => [pkg.name, pkg] as const));
        const attached = new Set(ui.attachedPackages);
        return toolResult({
          action: input.action,
          ok: !execReply.result.error,
          error: execReply.result.error ?? undefined,
          output: execReply.output ?? '',
          revision: ui.executionRevision,
          installed: requested.map(name => {
            const match = installed.get(name);
            return {name, installed: !!match, version: match?.version, attached: attached.has(name)};
          })
        });
      }
    }),
    vscode.lm.registerTool<JobRequest>('r4vs_job', {
      prepareInvocation({input}) {
        checkJob(input);
        if (input.action === 'start') {
          const resolved = jobs.resolveStart(jobOptions(input), 'agent');
          confirmedJob.set(input.session, {input, start: resolved});
          const modeInfo = jobResultsModes[resolved.resultsMode];
          const resultsNote =
            resolved.resultsMode === 'none'
              ? 'No workspace objects will be saved.'
              : resolved.resultsMode === 'global'
                ? 'Serializable top-level objects will be saved for explicit import into Global Environment (requires separate approval).'
                : `Serializable top-level objects will be saved for explicit import into ${resolved.resultsName} (requires separate approval).`;
          return {
            invocationMessage: `Starting background job ${resolved.name}`,
            confirmationMessages: {
              title: `Run ${resolved.relScript} as a background R job?`,
              message: new vscode.MarkdownString().appendText(
                `${label} · Runs project code in an isolated R process with your account permissions. Working directory: ${resolved.relDir}.\n` +
                  `${modeInfo.label}: ${resultsNote} Connections, external pointers and active bindings cannot be transferred across R processes.`
              )
            }
          };
        }
        const jobId = input.jobId?.trim();
        if (!jobId) throw new Error('Specify jobId from r4vs_session_status.');
        const item = jobs.summary(jobId);
        confirmedJob.set(input.session, {input, bytes: item.outputBytes, revision: ui.executionRevision});
        if (input.action === 'log') {
          return {
            invocationMessage: `Reading output of background job ${item.name}`,
            confirmationMessages: {
              title: `Share the complete output log of background job ${item.name} with Copilot?`,
              message: new vscode.MarkdownString().appendText(
                `${label} · ${item.id} · ${item.phase} · ${item.outputBytes} bytes\n` +
                  'Share every line printed by this background R process, including file paths and values.'
              )
            }
          };
        }
        if (input.action === 'stop') {
          if (item.phase !== 'running') throw new Error(`Background job ${item.name} is not running.`);
          return {
            invocationMessage: `Stopping background job ${item.name}`,
            confirmationMessages: {
              title: `Stop background job ${item.name}?`,
              message: new vscode.MarkdownString().appendText(
                `${item.script} (${item.id})\nTerminates this isolated R process and any child processes it started. Its output log stays available.`
              )
            }
          };
        }
        if (input.action === 'import') {
          if (busy() || ui.awaitingInput)
            throw new Error('R is busy. Wait until R is ready before importing job results.');
          const prepared = jobs.prepareImport(jobId, input.target, input.resultsName);
          const list = prepared.objects.join(', ');
          const skippedNote = prepared.skipped.length
            ? `\nSkipped non-serializable objects: ${prepared.skipped.map(s => `${s.name} (${s.reason})`).join(', ')}.`
            : '';
          return {
            invocationMessage: `Importing results from background job ${prepared.job.name}`,
            confirmationMessages: {
              title: `Import ${prepared.objects.length} ${prepared.objects.length === 1 ? 'object' : 'objects'} from ${prepared.job.name} into ${prepared.targetLabel}?`,
              message: new vscode.MarkdownString()
                .appendText(
                  `${label} · Objects: ${list}\nExisting objects with the same name in ${prepared.targetLabel} will be overwritten. Shares any R import error.${skippedNote}\n`
                )
                .appendCodeblock(prepared.call, 'r')
            }
          };
        }
        if (input.action === 'remove') {
          if (item.phase === 'running') throw new Error('Stop the running background job before removing it.');
          return {
            invocationMessage: `Removing background job ${item.name}`,
            confirmationMessages: {
              title: `Remove background job ${item.name}?`,
              message: new vscode.MarkdownString().appendText(
                `${item.script} (${item.id} · ${item.phase})\nDiscards its output log and any unimported results file.`
              )
            }
          };
        }
        throw new Error('Use action start, stop, log, import or remove.');
      },
      async invoke({input, toolInvocationToken}, token) {
        const confirmed = confirmedJob.get(input.session);
        confirmedJob.delete(input.session);
        checkJob(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        if ((toolInvocationToken || confirmed) && !isDeepStrictEqual(confirmed?.input, input))
          throw new Error('Job request changed. Refresh status and confirm again.');
        const approval = approvalRevision;
        if (input.action === 'start') {
          const started = await jobs.start(jobOptions(input), 'agent', resolved => {
            if (confirmed && !isDeepStrictEqual(confirmed.start, resolved))
              throw new Error('Background job script or directory changed. Review the job again.');
          });
          checkSharing('jobs');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Job started, but sharing or session changed. Refresh status.');
          return toolResult({
            job: started,
            revision: jobs.currentRevision,
            verification:
              'Refresh r4vs_session_status to track progress and read the complete output with r4vs_job action log before claiming results.'
          });
        }
        const jobId = input.jobId?.trim();
        if (!jobId) throw new Error('Specify jobId from r4vs_session_status.');
        if (input.action === 'log') {
          if (confirmed && confirmed.bytes !== jobs.summary(jobId).outputBytes)
            throw new Error('Job output changed. Review the complete log again.');
          return toolResult(jobs.log(jobId, input.revision));
        }
        if (input.action === 'stop') {
          const stopped = await jobs.stop(jobId);
          checkSharing('jobs');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Job stopped, but sharing or session changed. Refresh status.');
          return toolResult({job: stopped, revision: jobs.currentRevision});
        }
        if (input.action === 'import') {
          const result = await importJobResults(
            jobId,
            'agent',
            input.session,
            input.target,
            input.resultsName,
            token,
            approval,
            confirmed?.revision,
            input.revision
          );
          checkSharing('jobs');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Import dispatched, but sharing or session changed. Refresh status.');
          return toolResult({
            ...result,
            verification:
              'Refresh r4vs_session_status and inspect Environment to verify the imported objects in the live R session.'
          });
        }
        if (input.action === 'remove') {
          const next = jobs.remove(jobId);
          return toolResult({removed: jobId, revision: next.revision});
        }
        throw new Error('Use action start, stop, log, import or remove.');
      }
    }),
    vscode.lm.registerTool('r4vs_remove_plot', removalTool('selected')),
    vscode.lm.registerTool('r4vs_clear_plots', removalTool('history')),
    vscode.lm.registerTool<PlotExport>('r4vs_export_plot', {
      async prepareInvocation({input}) {
        const {target, size, file, relative} = checkPlotExport(input);
        const {exists, openNote} = await prepareExport(input, file);
        return {
          confirmationMessages: {
            title: `Save the selected plot as ${plotFormats[input.format]}?`,
            message: new vscode.MarkdownString().appendText(
              `${label} · Plot ${target.page} of ${target.total}\n` +
                `${size.width} × ${size.height} px · ${Math.round(size.scale * 96)} dpi → ${relative}${exists ? '\nReplaces the existing file.' : ''}\n` +
                'R redraws the plot into this file. No image is shared with Copilot.' +
                openNote
            )
          }
        };
      },
      invoke({input, toolInvocationToken}, token) {
        const destination = checkPlotExport(input);
        return exportFile(
          input,
          destination,
          token,
          !!toolInvocationToken,
          () => checkPlotExport(input),
          execute => ui.exportPlot(destination.plot, input.format, destination.size, destination.file, 'agent', execute)
        );
      }
    }),
    vscode.lm.registerTool<ProfileRequest>('r4vs_profile', {
      prepareInvocation({input}) {
        const {code} = checkProfile(input);
        const showGraph = (input.action === 'inspect' ? input.open === true : input.open !== false)
          ? ' Opens the interactive Flame Graph tab.'
          : '';
        const ivNote = input.interval !== undefined ? ` at ${Math.round(input.interval * 1000)} ms interval` : '';
        if (input.action === 'run') {
          return {
            confirmationMessages: {
              title: 'Profile R code in the live session?',
              message: new vscode.MarkdownString()
                .appendText(
                  `${label} · ${input.session}\nRuns the code below with utils::Rprof() (CPU, line & memory profiling${ivNote}). Shares the complete profile, Console output and errors with the model.${showGraph}\n`
                )
                .appendCodeblock(code!, 'r')
            }
          };
        }
        if (input.action === 'start') {
          return {
            confirmationMessages: {
              title: 'Start R profiler (Rprof)?',
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.session}\nStarts utils::Rprof() sampling${ivNote} on this live R session until stopped.`
              )
            }
          };
        }
        if (input.action === 'stop') {
          return {
            confirmationMessages: {
              title: 'Stop R profiler and share measured results?',
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.session}\nStops utils::Rprof() and shares the complete measured function, line and memory profile with the model.${showGraph}`
              )
            }
          };
        }
        return {
          confirmationMessages: {
            title: 'Share the recorded R profile with the model?',
            message: new vscode.MarkdownString().appendText(
              `${label} · ${input.session}\nShares the complete measured profile (${ui.latestProfile?.totalSamples ?? 0} samples) from utils::Rprof() with the model.${showGraph}`
            )
          }
        };
      },
      async invoke({input}, token) {
        const {code, doc} = checkProfile(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        const guard = () => {
          if (approval !== approvalRevision || token.isCancellationRequested)
            throw new Error('Cancelled or changed R session or sharing. Profiler action aborted.');
          checkProfile(input);
        };
        const verifyShare = () => {
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Profile sharing or session changed. Refresh status.');
          checkSharing('profile');
          if (input.action === 'run') checkSharing('console');
        };
        if (input.action === 'inspect') {
          const latest = ui.latestProfile;
          if (!latest) throw new Error('No profile has been recorded yet.');
          if (input.open === true) await ui.openProfileWindow(latest);
          guard();
          return toolResult(latest);
        }
        if (input.action === 'start') {
          const started = await startProfiling('agent', input.session, input.interval, token, guard);
          verifyShare();
          return toolResult({
            ...started,
            verification: 'Run R commands and call r4vs_profile with action "stop" to collect measured hotspots.'
          });
        }
        if (input.action === 'stop') {
          const open = input.open !== false;
          const profile = await stopProfiling('agent', input.session, open, token, guard);
          verifyShare();
          return toolResult({...profile, opened: open || undefined});
        }
        const {recorded, output, error} = await profileCode('agent', input.session, code!, doc, undefined, {
          token,
          source: input.source,
          interval: input.interval,
          verify: guard
        });
        verifyShare();
        const open = input.open !== false;
        if (open) {
          await ui.openProfileWindow(recorded);
          verifyShare();
        }
        return toolResult({...recorded, output, error: error ?? undefined, opened: open || undefined});
      }
    }),
    vscode.lm.registerTool<ImportDataRequest>('r4vs_import_data', {
      async prepareInvocation({input}, token) {
        const plan = planImport(input);
        const {relative} = plan;
        confirmedImport.delete(input.session);
        if (input.action === 'preview') {
          confirmedImport.set(input.session, {input, plan});
          return {
            confirmationMessages: {
              title: `Preview dataset ${relative}?`,
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.session}\nShare every column of ${input.allRows ? 'ALL rows' : 'the first 20 rows'}, column types, sheet names and generated R import code from ${relative}. Global Environment is not modified.`
              )
            }
          };
        }
        const preview = await readImport(plan, token);
        const {code, name, format} = preview;
        confirmedImport.set(input.session, {input, plan, command: {code, name, format}});
        const overwrite = preview.exists ? `\nReplaces existing object "${preview.name}" in Global Environment.` : '';
        return {
          confirmationMessages: {
            title: `Import ${relative} as ${preview.name}?`,
            message: new vscode.MarkdownString()
              .appendText(
                `${label} · ${input.session}${overwrite}\nRuns the following command and shares its complete Console output and errors with the model.\n`
              )
              .appendCodeblock(preview.code, 'r')
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        const confirmed = confirmedImport.get(input.session);
        confirmedImport.delete(input.session);
        if ((toolInvocationToken || confirmed) && !isDeepStrictEqual(confirmed?.input, input))
          throw new Error('Import request changed. Confirm again.');
        if (token.isCancellationRequested) throw new vscode.CancellationError();
        const approval = approvalRevision;
        const plan = confirmed?.plan ?? planImport(input);
        const {relative} = plan;
        const preview = confirmed?.command ?? (await readImport(plan, token));
        if (input.action === 'preview') return toolResult({...preview, path: relative});
        const execReply = await run(preview.code, 'agent', token, undefined, undefined, undefined, plan.verify);
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Import ran, but sharing or session changed. Refresh status.');
        checkSharing('environment');
        checkSharing('console');
        if (execReply.result.error) throw new Error(execReply.result.error);
        return toolResult({
          imported: preview.name,
          path: relative,
          format: preview.format,
          code: preview.code,
          output: execReply.output,
          verification:
            'Refresh r4vs_session_status and inspect Environment or Data Viewer to verify the imported object.'
        });
      }
    }),
    vscode.lm.registerTool<DataExport>('r4vs_export_data', {
      async prepareInvocation({input}) {
        const {target, file, relative} = checkDataExport(input);
        const {exists, openNote} = await prepareExport(input, file);
        const filterParts: string[] = [];
        if (target.selection.search) filterParts.push(`search "${target.selection.search}"`);
        if (target.selection.filters.length) filterParts.push(`${target.selection.filters.length} filter(s)`);
        if (target.selection.sort != null)
          filterParts.push(`sorted by column ${target.selection.sort + 1} (${target.selection.down ? 'desc' : 'asc'})`);
        const scope = filterParts.length ? ` · ${filterParts.join(', ')}` : '';
        return {
          confirmationMessages: {
            title: `Export ${target.title} as ${dataFormats[input.format]}?`,
            message: new vscode.MarkdownString().appendText(
              `${label} · ${target.title} (${target.rows} of ${target.total} rows × ${target.cols} columns${scope})\n` +
                `→ ${relative}${exists ? '\nReplaces the existing file.' : ''}\n` +
                'Writes all matching rows directly from R to this file. No table data is shared with Copilot.' +
                openNote
            )
          }
        };
      },
      invoke({input, toolInvocationToken}, token) {
        const destination = checkDataExport(input);
        return exportFile(
          input,
          destination,
          token,
          !!toolInvocationToken,
          () => checkDataExport(input),
          execute => ui.exportData(input.format, destination.file, 'agent', execute)
        );
      }
    }),
    vscode.lm.registerTool<Inspect>('r4vs_inspect', {
      prepareInvocation({input}) {
        checkInspection(input);
        if (input.surface === 'diagnostics') {
          return {
            confirmationMessages: {
              title: 'Share R4VS environment and toolchain diagnostics with Copilot?',
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.session}\nShare detected R installations, embedded kernel state, R library paths, installed R4VS feature package versions, detected CLI tools (Quarto, Pandoc, LaTeX, Python), the project path, R project filenames, project type markers and R4VS settings. No file contents or environment dump.`
              )
            }
          };
        }
        if (input.surface === 'connections') {
          const c = input.connection ?? {action: 'list' as const};
          const what =
            c.action === 'list'
              ? 'List active DBI database connection variable names and driver classes in .GlobalEnv'
              : c.action === 'tables'
                ? `List table names on DBI connection "${c.name}" via DBI::dbListTables()`
                : c.action === 'fields'
                  ? `List column names of "${c.name}.${c.table}" via DBI::dbListFields()`
                  : `Fetch up to ${c.limit ?? 100} preview rows from "${c.name}.${c.table}" via bounded DBI::dbFetch()`;
          return {
            confirmationMessages: {
              title: `Inspect R database connection (${c.action})?`,
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.session}\n${what}. Database credentials and connection strings are never exposed.`
              )
            }
          };
        }
        if (input.object !== undefined) {
          const scope = input.env && input.env !== '.GlobalEnv' ? `${input.env} · ${input.object}` : input.object;
          return {
            confirmationMessages: {
              title: 'Expand an R object and share all supported values?',
              message: new vscode.MarkdownString().appendText(
                `${label} · ${scope}\nShare every field name and type and all plain vector values. Nested objects and classes share type information only.`
              )
            }
          };
        }
        if (input.surface === 'source') {
          if (input.previewAction) {
            const report = ui.report!;
            const action = input.previewAction;
            const format = formatOf(action);
            const kind = documentKind(report.doc.uri.path);
            const files =
              kind === 'sweave'
                ? 'Runs all code, then TeX. Writes the .tex, .pdf and figure files beside the document, replaces earlier ones and opens the PDF. No output is shared by this action.'
                : 'Runs TeX and no R code. Writes the .pdf file beside the document, replaces an earlier one and opens it. No output is shared by this action.';
            const message = new vscode.MarkdownString().appendText(
              report.doc.uri.fsPath +
                ' · version ' +
                report.doc.version +
                '\n' +
                (format
                  ? 'Run the saved document in a clean process with your permissions, including file and network access. ' +
                    (kind === 'markdown'
                      ? 'Writes the ' +
                        format +
                        ' file beside the document or in the project output folder, replaces an earlier one and opens it. No output is shared by this action.'
                      : files) +
                    (input.parameters
                      ? '\nParameters for this run: ' + JSON.stringify(input.parameters, undefined, 2)
                      : '')
                  : action === 'data'
                    ? 'Run the saved document in a clean R process with your permissions, including file and network access. No output is shared by this action.'
                    : action === 'inspect'
                      ? (report.status.artifact
                          ? 'Share the entire preview from version ' +
                            report.status.artifactVersion +
                            ' including embedded figures, code, results and any rendering error. '
                          : 'Share any rendering error. ') + (report.status.stale ? 'This preview is stale.' : '')
                      : 'Viewer action · ' + action + '. This does not execute document code.')
            );
            return {
              confirmationMessages: {
                title:
                  format || action === 'data'
                    ? 'Execute this report in a separate R process?'
                    : 'Allow report preview action?',
                message
              }
            };
          }
          if (input.feedback !== undefined) {
            const {doc, feedback} = ui.feedbackTarget(input.feedback, input.fixDelimiter);
            const message = new vscode.MarkdownString().appendText(
              `${label} · ${vscode.workspace.asRelativePath(doc.uri)} · version ${feedback.version}\n${feedback.evidence}`
            );
            if (input.fixDelimiter && feedback.fix)
              message.appendText(
                `\nReplace '${feedback.fix.found}' at offset ${feedback.fix.offset} with '${feedback.fix.replacement}' without running R.`
              );
            return {
              confirmationMessages: {
                title: input.fixDelimiter
                  ? 'Share this finding and edit the delimiter?'
                  : 'Share this Source hint with Copilot?',
                message
              }
            };
          }
          const {code, lines, whole} = ui.sourceTarget(input.source);
          return {
            confirmationMessages: {
              title: whole ? 'Share this entire R chunk with Copilot?' : 'Share the selected Source code with Copilot?',
              message: new vscode.MarkdownString()
                .appendText(label + ' · Selected lines: ' + lines + '\n')
                .appendCodeblock(code, 'r')
            }
          };
        }
        if (input.surface === 'plot') {
          const {page, total, code} = ui.plotTarget(input.move);
          const message = new vscode.MarkdownString().appendText(
            label + '\nShare the full PNG' + (input.includeCode ? ' and the complete Console command below.' : ' only.')
          );
          if (input.includeCode) {
            if (!code) throw new Error('Drawing command unavailable. Request the image only.');
            message.appendCodeblock(code, 'r');
          }
          return {
            invocationMessage: 'Inspecting R plot ' + page + ' of ' + total,
            confirmationMessages: {
              title:
                (input.move ? 'Select and share' : 'Share') + ' R plot ' + page + ' of ' + total + ' with Copilot?',
              message
            }
          };
        }
        let disclosure;
        if (input.surface !== 'data') {
          if (input.surface === 'help' && ui.resolveHelpQuery(input.help).implicit)
            confirmedHelp.set(input.session, ui.helpRevisionId);
          disclosure = ui.disclosure(input.surface, {
            includeCode: input.includeCode,
            historyFilter: input.historyFilter,
            help: input.help,
            env: input.env
          });
        } else {
          const facet = input.full ? ui.fullTableRequest().facet : input.apply?.facet;
          disclosure = input.full
            ? 'Share ALL matching rows and columns, including off-screen values and full cell text, with the current filters and sort.'
            : input.apply
              ? 'Change the visible table and share the result. ' + JSON.stringify(input.apply)
              : 'Share the loaded table window with its filters, sort and displayed summary, including choices outside the matching rows.';
          if (facet != null)
            disclosure += ` Also share the ${input.full ? 'complete' : 'displayed'} summary for column ${facet + 1}, including values excluded by its own filter.`;
        }
        return {
          confirmationMessages: {
            title: 'Share R ' + input.surface + ' with the model?',
            message: new vscode.MarkdownString().appendText(label + ' · ' + input.session + '\n' + disclosure)
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        checkInspection(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        if (input.surface === 'diagnostics') {
          const approval = approvalRevision;
          const {report} = await diagnostics('agent', token);
          checkInspection(input, 'result');
          if (approval !== approvalRevision || token.isCancellationRequested)
            throw new Error('Diagnostics result withheld.');
          return toolResult(report);
        }
        if (input.surface === 'connections') {
          const approval = approvalRevision;
          const c = input.connection ?? {action: 'list' as const};
          const reply = await run(
            {
              connections: {
                action: c.action,
                name: c.name,
                table: c.table,
                ...(c.limit !== undefined ? {limit: c.limit} : {})
              }
            },
            'agent',
            token
          );
          checkSharing('connections');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Database connection result withheld.');
          if (!reply.result.connections) throw new Error('Connections query unavailable.');
          return toolResult(reply.result.connections);
        }
        if (input.object !== undefined) {
          const name = input.object;
          const env = input.env && input.env !== '.GlobalEnv' ? input.env : undefined;
          const approval = approvalRevision;
          const detail = await ui.expand(
            name,
            async () => {
              const reply = await run({object: {name, ...(env ? {env} : {})}}, 'agent', token);
              checkSharing('environment');
              if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
                throw new Error('Object result withheld.');
              return reply.result;
            },
            'agent',
            env
          );
          if (!detail) throw new Error('Object preview unavailable.');
          return toolResult(detail);
        }
        if (input.surface === 'environment' && input.env && input.env !== '.GlobalEnv') {
          const approval = approvalRevision;
          const reply = await run({env: {name: input.env}}, 'agent', token);
          checkSharing('environment');
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Environment result withheld.');
          if (reply.result.error || !reply.result.env)
            throw new Error(reply.result.error ?? 'Environment unavailable.');
          ui.publishEnv(input.session, reply.result.env);
          const objects = reply.result.env.objects.map(({name, kind, rows, cols, length, preview, bytes, s4}) => ({
            name,
            kind,
            rows,
            cols,
            length,
            preview,
            ...(bytes !== undefined ? {bytes} : {}),
            ...(s4 ? {s4} : {})
          }));
          return toolResult({
            env: reply.result.env.name,
            count: reply.result.env.count,
            objects,
            searchPath: ui.envSearchPath
          });
        }
        if (input.surface === 'source') {
          if (input.previewAction) {
            const report = ui.report!;
            const approval = approvalRevision;
            const result = await report.act(input.previewAction, true, input.parameters);
            if (
              token.isCancellationRequested ||
              approval !== approvalRevision ||
              input.session !== toolSession() ||
              report !== ui.report
            )
              throw new Error('Report changed. Check Viewer before continuing.');
            return toolResult(result);
          }
          if (input.feedback !== undefined) {
            const {feedback} = ui.feedbackTarget(input.feedback, input.fixDelimiter);
            if (!input.fixDelimiter) return toolResult({version: feedback.version, evidence: feedback.evidence});
            const approval = approvalRevision;
            const version = await ui.fixDelimiter(input.feedback);
            if (approval !== approvalRevision || input.session !== toolSession() || token.isCancellationRequested)
              throw new Error('Edit dispatched. Review Source before continuing.');
            return toolResult({
              version,
              verification:
                'Check feedback.version and feedback.delimiterErrors in fresh session status. Missing status does not establish a fix.'
            });
          }
          const {code, lines} = ui.sourceTarget(input.source);
          return toolResult({source: input.source, code, lines});
        }
        if (input.surface === 'plot') {
          const approval = approvalRevision;
          return ui.inspectPlot(
            input.move,
            !!input.includeCode,
            () => {
              checkSharing('plot');
              if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
                throw new Error('The plot request changed while drawing. Nothing was shared.');
            },
            async command => {
              const reply = await run(command, 'agent', token);
              return {...reply.result, image: reply.image};
            }
          );
        }
        if (input.surface === 'help') {
          const {implicit, ...query} = ui.resolveHelpQuery(input.help);
          const expectedHelp = implicit ? confirmedHelp.get(input.session) : undefined;
          confirmedHelp.delete(input.session);
          if (implicit && (toolInvocationToken || expectedHelp !== undefined) && expectedHelp !== ui.helpRevisionId)
            throw new Error('The Help page changed while confirming. Refresh status and try again.');
          const approval = approvalRevision;
          const reply = await run({help: {...query, text: true}}, 'agent', token);
          checkInspection(input, 'result');
          if (
            token.isCancellationRequested ||
            approval !== approvalRevision ||
            (expectedHelp !== undefined && expectedHelp !== ui.helpRevisionId)
          )
            throw new Error('Help result withheld.');
          if (reply.result.error) throw new Error(reply.result.error);
          const help = reply.result.help;
          if (!help) throw new Error('Help result unavailable.');
          await ui.showHelp(help, false);
          let openedInEditor: true | undefined;
          if (
            input.help?.openInEditor === true &&
            help.html &&
            !token.isCancellationRequested &&
            approval === approvalRevision
          ) {
            await ui.openHelpWindow(help);
            openedInEditor = true;
          }
          return toolResult({
            topic: help.topic ?? '',
            package: help.package,
            version: help.version,
            search: help.search,
            vignette: help.vignette,
            title: help.title,
            found: Boolean(help.html || help.text || help.matches?.length),
            hasExamples: Boolean(help.hasExamples),
            exampleCode: help.exampleCode,
            openedInEditor,
            text: help.text,
            vignettes: help.vignettes,
            matches: help.matches
          });
        }
        if (input.full) {
          const table = ui.fullTableRequest();
          const approval = approvalRevision;
          const reply = await vscode.window.withProgress(
            {
              location: vscode.ProgressLocation.Window,
              title: 'Reading all matching R rows…'
            },
            () => run({table}, 'agent', token)
          );
          checkInspection(input, 'result');
          if (!reply.tableText || token.isCancellationRequested || approval !== approvalRevision)
            throw new Error('Table result withheld.');
          return toolResult(reply.tableText);
        }
        if (input.apply) {
          const selection = tableSelection(input.apply);
          const approval = approvalRevision;
          const reply = await vscode.window.withProgress(
            {
              location: vscode.ProgressLocation.Window,
              title: 'Updating Data Viewer…'
            },
            () => run({table: {row: 0, col: 0, ...selection}}, 'agent', token)
          );
          checkInspection(input, 'result');
          if (!reply.result.table || token.isCancellationRequested || approval !== approvalRevision)
            throw new Error('Table result withheld.');
          ui.applySelection(reply.result.table, selection);
        }
        return toolResult(
          ui.inspect(input.surface, {includeCode: input.includeCode, historyFilter: input.historyFilter})
        );
      }
    }),
    vscode.lm.registerTool<SourceActionInput>('r4vs_source_action', {
      async prepareInvocation({input}, token) {
        checkSourceAction(input);
        if (input.action === 'setEditorMode') {
          const doc = editorTarget(input);
          confirmedSourceAction.set(input.session, {doc, input: {...input, version: doc.version}});
          return {
            invocationMessage: `Switching Markdown editor to ${input.editorMode} mode`,
            confirmationMessages: {
              title: `Switch Markdown editor to ${input.editorMode} mode?`,
              message: new vscode.MarkdownString().appendText(
                `Switches ${vscode.workspace.asRelativePath(doc.uri)} between Source and Visual mode without modifying document bytes.`
              )
            }
          };
        }
        if (input.action === 'setErrorMode') {
          const expr = errorModeCode[input.errorMode!];
          return {
            invocationMessage: `Setting R error mode to ${input.errorMode}`,
            confirmationMessages: {
              title: `Set R On-Error mode to '${input.errorMode}'?`,
              message: new vscode.MarkdownString()
                .appendText(`${label} · Runs in the live R Console:\n`)
                .appendCodeblock(expr, 'r')
            }
          };
        }
        if (input.action === 'findProjectSymbols') {
          const scope = input.title?.trim() ? ` matching "${input.title.trim()}"` : '';
          return {
            invocationMessage: 'Scanning project R files and functions',
            confirmationMessages: {
              title: 'Share workspace R file and function index?',
              message: new vscode.MarkdownString().appendText(
                `${label}\nLists project R/report filenames and top-level R function signatures${scope}. No file bodies are shared.`
              )
            }
          };
        }
        const {doc, plan, isRun, isFormat} = await planSource(input, token);
        confirmedSourceAction.set(input.session, {
          doc,
          input,
          plan,
          revision: ui.executionRevision,
          disk: input.action === 'sourceDocument' ? scriptState(doc) : undefined
        });
        const file = vscode.workspace.asRelativePath(doc.uri);
        const msg = new vscode.MarkdownString().appendText(`${label} · ${file} · version ${doc.version}\n`);
        if (plan.summary) msg.appendText(`${plan.summary}\n`);
        if (input.action === 'sourceDocument') {
          if (doc.uri.scheme !== 'file') throw new Error('Only local workspace files can be sourced.');
          const call = buildSourceCall(doc.uri.fsPath, input.echo === true);
          msg
            .appendText(
              `${doc.isDirty ? 'Saves the modified file first, then runs' : 'Runs'} in the live R Console with your account permissions. All output and errors enter model context:\n`
            )
            .appendCodeblock(call, 'r');
          return {
            invocationMessage: plan.summary ?? 'Sourcing R script',
            confirmationMessages: {title: `Source ${file}${input.echo ? ' with echo' : ''}?`, message: msg}
          };
        }
        if (input.action === 'findUsages') {
          msg.appendText(
            `Searches workspace .R files for lexical usages of '${plan.name}' and shares matching file paths, line numbers and trimmed lines. No code is edited or executed.`
          );
          return {
            invocationMessage: `Finding usages of ${plan.name}`,
            confirmationMessages: {title: `Find workspace usages of '${plan.name}'?`, message: msg}
          };
        }
        if (input.action === 'toggleBreakpoint' || input.action === 'clearBreakpoints') {
          msg.appendText(
            'Updates requested stops in Source. R locates saved functions by full path and applies trace() to matching functions. Unresolved stops remain pending until Source.'
          );
          return {
            invocationMessage: plan.summary ?? 'Updating breakpoints',
            confirmationMessages: {
              title:
                input.action === 'clearBreakpoints'
                  ? `Clear breakpoints in ${file}?`
                  : `${plan.summary ?? 'Toggle breakpoint'} in ${file}?`,
              message: msg
            }
          };
        }
        if (isRun) {
          const declared = plan.chunks?.length ? frontMatter(doc) : undefined;
          if (declared)
            msg
              .appendText(
                'Without a params of your own, defines it from the top of the report first. That runs any code written there:\n'
              )
              .appendCodeblock(declared, 'yaml');
          msg.appendText(
            'Runs in the live R Console with your account permissions. All output and errors enter model context:\n'
          );
          if (plan.chunks?.length) {
            for (const [, code] of plan.chunks) msg.appendCodeblock(code, 'r');
          } else if (plan.code) msg.appendCodeblock(plan.code, 'r');
          else throw new Error('No runnable R code found.');
          return {
            invocationMessage: plan.summary ?? 'Running R code',
            confirmationMessages: {title: `${plan.summary ?? 'Run R code'} in the live session?`, message: msg}
          };
        }
        if (input.action === 'goToDefinition') {
          msg.appendText(
            plan.origin === 'Workspace' && plan.topic && plan.targetLine !== undefined
              ? `Opens ${plan.topic} at line ${plan.targetLine + 1}, column ${(plan.targetColumn ?? 0) + 1}. No code is edited or executed.`
              : plan.targetLine !== undefined
                ? `Moves the Source cursor to line ${plan.targetLine + 1}, column ${(plan.targetColumn ?? 0) + 1}. No code is edited or executed.`
                : `Reports external definition origin (${plan.origin ?? 'unknown'}). No code is edited or executed.`
          );
          return {
            invocationMessage: plan.summary ?? 'Resolving definition',
            confirmationMessages: {title: `Go to definition of ${plan.name ?? 'symbol'}?`, message: msg}
          };
        }
        if (plan.changed === false) {
          msg.appendText('No changes required. Document will not be modified.');
        } else if (plan.replacement !== undefined) {
          msg.appendText(
            isFormat && plan.origin
              ? `Applies ${plan.origin} formatting to Source without executing user code:\n`
              : 'Applies this edit to Source without running R:\n'
          );
          msg.appendCodeblock(plan.replacement, 'r');
        }
        return {
          invocationMessage: plan.summary ?? `Applying ${input.action}`,
          confirmationMessages: {
            title:
              input.action === 'renameInScope'
                ? `Rename '${plan.name}' to '${input.newName}' in ${file}?`
                : input.action === 'extractFunction'
                  ? `Extract function '${input.newName}' in ${file}?`
                  : input.action === 'extractVariable'
                    ? `Extract local variable '${input.newName}' in ${file}?`
                    : input.action === 'insertSnippet'
                      ? `Insert '${input.snippet ?? input.title ?? 'RStudio'}' snippet in ${file}?`
                      : input.action === 'reformatCode'
                        ? `Reformat R code in ${file}?`
                        : input.action === 'reindent'
                          ? `Reindent R code in ${file}?`
                          : input.action === 'insertRoxygen'
                            ? `Insert roxygen2 skeleton in ${file}?`
                            : input.action === 'insertSection'
                              ? `Insert section header in ${file}?`
                              : `Reflow comment in ${file}?`,
            message: msg
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        checkSourceAction(input);
        const confirmed = confirmedSourceAction.get(input.session);
        confirmedSourceAction.delete(input.session);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        if (input.action === 'setEditorMode') {
          const doc = editorTarget(input);
          if (
            (toolInvocationToken && !confirmed) ||
            (confirmed &&
              (confirmed.doc !== doc ||
                confirmed.input.version !== doc?.version ||
                confirmed.input.editorMode !== input.editorMode))
          )
            throw new Error('Source target changed while confirming. Select the report again.');
          const applied = await ui.setEditorMode(input.editorMode);
          if (
            token.isCancellationRequested ||
            approval !== approvalRevision ||
            input.session !== toolSession() ||
            ui.activeSourceDocument() !== doc
          )
            throw new Error('Editor mode requested, but the target changed. Refresh status.');
          return toolResult({editorMode: applied});
        }
        if (input.action === 'setErrorMode') {
          const applied = await ui.setErrorMode(input.errorMode!, input.session, undefined, async code => {
            const r = await run(code, 'agent', token, undefined, undefined, undefined, () => {
              if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
                throw new Error('Cancelled or changed R session or sharing. Error mode was not changed.');
              checkSharing('console');
              if (input.revision !== ui.executionRevision)
                throw new Error('R session revision changed before setting error mode.');
            });
            return {...r.result, output: r.output};
          });
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Error mode changed, but sharing or session changed. Refresh status.');
          return toolResult({
            action: input.action,
            errorMode: applied.mode,
            code: applied.code,
            revision: ui.executionRevision
          });
        }
        if (input.action === 'findProjectSymbols') {
          const items = await findProjectSymbols(agentSearch(input, token), input.title);
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Cancelled or changed R session or sharing. Refresh status.');
          return toolResult({
            action: input.action,
            count: items.length,
            symbols: items.map(item => ({
              kind: item.kind,
              name: item.name,
              file: item.file,
              line: item.line + 1,
              column: item.column + 1,
              ...(item.signature ? {signature: item.signature} : {})
            }))
          });
        }
        const {panel, doc, plan, workspaceDef, isRun} = await planSource(input, token);
        if (
          (toolInvocationToken && !confirmed) ||
          (confirmed &&
            (confirmed.doc !== doc ||
              !isDeepStrictEqual(confirmed.input, input) ||
              !isDeepStrictEqual(confirmed.plan, plan)))
        )
          throw new Error('Source target changed while confirming. Refresh session status and confirm again.');
        if (input.action === 'findUsages') {
          const usages = await findProjectUsages(agentSearch(input, token), plan.name!);
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('Cancelled or changed R session or sharing. Refresh status.');
          return toolResult({
            action: input.action,
            symbol: plan.name,
            count: usages.length,
            usages: usages.map(hit => ({
              file: hit.file,
              line: hit.line + 1,
              column: hit.column + 1,
              preview: hit.preview,
              isDefinition: hit.isDefinition
            }))
          });
        }
        if (input.action === 'sourceDocument') {
          if (confirmed && !isDeepStrictEqual(confirmed.disk, scriptState(doc)))
            throw new Error('The saved script changed. Review it and confirm again.');
          let expectedRev = input.revision!;
          const sourced = await ui.sourceDocument(
            doc,
            input.echo === true,
            false,
            input.session,
            undefined,
            async code => {
              const disk = scriptState(doc);
              if (typeof code === 'string') {
                const bytes = await vscode.workspace.fs.readFile(doc.uri);
                if (new TextDecoder('utf-8', {fatal: true}).decode(bytes) !== doc.getText())
                  throw new Error(
                    'Saved bytes differ from the approved Source document. Check encoding and save again.'
                  );
              }
              const r = await run(code, 'agent', token, doc, undefined, undefined, () => {
                if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
                  throw new Error('Cancelled or changed R session or sharing. File was not sourced.');
                checkSharing('source');
                if (
                  doc.isClosed ||
                  doc.isDirty ||
                  ui.activeSourceDocument() !== doc ||
                  doc.version !== input.version ||
                  !isDeepStrictEqual(disk, scriptState(doc))
                )
                  throw new Error('The approved script changed before dispatch. Review it again.');
                if (expectedRev !== ui.executionRevision)
                  throw new Error('R session revision changed before running code.');
              });
              expectedRev = ui.executionRevision;
              return {...r.result, output: r.output};
            }
          );
          if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
            throw new Error('File sourced, but sharing or session changed. Refresh status.');
          return toolResult({
            action: input.action,
            session: input.session,
            revision: ui.executionRevision,
            file: vscode.workspace.asRelativePath(doc.uri),
            call: sourced?.call,
            output: sourced?.output ?? '',
            error: sourced?.result.error
          });
        }
        if (input.action === 'toggleBreakpoint' || input.action === 'clearBreakpoints') {
          const verify = () => {
            checkSharing('source');
            if (
              token.isCancellationRequested ||
              approval !== approvalRevision ||
              input.session !== toolSession() ||
              ui.activeSourceDocument() !== doc ||
              doc.version !== input.version ||
              (confirmed && confirmed.revision !== ui.executionRevision)
            )
              throw new Error('Source, sharing or session changed. Check breakpoints again.');
          };
          const execute = async (command: Query) =>
            (await run(command, 'agent', token, doc, undefined, undefined, verify)).result;
          verify();
          const target = {action: input.action, file: vscode.workspace.asRelativePath(doc.uri)};
          if (input.action === 'clearBreakpoints') {
            const removed = await ui.clearBreakpoints(doc, input.session, undefined, execute);
            verify();
            return toolResult({...target, removed, breakpoints: []});
          }
          const line = plan.targetLine!;
          const {lines, ...status} = await ui.toggleBreakpoint(doc, line, input.session, undefined, execute);
          verify();
          return toolResult({...target, line, ...status, breakpoints: lines});
        }
        if (input.action === 'goToDefinition') {
          if (workspaceDef) {
            await ui.openFileAt(workspaceDef.uri, workspaceDef.line, workspaceDef.column);
            return toolResult({
              action: input.action,
              found: true,
              local: false,
              workspace: true,
              name: workspaceDef.name,
              file: workspaceDef.file,
              line: workspaceDef.line + 1,
              column: workspaceDef.column + 1,
              version: doc.version
            });
          }
          if (plan.targetLine !== undefined) {
            await ui.jumpSource(panel, doc, plan.version, plan.targetLine, plan.targetColumn ?? 0);
            return toolResult({
              action: input.action,
              found: true,
              local: true,
              name: plan.name,
              line: plan.targetLine + 1,
              column: (plan.targetColumn ?? 0) + 1,
              version: doc.version
            });
          }
          return toolResult({
            action: input.action,
            found: true,
            local: false,
            name: plan.name,
            origin: plan.origin,
            topic: plan.topic,
            version: doc.version
          });
        }
        if (isRun) {
          let expectedRev = input.revision!;
          const verify = () => {
            if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
              throw new Error('Cancelled or changed R session or sharing. Code was not run.');
            checkSharing('source');
            checkSharing('console');
            if (doc.isClosed || doc.version !== input.version || ui.activeSourceDocument() !== doc)
              throw new Error('Source changed before running code. Refresh status and confirm again.');
            if (expectedRev !== ui.executionRevision)
              throw new Error('R session revision changed before running code.');
          };
          const chunks = plan.chunks?.length ? plan.chunks : undefined;
          const commands = chunks ?? (plan.code ? [[undefined, plan.code] as const] : []);
          if (!commands.length) throw new Error('No runnable R code found.');
          const outputs: string[] = [];
          let error: string | undefined;
          let chunksRan = 0;
          for (const [start, code] of commands) {
            const reply = await run(code, 'agent', token, doc, undefined, undefined, verify, start);
            if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
              throw new Error('Code ran, but sharing or session changed. Refresh status.');
            expectedRev = ui.executionRevision;
            chunksRan++;
            if (reply.output) outputs.push(reply.output);
            error = reply.result.error;
            if (error) break;
          }
          return toolResult({
            action: input.action,
            session: input.session,
            revision: ui.executionRevision,
            firstLine: plan.firstLine,
            lastLine: plan.lastLine,
            chunks: chunks?.length ?? plan.count,
            chunksRan: chunks ? chunksRan : undefined,
            output: outputs.join(''),
            error
          });
        }
        if (
          plan.changed === false ||
          plan.from === undefined ||
          plan.to === undefined ||
          plan.replacement === undefined
        ) {
          return toolResult({
            action: input.action,
            changed: false,
            version: doc.version,
            summary: plan.summary,
            ...(plan.origin ? {formatter: plan.origin} : {})
          });
        }
        const edited = await ui.applySourceEdit(panel, doc, plan.version, plan.from, plan.to, plan.replacement);
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Edit applied, but sharing or session changed. Review Source before continuing.');
        return toolResult({
          action: input.action,
          changed: true,
          version: edited.version,
          lineCount: edited.lineCount,
          summary: plan.summary,
          ...(plan.origin ? {formatter: plan.origin} : {}),
          ...(plan.count !== undefined ? {count: plan.count} : {}),
          ...(plan.name !== undefined ? {name: plan.name} : {}),
          verification: 'Refresh r4vs_session_status to verify caret.version and inspect Source.'
        });
      }
    }),
    vscode.lm.registerTool<Execution>('r4vs_execute', {
      prepareInvocation({input}) {
        const {code, whole, doc} = checkExecution(input);
        confirmedExecution.set(input.session, {input, editor: editorContext()});
        const declared = doc && frontMatter(doc);
        const selected = ui.plotId ? ui.plotTarget() : undefined;
        const message = new vscode.MarkdownString();
        if (declared)
          message
            .appendText(
              'Without a params of your own, defines it from the top of the report first. That runs any code written there:'
            )
            .appendCodeblock(declared, 'yaml');
        return {
          confirmationMessages: {
            title: whole
              ? 'Run the entire chunk in the live R session?'
              : input.create
                ? 'Create ' + input.create + ' in the live R Environment?'
                : 'Run R with your account permissions?',
            message: message
              .appendText(
                label +
                  (selected ? ' · Plot ' + selected.page + ' of ' + selected.total : '') +
                  (input.create
                    ? '\nR runs with your account permissions. Share the new object name, type and table dimensions.'
                    : '') +
                  '\nAll output and errors will enter model context.'
              )
              .appendCodeblock(code, 'r')
          }
        };
      },
      async invoke({input, toolInvocationToken}, token) {
        const confirmed = confirmedExecution.get(input.session);
        confirmedExecution.delete(input.session);
        const {code, doc} = checkExecution(input);
        if ((toolInvocationToken || confirmed) && !isDeepStrictEqual(confirmed?.input, input))
          throw new Error('Execution changed. Review the request again.');
        const editor = confirmed?.editor ?? editorContext();
        const approval = approvalRevision;
        const reply = await run(code, 'agent', token, doc, undefined, input.source, () => {
          checkEditor(editor);
          if (
            approval !== approvalRevision ||
            input.session !== toolSession() ||
            input.revision !== ui.executionRevision
          )
            throw new Error('R session or sharing changed. Review the request again.');
        });
        if (doc && input.source !== ui.sourceId)
          throw new Error('R already ran. Source changed. Refresh status and inspect the result separately.');
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Result withheld. R already ran.');
        const envShared = settings().get<string[]>('sharedSurfaces')?.includes('environment');
        let createdObject;
        if (input.create && envShared) {
          const object = reply.result.objects?.find(item => item.name === input.create);
          if (object) createdObject = {name: object.name, kind: object.kind, rows: object.rows, cols: object.cols};
        }
        return toolResult({
          session: input.session,
          revision: ui.executionRevision,
          createdObject,
          changes: envShared ? ui.lastEnvChanges : undefined,
          warning:
            input.create && !createdObject
              ? 'R ran but creation is unverified. Inspect Environment before any further action.'
              : undefined,
          createdPlot: reply.result.plot ? ui.plotId : undefined,
          output: reply.output,
          error: reply.result.error
        });
      }
    })
  );

  function openWindow() {
    const folders = vscode.workspace.workspaceFolders ?? [];
    const root = folders.length === 1 ? folders[0]?.uri : undefined;
    if (vscode.workspace.getConfiguration('r4vs', root).get('autoStart') !== true) {
      if (!runtime) void ui.panes.closeRestored().catch(error => vscode.window.showWarningMessage(errorMessage(error)));
      return;
    }
    if (!runtime && (!folders.length || root?.scheme === 'file'))
      void start().catch(error => vscode.window.showErrorMessage('R4VS: ' + errorMessage(error)));
    context.subscriptions.push(watchProjectFiles(() => runtime));
    void ui.applyLayout().catch(error => vscode.window.showWarningMessage('R4VS layout: ' + errorMessage(error)));
  }
  if (vscode.workspace.isTrusted) openWindow();
  else context.subscriptions.push(vscode.workspace.onDidGrantWorkspaceTrust(openWindow));
  reopenStartupFiles().catch(error =>
    vscode.window.showWarningMessage('R4VS could not open a script in the workbench: ' + errorMessage(error))
  );
}
