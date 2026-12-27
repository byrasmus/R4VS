import * as vscode from 'vscode';
import {basename, relative} from 'node:path';
import {hostPath, isOutsideRelative, runTask} from './runtime';

// The RStudio Build actions that run in their own R process. The runtime prints the
// same command as the first log line. Load All runs in the Console instead.
export const buildActions = {
  install: {
    label: 'Install',
    kind: 'cmd',
    call: 'R CMD INSTALL --no-multiarch --with-keep.source',
    effect:
      'Installs the package into the selected R library. On success, restarts R and runs library() for the package.',
    restarts: true
  },
  cleanInstall: {
    label: 'Clean and Install',
    kind: 'cmd',
    call: 'R CMD INSTALL --preclean --no-multiarch --with-keep.source',
    effect:
      'Cleans previously compiled files, installs the package into the selected R library, and on success restarts R and runs library() for the package.',
    restarts: true
  },
  sourcePackage: {
    label: 'Build Source Package',
    kind: 'cmd',
    call: 'R CMD build',
    effect: 'Writes a source package archive (.tar.gz) in the package parent folder.'
  },
  binaryPackage: {
    label: 'Build Binary Package',
    kind: 'cmd',
    call: 'R CMD INSTALL --build --preclean',
    effect: 'Writes a platform binary package archive in the package parent folder without modifying your R library.'
  },
  test: {
    label: 'Test',
    kind: 'r',
    call: 'devtools::test(stop_on_failure = TRUE)',
    effect: 'Runs the tests in tests/.'
  },
  check: {
    label: 'Check',
    kind: 'r',
    call: 'devtools::check(document = FALSE, error_on = "warning")',
    effect:
      'Builds the package and its vignettes in a temporary folder and runs R CMD check. It can use the network. The project files stay unchanged.'
  },
  document: {
    label: 'Document',
    kind: 'r',
    call: 'devtools::document()',
    effect: 'Rewrites man/ and NAMESPACE from roxygen comments.'
  }
} as const;
export type BuildAction = keyof typeof buildActions;

export function isInstallAction(action: BuildAction): action is 'install' | 'cleanInstall' {
  return action === 'install' || action === 'cleanInstall';
}

type Phase = 'idle' | 'running' | 'passed' | 'failed' | 'stopped';
export type BuildState = {
  revision: number;
  package?: string;
  loadAll?: string;
  installCommand?: string;
  cleanInstallCommand?: string;
  phase: Phase;
  action?: BuildAction;
  origin?: 'user' | 'agent';
  exitCode?: number;
  durationMs?: number;
};

// One build at a time for the selected package. The complete log of the latest build
// stays here for the pane and for an approved inspection.
export class Build {
  private state: BuildState = {revision: 1, phase: 'idle'};
  private folder?: vscode.Uri;
  private r?: string;
  private child?: ReturnType<typeof runTask>;
  private chunks: string[] = [];
  private description?: string;
  private reading?: Promise<void>;

  constructor(
    private readonly binary: string,
    private readonly changed: (message: object) => void,
    private readonly packageName: (description: string) => Promise<string | undefined>
  ) {}

  // The session root and R executable of the live session. Undefined when it stops.
  async select(folder: vscode.Uri | undefined, r?: string) {
    await this.stop();
    this.folder = folder;
    this.description = undefined;
    this.reading = undefined;
    this.r = r;
    this.chunks = [];
    this.state = {revision: this.state.revision + 1, phase: 'idle'};
    this.changed(this.message());
    await this.refresh();
  }

  // After an Install restart for the same project and R, preserve the completed Install log and status.
  async rebind(folder: vscode.Uri | undefined, r?: string) {
    if (folder && this.folder && folder.toString() === this.folder.toString() && r === this.r) {
      await this.refresh();
      this.changed(this.message());
      return;
    }
    await this.select(folder, r);
  }

  // Exact command shown in confirmation dialogs and as the first log line.
  commandLine(action: BuildAction) {
    const {kind, call} = buildActions[action];
    if (kind !== 'cmd') return call;
    const name = this.folder?.scheme === 'file' ? basename(this.folder.fsPath) || '.' : '.';
    return `${call} ${name}`;
  }

  // Clears the retained output log when idle, like RStudio's Clear Build Output button.
  clear() {
    if (this.child) throw new Error('Cannot clear build output while a build is running.');
    if (!this.chunks.length && this.state.phase === 'idle') return this.status();
    this.chunks = [];
    this.state = {
      revision: this.state.revision + 1,
      package: this.state.package,
      loadAll: this.state.loadAll,
      installCommand: this.state.installCommand,
      cleanInstallCommand: this.state.cleanInstallCommand,
      phase: 'idle'
    };
    this.changed(this.message());
    return this.status();
  }

  // Saves dirty documents inside the package folder before a user-initiated build or Load All.
  async saveDirty() {
    const folder = this.folder;
    if (folder?.scheme !== 'file') return;
    for (const doc of this.dirty()) {
      if (folder !== this.folder) throw new Error('The active project changed during save.');
      const version = doc.version;
      if (!(await doc.save()) || doc.isClosed || doc.isDirty || doc.version !== version)
        throw new Error('The file changed or could not be saved. Check it before building.');
    }
    if (folder !== this.folder || this.dirty().length)
      throw new Error('The project changed during save. Check the files before building.');
  }

