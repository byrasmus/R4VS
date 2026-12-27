import * as vscode from 'vscode';
import {ChildProcessWithoutNullStreams, spawn} from 'node:child_process';
import {basename, dirname} from 'node:path';
import {createInterface} from 'node:readline';
import {isDeepStrictEqual} from 'node:util';
import {errorMessage, hostPath, isPlumberScript} from './runtime';
import {diskFile} from './workbench';

const browser = 'workbench.action.browser.open';
const detach = 'workbench.action.moveEditorToNewWindow';

// The browser command targets the user's preferred group. Only move the
// newly opened browser if it still has focus. Never move a source editor.
async function openWindow(url: string, current: () => boolean, focus: () => Promise<void>) {
  await focus();
  if (!current()) throw new Error('Launch cancelled before opening the browser.');
  const tabs = vscode.window.tabGroups;
  const existing = new Set(tabs.all);
  const opened: vscode.Tab[] = [];
  const change = tabs.onDidChangeTabs(event => opened.push(...event.opened));
  try {
    await vscode.commands.executeCommand(browser, url);
  } finally {
    change.dispose();
  }
  const tab = tabs.activeTabGroup.activeTab;
  if (!tab || tab.input != null || opened.length !== 1 || opened[0] !== tab)
    throw new Error('The active browser changed. No editor was moved.');
  if (
    !current() ||
    (vscode.workspace.getConfiguration('workbench.browser').get('newTabPlacement') === 'window' &&
      !existing.has(tab.group) &&
      tab.group.tabs.length === 1)
  )
    return tab;
  const source = tab.group;
  existing.add(source);
  const moved: vscode.Tab[] = [];
  const moving = tabs.onDidChangeTabs(event => moved.push(...event.opened));
  try {
    await vscode.commands.executeCommand(detach);
    const [target] = moved;
    if (
      moved.length !== 1 ||
      !target ||
      target.input != null ||
      existing.has(target.group) ||
      target.group.tabs.length !== 1 ||
      target.group.activeTab !== target ||
      source.tabs.includes(tab)
    )
      throw new Error('VS Code could not confirm the browser window. Check any remaining browser tabs.');
    return target;
  } catch (error) {
    await closeBrowser(tab);
    throw error;
  } finally {
    moving.dispose();
  }
}

async function closeBrowser(tab: vscode.Tab) {
  const groups = vscode.window.tabGroups;
  if (!groups.all.some(group => group.tabs.includes(tab))) return;
  try {
    if (await groups.close(tab, true)) return;
  } catch (error) {
    void vscode.window.showWarningMessage('Could not close the browser tab. ' + errorMessage(error));
    return;
  }
  void vscode.window.showWarningMessage('VS Code left the browser tab open.');
}

type App = {
  child: ChildProcessWithoutNullStreams;
  done: Promise<void>;
  phase: 'starting' | 'running' | 'stopping';
  document: vscode.TextDocument;
  browser?: Promise<vscode.Tab>;
};

