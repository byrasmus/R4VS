import * as vscode from 'vscode';
import {Shiny} from './shiny';
import {Build, buildActions} from './build';
import {documentKind, formatOf, isPreviewAction, frontMatter, isParameters} from './preview';
import {type Mark, readReplies, protocolVersion, Reply} from './reply';
import {spawn} from 'node:child_process';
import {existsSync, realpathSync} from 'node:fs';
import {homedir} from 'node:os';
import * as path from 'node:path';
import {
  Workbench,
  ConsoleInput,
  ConsoleOwner,
  ConsoleResponse,
  Query,
  Selection,
  tableSelection,
  PlotFormat,
  plotFormats,
  checkPlotFile,
  checkPlotResolution,
  hostPath
} from './workbench';

type Execution = {session: string; revision: number; code?: string; source?: number; create?: string};

const settings = () => vscode.workspace.getConfiguration('r4vs');
const toolResult = (data: object | string) =>
  new vscode.LanguageModelToolResult([
    new vscode.LanguageModelTextPart(typeof data === 'string' ? data : JSON.stringify(data))
  ]);

function activeFile() {
  const input = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
  return input instanceof vscode.TabInputCustom ? input.uri : vscode.window.activeTextEditor?.document.uri;
}

async function setupLayout() {
  let uri = activeFile();
  if (!uri || !documentKind(uri.path)) {
    const files = await vscode.window.showOpenDialog({
      canSelectMany: false,
      filters: {'R script or report': ['r', 'R', 'qmd', 'Rmd', 'rmd', 'Rnw', 'rnw', 'Snw', 'snw', 'tex']}
    });
    uri = files?.[0];
  }
  if (!uri) return;
  await openInWorkbench(uri, vscode.window.tabGroups.activeTabGroup.activeTab);
}

// Open a script or report in the workbench and close the text tab it replaces.
async function openInWorkbench(uri: vscode.Uri, previous: vscode.Tab | undefined, preserveFocus = false) {
  await vscode.commands.executeCommand('vscode.openWith', uri, 'r4vs.workbench', {
    preview: false,
    preserveFocus,
    viewColumn: previous?.group.viewColumn
  });
  if (
    previous?.input instanceof vscode.TabInputText &&
    !previous.isDirty &&
    !previous.isPinned &&
    previous.input.uri.toString() === uri.toString() &&
    previous.group.tabs.includes(previous)
  ) {
    await vscode.window.tabGroups.close(previous, true);
  }
}

// VS Code opens files from the command line before it knows the workbench editor, so they start as
// text even though the workbench is the default. R4VS activates once at startup and reopens those
// local project files, unless the user associated the file type with another editor. The extension
// API cannot tell such a tab from a text tab restored from the previous session.
export async function reopenStartupFiles() {
  const associations =
    vscode.workspace.getConfiguration('workbench').get<Record<string, string>>('editorAssociations') ?? {};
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
    if (vscode.workspace.workspaceFolders && !vscode.workspace.getWorkspaceFolder(uri)) continue;
    // VS Code loads only the visible tab of each group. Load the others too, so every file given at
    // startup moves. Match associations the way VS Code does: a pattern without a slash applies to
    // the file name. One unreadable file must not keep the others as text.
    try {
      const doc = await vscode.workspace.openTextDocument(uri);
      const chosen = Object.entries(associations).some(
        ([pattern, editor]) =>
          editor !== 'r4vs.workbench' &&
          vscode.languages.match({pattern: pattern.includes('/') ? pattern : '**/' + pattern}, doc) > 0
      );
      if (!chosen) await openInWorkbench(uri, tab, !(tab.isActive && tab.group.isActive));
    } catch (error) {
      // VS Code already marks a tab whose file was deleted since the last session.
      const deleted = await vscode.workspace.fs.stat(uri).then(
        () => false,
        (missing: unknown) => missing instanceof vscode.FileSystemError && missing.code === 'FileNotFound'
      );
      if (!deleted) failed.push(`${vscode.workspace.asRelativePath(uri)}: ${String(error)}`);
    }
  }
  if (failed.length) throw new Error(failed.join('; '));
}

// VS Code does not await asynchronous subscription disposals.
let shutdown: (() => Promise<void>) | undefined;

export function deactivate() {
  return shutdown?.();
}

