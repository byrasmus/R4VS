import * as vscode from 'vscode';
import {spawn, ChildProcessWithoutNullStreams} from 'node:child_process';
import * as path from 'node:path';

let serial = 0;
const editCancelled = 'Data run cancelled because the document changed. Save and run it again.';
// Each format runs all code in a clean process and writes a file beside the document.
const formats = {html: 'HTML', pdf: 'PDF', word: 'Word'} as const;
type Format = keyof typeof formats;
const previewActions = [
  'inspect',
  'refresh',
  'data',
  'cancel',
  'pause',
  'resume',
  'draft',
  'reuse',
  'html',
  'pdf',
  'word',
  'open'
] as const;
export type PreviewAction = (typeof previewActions)[number];
export const isPreviewAction = (action: unknown): action is PreviewAction =>
  previewActions.includes(action as PreviewAction);
export const formatOf = (action: unknown): Format | undefined =>
  Object.hasOwn(formats, String(action)) ? (action as Format) : undefined;

/** What the file name says about how the document is written. Rust holds the grammar of each kind. */
export function documentKind(file: string) {
  const extension = /\.(r|qmd|rmd|rnw|snw|tex)$/i.exec(file)?.[1]?.toLowerCase();
  if (extension === 'r') return 'script';
  if (extension === 'tex') return 'latex';
  if (extension === 'rnw' || extension === 'snw') return 'sweave';
  return extension && 'markdown';
}

export class DocumentPreview {
  private worker?: ChildProcessWithoutNullStreams;
  private running?: {id: number; version: number; data: boolean; format?: Format};
  private output?: {version: number; format: Format; path: string};
  private readonly document = ++serial;
  private job?: number;
  private last?: {id: number; version: number; kind: string; html: string};
  private error?: string;
  private auto = true;
  private reuse = false;
  private epoch = ++serial;
  private closed = false;
  private dirty = false;
  private readonly save: vscode.Disposable;
  // Sweave and LaTeX only become a PDF. There is no page of them to draft or update.
  private readonly kind: ReturnType<typeof documentKind>;

  constructor(
    readonly doc: vscode.TextDocument,
    private readonly root: vscode.Uri,
    private readonly panel: vscode.WebviewPanel,
    private readonly current: () => boolean
  ) {
    this.kind = documentKind(doc.uri.path);
    this.auto = this.kind === 'markdown';
    this.save = vscode.workspace.onDidSaveTextDocument(saved => {
      if (saved !== doc) return;
      this.dirty = false;
      if (this.running?.format) {
        if (this.running.version === doc.version) return;
        this.stop();
        this.fail('The document was saved while its file was written. Try again.');
      } else if (this.auto) this.render();
      else this.publish();
    });
  }

  /** Whether the action means anything for this kind of document. */
  accepts(action: PreviewAction) {
    return this.kind === 'markdown' || ['pdf', 'open', 'inspect', 'cancel'].includes(action);
  }

  get status() {
    const shown = this.kind === 'markdown' ? this.last?.version : this.output?.version;
    return {
      id: this.epoch,
      documentKind: this.kind,
      document: this.document,
      version: this.doc.version,
      saved: !this.doc.isDirty,
      auto: this.auto,
      reuse: this.reuse,
      job: this.job,
      running: !!this.running,
      format: this.running?.format,
      file: this.output && {
        name: path.basename(this.output.path),
        format: this.output.format,
        version: this.output.version
      },
      artifact: this.last?.id,
      artifactVersion: this.last?.version,
      kind: this.last?.kind,
      failed: !!this.error,
      stale: this.doc.isDirty || shown !== this.doc.version || !!this.error || !!this.running
    };
  }

  invalidate() {
    this.epoch = ++serial;
  }

  private publish(includePage = false) {
    if (this.closed) return;
    this.invalidate();
    void this.panel.webview.postMessage({
      type: 'preview',
      ...this.status,
      data: this.running?.data ?? false,
      html: includePage ? this.last?.html : undefined,
      error: this.error,
      name: path.basename(this.doc.uri.fsPath)
    });
  }