export class IsolatedApp {
  private app?: App;
  private revision = 1;
  private advertised?: {doc: vscode.TextDocument; version: number; disk: ReturnType<typeof diskFile>};
  private readonly bar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);

  constructor(
    context: vscode.ExtensionContext,
    private readonly selected: () => vscode.Uri | undefined,
    readonly kind: 'Shiny' | 'Plumber',
    private readonly focus: () => Promise<void>,
    private readonly announce?: (id?: number) => void
  ) {
    this.bar.command = kind === 'Shiny' ? 'r4vs.stopApp' : 'r4vs.stopPlumber';
    this.bar.tooltip = `Stop ${kind} and close its browser tab. R Console stays running.`;
    const tabs = vscode.window.tabGroups;
    const changed = () => {
      if (this.advertised && this.advertised.doc !== this.document()) this.invalidate();
    };
    context.subscriptions.push(
      this.bar,
      tabs.onDidChangeTabs(changed),
      tabs.onDidChangeTabGroups(changed),
      vscode.workspace.onDidChangeTextDocument(e => {
        if (e.document === this.advertised?.doc) this.invalidate();
      })
    );
  }

  invalidate() {
    this.advertised = undefined;
    this.revision++;
  }

  get label() {
    return this.kind === 'Shiny' ? 'Shiny app' : 'Plumber API';
  }

  private readonly plumberScripts = new WeakMap<vscode.TextDocument, {version: number; matches: boolean}>();

  document() {
    const uri = this.selected();
    if (!uri) return;
    const doc = vscode.workspace.textDocuments.find(d => !d.isClosed && d.uri.toString() === uri.toString());
    if (!doc) return;
    // The title action and Rust launcher target this exact file. Directory discovery
    // via shinyAppDir() could choose server.R instead of the selected script.
    if (this.kind === 'Shiny') return basename(uri.path) === 'app.R' ? doc : undefined;
    let script = this.plumberScripts.get(doc);
    if (script?.version !== doc.version) {
      script = {version: doc.version, matches: isPlumberScript(uri.path, doc.getText())};
      this.plumberScripts.set(doc, script);
    }
    return script.matches ? doc : undefined;
  }

  status() {
    const doc = this.document();
    let disk: ReturnType<typeof diskFile>;
    if (!this.app && doc?.uri.scheme === 'file' && !doc.isDirty) {
      try {
        disk = diskFile(doc.uri);
      } catch {
        // Keep the rest of session status available without sharing host paths.
        if (this.advertised) this.invalidate();
        return {
          revision: this.revision,
          mode: 'isolated',
          phase: 'unavailable',
          message: 'Check that the selected script is a readable file and refresh status.'
        };
      }
    }
    if (
      this.advertised &&
      (this.advertised.doc !== doc ||
        this.advertised.version !== doc?.version ||
        !isDeepStrictEqual(this.advertised.disk, disk))
    )
      this.invalidate();
    if (!this.app && !doc) return;
    if (doc) this.advertised = {doc, version: doc.version, disk};
    return {
      revision: this.revision,
      mode: 'isolated',
      phase: this.app?.phase ?? 'idle',
      action: this.app
        ? this.app.phase === 'stopping' || this.app.document !== doc
          ? undefined
          : 'stop'
        : !disk
          ? 'save'
          : 'start'
    };
  }

  target(action: string, revision: number) {
    const advertised = this.advertised;
    const current = this.status();
    if (
      !advertised ||
      revision !== current?.revision ||
      current.action !== action ||
      !['start', 'stop'].includes(action)
    )
      throw new Error(`Select the saved script and refresh ${this.kind} status. The app or selection changed.`);
    return advertised.doc;
  }

  async stop() {
    const app = this.app;
    if (!app) return;
    if (app.phase !== 'stopping') {
      app.phase = 'stopping';
      this.invalidate();
      this.announce?.();
      this.bar.text = `$(loading~spin) Stopping ${this.kind}…`;
      app.child.stdin.end();
    }
    await app.done;
  }

  async start(
    doc: vscode.TextDocument,
    binary: string,
    r: string | undefined,
    verify: () => void,
    token?: vscode.CancellationToken
  ) {
    const script = this.kind === 'Shiny' ? 'app.R' : 'the Plumber script';
    if (this.app) throw new Error(`Stop the current ${this.kind} app before starting another.`);
    if (doc.uri.scheme !== 'file' || vscode.env.remoteName || vscode.env.uiKind !== vscode.UIKind.Desktop)
      throw new Error(
        `${this.kind} needs a verified private route to a desktop VS Code browser. Remote launch is unavailable.`
      );
    const version = doc.version;
    const commands = await vscode.commands.getCommands(true);
    if (!commands.includes(browser) || !commands.includes(detach))
      throw new Error('Run App requires the VS Code Integrated Browser and Move Editor into New Window.');
    verify();
    if (this.app || this.document() !== doc || doc.isDirty || doc.version !== version || token?.isCancellationRequested)
      throw new Error(`${this.kind} launch cancelled or changed. Review ${script} again.`);

    const args = this.kind === 'Shiny' ? ['--shiny'] : ['--plumber', hostPath(doc.uri.fsPath)];
    if (r) args.push(r);
    const child = spawn(binary, args, {
      cwd: dirname(doc.uri.fsPath),
      windowsHide: true,
      stdio: 'pipe'
    });
    const ready = Promise.withResolvers<string>();
    const done = Promise.withResolvers<void>();
    const app: App = {child, document: doc, phase: 'starting', done: done.promise};
    this.app = app;
    this.invalidate();
    this.announce?.(this.revision);
    this.bar.text = `$(loading~spin) Starting ${this.kind} · Stop`;
    this.bar.show();
    const current = () =>
      this.app === app &&
      app.phase === 'starting' &&
      !token?.isCancellationRequested &&
      !doc.isClosed &&
      !doc.isDirty &&
      doc.version === version;
    const cancel = token?.onCancellationRequested(() => {
      if (this.app === app && app.phase === 'starting') void this.stop();
    });
    child.stderr.resume();
    child.on('error', ready.reject);
    child.stdin.on('error', ready.reject);
    // Drain the startup reply before reporting a generic process failure.
    child.once('close', async () => {
      ready.reject(
        new Error(
          app.phase === 'stopping'
            ? `${this.kind} launch cancelled.`
            : `${this.kind} failed to start. Check ${script} and the ${this.kind.toLowerCase()} package in the selected R library.`
        )
      );
      // Stop can race with the move to a new window. The launch caller reports
      // open errors. All Stop callers wait for the same tab and process cleanup.
      if (app.browser && app.phase !== 'running') {
        app.phase = 'stopping';
        const [opened] = await Promise.allSettled([app.browser]);
        if (opened.status === 'fulfilled') await closeBrowser(opened.value);
      }
      if (this.app === app) {
        this.app = undefined;
        this.announce?.();
        this.invalidate();
        this.bar.hide();
        if (app.phase === 'running') void vscode.window.showWarningMessage(`The isolated ${this.kind} app exited.`);
      }
      done.resolve();
    });
    createInterface({input: child.stdout}).once('line', value => {
      if (this.kind === 'Plumber' && value === 'no-docs') {
        ready.reject(new Error('Enable Plumber documentation on the local API address before starting the browser.'));
        return;
      }
      try {
        const url = new URL(this.kind === 'Shiny' ? `http://127.0.0.1:${value}` : value);
        if (url.protocol !== 'http:' || url.hostname !== '127.0.0.1' || !url.port || url.username || url.password)
          throw new Error(`Invalid ${this.kind} loopback address.`);
        ready.resolve(url.href);
      } catch (error) {
        ready.reject(error);
      }
    });
    try {
      const url = await ready.promise;
      if (!current() || this.document() !== doc) throw new Error(`The ${this.kind} target changed during launch.`);
      app.browser = openWindow(url, current, this.focus);
      await app.browser;
      if (!current()) throw new Error(`${this.kind} stopped or ${script} changed while opening the browser.`);
      app.phase = 'running';
      this.invalidate();
      this.bar.text = `$(debug-stop) Stop ${this.kind} · Isolated`;
    } catch (error) {
      if (this.app === app) await this.stop();
      throw error;
    } finally {
      cancel?.dispose();
    }
  }
}