export function activate(context: vscode.ExtensionContext) {
  const binary = context.asAbsolutePath('out/' + (process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime'));
  let runtime: ReturnType<typeof spawn> | undefined;
  let closed: Promise<void> | undefined;
  let starting: Promise<void> | undefined;
  let session = '';
  let label = '';
  let id = 0;
  let readCapacity = 0;
  let approvalRevision = 0;
  type Operation = 'read' | 'forget' | 'define' | 'wait' | 'execute' | 'cancel' | 'respond' | 'interrupt';
  // Reads, such as a plot redraw, never change R state. Only other requests make R busy.
  const busy = () => [...pending.values()].some(p => p.operation !== 'read');
  const pending = new Map<
    number,
    {
      operation: Operation;
      origin: 'user' | 'agent';
      target?: ConsoleOwner;
      segments?: {output: string; marks?: Mark[]}[];
      resolve: (value: Reply) => void;
      reject: (error: Error) => void;
      parsed?: () => void;
    }
  >();
  let project: string | undefined;
  let looseFolder: string | undefined;
  function belongsToSession(doc: Pick<vscode.TextDocument, 'uri'>) {
    if (
      !vscode.workspace.isTrusted ||
      (vscode.workspace.workspaceFolders?.length ?? 0) > 1 ||
      project !== vscode.workspace.workspaceFolders?.[0]?.uri.toString()
    )
      return false;
    return project
      ? vscode.workspace.getWorkspaceFolder(doc.uri)?.uri.toString() === project
      : doc.uri.scheme === 'file' && path.dirname(doc.uri.fsPath) === looseFolder;
  }
  function activeWorkbench() {
    const tab = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
    if (session && tab instanceof vscode.TabInputCustom && tab.viewType === 'r4vs.workbench' && belongsToSession(tab))
      return tab.uri;
  }
  const shiny: Shiny = new Shiny(context, activeWorkbench, id => ui.shinyChanged(id));
  let selectedR: string | undefined;
  const build = new Build(binary, message => ui.buildChanged(message));
  const probe = context.asAbsolutePath('out/' + (process.platform === 'win32' ? 'embedded.exe' : 'embedded'));
  function runApp(verify: () => void, token?: vscode.CancellationToken) {
    if (selectedR && path.relative(probe, selectedR) === '')
      throw new Error('Run App requires a regular R installation.');
    const target = session;
    return vscode.window.withProgress(
      {location: vscode.ProgressLocation.Window, title: 'Starting isolated Shiny app…'},
      () =>
        shiny.start(
          binary,
          selectedR,
          () => {
            if (!target || target !== session || ui.awaitingInput || busy())
              throw new Error('Shiny requires the original idle R session.');
            verify();
          },
          token
        )
    );
  }
  const ui = new Workbench(
    context.extensionUri,
    belongsToSession,
    doc => start(doc.uri),
    async (command, doc, target, sender) => {
      const cancel = typeof command === 'object' && 'cancel' in command;
      if (target !== session || (!cancel && !belongsToSession(doc)))
        throw new Error('The active file or session is outside the R project.');
      const reply = await run(command, 'user', undefined, doc, sender);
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
    rPath => restart(rPath)
  );
  context.subscriptions.push(
    ui.diagnostics,
    vscode.window.registerCustomEditorProvider('r4vs.workbench', ui, {
      webviewOptions: {retainContextWhenHidden: true},
      supportsMultipleEditorsPerDocument: false
    })
  );
  reopenStartupFiles().catch(error =>
    vscode.window.showWarningMessage('R4VS could not open a script in the workbench: ' + String(error))
  );

  function selectedProject() {
    const folders = vscode.workspace.workspaceFolders ?? [];
    if (folders.length > 1) throw new Error('Open one project per window for this build.');
    return folders[0]?.uri.toString();
  }

  // A restart keeps the Console's lines, History and draft. So does a restart whose R fails to start.
  async function stop(keep?: 'restart' | 'failed') {
    const stopped = shiny.stop();
    const built = build.select(undefined);
    runtime?.stdin?.end();
    runtime = undefined;
    session = '';
    for (const request of pending.values()) request.reject(new Error('R session closed. No code was retried.'));
    pending.clear();
    ui.reset(keep);
    void vscode.commands.executeCommand('setContext', 'r4vs.active', false);
    await Promise.all([closed, stopped, built]);
  }

  // Like RStudio's Restart R: a new R in the same project, after the Console bar or Copilot's
  // confirmation. rPath selects the R to start from now on, null the default R, undefined the same.
  let restarting = false;
  async function restart(rPath?: string | null) {
    if (restarting) throw new Error('R is already restarting.');
    if (!runtime || !session) throw new Error('R is not running. Nothing was restarted.');
    const target = session;
    const previous = settings().inspect<string>('rPath')?.globalValue;
    const select = (value?: string) => settings().update('rPath', value, vscode.ConfigurationTarget.Global);
    const text = (error: unknown) => (error instanceof Error ? error.message : String(error));
    restarting = true;
    try {
      // VS Code can refuse to save, for example when settings.json has an error. R still runs then.
      if (rPath !== undefined) {
        try {
          await select(rPath ?? undefined);
        } catch (error) {
          throw new Error('VS Code could not save r4vs.rPath. R was not restarted. ' + text(error));
        }
        if (session !== target) {
          await select(previous);
          throw new Error('The R session changed. R was not restarted.');
        }
      }
      try {
        await stop('restart');
        await start(undefined, true);
      } catch (error) {
        // R stays stopped with the R that worked selected again, so Start R continues from here.
        let back = '';
        if (rPath !== undefined)
          back = await select(previous).then(
            () => ` R4VS selected ${previous ?? 'the default R'} again.`,
            () => ' VS Code could not save r4vs.rPath, so check it first.'
          );
        if (!runtime) ui.reset('failed');
        ui.log({type: 'error', text: `${text(error)}${back} Start R to continue.`});
        throw new Error(`R did not restart.${back} ${text(error)}`);
      }
    } finally {
      restarting = false;
    }
  }

  // A restart starts R again in the same project or loose folder, whichever editor is active.
  async function start(file?: vscode.Uri, same = false) {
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
    const r = settings().get<string>('rPath');
    if (r && !path.isAbsolute(r)) throw new Error('Set r4vs.rPath to an absolute path.');
    selectedR = r;
    const trial = r && path.relative(probe, r) === '';
    if (trial && context.extensionMode === vscode.ExtensionMode.Production)
      throw new Error('The callback trial requires a development host.');
    const child = spawn(binary, trial ? ['--callback-test', probe] : r ? [r] : [], {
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
      const check = trial ? 'Check the callback build, R_HOME and PATH.' : 'Check r4vs.rPath and jsonlite.';
      startup.reject(new Error(`R did not start. ${check}\n${stderr}`.trim()));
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
        ui.embedded = !!trial;
        session = reply.session;
        label = `${reply.ready.version.split(' (')[0]?.replace('R version', 'R')}  ·  PID ${reply.ready.pid}`;
        ui.status('ready', label, session);
        ui.setDirectory(reply.ready.wd, reply.ready.home);
        ui.rPath = selectedR ?? '';
        startup.resolve();
        // Build follows the session's project and R. The callback trial binary cannot build.
        const root = project ? vscode.Uri.parse(project) : looseFolder ? vscode.Uri.file(looseFolder) : undefined;
        void build.select(trial ? undefined : root, selectedR);
        void vscode.commands.executeCommand('setContext', 'r4vs.embedded', !!trial);
        void vscode.commands.executeCommand('setContext', 'r4vs.active', true);
        return;
      }
      const request = pending.get(reply.id);
      if (!request || reply.session !== session) return disconnected();
      if (reply.running || reply.prompt !== undefined) {
        const target = request.target;
        if (!trial || request.parsed || !target || target.owner !== reply.owner || !ui.callback(target, reply))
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
          !!reply.accepted !== (request.operation === 'respond') ||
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
  // Cancelling an agent tool call interrupts that call's own request.
  function interruptOnCancel(origin: 'user' | 'agent', token?: vscode.CancellationToken) {
    const target = id;
    if (origin !== 'agent' || !token) return undefined;
    return token.onCancellationRequested(() => {
      if (pending.has(target)) void interrupt(target, 'agent').catch(() => undefined);
    });
  }

  function dispatch(
    command: string | Query | ConsoleInput | ConsoleResponse | {wait: true} | {interrupt: number},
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
    pending.set(id, {operation, origin, resolve, reject, parsed, target});
    input.write(request + '\n');
    return promise;
  }

  async function run(
    input: string | Query | ConsoleInput,
    origin: 'user' | 'agent',
    token?: vscode.CancellationToken,
    source?: vscode.TextDocument,
    sender?: vscode.WebviewPanel,
    approvedSource?: number
  ): Promise<Reply> {
    const target = session;
    const selection = typeof input === 'object' && 'console' in input && input.sourceLine !== undefined;
    const fromSource = origin === 'agent' ? !!source : !!selection;
    const {chunk: submittedChunk, ...sent} = selection ? input : {chunk: undefined};
    const command = selection ? (ui.embedded ? (sent as ConsoleInput) : input.console) : input;
    const cancel = typeof command === 'object' && 'cancel' in command;
    const forget = typeof command === 'object' && 'forget' in command;
    const consoleInput = typeof command === 'object' && 'console' in command;
    if (pending.size) {
      if (cancel || forget || busy()) throw new Error('R is busy. Nothing was queued.');
      if (typeof command === 'string' || consoleInput) {
        const version = source?.version;
        const turn = await dispatch({wait: true}, origin, 'wait');
        if (!turn.turn) throw new Error(turn.rejected ?? 'No execution turn granted.');
        if (source?.version !== version) throw new Error('Source changed while waiting. Review and submit again.');
      }
    }
    if (session !== target || token?.isCancellationRequested) throw new Error('Cancelled or stale R session.');
    if (approvedSource !== undefined && approvedSource !== ui.sourceId)
      throw new Error('Source changed before execution. Review the current target again.');
    if (sender && !cancel && (!source || !ui.connected(sender, source)))
      throw new Error('The submitting tab closed or changed project.');
    // Releasing an orphaned prompt only drops a token in Rust. It never writes to R.
    if (!cancel && project !== selectedProject()) throw new Error('Workspace changed. Select the original R project.');
    const prompt = cancel ? command.cancel : consoleInput ? command.continuation : undefined;
    ui.checkPrompt(sender, prompt);
    const showPrompt = async (id: number) => {
      if (!sender || !source || !(consoleInput || cancel)) throw new Error('Missing Console owner.');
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
      const answer = dispatch(command, origin, forget ? 'forget' : 'read');
      const cancellation = interruptOnCancel(origin, token);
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
      const failure = reply.rejected ?? reply.result.error;
      if (failure) throw new Error(failure);
      return reply;
    }
    const declared = source && (selection || approvedSource !== undefined) ? frontMatter(source) : undefined;
    if (source && declared !== undefined) {
      const {version} = source;
      const answer = dispatch({parameters: declared}, origin, 'define');
      ui.setRunning(id);
      ui.status('busy', label, session);
      const cancellation = interruptOnCancel(origin, token);
      try {
        const reply = await answer.finally(() => cancellation?.dispose());
        if (reply.output) ui.log({type: 'output', text: reply.output, marks: reply.marks});
        const failure = reply.rejected ?? reply.result.error;
        if (failure)
          throw new Error('The parameters of the report could not be defined. The code did not run.\n' + failure);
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
      chunk = approvedSource === undefined ? submittedChunk : ui.sourceStart;
      if (source && chunk !== undefined)
        ui.showChunk(source, {type: 'chunkRun', id: entry.id, version: source.version, start: chunk}, sender);
      ui.setRunning(entry.id);
      ui.status('busy', label, session);
    };
    const owner =
      consoleInput && sender && source && origin === 'user'
        ? {owner: command.owner, panel: sender, doc: source, sourceVersion: selection ? source.version : undefined}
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
  // The object count a restart confirmation named, kept per session until the restart runs.
  const confirmedCount = new Map<string, number>();
  function toolSession() {
    if (!settings().get('agentTools') || !session || !vscode.workspace.isTrusted || project !== selectedProject())
      throw new Error('Live R tools unavailable.');
    if (!activeWorkbench() && !ui.viewerActive)
      throw new Error('Select the R workbench or Data Viewer in the original project.');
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
    surface: 'source' | 'data' | 'console' | 'environment' | 'history' | 'plot';
    object?: string;
    full?: boolean;
    source?: number;
    revision?: number;
    view?: number;
    plot?: number;
    apply?: Selection;
    move?: 'previous' | 'next';
    includeCode?: boolean;
  };
  function checkInspection(input: Inspect, phase: 'start' | 'result' = 'start') {
    // A document preview runs in its own process, so a busy Console does not block it.
    const sessionTarget = input.previewAction === undefined;
    if (input.session !== toolSession() || (sessionTarget && ((phase === 'start' && busy()) || ui.awaitingInput)))
      throw new Error('Busy or stale R session.');
    checkSharing(input.surface);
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
    if (input.object !== undefined) {
      if (input.surface !== 'environment' || typeof input.object !== 'string')
        throw new Error('Only Environment accepts an object name.');
      ui.checkObject(input.object);
    }
    if (input.surface === 'data' && (!ui.viewId || ui.viewId !== input.view))
      throw new Error('Closed or stale Data Viewer. Refresh session status.');
    if (input.surface === 'plot' && (!ui.plotId || ui.plotId !== input.plot))
      throw new Error('Missing or changed plot. Refresh session status and confirm the intended target.');
    if ((input.move || input.includeCode) && input.surface !== 'plot')
      throw new Error('Only Plots supports navigation and drawing code.');
    if (input.apply !== undefined) {
      if (input.surface !== 'data' || !input.apply) throw new Error('Only Data Viewer accepts filters.');
      tableSelection(input.apply);
    }
  }
  function invalidateApprovals() {
    approvalRevision++;
    ui.invalidateApprovals();
    shiny.invalidate();
  }
  type ShinyAction = {session: string; revision: number; action: 'start' | 'stop'};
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
  type BuildRequest = {session: string; revision: number; action: string};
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
  // Resolve the export inside the open project. The plot must still be the one the user sees.
  function checkPlotExport(input: PlotExport) {
    checkPlot(input);
    if (!(input.format in plotFormats)) throw new Error('Use png, jpeg, tiff, svg or pdf.');
    const size = checkPlotResolution(input.width, input.height, input.dpi);
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri;
    if (!folder || typeof input.path !== 'string' || !input.path.trim() || path.isAbsolute(input.path))
      throw new Error('Give a file path relative to the project folder.');
    const parts = input.path.split(/[\\/]+/).filter(Boolean);
    checkPlotFile(parts, input.format);
    const file = vscode.Uri.joinPath(folder, ...parts);
    // Resolve links in the deepest existing folder, so a link inside the project cannot lead outside it.
    let parent = path.dirname(file.fsPath);
    while (!existsSync(parent)) parent = path.dirname(parent);
    const inside = path.relative(realpathSync.native(folder.fsPath), realpathSync.native(parent));
    const relative = path.relative(folder.fsPath, file.fsPath);
    if (
      !relative ||
      relative.startsWith('..') ||
      path.isAbsolute(relative) ||
      inside.startsWith('..') ||
      path.isAbsolute(inside)
    )
      throw new Error('Export inside the project folder.');
    return {plot: ui.currentPlot(), target: ui.plotTarget(), size, file, relative};
  }
  function checkApp(input: ShinyAction) {
    if (input.session !== toolSession() || ui.awaitingInput || busy()) throw new Error('Busy or stale Shiny session.');
    checkSharing('shiny');
    return shiny.target(input.action, input.revision);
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
        await ui.removePlots(scope, input.plot, 'agent', async command => (await run(command, 'agent')).result);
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
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      ui.resetReports();
      invalidateApprovals();
      void shiny.stop();
    }),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rPath')) ui.resetReports();
      if (['r4vs.agentTools', 'r4vs.sharedSurfaces'].some(key => event.affectsConfiguration(key)))
        invalidateApprovals();
    }),
    vscode.commands.registerCommand('r4vs.setupLayout', setupLayout),
    vscode.commands.registerCommand('r4vs.clearPlots', async () => {
      const doc = activeWorkbench();
      const target = session;
      const revision = ui.plotId;
      if (!doc || !target || !revision || busy() || ui.awaitingInput || !vscode.workspace.isTrusted)
        throw new Error('Select an idle, trusted R workbench with plots.');
      const {title, detail} = ui.plotRemoval('history');
      const answer = await vscode.window.showWarningMessage(title, {modal: true, detail}, 'Clear All');
      if (answer !== 'Clear All') return;
      if (session !== target || doc.toString() !== activeWorkbench()?.toString() || !vscode.workspace.isTrusted)
        throw new Error('The original R workbench is no longer active.');
      await ui.removePlots('history', revision, 'user', async command => (await run(command, 'user')).result);
    }),
    vscode.commands.registerCommand('r4vs.openShortcuts', async () => {
      await vscode.commands.executeCommand('workbench.action.openApplicationSettingsJson', {
        revealSetting: {key: 'r4vs.rstudioBindings', edit: true}
      });
    }),
    vscode.commands.registerCommand('r4vs.runApp', (uri?: vscode.Uri) =>
      runApp(() => {
        if (uri && uri.toString() !== activeFile()?.toString()) throw new Error('Select the intended app.R first.');
      })
    ),
    vscode.commands.registerCommand('r4vs.stopApp', () => shiny.stop()),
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
        const versions = ui.waitingFor ? undefined : await rVersions(sharedSurfaces);
        const packageBuild = sharedSurfaces?.includes('build') ? await build.refresh() : undefined;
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
          busy: false,
          view: sharedSurfaces?.includes('data') ? ui.viewId : undefined,
          rVersions: versions,
          workingDirectory: sharedSurfaces?.includes('console') ? ui.workingDirectory : undefined,
          // R can no longer read its folder, for example after it was removed.
          workingDirectoryStale: sharedSurfaces?.includes('console') ? ui.workingDirectoryStale : undefined,
          directoryChoices: sharedSurfaces?.includes('console')
            ? ui.directoryChoices(sharedSurfaces.includes('source'))
            : undefined,
          plot,
          shiny: sharedSurfaces?.includes('shiny') ? shiny.status() : undefined,
          build: packageBuild,
          source: sharedSurfaces?.includes('source') && !chunk ? ui.sourceId : undefined,
          chunk,
          caret: sharedSurfaces?.includes('source') ? ui.caret : undefined,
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
        // The confirmation names this count, so the restart refuses a different one.
        confirmedCount.set(input.session, ui.objectCount);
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
      async invoke({input}) {
        if (toolSession() !== input.session) throw new Error('The R session changed. R was not restarted.');
        const count = confirmedCount.get(input.session);
        confirmedCount.delete(input.session);
        await restart(ui.restartTarget({...input, count}).rPath);
        // Copilot verifies the new session and its empty Environment through status.
        return toolResult({restarted: true, session, version: label.split('  ·')[0]});
      }
    }),
    vscode.lm.registerTool<DebugAction>('r4vs_debug', {
      prepareInvocation({input}) {
        const target = checkDebug(input);
        const frame = target.scope?.frame;
        const message =
          input.action === 'stack'
            ? 'Share function names, available call-site lines and the executed Source version for all frames. No arguments or local values.'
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
            sourceVersion: target.sourceVersion,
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
        const doc = checkApp(input);
        const start = input.action === 'start';
        return {
          confirmationMessages: {
            title: start ? 'Run the saved Shiny app in an isolated R process?' : 'Stop this isolated Shiny app?',
            message: new vscode.MarkdownString().appendText(
              doc.uri.fsPath +
                '\n' +
                (start
                  ? 'Run project code with your account permissions and open the local app in a separate VS Code browser window. Share with Agent requires separate consent.'
                  : 'Stop the app, close its browser tab and discard its in-memory state. The interactive R Console stays running.')
            )
          }
        };
      },
      async invoke({input}, token) {
        checkApp(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        if (input.action === 'start') await runApp(() => checkApp(input), token);
        else await shiny.stop();
        if (approval !== approvalRevision || session !== input.session || token.isCancellationRequested)
          throw new Error('Shiny result withheld. Refresh status before taking any further action.');
        return toolResult({session, action: input.action, phase: shiny.status()?.phase ?? 'idle'});
      }
    }),
    vscode.lm.registerTool<BuildRequest>('r4vs_build', {
      async prepareInvocation({input}) {
        checkSharing('build');
        if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
        const status = build.status();
        if (input.action === 'log') {
          build.log(input.revision);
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
        const action = await build.target(input.action, input.revision);
        const {label: name, call, effect} = buildActions[action];
        return {
          invocationMessage: `Running ${name} for ${status.package}`,
          confirmationMessages: {
            title: `Run ${name} for ${status.package} in a separate R process?`,
            message: new vscode.MarkdownString()
              .appendText(`${label} · Runs project code with your account permissions. ${effect}\n`)
              .appendCodeblock(call, 'r')
          }
        };
      },
      async invoke({input}, token) {
        checkSharing('build');
        if (input.session !== toolSession()) throw new Error('Stale R session. Refresh status.');
        if (input.action === 'log') return toolResult(build.log(input.revision));
        const action = await build.target(input.action, input.revision);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const {revision, phase, exitCode, durationMs} = await build.run(action, 'agent', token);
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
    vscode.lm.registerTool('r4vs_remove_plot', removalTool('selected')),
    vscode.lm.registerTool('r4vs_clear_plots', removalTool('history')),
    vscode.lm.registerTool<PlotExport>('r4vs_export_plot', {
      async prepareInvocation({input}) {
        const {target, size, file, relative} = checkPlotExport(input);
        const exists = await vscode.workspace.fs.stat(file).then(
          () => true,
          () => false
        );
        return {
          confirmationMessages: {
            title: `Save the selected plot as ${plotFormats[input.format]}?`,
            message: new vscode.MarkdownString().appendText(
              `${label} · Plot ${target.page} of ${target.total}\n` +
                `${size.width} × ${size.height} px · ${Math.round(size.scale * 96)} dpi → ${relative}${exists ? '\nReplaces the existing file.' : ''}\n` +
                'R redraws the plot into this file. No image is shared with Copilot.' +
                (input.open ? '\nOpens the file in the Source pane.' : '')
            )
          }
        };
      },
      async invoke({input}, token) {
        const {plot, size, file, relative} = checkPlotExport(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        const approval = approvalRevision;
        const result = await ui.exportPlot(
          plot,
          input.format,
          size,
          file,
          'agent',
          async command => (await run(command, 'agent', token)).result
        );
        if (approval !== approvalRevision || session !== input.session)
          throw new Error('The session changed during export. Refresh status before taking any further action.');
        // The file is saved either way, so a tab that cannot open is reported, not thrown.
        let opened: true | string | undefined;
        if (input.open === true)
          try {
            ui.showFile(file);
            opened = true;
          } catch (error) {
            opened = error instanceof Error ? error.message : String(error);
          }
        return toolResult({...result, path: relative, opened});
      }
    }),
    vscode.lm.registerTool<Inspect>('r4vs_inspect', {
      prepareInvocation({input}) {
        checkInspection(input);
        if (input.object !== undefined)
          return {
            confirmationMessages: {
              title: 'Expand an R object and share all supported values?',
              message: new vscode.MarkdownString().appendText(
                `${label} · ${input.object}\nShare every field name and type and all plain vector values. Nested objects and classes share type information only.`
              )
            }
          };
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
        if (input.surface !== 'data') disclosure = ui.disclosure(input.surface);
        else {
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
      async invoke({input}, token) {
        checkInspection(input);
        if (token.isCancellationRequested) throw new Error('Cancelled.');
        if (input.object !== undefined) {
          const name = input.object;
          const detail = await ui.expand(
            name,
            async () => {
              const reply = await run({object: {name}}, 'agent', token);
              checkSharing('environment');
              if (token.isCancellationRequested || input.session !== toolSession())
                throw new Error('Object result withheld.');
              return reply.result;
            },
            'agent'
          );
          if (!detail) throw new Error('Object preview unavailable.');
          return toolResult(detail);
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
          return ui.inspectPlot(input.move, !!input.includeCode, () => {
            checkSharing('plot');
            if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
              throw new Error('The plot request changed while drawing. Nothing was shared.');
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
          const reply = await vscode.window.withProgress(
            {
              location: vscode.ProgressLocation.Window,
              title: 'Updating Data Viewer…'
            },
            () => run({table: {row: 0, col: 0, ...selection}}, 'agent', token)
          );
          checkInspection(input, 'result');
          if (!reply.result.table || token.isCancellationRequested) throw new Error('No table result.');
          ui.applySelection(reply.result.table, selection);
        }
        return toolResult(ui.inspect(input.surface));
      }
    }),
    vscode.lm.registerTool<Execution>('r4vs_execute', {
      prepareInvocation({input}) {
        const {code, whole, doc} = checkExecution(input);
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
      async invoke({input}, token) {
        const {code, doc} = checkExecution(input);
        const approval = approvalRevision;
        const reply = await run(code, 'agent', token, doc, undefined, input.source);
        if (doc && input.source !== ui.sourceId)
          throw new Error('R already ran. Source changed. Refresh status and inspect the result separately.');
        if (token.isCancellationRequested || approval !== approvalRevision || input.session !== toolSession())
          throw new Error('Result withheld. R already ran.');
        let createdObject;
        if (input.create && settings().get<string[]>('sharedSurfaces')?.includes('environment')) {
          const object = reply.result.objects?.find(item => item.name === input.create);
          if (object) createdObject = {name: object.name, kind: object.kind, rows: object.rows, cols: object.cols};
        }
        return toolResult({
          session: input.session,
          revision: ui.executionRevision,
          createdObject,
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
}