  open() {
    this.publish(true);
    if (!this.last && !this.doc.isDirty && this.auto && !this.running) this.render();
  }

  changed() {
    // The tool reads the saved file, so typing does not disturb it.
    if (this.running?.format) {
      if (this.dirty === this.doc.isDirty) return this.invalidate();
      this.dirty = this.doc.isDirty;
      return this.publish();
    }
    if (this.dirty && this.doc.isDirty && !this.running && (!this.error || this.error === editCancelled)) {
      this.invalidate();
      return;
    }
    // An edit cancels a running data run. Say so until the next render instead of only showing stale.
    const cancelled = this.running?.data || this.error === editCancelled;
    this.dirty = this.doc.isDirty;
    this.stop();
    this.error = cancelled ? editCancelled : undefined;
    this.publish();
  }

  private stop() {
    if (!this.running) return;
    this.running = undefined;
    this.worker?.stdin.write(++serial + ' stop 0\n');
  }

  dispose() {
    this.closed = true;
    this.save.dispose();
    this.reset();
  }

  reset() {
    this.worker?.stdin.end();
    this.worker = undefined;
    this.reuse = false;
    this.job = undefined;
    if (this.kind === 'markdown') this.fail('Rendering context changed. Refresh the saved document.');
    else if (this.running) this.fail('Rendering context changed. Compile the document again.');
    else this.publish();
  }

  private fail(error: string) {
    this.running = undefined;
    this.error = error;
    this.publish();
  }

  private start() {
    const r = vscode.workspace.getConfiguration('r4vs').get<string>('rPath');
    if (r && !path.isAbsolute(r)) throw new Error('Set r4vs.rPath to an absolute path.');
    const binary = vscode.Uri.joinPath(
      this.root,
      'out',
      process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime'
    ).fsPath;
    const worker = spawn(binary, r ? ['--preview', r] : ['--preview'], {
      cwd: path.dirname(this.doc.uri.fsPath),
      windowsHide: true
    });
    this.worker = worker;
    const parts: string[] = [];
    let reason = '';
    worker.stderr.setEncoding('utf8').on('data', s => {
      reason += s;
    });
    worker.on('error', e => {
      reason = e.message;
    });
    worker.stdin.on('error', e => {
      reason = e.message;
    });
    worker.on('close', () => {
      if (this.worker !== worker) return;
      this.worker = undefined;
      this.reuse = false;
      this.fail(reason || 'Preview stopped. Refresh to restart it.');
    });
    worker.stdout.setEncoding('utf8').on('data', (s: string) => {
      if (worker !== this.worker) return;
      let end;
      while ((end = s.indexOf('\0')) !== -1) {
        parts.push(s.slice(0, end));
        const pending = parts.join('');
        parts.length = 0;
        s = s.slice(end + 1);
        const line = pending.indexOf('\n');
        const [id, kind] = pending.slice(0, line).trim().split(' ');
        const body = pending.slice(line + 1);
        const job = this.running;
        if (!job || job.id !== Number(id)) continue;
        if (job.format && kind === job.format) {
          this.running = undefined;
          this.output = {version: job.version, format: job.format, path: body};
          this.publish();
          this.show(body).catch(error => vscode.window.showWarningMessage(String(error)));
          if (this.auto && !this.doc.isDirty && this.last?.version !== this.doc.version) this.render();
          continue;
        }
        if (job.format) {
          this.fail(body || 'The file could not be written.');
          continue;
        }
        if (!this.current() || !vscode.workspace.isTrusted || this.doc.version !== job.version || this.doc.isDirty) {
          this.fail('Document changed. Refresh the saved version.');
          continue;
        }
        if (!kind || !['data', 'cached', 'draft', 'changed'].includes(kind)) {
          this.fail(body || 'The preview could not be generated.');
          continue;
        }
        this.running = undefined;
        this.last = {id: job.id, version: job.version, kind, html: body};
        if (kind === 'data') this.reuse = true;
        this.publish(true);
      }
      if (s) parts.push(s);
    });
    return worker;
  }

