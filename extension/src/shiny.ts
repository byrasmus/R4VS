import * as vscode from 'vscode';
import {ChildProcessWithoutNullStreams, spawn} from 'node:child_process';
import {basename, dirname} from 'node:path';
import {createInterface} from 'node:readline';

const browser = 'workbench.action.browser.open';
const detach = 'workbench.action.moveEditorToNewWindow';

// The browser command targets the user's preferred group. Only move the
// newly opened browser if it still has focus. Never move a source editor.
async function openWindow(url: string, current: () => boolean) {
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
      throw new Error('VS Code could not confirm the Shiny browser window. Check any remaining browser tabs.');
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
    void vscode.window.showWarningMessage('Could not close the Shiny browser tab. ' + String(error));
    return;
  }
  void vscode.window.showWarningMessage('VS Code left the Shiny browser tab open.');
}

type App = {
  child: ChildProcessWithoutNullStreams;
  done: Promise<void>;
  phase: 'starting' | 'running' | 'stopping';
  document: vscode.TextDocument;
  browser?: Promise<vscode.Tab>;
};

export class Shiny {
  private app?: App;
  private revision = 1;
  private advertised?: {doc: vscode.TextDocument; version: number};
  private readonly bar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);

  constructor(
    context: vscode.ExtensionContext,
    private readonly selected: () => vscode.Uri | undefined,
    private readonly announce: (id?: number) => void
  ) {
    this.bar.command = 'r4vs.stopApp';
    this.bar.tooltip = 'Stop Shiny and close its browser tab. R Console stays running.';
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

  private document() {
    const uri = this.selected();
    if (!uri || basename(uri.path) !== 'app.R') return;
    return vscode.workspace.textDocuments.find(doc => !doc.isClosed && doc.uri.toString() === uri.toString());
  }

  status() {
    const doc = this.document();
    if (this.advertised && (this.advertised.doc !== doc || this.advertised.version !== doc?.version)) this.invalidate();
    if (!this.app && !doc) return;
    if (doc) this.advertised = {doc, version: doc.version};
    return {
      revision: this.revision,
      mode: 'isolated',
      phase: this.app?.phase ?? 'idle',
      action: this.app
        ? this.app.phase === 'stopping' || this.app.document !== doc
          ? undefined
          : 'stop'
        : doc?.isDirty
          ? 'save'
          : 'start'
    };
  }

  target(action: string, revision: number) {
    const doc = this.document();
    if (
      revision !== this.revision ||
      !doc ||
      this.advertised?.doc !== doc ||
      this.advertised.version !== doc.version ||
      this.status()?.action !== action ||
      !['start', 'stop'].includes(action)
    )
      throw new Error('Select the saved app.R and refresh Shiny status. The app or selection changed.');
    return doc;
  }

  async stop() {
    const app = this.app;
    if (!app) return;
    if (app.phase !== 'stopping') {
      app.phase = 'stopping';
      this.invalidate();
      this.announce();
      this.bar.text = '$(loading~spin) Stopping Shiny…';
      app.child.stdin.end();
    }
    await app.done;
  }

  async start(binary: string, r: string | undefined, verify: () => void, token?: vscode.CancellationToken) {
    const doc = this.document();
    if (!doc || doc.isDirty) throw new Error('Open and save app.R before running Shiny.');
    if (this.app) throw new Error('Stop the current Shiny app before starting another.');
    if (doc.uri.scheme !== 'file' || vscode.env.remoteName || vscode.env.uiKind !== vscode.UIKind.Desktop)
      throw new Error(
        'Shiny needs a verified private route to a desktop VS Code browser. Remote launch is unavailable.'
      );
    const version = doc.version;
    const commands = await vscode.commands.getCommands(true);
    if (!commands.includes(browser) || !commands.includes(detach))
      throw new Error('Run App requires the VS Code Integrated Browser and Move Editor into New Window.');
    verify();
    if (this.app || this.document() !== doc || doc.isDirty || doc.version !== version || token?.isCancellationRequested)
      throw new Error('Shiny launch cancelled or changed. Review app.R again.');

    const child = spawn(binary, r ? ['--shiny', r] : ['--shiny'], {
      cwd: dirname(doc.uri.fsPath),
      windowsHide: true,
      stdio: 'pipe'
    });
    const ready = Promise.withResolvers<string>();
    const done = Promise.withResolvers<void>();
    const app: App = {child, document: doc, phase: 'starting', done: done.promise};
    this.app = app;
    this.invalidate();
    this.announce(this.revision);
    this.bar.text = '$(loading~spin) Starting Shiny · Stop';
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
    child.once(child.pid === undefined ? 'close' : 'exit', async () => {
      ready.reject(
        new Error(
          app.phase === 'stopping'
            ? 'Shiny launch cancelled.'
            : 'Shiny failed to start. Check app.R and the shiny package in the selected R library.'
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
        this.announce();
        this.invalidate();
        this.bar.hide();
        if (app.phase === 'running') void vscode.window.showWarningMessage('The isolated Shiny app exited.');
      }
      done.resolve();
    });
    createInterface({input: child.stdout}).once('line', port => {
      if (!/^[1-9]\d*$/.test(port) || Number(port) > 65535) ready.reject(new Error('Invalid Shiny port.'));
      else ready.resolve('http://127.0.0.1:' + port);
    });
    try {
      const url = await ready.promise;
      if (!current() || this.document() !== doc) throw new Error('The Shiny target changed during launch.');
      app.browser = openWindow(url, current);
      await app.browser;
      if (!current()) throw new Error('Shiny stopped or app.R changed while opening the browser.');
      app.phase = 'running';
      this.invalidate();
      this.bar.text = '$(debug-stop) Stop Shiny · Isolated';
    } catch (error) {
      if (this.app === app) await this.stop();
      throw error;
    } finally {
      cancel?.dispose();
    }
  }
}
