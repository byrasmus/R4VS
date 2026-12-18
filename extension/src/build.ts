import * as vscode from 'vscode';
import {spawn} from 'node:child_process';
import {isAbsolute, relative} from 'node:path';

// The RStudio Build actions that run in their own R process. The runtime prints the
// same call as the first log line. Load All runs in the Console instead.
export const buildActions = {
  test: {label: 'Test', call: 'devtools::test(stop_on_failure = TRUE)', effect: 'Runs the tests in tests/.'},
  check: {
    label: 'Check',
    call: 'devtools::check(document = FALSE, error_on = "warning")',
    effect:
      'Builds the package and its vignettes in a temporary folder and runs R CMD check. It can use the network. The project files stay unchanged.'
  },
  document: {
    label: 'Document',
    call: 'devtools::document()',
    effect: 'Rewrites man/ and NAMESPACE from roxygen comments.'
  }
} as const;
export type BuildAction = keyof typeof buildActions;

type Phase = 'idle' | 'running' | 'passed' | 'failed' | 'stopped';
export type BuildState = {
  revision: number;
  package?: string;
  loadAll?: string;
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
  private child?: {stop: () => void; done: Promise<void>};
  private chunks: string[] = [];
  // The process whose output the log holds. Output can still arrive after its build ended.
  private latest?: object;

  constructor(
    private readonly binary: string,
    private readonly changed: (message: object) => void
  ) {}

  // The session root and R executable of the live session. Undefined when it stops.
  async select(folder: vscode.Uri | undefined, r?: string) {
    await this.stop();
    this.folder = folder;
    this.r = r;
    this.latest = undefined;
    this.chunks = [];
    this.state = {revision: this.state.revision + 1, phase: 'idle'};
    await this.refresh();
    this.changed(this.message());
  }

  // RStudio offers Build for a project whose DESCRIPTION names a package.
  async refresh() {
    const folder = this.folder;
    const text = folder
      ? await vscode.workspace.fs.readFile(vscode.Uri.joinPath(folder, 'DESCRIPTION')).then(
          bytes => new TextDecoder().decode(bytes),
          () => ''
        )
      : '';
    if (folder !== this.folder) return this.status();
    const name = /^Package:[ \t]*([A-Za-z][A-Za-z0-9.]*)[ \t]*\r?$/m.exec(text)?.[1];
    if (name !== this.state.package) {
      // R strings take forward slashes, and a backslash is a valid file name character on Unix.
      // JSON escapes quotes and controls.
      const fsPath = folder && (process.platform === 'win32' ? folder.fsPath.replaceAll('\\', '/') : folder.fsPath);
      const path = fsPath && JSON.stringify(fsPath);
      this.state = {
        ...this.state,
        revision: this.state.revision + 1,
        package: name,
        loadAll: name && path ? `devtools::load_all(${path})` : undefined
      };
      this.changed(this.message());
    }
    return this.status();
  }

  status(): BuildState {
    return {...this.state};
  }

  // The message a newly opened pane needs, including the complete log.
  message() {
    return {type: 'build', ...this.state, log: this.chunks.join('')};
  }

  // While a build runs, this is the log so far.
  log(revision: number) {
    if (revision !== this.state.revision) throw new Error('The build changed. Refresh session status.');
    return {revision, action: this.state.action, phase: this.state.phase, log: this.chunks.join('')};
  }

  // Unsaved package files would make a build test something other than what Source shows.
  private dirty() {
    const folder = this.folder;
    return vscode.workspace.textDocuments.filter(doc => {
      const path = folder && doc.isDirty && doc.uri.scheme === folder.scheme && relative(folder.fsPath, doc.uri.fsPath);
      return path && !path.startsWith('..') && !isAbsolute(path);
    });
  }

  async target(action: unknown, revision: unknown) {
    await this.refresh();
    if (typeof action !== 'string' || !Object.hasOwn(buildActions, action))
      throw new Error('Use test, check or document.');
    if (revision !== this.state.revision || !this.state.package)
      throw new Error('The package or build changed. Refresh session status.');
    if (this.child) throw new Error('A build is already running. Stop it or wait for it to finish.');
    const dirty = this.dirty().map(doc => vscode.workspace.asRelativePath(doc.uri, false));
    if (dirty.length) throw new Error(`Unsaved changes would not be built. Save first: ${dirty.join(', ')}`);
    return action as BuildAction;
  }

  // Shared by the Build pane, RStudio shortcuts and the approved native tool. The user
  // path saves package files first, like RStudio. Copilot's target refuses unsaved files.
  async run(action: BuildAction, origin: 'user' | 'agent', token?: vscode.CancellationToken) {
    if (this.child) throw new Error('A build is already running. Stop it or wait for it to finish.');
    const {folder, r} = this;
    if (origin === 'user') for (const doc of this.dirty()) if (!(await doc.save())) throw new Error('Save failed.');
    if (!folder || !(await this.refresh()).package)
      throw new Error('Open an R package project with a DESCRIPTION file.');
    if (folder !== this.folder || r !== this.r) throw new Error('The R session changed. Refresh session status.');
    if (this.child) throw new Error('A build is already running. Stop it or wait for it to finish.');
    const job = spawn(this.binary, ['--build', action, ...(r ? [r] : [])], {
      cwd: folder.fsPath,
      windowsHide: true,
      stdio: 'pipe'
    });
    let stopped = false;
    let exited = false;
    const done = Promise.withResolvers<void>();
    const child = {
      done: done.promise,
      stop: () => {
        stopped = true;
        job.stdin.end();
        if (exited) finish(null);
      }
    };
    this.child = child;
    this.latest = job;
    this.chunks = [];
    const started = performance.now();
    this.state = {...this.state, revision: this.state.revision + 1, phase: 'running', action, origin};
    delete this.state.exitCode;
    delete this.state.durationMs;
    this.changed(this.message());
    const cancel = token?.onCancellationRequested(child.stop);
    // R, make and compilers share one pipe. Decode it as one stream so split characters survive.
    const decoder = new TextDecoder();
    const append = (text: string) => {
      if (!text || this.latest !== job) return;
      this.chunks.push(text);
      this.changed({type: 'buildOutput', revision: this.state.revision, text});
    };
    job.stdout.on('data', (bytes: Buffer) => append(decoder.decode(bytes, {stream: true})));
    // The runtime reports its own failures, such as a folder it could not remove, on stderr.
    job.stderr.setEncoding('utf8').on('data', append);
    job.stdin.on('error', () => undefined);
    job.on('error', error => append(`${error.message}\n`));
    // On Windows a process the build left behind inherits the runtime's pipes and can hold them
    // open after the runtime exits. After Stop the runtime's exit ends the build, and output that
    // arrives later still joins its log.
    const finish = (code: number | null) => {
      if (this.child !== child) return;
      cancel?.dispose();
      this.child = undefined;
      this.state = {
        ...this.state,
        revision: this.state.revision + 1,
        phase: stopped ? 'stopped' : code === 0 ? 'passed' : 'failed',
        exitCode: stopped || code == null ? undefined : code,
        durationMs: Math.round(performance.now() - started)
      };
      this.changed({type: 'build', ...this.state});
      done.resolve();
    };
    job.once('exit', () => {
      exited = true;
      if (stopped) finish(null);
    });
    job.once('close', code => {
      append(decoder.decode());
      finish(code);
    });
    await done.promise;
    return this.status();
  }

  // Stop ends R and every process the build started. The log keeps what was written.
  stop() {
    this.child?.stop();
    return this.child?.done;
  }
}