  // The application the system uses for the file, or an editor where that is another machine.
  private async show(file: string) {
    const uri = vscode.Uri.file(file);
    if (vscode.env.remoteName || vscode.env.uiKind === vscode.UIKind.Web)
      await vscode.commands.executeCommand('vscode.open', uri);
    else if (!(await vscode.env.openExternal(uri))) void vscode.window.showWarningMessage('Could not open ' + file);
  }

  private render(run?: 'data' | Format) {
    if (this.closed) return;
    if (this.doc.uri.scheme !== 'file') {
      this.fail('Preview requires a file on the workspace host.');
      return;
    }
    if (!this.current() || !vscode.workspace.isTrusted || this.doc.isClosed || this.doc.isDirty) {
      this.fail('Save the document in the original trusted project before rendering.');
      return;
    }
    const format = formatOf(run);
    const job = {id: ++serial, version: this.doc.version, data: !!run, format};
    // An earlier file must not look like the result of this run.
    if (format) this.output = undefined;
    this.job = job.id;
    this.running = job;
    this.error = undefined;
    this.publish();
    try {
      const worker = this.worker ?? this.start();
      // A tool that writes a file reads the document itself. The worker checks it is this text.
      const text = (format ? path.basename(this.doc.uri.fsPath) + '\n' : '') + this.doc.getText();
      const mode = run ?? (this.reuse ? 'reuse' : 'draft');
      worker.stdin.write(job.id + ' ' + mode + ' ' + Buffer.byteLength(text) + '\n');
      worker.stdin.write(text);
    } catch (error) {
      this.fail(String(error));
    }
  }

  async act(action: PreviewAction, agent = false) {
    if (this.closed || !this.current() || !this.panel.active || !vscode.workspace.isTrusted)
      throw new Error('The active report or project changed.');
    if (!this.accepts(action)) throw new Error('This kind of document only compiles to PDF.');
    if (action === 'inspect') return {...this.status, output: this.last?.html, error: this.error};
    if (action === 'open') {
      if (!this.output) throw new Error('Knit or render the report to a file first.');
      await this.show(this.output.path);
    } else if (action === 'pause' || action === 'resume') {
      this.auto = action === 'resume';
      this.publish();
    } else if (action === 'cancel') {
      if (!this.running) throw new Error('This preview has already stopped.');
      this.stop();
      this.fail(this.kind === 'markdown' ? 'Cancelled. Refresh when ready.' : 'Cancelled. Compile when ready.');
    } else {
      if (!isPreviewAction(action)) throw new Error('Unknown preview action.');
      const format = formatOf(action);
      const free = () => {
        if (this.running && (action === 'data' || this.running.format || (format && this.running.data)))
          throw new Error('Wait for the current preview or cancel it first.');
      };
      free();
      if (this.doc.isDirty) {
        if (agent || action === 'data') throw new Error('Save this revision before rendering it.');
        const version = this.doc.version;
        if (!(await this.doc.save()) || this.doc.version !== version || this.doc.isDirty || !this.current())
          throw new Error('The document changed during save. Check the saved version.');
        free();
        if (this.auto && action === 'refresh') return this.status;
      }
      if (action === 'data' && !agent) {
        const target = this.epoch;
        const yes = 'Run in clean R';
        const choice = await vscode.window.showWarningMessage(
          'Run the saved report in a separate R process?',
          {
            modal: true,
            detail:
              this.doc.uri.fsPath +
              '\nRuns document code with your permissions in its folder. It can read or change files and access the network. The Console session is separate. Saving alone never runs code.'
          },
          yes
        );
        if (choice !== yes) return this.status;
        if (this.epoch !== target || !this.panel.active)
          throw new Error('Report changed while waiting. Review it and try again.');
      }
      if (action === 'draft' || action === 'reuse') this.reuse = action === 'reuse';
      this.render(format ?? (action === 'data' ? action : undefined));
    }
    return this.status;
  }
}
