import * as vscode from 'vscode';
import {spawn, ChildProcessWithoutNullStreams} from 'node:child_process';
import * as path from 'node:path';

let serial = 0;
const editCancelled = 'Data run cancelled because the document changed. Save and run it again.';
export type PreviewAction = 'inspect' | 'refresh' | 'data' | 'cancel' | 'pause' | 'resume' | 'draft' | 'reuse';

export class DocumentPreview {
  private worker?: ChildProcessWithoutNullStreams;
  private running?: {id: number; version: number; data: boolean};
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

  constructor(
    readonly doc: vscode.TextDocument,
    private readonly root: vscode.Uri,
    private readonly panel: vscode.WebviewPanel,
    private readonly current: () => boolean
  ) {
    this.save = vscode.workspace.onDidSaveTextDocument(saved => {
      if (saved !== doc) return;
      this.dirty = false;
      if (this.auto) this.render(false);
      else this.publish();
    });
  }

  get status() {
    return {
      id: this.epoch,
      document: this.document,
      version: this.doc.version,
      saved: !this.doc.isDirty,
      auto: this.auto,
      reuse: this.reuse,
      job: this.job,
      running: !!this.running,
      artifact: this.last?.id,
      artifactVersion: this.last?.version,
      kind: this.last?.kind,
      failed: !!this.error,
      stale: this.doc.isDirty || this.last?.version !== this.doc.version || !!this.error || !!this.running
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
    if (!this.last && !this.doc.isDirty && this.auto && !this.running) this.render(false);
  }

  changed() {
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
    this.fail('Rendering context changed. Refresh the saved document.');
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

  private render(data: boolean) {
    if (this.closed) return;
    if (this.doc.uri.scheme !== 'file') {
      this.fail('Preview requires a file on the workspace host.');
      return;
    }
    if (!this.current() || !vscode.workspace.isTrusted || this.doc.isClosed || this.doc.isDirty) {
      this.fail('Save the document in the original trusted project before rendering.');
      return;
    }
    const job = {id: ++serial, version: this.doc.version, data};
    this.job = job.id;
    this.running = job;
    this.error = undefined;
    this.publish();
    try {
      const worker = this.worker ?? this.start();
      const text = this.doc.getText();
      const mode = data ? 'data' : this.reuse ? 'reuse' : 'draft';
      worker.stdin.write(job.id + ' ' + mode + ' ' + Buffer.byteLength(text) + '\n');
      worker.stdin.write(text);
    } catch (error) {
      this.fail(String(error));
    }
  }

  async act(action: PreviewAction, agent = false) {
    if (this.closed || !this.current() || !this.panel.active || !vscode.workspace.isTrusted)
      throw new Error('The active report or project changed.');
    if (action === 'inspect') return {...this.status, output: this.last?.html, error: this.error};
    if (action === 'pause' || action === 'resume') {
      this.auto = action === 'resume';
      this.publish();
    } else if (action === 'cancel') {
      if (!this.running) throw new Error('This preview has already stopped.');
      this.stop();
      this.fail('Cancelled. Refresh when ready.');
    } else {
      if (!['draft', 'reuse', 'refresh', 'data'].includes(action)) throw new Error('Unknown preview action.');
      if (this.running && action === 'data') throw new Error('Wait for the current preview or cancel it first.');
      if (this.doc.isDirty) {
        if (agent || action === 'data') throw new Error('Save this revision before rendering it.');
        const version = this.doc.version;
        if (!(await this.doc.save()) || this.doc.version !== version || this.doc.isDirty || !this.current())
          throw new Error('The document changed during save. Check the saved version.');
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
      this.render(action === 'data');
    }
    return this.status;
  }
}
