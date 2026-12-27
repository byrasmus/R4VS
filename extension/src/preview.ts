import * as vscode from 'vscode';
import {spawn, ChildProcessWithoutNullStreams} from 'node:child_process';
import * as path from 'node:path';
import {isCurrent} from './panes';
import {documentKind, errorMessage, frontMatterText, isOutsideRelative, runtimeBinary} from './runtime';

let serial = 0;
const cancelledByEdit = {
  data: 'Data run cancelled because the document changed. Save and run it again.',
  form: 'The form did not open because the document changed. Save and choose it again.'
};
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
  'parameters',
  'open'
] as const;
export type PreviewAction = (typeof previewActions)[number];
export const isPreviewAction = (action: unknown): action is PreviewAction =>
  previewActions.includes(action as PreviewAction);
export const formatOf = (action: unknown): Format | undefined =>
  typeof action === 'string' && Object.hasOwn(formats, action) ? (action as Format) : undefined;

/** Values for what the document declares under params. */
export type Parameters = Record<string, unknown>;
export const isParameters = (values: unknown): values is Parameters =>
  typeof values === 'object' && values !== null && !Array.isArray(values);

/** Validate the JSON array of parameter field descriptors returned by the preview worker. */
export function parseParameterFields(body: string): {name: string; input: string}[] {
  const parsed: unknown = JSON.parse(body);
  if (
    !Array.isArray(parsed) ||
    !parsed.every(
      (field): field is {name: string; input: string} =>
        isParameters(field) && typeof field.name === 'string' && typeof field.input === 'string'
    )
  )
    throw new Error('Expected parameter list.');
  return parsed;
}

export {documentKind};

/** The front matter of a report that declares parameters, for R to read. */
export function frontMatter(doc: vscode.TextDocument) {
  return frontMatterText(documentKind(doc.uri.path), doc.getText());
}

export class DocumentPreview {
  private worker?: ChildProcessWithoutNullStreams;
  private running?: {
    id: number;
    version: number;
    data: boolean;
    format?: Format;
    given?: Parameters;
    asks: boolean;
  };
  // Tracked separately from `running` so fetching post-compile LaTeX sections never marks the
  // completed PDF compile as busy, stale, or cancellable.
  private sectionsJob?: {id: number; version: number};
  private output?: {version: number; format: Format; path: string; parameters?: string[]};
  // What the form showed and what the user chose last, for this window only.
  private form?: {id: number; version: number; inputs: Map<string, string>};
  private chosen: Parameters = {};
  private readonly document = ++serial;
  private job?: number;
  private last?: {id: number; version: number; kind: string; html: string};
  private failure?: string | {cancelled: keyof typeof cancelledByEdit};

  private get error() {
    return typeof this.failure === 'object' ? cancelledByEdit[this.failure.cancelled] : this.failure;
  }

  private auto = true;
  private reuse = false;
  private epoch = ++serial;
  private closed = false;
  private dirty = false;
  private autoTimer?: ReturnType<typeof setTimeout>;
  private readonly save: vscode.Disposable;
  // Sweave and LaTeX only become a PDF. There is no page of them to draft or update.
  private readonly kind: ReturnType<typeof documentKind>;