  // RStudio offers Build for a project whose DESCRIPTION names a package.
  async refresh(fresh = false) {
    // Status readers may join startup. Actions need a read started after the
    // save or approval, so drain any older read first.
    if (fresh && this.reading) await this.reading;
    const folder = this.folder;
    if (folder && !this.reading) {
      const reading = this.readDescription(folder).finally(() => {
        if (this.reading === reading) this.reading = undefined;
      });
      this.reading = reading;
    }
    await this.reading;
    return this.status();
  }

  private async readDescription(folder: vscode.Uri) {
    const text = await vscode.workspace.fs.readFile(vscode.Uri.joinPath(folder, 'DESCRIPTION')).then(
      bytes => new TextDecoder().decode(bytes),
      error => {
        if (error instanceof vscode.FileSystemError && error.code === 'FileNotFound') return '';
        throw error;
      }
    );
    if (folder !== this.folder || text === this.description) return;
    const name = text ? await this.packageName(text) : undefined;
    if (folder !== this.folder) return;
    const changed = this.description !== undefined;
    this.description = text;
    if (changed || name !== this.state.package) {
      // R strings take forward slashes, and a backslash is a valid file name character on Unix.
      // JSON escapes quotes and controls.
      const path = folder?.scheme === 'file' ? JSON.stringify(hostPath(folder.fsPath)) : undefined;
      this.state = {
        ...this.state,
        revision: this.state.revision + 1,
        package: name,
        loadAll: name && path ? `devtools::load_all(${path})` : undefined,
        installCommand: name && path ? this.commandLine('install') : undefined,
        cleanInstallCommand: name && path ? this.commandLine('cleanInstall') : undefined
      };
      // Only a new pane, a clear or a project change needs the whole log.
      this.changed({type: 'build', ...this.state});
    }
  }

  status(): BuildState {
    return {...this.state};
  }

  // The message a newly opened pane needs, including the complete log.
  message() {
    return {type: 'build', ...this.state, log: this.chunks.join('')};
  }

  checkRevision(revision: number) {
    if (revision !== this.state.revision) throw new Error('The build changed. Refresh session status.');
  }

  // While a build runs, this is the log so far.
  log(revision: number) {
    this.checkRevision(revision);
    return {revision, action: this.state.action, phase: this.state.phase, log: this.chunks.join('')};
  }

  // Unsaved package files would make a build test something other than what Source shows.
  private dirty() {
    const folder = this.folder;
    return vscode.workspace.textDocuments.filter(doc => {
      const rel = folder && doc.isDirty && doc.uri.scheme === folder.scheme && relative(folder.fsPath, doc.uri.fsPath);
      return !!rel && !isOutsideRelative(rel);
    });
  }

  async target(action: unknown, revision: unknown) {
    if (typeof action !== 'string' || !Object.hasOwn(buildActions, action))
      throw new Error('Use install, cleanInstall, sourcePackage, binaryPackage, test, check or document.');
    await this.refresh(true);
    if (revision !== this.state.revision || !this.state.package)
      throw new Error('The package or build changed. Refresh session status.');
    if (this.folder?.scheme !== 'file') throw new Error('Package builds require a folder on the workspace host.');
    if (this.child) throw new Error('A build is already running. Stop it or wait for it to finish.');
    this.checkSaved();
    return action as BuildAction;
  }

  private checkSaved() {
    const dirty = this.dirty().map(doc => vscode.workspace.asRelativePath(doc.uri, false));
    if (dirty.length) throw new Error(`Unsaved changes in the package. Save first: ${dirty.join(', ')}`);
  }

  // Both callers have awaited target(). Keep dispatch synchronous after the last session check.
  async run(action: BuildAction, origin: 'user' | 'agent', revision: number, token?: vscode.CancellationToken) {
    this.checkRevision(revision);
    if (this.child) throw new Error('A build is already running. Stop it or wait for it to finish.');
    const {folder, r} = this;
    if (!folder) throw new Error('Open an R package project with a DESCRIPTION file.');
    if (folder.scheme !== 'file') throw new Error('Package builds require a folder on the workspace host.');
    if (token?.isCancellationRequested) throw new vscode.CancellationError();
    const append = (text: string) => {
      this.chunks.push(text);
      this.changed({type: 'buildOutput', revision: this.state.revision, text});
    };
    const child = runTask(
      this.binary,
      ['--build', action, ...(r ? [r] : [])],
      folder.fsPath,
      append,
      (code, stopped, durationMs) => {
        this.child = undefined;
        this.state = {
          ...this.state,
          revision: this.state.revision + 1,
          phase: stopped ? 'stopped' : code === 0 ? 'passed' : 'failed',
          exitCode: stopped || code == null ? undefined : code,
          durationMs
        };
        this.changed({type: 'build', ...this.state});
      }
    );
    this.child = child;
    this.chunks = [];
    this.state = {...this.state, revision: revision + 1, phase: 'running', action, origin};
    delete this.state.exitCode;
    delete this.state.durationMs;
    this.changed(this.message());
    const cancel = token?.onCancellationRequested(child.stop);
    try {
      await child.done;
    } finally {
      cancel?.dispose();
    }
    if (isInstallAction(action) && this.state.phase === 'passed') {
      // Only starting and finishing this build may have advanced the approved revision.
      const current = await this.refresh(true);
      if (current.revision !== revision + 2)
        throw new Error('Install finished, but the package or build changed. Check it before restarting R.');
      this.checkSaved();
    }
    return this.status();
  }

  // Stop ends R and every process the build started. The log keeps what was written.
  stop() {
    this.child?.stop();
    return this.child?.done;
  }
}