  constructor(
    readonly doc: vscode.TextDocument,
    private readonly root: vscode.Uri,
    private readonly panel: vscode.WebviewPanel,
    private readonly current: () => boolean,
    private readonly onPublish?: (message: object) => void
  ) {
    this.kind = documentKind(doc.uri.path);
    this.auto = this.kind === 'markdown';
    let delayed = false;
    this.save = vscode.Disposable.from(
      vscode.workspace.onWillSaveTextDocument(event => {
        if (event.document === doc) delayed = event.reason === vscode.TextDocumentSaveReason.AfterDelay;
      }),
      vscode.workspace.onDidSaveTextDocument(saved => {
        if (saved !== doc) return;
        const debounce = delayed;
        delayed = false;
        this.dirty = false;
        this.clearAutoTimer();
        if (this.running?.format) {
          if (this.running.version === doc.version) return;
          this.stop();
          this.fail('The document was saved while its file was written. Try again.');
        } else if (this.auto) this.scheduleAutoRender(debounce);
        else this.publish();
      })
    );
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
        parameters: this.output.parameters,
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

  private message(includePage = false) {
    return {
      type: 'preview',
      ...this.status,
      data: this.running?.data ?? false,
      asking: this.running?.asks ?? false,
      html: includePage ? this.last?.html : undefined,
      error: this.error,
      quarto: path.extname(this.doc.uri.path).toLowerCase() === '.qmd'
    };
  }

  /** Whether Viewer has a page to show, which a compiled file never is. */
  get hasPage() {
    return this.kind === 'markdown';
  }

  /** Sends the state, and the page if asked for, to Viewer. */
  publishTo(web: vscode.Webview, includePage = false) {
    if (this.closed) return;
    void web.postMessage(this.message(includePage));
  }

  private publish(includePage = false) {
    if (this.closed) return;
    this.invalidate();
    if (this.onPublish) {
      // Source only needs toolbar status; Viewer renders the page.
      void this.panel.webview.postMessage(this.message(false));
      this.onPublish(this.message(includePage));
    } else {
      void this.panel.webview.postMessage(this.message(includePage));
    }
  }

  open() {
    this.publish(true);
    if (!this.last && !this.doc.isDirty && this.auto && !this.running) this.render();
  }

  private clearAutoTimer() {
    if (!this.autoTimer) return;
    clearTimeout(this.autoTimer);
    this.autoTimer = undefined;
  }

  // Avoid thrashing Pandoc when VS Code's files.autoSave is "afterDelay", while keeping manual saves instant.
  private scheduleAutoRender(debounce: boolean) {
    if (!this.error && !this.running && this.last?.version === this.doc.version) {
      this.publish();
      return;
    }
    if (debounce) {
      this.publish();
      const version = this.doc.version;
      // Fixed 500 ms floor keeps rapid files.autoSaveDelay values (e.g. 100 ms) from thrashing Pandoc.
      this.autoTimer = setTimeout(() => {
        this.autoTimer = undefined;
        if (!this.closed && this.auto && !this.doc.isDirty && this.doc.version === version && !this.running?.format)
          this.render();
      }, 500);
      return;
    }
    this.render();
  }

  changed() {
    this.clearAutoTimer();
    // The tool reads the saved file, so typing does not disturb it.
    if (this.running?.format) {
      if (this.dirty === this.doc.isDirty) return this.invalidate();
      this.dirty = this.doc.isDirty;
      return this.publish();
    }
    if (this.dirty && this.doc.isDirty && !this.running && typeof this.failure !== 'string') {
      this.invalidate();
      return;
    }
    // An edit cancels a running data run or the form. Say so until the next render instead of only showing stale.
    if (this.running?.data) this.failure = {cancelled: 'data'};
    else if (this.running?.asks) this.failure = {cancelled: 'form'};
    else if (typeof this.failure === 'string') this.failure = undefined;
    this.dirty = this.doc.isDirty;
    this.stop();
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
    this.clearAutoTimer();
    this.worker?.stdin.end();
    this.worker = undefined;
    this.sectionsJob = undefined;
    this.form = undefined;
    this.chosen = {};
    this.output = undefined;
    this.reuse = false;
    this.job = undefined;
    if (this.kind === 'markdown') this.fail('Rendering context changed. Refresh the saved document.');
    else if (this.running) this.fail('Rendering context changed. Compile the document again.');
    else this.publish();
  }

  private fail(error: string) {
    this.running = undefined;
    this.failure = error;
    this.publish();
  }

  private showSections(body: string, version: number) {
    const sections: unknown = JSON.parse(body);
    // A successful PDF need not have run the optional LaTeX section hook.
    if (sections === null) return;
    if (
      !Array.isArray(sections) ||
      !sections.every(
        item =>
          Array.isArray(item) &&
          item.length === 3 &&
          Number.isSafeInteger(item[0]) &&
          item[0] >= 0 &&
          Number.isSafeInteger(item[1]) &&
          item[1] >= 0 &&
          typeof item[2] === 'string'
      )
    )
      throw new Error('Invalid section list.');
    void this.panel.webview.postMessage({type: 'latexSections', version, sections});
  }

  private start() {
    const r = vscode.workspace.getConfiguration('r4vs').get<string>('rPath');
    if (r && !path.isAbsolute(r)) throw new Error('Set r4vs.rPath to an absolute path.');
    const binary = runtimeBinary(this.root);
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
    const abortWorker = (message: string) => {
      this.worker = undefined;
      this.reuse = false;
      worker.stdin.end();
      this.fail(message);
    };
    worker.stdout.setEncoding('utf8').on('data', (s: string) => {
      if (worker !== this.worker) return;
      let end;
      while ((end = s.indexOf('\0')) !== -1) {
        parts.push(s.slice(0, end));
        const pending = parts.join('');
        parts.length = 0;
        s = s.slice(end + 1);
        const line = pending.indexOf('\n');
        if (line < 0) return abortWorker('Malformed preview response.');
        const [id, kind] = pending.slice(0, line).trim().split(' ');
        const body = pending.slice(line + 1);
        const sectionsJob = this.sectionsJob;
        if (sectionsJob && sectionsJob.id === Number(id)) {
          this.sectionsJob = undefined;
          if (
            this.doc.version !== sectionsJob.version ||
            this.doc.isDirty ||
            this.doc.isClosed ||
            !this.current() ||
            !vscode.workspace.isTrusted
          )
            continue;
          try {
            if (kind !== 'sections') throw new Error('Unexpected section response.');
            this.showSections(body, sectionsJob.version);
          } catch {
            void vscode.window.showWarningMessage('The PDF was written, but its LaTeX outline could not be read.');
          }
          continue;
        }
        const job = this.running;
        if (!job || job.id !== Number(id)) continue;
        if (this.closed || !this.current() || !vscode.workspace.isTrusted || this.doc.isClosed) {
          this.fail('The report or trusted project changed. Reopen the original report.');
          continue;
        }
        if (job.format && kind === job.format && body) {
          this.running = undefined;
          const parameters = job.given && Object.keys(job.given);
          this.output = {version: job.version, format: job.format, path: body, parameters};
          this.publish();
          this.show(body).catch(error => vscode.window.showWarningMessage(errorMessage(error)));
          if (job.format === 'pdf' && this.kind === 'latex' && this.doc.version === job.version && !this.doc.isDirty) {
            this.fetchSections(job.version);
          }
          this.update();
          continue;
        }
        if (job.format) {
          this.fail(body || 'The file could not be written.');
          continue;
        }
        if (this.doc.version !== job.version || this.doc.isDirty) {
          this.fail('Document changed. Refresh the saved version.');
          continue;
        }
        if (!kind || !['data', 'cached', 'draft', 'changed', 'parameters'].includes(kind)) {
          this.fail(body || 'The preview could not be generated.');
          continue;
        }
        if (job.asks !== (kind === 'parameters') || job.data !== (kind === 'data'))
          return abortWorker('Unexpected preview response.');
        if (kind === 'parameters') {
          let fields: {name: string; input: string}[];
          try {
            fields = parseParameterFields(body);
          } catch {
            return abortWorker('Malformed parameters response.');
          }
          this.running = undefined;
          const inputs = new Map(fields.map(({name, input}) => [name, input]));
          if (inputs.size !== fields.length) return abortWorker('Duplicate parameter names.');
          this.form = {id: job.id, version: job.version, inputs};
          const values = Object.entries(this.chosen).filter(
            ([name]) => inputs.has(name) && inputs.get(name) !== 'password'
          );
          this.chosen = Object.fromEntries(values);
          this.publish();
          void this.panel.webview.postMessage({type: 'parameters', id: job.id, version: job.version, fields, values});
          this.update();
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

  // Reads the sections LaTeX reported for the just-compiled document without starting a second compile.
  private fetchSections(version: number) {
    if (this.closed || !this.worker || this.running) return;
    const job = {id: ++serial, version};
    this.sectionsJob = job;
    try {
      this.worker.stdin.write(job.id + ' sections 0\n');
    } catch (error) {
      this.sectionsJob = undefined;
      void vscode.window.showWarningMessage('Could not request the LaTeX outline. ' + errorMessage(error));
    }
  }

  // A run for a file or the form can have taken the place of an automatic update.
  private update() {
    if (this.auto && !this.doc.isDirty && this.last?.version !== this.doc.version) this.render();
  }

  private render(run?: 'data' | 'parameters' | Format, given?: Parameters) {
    if (this.closed) return;
    if (this.doc.uri.scheme !== 'file') {
      this.fail('Preview requires a file on the workspace host.');
      return;
    }
    if (!this.current() || !vscode.workspace.isTrusted || this.doc.isClosed || this.doc.isDirty) {
      this.fail('Save the document in the original trusted project before rendering.');
      return;
    }
    this.clearAutoTimer();
    const format = formatOf(run);
    const asks = run === 'parameters';
    const job = {id: ++serial, version: this.doc.version, data: !!run && !asks, format, given, asks};
    // An earlier file must not look like the result of this run.
    if (format) this.output = undefined;
    this.job = job.id;
    this.running = job;
    this.failure = undefined;
    if (asks) this.form = undefined;
    this.publish();
    try {
      const worker = this.worker ?? this.start();
      // A tool that writes a file reads the document itself. The worker checks it is this text.
      const text =
        (format ? `${path.basename(this.doc.uri.fsPath)}\n${JSON.stringify(given ?? {})}\n` : '') + this.doc.getText();
      const mode = run ?? (this.reuse ? 'reuse' : 'draft');
      worker.stdin.write(job.id + ' ' + mode + ' ' + Buffer.byteLength(text) + '\n');
      worker.stdin.write(text);
    } catch (error) {
      this.fail(errorMessage(error));
    }
  }

  private currentForm(id: unknown) {
    const form = this.form;
    if (
      !form ||
      form.id !== id ||
      this.closed ||
      !this.current() ||
      !isCurrent(this.panel) ||
      !vscode.workspace.isTrusted ||
      this.doc.isClosed ||
      this.doc.isDirty ||
      this.doc.version !== form.version
    )
      throw new Error('The report or project changed while the form was open. Open the parameters again.');
    return form;
  }

  /** Accept only values for the exact form produced by the worker, once. */
  async knit(action: unknown, id: unknown, values: unknown) {
    const format = formatOf(action);
    if (!format || !Array.isArray(values)) throw new Error('Invalid parameters.');
    const {inputs} = this.currentForm(id);
    const entries = new Map<string, unknown>();
    for (const pair of values) {
      if (!Array.isArray(pair) || pair.length !== 2 || !inputs.has(pair[0]) || entries.has(pair[0]))
        throw new Error('Invalid parameters.');
      entries.set(pair[0], pair[1]);
    }
    this.form = undefined;
    const run = await this.act(format, false, Object.fromEntries(entries));
    for (const [name, input] of inputs) if (input === 'password') entries.delete(name);
    this.chosen = Object.fromEntries(entries);
    return run;
  }

  /** A replacement form for the same document version must not receive an earlier file choice. */
  async browse(id: unknown, index: number) {
    const {inputs} = this.currentForm(id);
    if ([...inputs.values()][index] !== 'file') throw new Error('Invalid file parameter.');
    const folder = path.dirname(this.doc.uri.fsPath);
    const [file] =
      (await vscode.window.showOpenDialog({defaultUri: vscode.Uri.file(folder), openLabel: 'Choose'})) ?? [];
    if (!file) return;
    this.currentForm(id);
    if (file.scheme !== 'file') throw new Error('Choose a file on the R workspace host.');
    const inside = path.relative(folder, file.fsPath);
    const name = (isOutsideRelative(inside) ? file.fsPath : inside).replaceAll(path.sep, '/');
    void this.panel.webview.postMessage({type: 'picked', id, index, path: name});
  }

  async act(action: PreviewAction, agent = false, given?: Parameters) {
    if (this.closed || !this.current() || !isCurrent(this.panel) || !vscode.workspace.isTrusted)
      throw new Error('The active report or project changed.');
    if (!this.accepts(action)) throw new Error('This kind of document only compiles to PDF.');
    if (given && !formatOf(action)) throw new Error('Parameters belong to html, pdf or word.');
    if (agent && action === 'parameters')
      throw new Error(
        'The form belongs to the user. Read params in the document and pass values with html, pdf or word.'
      );
    if (action === 'inspect') return {...this.status, output: this.last?.html, error: this.error};
    if (action === 'open') {
      if (!this.output) throw new Error('Knit or render the report to a file first.');
      await this.show(this.output.path);
    } else if (action === 'pause' || action === 'resume') {
      if (action === 'pause') this.clearAutoTimer();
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
        if (
          this.running &&
          (action === 'data' || this.running.format || ((format || action === 'parameters') && this.running.data))
        )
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
        if (this.epoch !== target || !isCurrent(this.panel))
          throw new Error('Report changed while waiting. Review it and try again.');
      }
      if (action === 'draft' || action === 'reuse') this.reuse = action === 'reuse';
      this.render(format ?? (action === 'data' || action === 'parameters' ? action : undefined), given);
    }
    return this.status;
  }
}
