import * as vscode from 'vscode';
import type {Mark, Reply} from './reply';
import {EmbeddedTerminal} from './terminal';
import {type Build, buildActions} from './build';
import {documentKind, DocumentPreview} from './preview';
import {randomBytes} from 'node:crypto';
import {execFile, spawn, type ChildProcess} from 'node:child_process';
import * as path from 'node:path';

type Binding = {
  name: string;
  kind: string;
  rows?: number;
  cols?: number;
  preview?: string;
  sample?: string;
  length?: number;
};
type Detail = {total: number; fields: {name: string; kind: string; preview: string}[]};
type Filter = {
  col: number;
  name: string;
  text: string;
  values: string[];
  min?: number;
  max?: number;
  missing?: boolean;
};
export type Selection = {sort?: number; down: boolean; search: string; filters: Filter[]; facet?: number};
type Window = Selection & {row: number; col: number; full?: boolean};
type SourceRange = {
  version: number;
  start: number;
  end: number;
  chunk?: boolean;
  whole?: boolean;
  // The command whose results show under the chunk, and whether the chunk changed since.
  output?: number;
  stale?: boolean;
};
type Place = {version: number; line: number; part?: [number, number]};
type Feedback = {
  version: number;
  environment: boolean;
  evidence?: string;
  errors: number;
  syntaxErrors: number;
  fix?: {offset: number; found: string; replacement: string};
};

// Textareas use one UTF-16 unit per newline. VS Code counts both halves of CRLF.
function sourcePosition(doc: vscode.TextDocument, offset: number) {
  if (doc.eol === vscode.EndOfLine.LF) return doc.positionAt(offset);
  let low = 0,
    high = doc.lineCount;
  while (low + 1 < high) {
    const line = Math.floor((low + high) / 2);
    if (doc.offsetAt(new vscode.Position(line, 0)) - line <= offset) low = line;
    else high = line;
  }
  return doc.positionAt(offset + low);
}

export function tableSelection(value: Selection): Selection {
  const index = (n: number) => Number.isInteger(n) && n >= 0 && n < 2 ** 31;
  const {sort, down, search, filters = [], facet} = value;
  if (
    typeof search !== 'string' ||
    typeof down !== 'boolean' ||
    !index(sort ?? 0) ||
    !index(facet ?? 0) ||
    !Array.isArray(filters)
  )
    throw new Error('Invalid table selection.');
  return {
    search,
    sort,
    down,
    facet,
    filters: filters.map(({col, name, min, max, text = '', values = [], missing}) => {
      if (
        !index(col) ||
        typeof name !== 'string' ||
        typeof text !== 'string' ||
        !Array.isArray(values) ||
        !values.every(v => typeof v === 'string') ||
        (missing != null && typeof missing !== 'boolean') ||
        !Number.isFinite(min ?? 0) ||
        !Number.isFinite(max ?? 0) ||
        (min != null && max != null && min > max)
      )
        throw new Error('Invalid column filter.');
      return {col, name, min, max, text, values, missing};
    })
  };
}
type Table = {
  title: string;
  total: number;
  rows: number;
  cols: number;
  row: number;
  col: number;
  facet?: object;
  names: string[];
  columns: {name: string; kind: string; cells: (string | null)[]}[];
};
const pick = (settings: vscode.WorkspaceConfiguration, keys: string[]) =>
  Object.fromEntries(keys.map(key => [key, settings.get(key)]));

export type Query =
  | {packages: object}
  | {reference: {package: string; topic: string}}
  | {help: {topic: string; package?: string}}
  | {table: Window}
  | {object: {name: string; limit?: number}}
  | {render: {plot: string; pane: boolean} & PlotSize}
  | {parameters: string}
  | {forget: {plot: string} | {plots: string[]}}
  | {export: {plot: string; format: PlotFormat; path: string} & PlotSize};
export type ConsoleInput =
  | {owner: number; console: string; continuation?: number; sourceLine?: number; chunk?: number}
  | {owner: number; cancel: number};
export type ConsoleResponse = {owner: number; execution: number; prompt?: number} & (
  {answer: string} | {frame: number} | {interrupt: true}
);
export type ConsoleOwner = {
  owner: number;
  panel: vscode.WebviewPanel;
  doc: vscode.TextDocument;
  sourceVersion?: number;
};
type Callback = ConsoleOwner & {
  id: number;
  last: number;
  detached?: boolean;
  request?: {
    prompt: number;
    kind: NonNullable<Reply['kind']>;
    question: string;
    segment?: string;
    scope?: Reply['scope'];
  };
  sending?: 'answer' | 'interrupt' | 'frame';
};
export type Result = {
  cpuMs?: number;
  objects?: Binding[];
  count: number;
  attached?: string[];
  plot?: string;
  // Earlier pages of the same run, recorded in R without an image.
  pages?: string[];
  error?: string;
  packages?: object[];
  reference?: object;
  help?: object;
  table?: Table;
  detail?: Detail;
  render?: {width: number; height: number; scale: number; colors: [number, number] | null};
  exported?: {path: string; bytes: number};
  // R's working directory after code ran. Empty when R could not read it.
  wd?: string;
};
// Device pixels and pixel ratio. Raster exports use scale 1, so pixels equal 96 dpi layout pixels.
// Colors are the view's editor background and foreground as 0xRRGGBB. Without them the
// plot keeps its own colours, as in an export.
export type PlotSize = {width: number; height: number; scale: number; colors?: [number, number]};
export const plotFormats = {png: 'PNG', jpeg: 'JPEG', tiff: 'TIFF', svg: 'SVG', pdf: 'PDF'} as const;
export type PlotFormat = keyof typeof plotFormats;
const plotExtensions = {png: ['.png'], jpeg: ['.jpg', '.jpeg'], tiff: ['.tif', '.tiff'], svg: ['.svg'], pdf: ['.pdf']};
// Portable names only: no drive or stream colon, no reserved Windows device names.
export function checkPlotFile(parts: string[], format: PlotFormat) {
  if (
    !parts.length ||
    parts.some(part => /[<>:"|?*\u0000-\u001f]|[. ]$/.test(part) || /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(part))
  )
    throw new Error('Use a portable file name without : < > " | ? * or reserved names such as CON.');
  if (!plotExtensions[format].includes(path.extname(parts.at(-1)!).toLowerCase()))
    throw new Error(`End the file name with ${plotExtensions[format].join(' or ')}.`);
}
// R's agg devices take the resolution as a scale of 96 dpi.
export function checkPlotResolution(width: number, height: number, dpi: unknown = 96) {
  if (!Number.isInteger(dpi)) throw new Error('Give the resolution as whole dots per inch.');
  return checkPlotSize({width, height, scale: (dpi as number) / 96});
}
// A script's project: its workspace folder, or else the script's own folder.
const projectFolder = (doc: vscode.TextDocument) =>
  vscode.workspace.getWorkspaceFolder(doc.uri)?.uri ?? vscode.Uri.joinPath(doc.uri, '..');
// A path as R spells it on the workspace host. On Windows VS Code lowers the drive letter and R
// reports its home with an upper-case one, so the bar's ~ form needs them to agree.
export const hostPath = (fsPath: string) =>
  process.platform === 'win32' ? fsPath.replaceAll('\\', '/').replace(/^[a-z]:/, drive => drive.toUpperCase()) : fsPath;
// R runs on the workspace host and reads only its local paths.
const hostFolder = (folder: vscode.Uri) => (folder.scheme === 'file' ? hostPath(folder.fsPath) : undefined);

const folderLabel = (folder: vscode.Uri) => {
  const root = vscode.workspace.getWorkspaceFolder(folder);
  if (!root) return folder.fsPath;
  return [root.name, ...path.relative(root.uri.fsPath, folder.fsPath).split(path.sep).filter(Boolean)].join('/');
};
// A file shown in the Source pane. The webview draws PNG, JPEG and SVG itself.
// The runtime draws a PDF or TIFF, so neither waits on R.
const fileTypes: Record<string, string | undefined> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.svg': 'image/svg+xml',
  '.pdf': undefined,
  '.tif': undefined,
  '.tiff': undefined
};
type FileView = {
  uri: vscode.Uri;
  generation: number;
  child?: ChildProcess;
  loading: boolean;
  bytes?: number;
  image?: Uint8Array;
  mime?: string;
  width?: number;
  height?: number;
  error?: string;
};
// A webview receives a Node Buffer as a plain object. A Uint8Array view of the same memory arrives as bytes.
const bytesView = (bytes: Uint8Array) => new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
const fileSize = (bytes: number) =>
  bytes < 1024
    ? `${bytes} B`
    : bytes < 1048576
      ? `${(bytes / 1024).toFixed(1)} KB`
      : `${(bytes / 1048576).toFixed(1)} MB`;
const runtime = (root: vscode.Uri) =>
  vscode.Uri.joinPath(root, 'out', process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');
// The R installations on the workspace host, the one R starts without r4vs.rPath first. Rust
// marks the current one by comparing the files themselves, and lists a selected R it did not find.
export type RInstall = {version: string; path: string; default: boolean; current: boolean};
const findR = (root: vscode.Uri, selected: string) =>
  new Promise<RInstall[]>((resolve, reject) =>
    execFile(
      runtime(root).fsPath,
      ['--find-r', ...(selected ? [selected] : [])],
      {windowsHide: true},
      (error, stdout, stderr) => {
        if (error) return reject(new Error(stderr.trim() || error.message));
        try {
          resolve(JSON.parse(stdout));
        } catch {
          reject(new Error('R4VS could not read the list of R installations.'));
        }
      }
    )
  );
// The runtime's drawing: a JSON header line with the CSS size, then the PNG.
function drawFile(root: vscode.Uri, file: string, scale: number, started: (child: ChildProcess) => void) {
  const binary = runtime(root);
  return new Promise<{width: number; height: number; image: Uint8Array}>((resolve, reject) => {
    const child = spawn(binary.fsPath, ['--file', file, String(scale)], {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true
    });
    started(child);
    let header = '';
    const parts: Buffer[] = [];
    let error = '';
    child.stdout.on('data', (chunk: Buffer) => {
      if (header.endsWith('\n')) return parts.push(chunk);
      const end = chunk.indexOf(10);
      if (end < 0) return (header += chunk);
      header += chunk.subarray(0, end + 1);
      parts.push(chunk.subarray(end + 1));
    });
    child.stderr.on('data', chunk => (error += chunk));
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (signal) return reject(new Error('Cancelled.'));
      if (code !== 0) return reject(new Error(error.trim() || 'R4VS could not draw this file.'));
      try {
        resolve({...JSON.parse(header), image: bytesView(Buffer.concat(parts))});
      } catch {
        reject(new Error('R4VS could not read the drawing of this file.'));
      }
    });
  });
}
// A page without png has not been drawn yet. It is drawn when it is selected or shared.
type Plot = {id: string; png?: Uint8Array; size?: PlotSize; command: Command; shared: boolean};
// Each view shows the selected plot at its own size. Pane images stay with their plot for navigation.
type PlotView = 'pane' | 'zoom' | 'preview';
const sameSize = (a: PlotSize | Result['render'], b: PlotSize) =>
  a?.width === b.width && a.height === b.height && a.scale === b.scale && a.colors?.join() === b.colors?.join();
export function checkPlotSize(size: PlotSize) {
  if (
    ![size.width, size.height].every(n => Number.isInteger(n) && n >= 1 && n <= 100000) ||
    !(typeof size.scale === 'number' && size.scale > 0 && size.scale <= 16)
  )
    throw new Error('Invalid plot size.');
  const {colors} = size;
  if (
    colors !== undefined &&
    !(Array.isArray(colors) && colors.length === 2 && colors.every(c => Number.isInteger(c) && c >= 0 && c <= 0xffffff))
  )
    throw new Error('Invalid plot colors.');
  return {
    width: size.width,
    height: size.height,
    scale: size.scale,
    ...(colors && {colors: [colors[0], colors[1]] as [number, number]})
  };
}
type Command = {
  type: 'command';
  id: number;
  text: string;
  origin: 'user' | 'agent';
  started: string;
  fromSource: boolean;
  cpuMs?: number;
  plotPages?: number;
  status: 'running' | 'completed' | 'error' | 'rejected' | 'stopped';
  durationMs?: number;
};
type ChunkResult = {
  id: number;
  output: string;
  marks?: Mark[];
  error?: string;
  plots: string[];
  session: string;
};
// Next is the command of a new run of the same chunk.
type ResultWindow = {uri: string; result: ChunkResult; next?: number};
type KeptChunk = {at: number; same: boolean; text?: string; folded: boolean; shows?: number; pending?: number};
// The code of each run is the whole chunk as it ran. The last is the newest run a view reported.
type KeptChunks = {
  chunks: KeptChunk[];
  codes: Map<number, string>;
  results: Map<number, ChunkResult>;
  last: number;
};
type Entry = Command | {type: 'output' | 'error'; text: string; marks?: Mark[]};

export class Workbench implements vscode.CustomTextEditorProvider {
  private reports = new Map<vscode.WebviewPanel, DocumentPreview>();
  // The views that edit a document with R chunks. The host decides it, never the view.
  private chunked = new WeakSet<vscode.WebviewPanel>();
  get report() {
    const tab = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
    if (!(tab instanceof vscode.TabInputCustom) || tab.viewType !== 'r4vs.workbench') return;
    for (const [panel, report] of this.reports)
      if (panel.active && panel.visible && this.belongs(report.doc) && report.doc.uri.toString() === tab.uri.toString())
        return report;
  }
  closeReports() {
    for (const report of this.reports.values()) report.dispose();
    this.reports.clear();
  }
  resetReports() {
    for (const report of this.reports.values()) report.reset();
  }
  readonly diagnostics = vscode.languages.createDiagnosticCollection('R4VS');
  private feedback = new Map<vscode.WebviewPanel, Feedback>();
  private feedbackRevision = 0;
  private snapshot = 0;
  private nextOwner = 0;
  embedded = false;
  private panels = new Map<vscode.WebviewPanel, vscode.TextDocument>();
  private sourceRanges = new Map<vscode.WebviewPanel, SourceRange>();
  private places = new Map<vscode.WebviewPanel, Place>();
  private queued = new Map<vscode.WebviewPanel, number[]>();
  private applying = new WeakSet<vscode.WebviewPanel>();
  private sourceRevision = 0;

  private currentFeedback() {
    const tab = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
    if (!(tab instanceof vscode.TabInputCustom) || tab.viewType !== 'r4vs.workbench') return;
    for (const [panel, feedback] of this.feedback) {
      const doc = this.panels.get(panel);
      if (
        panel.active &&
        panel.visible &&
        doc &&
        !doc.isClosed &&
        doc.version === feedback.version &&
        doc.uri.toString() === tab.uri.toString() &&
        this.belongs(doc)
      )
        return {doc, feedback};
    }
  }

  get feedbackStatus() {
    const target = this.currentFeedback();
    if (target)
      return {
        id: target.feedback.evidence ? this.feedbackRevision : undefined,
        version: target.feedback.version,
        delimiterErrors: target.feedback.errors,
        syntaxErrors: target.feedback.syntaxErrors,
        canFix: !!target.feedback.fix
      };
  }

  feedbackTarget(id: number, fix = false) {
    const target = this.currentFeedback();
    if (!target?.feedback.evidence || id !== this.feedbackRevision || (fix && !target.feedback.fix))
      throw new Error('Source feedback changed. Place the caret at the finding and refresh status.');
    return target;
  }

  async fixDelimiter(id: number) {
    const {doc, feedback} = this.feedbackTarget(id, true);
    return this.replaceDelimiter(doc, feedback);
  }

  private async replaceDelimiter(doc: vscode.TextDocument, feedback: Feedback) {
    if (!feedback.fix || doc.version !== feedback.version) throw new Error('Source changed before the fix.');
    const {offset, found, replacement} = feedback.fix;
    const range = new vscode.Range(sourcePosition(doc, offset), sourcePosition(doc, offset + 1));
    if (doc.getText(range) !== found) throw new Error('The delimiter changed.');
    const line = doc.lineAt(range.start).text;
    const expected = line.slice(0, range.start.character) + replacement + line.slice(range.end.character);
    if (!(await this.editSource(doc, range, replacement))) throw new Error('VS Code refused the edit.');
    if (doc.isClosed || doc.version !== feedback.version + 1 || doc.lineAt(range.start.line).text !== expected)
      throw new Error('Source changed during the fix. Review the document before continuing.');
    return doc.version;
  }

  private async editSource(doc: vscode.TextDocument, range: vscode.Range, text: string, panel?: vscode.WebviewPanel) {
    const edit = new vscode.WorkspaceEdit();
    edit.replace(doc.uri, range, text);
    if (this.active?.doc === doc) this.sourceRevision++;
    if (panel) this.applying.add(panel);
    try {
      return await vscode.workspace.applyEdit(edit);
    } finally {
      if (panel) this.applying.delete(panel);
    }
  }
  private shortcutError?: string;

  private reportShortcutError(error: string) {
    if (error === this.shortcutError) return;
    this.shortcutError = error;
    void vscode.window
      .showErrorMessage('Check r4vs.rstudioBindings. ' + error, 'Open Shortcuts (JSON)')
      .then(choice => {
        if (choice) void vscode.commands.executeCommand('r4vs.openShortcuts');
      });
  }

  private selectSource(panel: vscode.WebviewPanel, range?: SourceRange) {
    const doc = this.panels.get(panel);
    if (
      range &&
      doc &&
      range.version === doc.version &&
      Number.isSafeInteger(range.start) &&
      Number.isSafeInteger(range.end) &&
      range.start >= 0 &&
      range.end > range.start
    ) {
      const next = {
        version: range.version,
        start: range.start,
        end: range.end,
        chunk: range.chunk === true && this.chunked.has(panel),
        whole: range.whole === true && range.chunk === true && this.chunked.has(panel),
        output: Number.isSafeInteger(range.output) ? range.output : undefined,
        stale: range.stale === true
      };
      const last = this.sourceRanges.get(panel);
      this.sourceRanges.set(panel, next);
      // New results leave the target itself, and an approval for it, unchanged.
      if (
        last &&
        last.version === next.version &&
        last.start === next.start &&
        last.end === next.end &&
        last.chunk === next.chunk &&
        last.whole === next.whole
      )
        return;
    } else if (!this.sourceRanges.delete(panel)) return;
    if (panel.active) this.sourceRevision++;
  }

  private selectedSource() {
    let active;
    for (const [panel, range] of this.sourceRanges) {
      const doc = this.panels.get(panel);
      if (
        !panel.active ||
        !panel.visible ||
        !doc ||
        doc.isClosed ||
        doc.version !== range.version ||
        !this.belongs(doc)
      )
        continue;
      if (active) return;
      active = {doc, range};
    }
    return active;
  }

  get sourceId() {
    if (this.inFront(this.selectedSource()?.doc)) return this.sourceRevision;
  }

  private inFront(doc?: vscode.TextDocument) {
    const tab = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
    return (
      tab instanceof vscode.TabInputCustom &&
      tab.viewType === 'r4vs.workbench' &&
      tab.uri.toString() === doc?.uri.toString()
    );
  }

  /** Where the caret stands, as lines only. The names and the code stay in the document. */
  get caret() {
    const [shown, other] = [...this.places].filter(([panel]) => panel.active && panel.visible);
    if (!shown || other) return;
    const [panel, {version, line, part}] = shown;
    const doc = this.panels.get(panel);
    if (!doc || doc.isClosed || doc.version !== version || !this.belongs(doc) || !this.inFront(doc)) return;
    return {
      document: this.documentName(doc),
      version,
      saved: !doc.isDirty,
      line,
      part: part && {firstLine: part[0], lastLine: part[1]}
    };
  }

  private documentName(doc: vscode.TextDocument) {
    // asRelativePath would give the whole path of a file outside the project.
    const project = vscode.workspace.getWorkspaceFolder(doc.uri);
    return project ? vscode.workspace.asRelativePath(doc.uri) : path.basename(doc.uri.path);
  }

  private setQueued(panel: vscode.WebviewPanel, lines: unknown) {
    if (!Array.isArray(lines) || !lines.every(line => Number.isSafeInteger(line) && line >= 1))
      throw new Error('Invalid chunk queue.');
    if (lines.length) this.queued.set(panel, lines);
    else this.queued.delete(panel);
  }

  /** The chunks that wait for R, in the order they run, by the line of their header. */
  get queuedChunks() {
    const waiting = [...this.queued].flatMap(([panel, lines]) => {
      const doc = this.panels.get(panel);
      return doc && this.belongs(doc) ? [{document: this.documentName(doc), saved: !doc.isDirty, lines}] : [];
    });
    return waiting.length ? waiting : undefined;
  }

  private setPlace(panel: vscode.WebviewPanel, {version, line, part}: Place) {
    const doc = this.panels.get(panel);
    const inside = (n: unknown) => Number.isSafeInteger(n) && Number(n) >= 1 && Number(n) <= doc!.lineCount;
    if (!doc || version !== doc.version) return;
    // A refused position must not leave the one before it.
    this.places.delete(panel);
    const whole = part == null || (part.length === 2 && part.every(inside) && part[0] <= line && line <= part[1]);
    if (!inside(line) || !whole) throw new Error('Invalid Source position.');
    this.places.set(panel, {version, line, part: part ?? undefined});
  }

  /** The R chunk at the caret and, where Console is shared, the run whose results show under it. */
  currentChunk(results = false) {
    const selected = this.selectedSource();
    const id = this.sourceId;
    if (!selected?.range.whole || id === undefined) return;
    // Clear Console also removes what a run left to share.
    const shared = results && this.entries.some(e => e.type === 'command' && e.id === selected.range.output);
    const run = shared ? this.history.find(command => command.id === selected.range.output) : undefined;
    return {
      id,
      version: selected.doc.version,
      output: run && {command: run.id, status: run.status, plots: run.plotPages, stale: selected.range.stale}
    };
  }

  get sourceStart() {
    return this.selectedSource()?.range.start;
  }

  /** Keeps what a chunk's run gave, so an editor opened later can show it, and shows it now. */
  chunkResult(doc: vscode.TextDocument, result: Omit<ChunkResult, 'session'>) {
    const {session} = this.state;
    this.keptChunks(doc).results.set(result.id, {...result, session});
    // A report opened again since the run started is another document object.
    const uri = doc.uri.toString();
    this.followRuns(uri);
    for (const [panel, owner] of this.panels)
      if (owner.uri.toString() === uri && this.chunked.has(panel))
        void panel.webview.postMessage({type: 'chunkResult', ...result});
  }

  private keptChunks(doc: vscode.TextDocument) {
    const key = doc.uri.toString();
    let kept = this.kept.get(key);
    if (!kept) this.kept.set(key, (kept = {chunks: [], codes: new Map(), results: new Map(), last: 0}));
    return kept;
  }

  /** The view says which runs its chunks show. What no chunk shows any more is dropped. */
  keepChunks(doc: vscode.TextDocument, chunks: unknown, codes: unknown) {
    // Rust leaves out what a chunk does not have.
    const id = (value: unknown) => value === undefined || Number.isSafeInteger(value);
    if (
      !Array.isArray(chunks) ||
      !chunks.every(
        c =>
          Number.isSafeInteger(c?.at) &&
          typeof c.same === 'boolean' &&
          (c.text === undefined || typeof c.text === 'string') &&
          typeof c.folded === 'boolean' &&
          id(c.shows) &&
          id(c.pending)
      ) ||
      !Array.isArray(codes) ||
      !codes.every(c => Array.isArray(c) && Number.isSafeInteger(c[0]) && typeof c[1] === 'string')
    )
      throw new Error('Invalid chunk results.');
    const kept = this.keptChunks(doc);
    kept.chunks = chunks;
    this.followRuns(doc.uri.toString());
    for (const [id, code] of codes) kept.codes.set(id, code);
    const held = new Set(kept.chunks.flatMap(c => [c.shows, c.pending]));
    for (const id of held) kept.last = Math.max(kept.last, id ?? 0);
    // A newer result can be on its way to a view that has not reported it yet.
    for (const runs of [kept.results, kept.codes])
      for (const id of runs.keys()) if (id <= kept.last && !held.has(id)) runs.delete(id);
  }

  // A window shows the newest finished run of its chunk. The result of a fast run can come
  // before the view tells which chunk it belongs to.
  private followRuns(uri: string) {
    const kept = this.kept.get(uri);
    if (!kept) return;
    for (const [panel, shown] of this.resultWindows) {
      if (shown.uri !== uri) continue;
      shown.next = kept.chunks.find(c => c.shows === shown.result.id)?.pending ?? shown.next;
      const result = kept.results.get(shown.next ?? 0);
      if (!result || result.id === shown.result.id) continue;
      shown.result = result;
      this.showResult(panel, shown);
    }
  }

  /** What an editor of this report that opens now should show under its chunks. */
  restoredChunks(doc: vscode.TextDocument) {
    const kept = this.kept.get(doc.uri.toString());
    if (!kept) return [];
    const run = (id = 0): [number, string] | undefined => {
      const code = kept.codes.get(id);
      return code === undefined ? undefined : [id, code];
    };
    return kept.chunks.flatMap(({at, same, text, folded, ...ids}) => {
      const now = same ? run(ids.shows ?? ids.pending)?.[1] : text;
      // The run can have finished, or ended without a result, while no editor was open.
      const done = kept.results.has(ids.pending ?? 0);
      const shows = run(done ? ids.pending : ids.shows);
      const pending = !done && ids.pending === this.running?.id ? run(ids.pending) : undefined;
      const found = shows && kept.results.get(shows[0]);
      if (now === undefined || (!found && !pending)) return [];
      const {session, ...result} = found ?? {session: ''};
      const ended = !session || session !== this.state.session;
      return [{at, text: now, folded, shows, pending, result: found && {...result, ended}}];
    });
  }

  /** Tells every view of a report about a run of one of its chunks. */
  showChunk(doc: vscode.TextDocument, message: object, sender?: vscode.WebviewPanel) {
    for (const [panel, owner] of this.panels)
      if (owner === doc && this.chunked.has(panel))
        void panel.webview.postMessage(panel === sender ? {...message, submitted: true} : message);
  }

  sourceTarget(id: number | undefined, execute = false) {
    const selected = this.selectedSource();
    if (!selected || id === undefined || id !== this.sourceId)
      throw new Error('Missing or changed Source selection. Select the code again and refresh status.');
    if ((documentKind(selected.doc.uri.path) ?? 'script') !== 'script' && !selected.range.chunk && execute)
      throw new Error('Select code inside a single R chunk.');
    return {...this.sourceText(selected.doc, selected.range), whole: selected.range.whole};
  }

  private sourceText(doc: vscode.TextDocument, {start, end}: SourceRange) {
    const range = new vscode.Range(sourcePosition(doc, start), sourcePosition(doc, end));
    const lines = range.end.line - range.start.line + Number(range.end.character > 0);
    const code = doc.getText(range).replaceAll('\r\n', '\n');
    if (code.length !== end - start || !code.isWellFormed())
      throw new Error('Invalid Source selection. Select complete characters.');
    return {doc, code, lines};
  }

  private entries: Entry[] = [];
  private kept = new Map<string, KeptChunks>();
  private resultWindows = new Map<vscode.WebviewPanel, ResultWindow>();
  private history: Command[] = [];
  private state = {type: 'state', phase: 'off', label: '', session: '', keepConsole: false};
  private prompt?: {panel: vscode.WebviewPanel; id: number};
  private active?: Callback;
  // The execution R is evaluating, which any Console of the session may interrupt.
  private running?: {id: number; interrupting: boolean};
  interrupter?: (id: number) => Promise<void>;

  setRunning(id: number) {
    this.running = {id, interrupting: false};
  }
  private shinyId?: number;
  private objects: Binding[] = [];
  private expansion?: {name: string; detail?: Detail; error?: string};
  private count = 0;
  private attached: string[] = [];
  // R's working directory, and R's home folder for the ~ shorthand. Stale while R cannot read the
  // folder, for example after it was removed: the bar keeps it marked and Copilot is not told it.
  private directory: {wd?: string; home?: string; stale?: boolean} = {};

  get workingDirectory() {
    return this.directory.stale ? undefined : this.directory.wd;
  }

  get workingDirectoryStale() {
    return this.directory.stale || undefined;
  }

  /** The folders the Console bar offers, spelled exactly as its setwd() call passes them. */
  directoryChoices(shareSource: boolean) {
    const doc = [...this.panels].find(
      ([panel, doc]) => panel.active && panel.visible && !doc.isClosed && this.belongs(doc)
    )?.[1];
    if (!doc) return;
    return {
      project: hostFolder(projectFolder(doc)),
      source: shareSource && !doc.isUntitled ? hostFolder(vscode.Uri.joinPath(doc.uri, '..')) : undefined
    };
  }

  /** `wd` is R's folder, an empty string when R could not read it, or absent when R did not say. */
  setDirectory(wd: unknown, home?: unknown) {
    const next = {...this.directory};
    if (typeof home === 'string') next.home = home;
    if (wd === '') next.stale = !!next.wd;
    else if (typeof wd === 'string') Object.assign(next, {wd, stale: false});
    if (next.wd === this.directory.wd && next.home === this.directory.home && !next.stale === !this.directory.stale)
      return;
    this.directory = next;
    this.broadcast({type: 'directory', ...this.directory});
  }

  /** The setwd() call for a Console bar choice. It runs visibly in the Console, like RStudio's. */
  async directoryCode(target: unknown, session: unknown, panel: vscode.WebviewPanel, doc: vscode.TextDocument) {
    const check = () => {
      if (session !== this.state.session || !this.connected(panel, doc))
        throw new Error('The R session changed. The working directory was not changed.');
      if (this.active?.request?.kind === 'debug')
        throw new Error('R is paused in the debugger. The working directory was not changed.');
      if (this.state.phase !== 'ready') throw new Error('R is busy. The working directory was not changed.');
    };
    check();
    let folder: vscode.Uri | undefined;
    if (target === 'project') folder = projectFolder(doc);
    else if (target === 'source') {
      if (doc.isUntitled) throw new Error('Save the script first. It has no folder yet.');
      folder = vscode.Uri.joinPath(doc.uri, '..');
    } else if (target === 'choose') {
      [folder] =
        (await vscode.window.showOpenDialog({
          canSelectFolders: true,
          canSelectFiles: false,
          defaultUri: this.directory.wd ? vscode.Uri.file(this.directory.wd) : projectFolder(doc),
          openLabel: 'Set Working Directory',
          title: 'Choose Working Directory'
        })) ?? [];
      if (!folder) return;
      check();
    } else throw new Error('Unknown working directory choice.');
    const fsPath = hostFolder(folder);
    if (fsPath === undefined) throw new Error('Choose a folder on the workspace host, where R runs.');
    // JSON escapes quotes, backslashes and control characters the same way an R string does.
    return `setwd(${JSON.stringify(fsPath)})`;
  }
  // One session history across source editors, the viewer and native tool approvals.
  private plots: Plot[] = [];
  private plotIndex = -1;
  private plotSizes = new Map<PlotView, PlotSize>();
  private paneRender?: {plot: Plot; size: PlotSize; image: Promise<Uint8Array>};
  private plotViews = new Map<'zoom' | 'preview', {plot: Plot; png: Uint8Array; size: PlotSize}>();
  private rendering = false;
  private renderAgain = false;
  // A render that failed for a reason other than busy is retried only for another plot or size.
  private failedRender?: {id: string; size: PlotSize};
  private previewPanel?: vscode.WebviewPanel;
  private zoom?: vscode.WebviewPanel;
  // Local buttons bind to the image. Model approvals also expire on intervening R code.
  private selectionRevision = 0;
  private revision = 0;

  get executionRevision() {
    return this.revision;
  }
  get waitingFor() {
    if (this.prompt) return 'console';
    if (!this.active?.sending) return this.active?.request?.kind;
  }
  get awaitingInput() {
    return !!this.waitingFor;
  }

  get debugStop() {
    const active = this.active;
    if (
      !active ||
      active.detached ||
      this.applying.has(active.panel) ||
      (active.sourceVersion !== undefined &&
        !vscode.workspace.getConfiguration('r4vs').get<string[]>('sharedSurfaces')?.includes('source')) ||
      active.sending ||
      active.request?.kind !== 'debug' ||
      !active.panel.active ||
      !active.panel.visible ||
      !this.connected(active.panel, active.doc)
    )
      return;
    const stop = [active.id, active.last, this.sourceRevision, active.doc.version].join('/');
    return {
      stop,
      output: active.request.segment!,
      scope: active.request.scope,
      sourceVersion: active.sourceVersion,
      sourceChanged: active.sourceVersion === undefined ? undefined : active.sourceVersion !== active.doc.version,
      send: (answer: string | number) => {
        if (this.debugStop?.stop !== stop) throw new Error('The debugger has moved.');
        return this.respond(active, answer, 'agent');
      }
    };
  }

  callback(target: ConsoleOwner, {id, running, prompt, kind, question, segment, scope}: Reply) {
    const sameOutput = this.active?.sending === 'frame' && segment === '';
    if (running) {
      if (this.active) {
        if (this.active.id !== id || this.active.sending !== 'interrupt') return false;
        // After the owner leaves, only a human can request another Stop.
        const detached = this.active.detached || !this.connected(target.panel, target.doc);
        this.active = {...target, id, last: this.active.last, detached};
      } else this.active = {...target, id, last: 0};
    } else {
      if (
        this.active?.id !== id ||
        prompt !== this.active.last + 1 ||
        !kind ||
        question === undefined ||
        (this.active.request && this.active.sending !== 'answer' && this.active.sending !== 'frame')
      )
        return false;
      if (this.active.sending === 'frame') {
        if (kind !== 'debug') return false;
        segment = (this.active.request?.segment ?? '') + (segment ?? '');
      }
      const request = {
        prompt,
        kind,
        question,
        ...(kind === 'debug' && {segment, scope: scope && {...scope, sourceVersion: target.sourceVersion}})
      };
      this.active = {...target, id, last: prompt, request, detached: this.active.detached};
    }
    this.notifyPanels(sameOutput);
    this.releaseCallback();
    return true;
  }

  endCallback(id: number) {
    if (this.active?.id !== id) return;
    this.active = undefined;
    this.notifyPanels();
  }

  private releaseCallback() {
    const active = this.active;
    if (!active || active.sending || active.detached || this.connected(active.panel, active.doc)) return;
    void this.respond(active).catch(error =>
      vscode.window.showErrorMessage('Could not interrupt the detached Console. ' + error.message)
    );
  }

  private async respond(active: Callback, answer?: string | number, origin: 'user' | 'agent' = 'user') {
    const target = {owner: active.owner, execution: active.id, prompt: active.request?.prompt};
    const command: ConsoleResponse =
      typeof answer === 'number'
        ? {...target, frame: answer}
        : answer === undefined
          ? {...target, interrupt: true}
          : {...target, answer};
    const sending: Callback = {
      ...active,
      sending: 'frame' in command ? 'frame' : 'answer' in command ? 'answer' : 'interrupt'
    };
    this.active = sending;
    this.notifyPanels();
    try {
      await this.control(command, origin);
    } catch (error) {
      if (this.active !== sending) {
        if (origin === 'agent' || (this.active?.id === active.id && this.connected(active.panel, active.doc)))
          throw error;
        return;
      }
      if (answer === undefined && !this.connected(active.panel, active.doc)) active.detached = true;
      this.active = active;
      this.notifyPanels();
      if (answer !== undefined) this.releaseCallback();
      throw error;
    }
    // A newer callback or terminal result can arrive in the same stdout read as the acknowledgement.
    if (this.active !== sending || sending.sending !== 'answer') return;
    this.active = {...active, request: undefined};
    this.notifyPanels();
    this.releaseCallback();
  }

  checkPrompt(sender: vscode.WebviewPanel | undefined, id: number | undefined) {
    if (this.prompt?.id !== id || (this.prompt && this.prompt.panel !== sender))
      throw new Error('Console prompt changed. Finish or cancel it in the original tab.');
  }

  invalidateApprovals() {
    for (const report of this.reports.values()) report.invalidate();
    this.feedbackRevision++;
    this.revision++;
    this.sourceRevision++;
    // A pending window fetch owns its generation until it completes.
    if (this.viewId !== undefined) this.generation++;
  }

  connected(panel: vscode.WebviewPanel, doc: vscode.TextDocument) {
    return this.panels.get(panel) === doc && this.belongs(doc);
  }

  disclosure(surface: 'console' | 'environment' | 'history') {
    if (surface === 'history')
      return `Share origin, Source use, start time, elapsed time, R process CPU, plot page counts and status for all ${this.history.length} commands in this session. Code and output stay local.`;
    if (surface === 'console')
      return `Share ${this.entries.length} recent Console entries including commands, output and errors.`;
    return `Share the count, expanded name and ${this.objects.length} object descriptions, including field names and function arguments. Sample values stay local.`;
  }

  // The executable the running session started, empty for the default R.
  rPath = '';
  // One search per session, a failed one included, unless the bar's menu looks again.
  private installs?: Promise<RInstall[]>;
  private listed: RInstall[] = [];

  /** Lists R on the workspace host, so the bar and Copilot offer the same installations. */
  findR() {
    this.installs = findR(this.root, this.rPath).then(found => (this.listed = found));
    return this.installs;
  }

  /** What a confirmed restart may do, or a refusal when the session or Environment the user saw changed. */
  restartTarget(
    message: {session?: unknown; count?: unknown; path?: unknown},
    panel?: vscode.WebviewPanel,
    doc?: vscode.TextDocument
  ) {
    if (!this.state.session || message.session !== this.state.session || (panel && doc && !this.connected(panel, doc)))
      throw new Error('The R session changed. R was not restarted.');
    if (message.count !== undefined && message.count !== this.count)
      throw new Error('The Environment changed. R was not restarted. Check the count and confirm again.');
    if (message.path === undefined) return {};
    const install = this.listed.find(install => install.path === message.path);
    if (!install) throw new Error('That R installation is no longer listed. R was not restarted.');
    // Choosing the default R clears r4vs.rPath, so R4VS follows PATH and the registry again.
    return {rPath: install.default ? null : install.path, version: install.version || 'at ' + install.path};
  }

  get objectCount() {
    return this.count;
  }

  rInstalls() {
    return this.installs ?? this.findR();
  }

  /** The rm() call the user confirmed, or a refusal when the Environment they saw is no longer current. */
  clearCode(message: Record<string, unknown>, panel: vscode.WebviewPanel, doc: vscode.TextDocument) {
    const hidden = message.hidden === true;
    const count = this.objects.filter(o => hidden || !o.name.startsWith('.')).length;
    if (
      this.state.phase !== 'ready' ||
      message.session !== this.state.session ||
      !this.connected(panel, doc) ||
      (message.command ?? undefined) !== this.history.at(-1)?.id ||
      this.count !== this.objects.length ||
      message.count !== count
    )
      throw new Error('Environment changed. Nothing was removed. Review it and clear again.');
    return hidden ? 'rm(list = ls(all.names = TRUE))' : 'rm(list = ls())';
  }

  checkObject(name: string) {
    const index = this.objects.findIndex(item => item.name === name);
    if (index < 0) throw new Error('Object unavailable in this Environment window.');
    const item = this.objects[index];
    if (!item || !(item.length != null || ['data.frame', 'list', 'lm', 'glm', 'summary.lm'].includes(item.kind)))
      throw new Error('No safe preview for this binding.');
  }

  private showObject(expansion?: Workbench['expansion']) {
    this.expansion = expansion;
    this.broadcast({type: 'detail', ...expansion});
  }

  async expand(name: string, read: () => Promise<Result>, origin: 'user' | 'agent') {
    const target = {name};
    const revision = ++this.revision;
    this.showObject(target);
    try {
      const {detail} = await read();
      if (this.expansion !== target || revision !== this.revision || !detail)
        throw new Error('Object changed. Inspect it again.');
      // Keep the approved response local to the tool. Only render the visible preview.
      const preview =
        origin === 'user'
          ? detail
          : {
              total: detail.total,
              fields: detail.fields.slice(0, 24).map(field => ({
                ...field,
                preview: field.preview.length > 160 ? field.preview.slice(0, 160) + '…' : field.preview
              }))
            };
      this.showObject({name, detail: preview});
      return {name, ...detail};
    } catch (error) {
      if (this.expansion === target)
        this.showObject({name, error: error instanceof Error ? error.message : String(error)});
      if (origin === 'agent') throw error;
      return undefined;
    }
  }

  binding(name: string) {
    const object = this.objects.find(item => item.name === name);
    if (!object && this.count > this.objects.length)
      throw new Error('The Environment list is incomplete. Cannot verify this object name.');
    return object;
  }

  get plotId() {
    return this.plots[this.plotIndex] && this.revision;
  }

  get plotPane() {
    return this.plotSizes.get('pane');
  }

  private paneImage(plot: Plot) {
    const pane = this.plotPane;
    return !pane || sameSize(plot.size, pane) ? plot.png : undefined;
  }

  private plotMessage() {
    const plot = this.plots[this.plotIndex];
    const png = plot && this.paneImage(plot);
    return {
      type: 'plot',
      page: this.plotIndex + 1,
      total: this.plots.length,
      id: plot && this.selectionRevision,
      png,
      shared: Boolean(png && plot?.shared)
    };
  }

  // Until R redraws, a view keeps its last image marked stale. keep avoids resending its bytes.
  private viewMessage(view: 'zoom' | 'preview', keep = false) {
    const shown = this.plotViews.get(view);
    const plot = this.plots[this.plotIndex];
    return {
      type: 'plot',
      view,
      id: plot && this.selectionRevision,
      png: plot && !keep ? shown?.png : undefined,
      keep: Boolean(plot && keep && shown),
      stale: !shown || shown.plot !== plot || !sameSize(shown.size, this.plotSizes.get(view)!)
    };
  }

  private selectPlot(index: number) {
    this.plotIndex = Math.min(index, this.plots.length - 1);
    this.selectionRevision = ++this.revision;
    this.broadcast(this.plotMessage());
    this.showViews(true);
    this.renderPlots();
  }

  private showViews(keep = false) {
    if (this.zoom) void this.zoom.webview.postMessage(this.viewMessage('zoom', keep));
    if (this.plotSizes.has('preview')) void this.previewPanel?.webview.postMessage(this.viewMessage('preview', keep));
  }

  private async replay(plot: Plot, size: PlotSize, doc: vscode.TextDocument, pane: boolean) {
    const {image, render, error} = await this.run({render: {plot: plot.id, ...size, pane}}, doc, this.state.session);
    if (error || !image || !sameSize(render, size)) throw new Error(error ?? 'R returned no matching plot image.');
    return image;
  }

  // R replays the selected plot for each view whose size changed. One render runs at a
  // time and the latest requested size wins. A busy session keeps the last image.
  private renderPlots() {
    if (!this.plotSizes.size) return;
    if (this.rendering) {
      this.renderAgain = true;
      return;
    }
    const doc = [...this.panels.values()].find(this.belongs);
    if (!doc) return;
    this.rendering = true;
    void (async () => {
      try {
        do {
          this.renderAgain = false;
          for (const [view, size] of this.plotSizes) {
            const plot = this.plots[this.plotIndex];
            if (!plot) return;
            if (view === 'pane') {
              if (this.paneImage(plot)) continue;
            } else {
              const shown = this.plotViews.get(view);
              if (shown?.plot === plot && sameSize(shown.size, size)) continue;
            }
            if (this.failedRender?.id === plot.id && this.failedRender.size === size) continue;
            const current = () => plot === this.plots[this.plotIndex] && this.plotSizes.get(view) === size;
            const pending = this.replay(plot, size, doc, view === 'pane');
            if (view === 'pane') this.paneRender = {plot, size, image: pending};
            let image;
            try {
              image = await pending;
            } catch (error) {
              if (!current()) continue;
              if (!/busy/i.test(String(error))) this.failedRender = {id: plot.id, size};
              throw error;
            } finally {
              if (view === 'pane') this.paneRender = undefined;
            }
            if (!current()) continue;
            this.failedRender = undefined;
            if (view === 'pane') {
              plot.png = image;
              plot.size = size;
              plot.shared = false;
              this.broadcast(this.plotMessage());
            } else {
              this.plotViews.set(view, {plot, png: image, size});
              this.showViews();
            }
          }
        } while (this.renderAgain);
      } catch (error) {
        // Execution has priority. The finished run renders again at the latest size.
        const text = error instanceof Error ? error.message : String(error);
        if (!/busy/i.test(text)) this.broadcast({type: 'plotStatus', text});
        else if (!this.plotMessage().png)
          this.broadcast({type: 'plotStatus', text: 'Waiting for R to finish before drawing this page…'});
      } finally {
        this.rendering = false;
      }
    })();
  }

  private resizePlot(view: PlotView, size: PlotSize | undefined) {
    const plot = this.plots[this.plotIndex];
    const waiting = view === 'pane' && plot && !this.paneImage(plot);
    if (size) {
      const checked = checkPlotSize(size);
      // Repeated layout notifications preserve the target. Leaving and returning expires it.
      if (!sameSize(this.plotSizes.get(view), checked)) this.plotSizes.set(view, checked);
    } else {
      this.plotSizes.delete(view);
      if (view !== 'pane') this.plotViews.delete(view);
    }
    // Returning to the original theme can make a withheld PNG usable without another replay.
    if (waiting && this.paneImage(plot)) this.broadcast(this.plotMessage());
    if (view !== 'pane') this.showViews(true);
    this.renderPlots();
  }

  // Like RStudio's Zoom: a separate window that redraws the selected plot at its own size.
  private async openZoom() {
    if (this.zoom) return this.zoom.reveal();
    const panel = this.viewPanel('r4vs.plotZoom', 'Plot Zoom');
    this.zoom = panel;
    panel.onDidDispose(() => {
      this.zoom = undefined;
      this.resizePlot('zoom', undefined);
    });
    panel.webview.onDidReceiveMessage(message => {
      if (message?.type === 'ready') return void panel.webview.postMessage(this.viewMessage('zoom'));
      if (message?.type === 'plotSize' && message.view === 'zoom') this.resizePlot('zoom', message);
    });
    panel.webview.html = this.page(panel.webview, 'zoom');
    await this.ownWindow(panel);
  }

  private viewPanel(type: string, title: string) {
    const panel = vscode.window.createWebviewPanel(type, title, vscode.ViewColumn.Active, {
      enableScripts: true,
      localResourceRoots: ['out', 'resources'].map(dir => vscode.Uri.joinPath(this.root, dir))
    });
    panel.iconPath = vscode.Uri.joinPath(this.root, 'resources', 'icon.png');
    return panel;
  }

  // The move command takes the active editor. Wait until that is this panel.
  private async ownWindow(panel: vscode.WebviewPanel) {
    let closed = false;
    if (!panel.active)
      await new Promise<void>(resolve => {
        const done = () => {
          watch.dispose();
          end.dispose();
          resolve();
        };
        const watch = panel.onDidChangeViewState(() => panel.active && done());
        const end = panel.onDidDispose(() => {
          closed = true;
          done();
        });
      });
    if (!closed) await vscode.commands.executeCommand('workbench.action.moveEditorToNewWindow');
  }

  // Like RStudio's Show in New Window: a chunk's whole result, which follows new runs of the chunk.
  private async openResult(doc: vscode.TextDocument, id: number) {
    const uri = doc.uri.toString();
    const result = this.kept.get(uri)?.results.get(id);
    if (!result) throw new Error('This result is no longer available. Run the chunk again.');
    for (const [panel, shown] of this.resultWindows) if (shown.result.id === id) return panel.reveal();
    const panel = this.viewPanel('r4vs.chunkOutput', 'Chunk Output · ' + path.basename(doc.uri.path));
    const shown: ResultWindow = {uri, result};
    this.resultWindows.set(panel, shown);
    panel.onDidDispose(() => this.resultWindows.delete(panel));
    panel.webview.onDidReceiveMessage(message => {
      if (message?.type === 'ready') this.showResult(panel, shown);
      if (message?.type === 'chunkPlot')
        void this.drawChunkPlot(doc, message).then(
          // The window may close while R draws.
          reply => this.resultWindows.has(panel) && panel.webview.postMessage(reply)
        );
    });
    this.followRuns(uri);
    panel.webview.html = this.page(panel.webview, 'output');
    await this.ownWindow(panel);
  }

  private showResult(panel: vscode.WebviewPanel, {result: {session, ...result}}: ResultWindow) {
    const ended = !session || session !== this.state.session;
    void panel.webview.postMessage({type: 'popout', result: {...result, ended}, session});
  }

  private async drawChunkPlot(
    doc: vscode.TextDocument,
    message: Parameters<typeof checkPlotSize>[0] & {id: number; plot: unknown; session: string}
  ) {
    const {id, plot} = message;
    try {
      if (typeof plot !== 'string') throw new Error('Invalid chunk plot.');
      const size = checkPlotSize(message);
      const {image, error} = await this.run({render: {plot, ...size, pane: false}}, doc, message.session);
      if (error || !image) throw new Error(error ?? 'R returned no plot image.');
      return {type: 'chunkPlot', id, plot, png: image, colors: size.colors};
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      return {type: 'chunkPlot', id, plot, error: text, busy: /busy/i.test(text)};
    }
  }

  // The same export runs for the dialog and for the approved Copilot tool.
  async exportPlot(
    target: Plot,
    format: PlotFormat,
    size: PlotSize,
    file: vscode.Uri,
    origin: 'user' | 'agent',
    run: (command: Query) => Promise<Result>
  ) {
    if (!(format in plotFormats)) throw new Error('Unsupported image format.');
    const {exported, error} = await run({export: {plot: target.id, format, ...checkPlotSize(size), path: file.fsPath}});
    if (error || !exported) throw new Error(error ?? 'R did not export the plot.');
    const written = await vscode.workspace.fs.stat(file);
    if (written.size !== exported.bytes || !written.size)
      throw new Error('The exported file is missing or incomplete.');
    const name = path.basename(file.fsPath);
    // An open tab of this file shows the new contents.
    const shown = this.fileView(file);
    if (shown) this.reloadFile(shown);
    const by = origin === 'agent' ? 'Copilot saved' : 'Saved';
    const dpi = Math.round(size.scale * 96);
    this.broadcast({
      type: 'plotStatus',
      text: `${by} ${name} · ${size.width} × ${size.height} ${plotFormats[format]} · ${dpi} dpi`
    });
    return {path: file.fsPath, bytes: written.size, format, width: size.width, height: size.height, dpi, origin};
  }

  private fileViews = new Map<vscode.WebviewPanel, FileView>();

  private fileView(uri: vscode.Uri) {
    return [...this.fileViews].find(([, view]) => view.uri.toString() === uri.toString())?.[0];
  }

  /** Show a file like a script: its own tab, with the file in the Source pane and the workbench around it. */
  showFile(uri: vscode.Uri, doc = [...this.panels.values()].find(this.belongs)) {
    if (!(path.extname(uri.path).toLowerCase() in fileTypes))
      throw new Error('R4VS shows PNG, JPEG, SVG, PDF and TIFF files.');
    const open = this.fileView(uri);
    // An export into an open file has already reloaded its tab.
    if (open) return open.reveal(open.viewColumn);
    if (!doc || !this.belongs(doc)) throw new Error('Open an R script of this project to show files beside it.');
    const source = [...this.panels].find(([panel, owner]) => owner === doc && panel.visible);
    const panel = vscode.window.createWebviewPanel(
      'r4vs.file',
      path.basename(uri.path),
      source?.[0].viewColumn ?? vscode.ViewColumn.Active,
      {retainContextWhenHidden: true}
    );
    panel.iconPath = new vscode.ThemeIcon(uri.path.toLowerCase().endsWith('.pdf') ? 'file-pdf' : 'file-media');
    this.fileViews.set(panel, {uri, generation: 0, loading: true});
    this.connect(doc, panel, 'file');
  }

  // The page asks for the image at its own pixel ratio once it shows the loading state.
  private reloadFile(panel: vscode.WebviewPanel) {
    const view = this.fileViews.get(panel);
    if (!view) return;
    view.loading = true;
    void panel.webview.postMessage(this.fileMessage(panel));
  }

  private fileMessage(panel: vscode.WebviewPanel) {
    const {uri, loading, bytes, image, mime, width, height, error} = this.fileViews.get(panel)!;
    const format = path.extname(uri.path).slice(1).toUpperCase();
    return {
      type: 'file',
      name: path.basename(uri.path),
      folder: folderLabel(vscode.Uri.joinPath(uri, '..')),
      detail: [format, bytes === undefined ? '' : fileSize(bytes)].filter(Boolean).join(' · '),
      loading,
      // The page keeps the last image while this one loads.
      image: loading ? undefined : image,
      mime,
      width,
      height,
      error
    };
  }

  private loadFile(panel: vscode.WebviewPanel, scale: unknown) {
    const view = this.fileViews.get(panel);
    if (!view) return;
    const generation = ++view.generation;
    view.child?.kill();
    const done = (fields: Partial<FileView>) => {
      if (view.generation !== generation) return;
      Object.assign(view, {loading: false, child: undefined, error: undefined}, fields);
      void panel.webview.postMessage(this.fileMessage(panel));
    };
    const read = async () => {
      if (typeof scale !== 'number' || !(scale >= 0.25 && scale <= 8)) throw new Error('Invalid scale.');
      const {size} = await vscode.workspace.fs.stat(view.uri);
      const mime = fileTypes[path.extname(view.uri.path).toLowerCase()];
      if (mime) {
        const image = bytesView(await vscode.workspace.fs.readFile(view.uri));
        return {bytes: size, image, mime, width: undefined, height: undefined};
      }
      if (view.uri.scheme !== 'file')
        throw new Error('R4VS draws PDF and TIFF files from a folder on the workspace host only.');
      const drawn = await drawFile(this.root, view.uri.fsPath, scale, child => (view.child = child));
      return {bytes: size, mime: 'image/png', ...drawn};
    };
    read().then(done, error => done({error: error instanceof Error ? error.message : String(error)}));
  }

  currentPlot(id?: number) {
    const plot = this.plots[this.plotIndex];
    if (!plot || (id !== undefined && id !== this.selectionRevision))
      throw new Error('The plot has changed. Select it again.');
    return plot;
  }

  plotTarget(move?: 'previous' | 'next') {
    const index = this.plotIndex + (move === 'previous' ? -1 : move === 'next' ? 1 : 0);
    const plot = this.plots[index];
    if (!plot) throw new Error('No such plot. Refresh session status.');
    const settings = vscode.workspace.getConfiguration('r4vs');
    const available =
      settings.get<string[]>('sharedSurfaces')?.includes('console') && this.entries.includes(plot.command);
    return {index, page: index + 1, total: this.plots.length, code: available ? plot.command.text : undefined};
  }

  async inspectPlot(move: 'previous' | 'next' | undefined, includeCode: boolean, recheck: () => void) {
    const {index, page, total, code: shared} = this.plotTarget(move);
    if (includeCode && !shared)
      throw new Error('Drawing command unavailable or no longer shared. Request only the image.');
    const plot = this.plots[index]!;
    const revision = this.plotId;
    // Draw before selecting, so the pane reuses this image instead of drawing it again.
    let bytes = this.paneImage(plot);
    const pane = this.plotSizes.get('pane');
    const size = pane ?? plot.size ?? this.plots.findLast(p => p.size)?.size;
    if (!bytes) {
      const doc = [...this.panels.values()].find(this.belongs);
      if (!size || !doc) throw new Error('Open Plots to draw this page.');
      const pending = this.paneRender;
      bytes = await (pending?.plot === plot && pending.size === pane
        ? pending.image
        : this.replay(plot, size, doc, false));
      if (this.plotSizes.get('pane') !== pane) throw new Error('Plot size or theme changed. Nothing was shared.');
    }
    if (this.plotId !== revision || this.plots[index] !== plot)
      throw new Error('The plot has changed. Nothing was shared.');
    // Drawing can take long enough for the session, approval or sharing to change.
    recheck();
    // Console sharing or the Console history may also have changed while drawing.
    const {code} = this.plotTarget(move);
    if (includeCode && !code) throw new Error('Drawing command no longer shared. Nothing was shared.');
    const changed = plot.png !== bytes;
    plot.png = bytes;
    plot.size = size;
    plot.shared = true;
    if (move) this.selectPlot(index);
    else if (changed) this.broadcast(this.plotMessage());
    else this.broadcast({type: 'shared', id: this.selectionRevision});
    const image = vscode.LanguageModelDataPart.image(bytes, 'image/png');
    return new vscode.LanguageModelToolResult([
      new vscode.LanguageModelTextPart(
        JSON.stringify({
          plot: this.plotId,
          page,
          total,
          revision: this.revision,
          command: includeCode ? code : undefined,
          note: plot.size?.colors
            ? "Shown in the editor theme: black and white follow the theme, other colours are the plot's own. Saved files keep the plot's colours."
            : undefined
        })
      ),
      image
    ]);
  }

  // Save Plot as Image. The webview names the file. The folder is the one the user chose with
  // Browse, or the project. R writes the file on the workspace host.
  private async savePlot(
    message: {id: number; format: PlotFormat; width: number; height: number; dpi: number; name: unknown; open: unknown},
    doc: vscode.TextDocument
  ) {
    const current = this.currentPlot(message.id);
    const {format, name} = message;
    if (!(format in plotFormats)) throw new Error('Unsupported image format.');
    const size = checkPlotResolution(message.width, message.height, message.dpi);
    if (typeof name !== 'string') throw new Error('Enter a file name.');
    checkPlotFile([name], format);
    const folder = this.plotFolder(doc);
    const file = vscode.Uri.joinPath(folder, name);
    const exists = await vscode.workspace.fs.stat(file).then(
      () => true,
      () => false
    );
    if (exists) {
      const answer = await vscode.window.showWarningMessage(
        `Replace ${name}?`,
        {modal: true, detail: `${name} already exists in ${folderLabel(folder)}.`},
        'Replace'
      );
      if (answer !== 'Replace') return {cancelled: true};
    }
    if (this.selectionRevision !== message.id || this.plots[this.plotIndex] !== current)
      throw new Error('Plot changed. Nothing was exported.');
    await this.exportPlot(current, format, size, file, 'user', command => this.run(command, doc, this.state.session));
    if (message.open === true)
      try {
        this.showFile(file, doc);
      } catch (error) {
        // The file is saved, so the dialog closes and the status says why no tab opened.
        const reason = error instanceof Error ? error.message : String(error);
        this.broadcast({type: 'plotStatus', text: `Saved ${name}, but it could not be opened. ${reason}`});
      }
    return {};
  }

  // The folder chosen with Browse, for each project. Another project starts in its own folder.
  private chosenFolders = new Map<string, vscode.Uri>();
  private plotFolder(doc: vscode.TextDocument) {
    const project = projectFolder(doc);
    return this.chosenFolders.get(project.toString()) ?? project;
  }

  plotRemoval(scope: 'selected' | 'history') {
    const {label, session} = this.state;
    const count = this.plots.length;
    const target = scope === 'history' ? `all ${count} ${count === 1 ? 'plot' : 'plots'}` : 'one plot';
    return {
      title: scope === 'history' ? 'Clear plot history?' : `Remove plot ${this.plotIndex + 1} of ${count}?`,
      detail: `${label} · ${session}\nRemove ${target} from memory. This cannot be undone. Saved files stay unchanged. No image or code is shared.`
    };
  }

  async removePlots(
    scope: 'selected' | 'history',
    revision: number,
    origin: 'user' | 'agent',
    run: (command: Query) => Promise<Result>
  ) {
    if (!revision || revision !== this.plotId) throw new Error('The plot has changed. Select it again.');
    const plot = this.currentPlot();
    const history = this.plots;
    const all = scope === 'history';
    const count = history.length;
    const target = all ? `${count} ${count === 1 ? 'plot' : 'plots'}` : `plot ${this.plotIndex + 1}`;
    this.broadcast({type: 'plotStatus', text: `Removing ${target}…`});
    try {
      const {error} = await run({forget: all ? {plots: history.map(page => page.id)} : {plot: plot.id}});
      if (error) throw new Error(error);
    } catch (error) {
      if (this.plots.includes(plot)) {
        const reason = error instanceof Error ? error.message : String(error);
        this.broadcast({type: 'plotStatus', text: `Could not confirm removal of ${target}. ${reason}`});
        this.renderPlots();
      }
      throw error;
    }
    // A new session can reuse the same R plot ID. Only remove the original object.
    const index = this.plots.indexOf(plot);
    if (history !== this.plots || index < 0)
      throw new Error('Plot history changed during removal. Refresh session status.');
    const start = all ? 0 : index;
    const removed = all ? count : 1;
    history.splice(start, removed);
    for (const [view, shown] of this.plotViews) {
      if (!history.includes(shown.plot)) this.plotViews.delete(view);
    }
    this.selectPlot(Math.max(0, this.plotIndex >= start + removed ? this.plotIndex - removed : this.plotIndex));
    const by = origin === 'agent' ? 'Copilot removed' : 'Removed';
    this.broadcast({type: 'plotStatus', text: `${by} ${target}.`});
  }

  private async plotAction(message: {action: string; id: number}, panel: vscode.WebviewPanel) {
    if (!Number.isSafeInteger(message.id)) throw new Error('Missing plot selection.');
    this.currentPlot(message.id);
    const {action} = message;
    if (action === 'zoom') return this.openZoom();
    if (action === 'clear') {
      const revision = this.revision;
      const {session} = this.state;
      const {title, detail} = this.plotRemoval('selected');
      const answer = await vscode.window.showWarningMessage(title, {modal: true, detail}, 'Remove');
      if (answer !== 'Remove') return;
      const doc = this.panels.get(panel);
      if (!doc || !panel.active || session !== this.state.session)
        throw new Error('The original plot or editor is no longer active.');
      await this.removePlots('selected', revision, 'user', command => this.run(command, doc, session, panel));
    } else if (action === 'prev' || action === 'next') {
      this.selectPlot(this.plotTarget(action === 'prev' ? 'previous' : 'next').index);
    }
  }
  private layoutStarted = false;
  private autoStart = true;
  private viewer?: vscode.WebviewPanel;
  private window?: Table;
  private refresh?: 'loading' | 'failed' | {table: Table; selection: Selection};
  private selection: Selection = {search: '', down: false, filters: []};
  private generation = 0;

  get viewId() {
    return this.viewer && this.panels.has(this.viewer) && this.window && (!this.refresh || this.refresh === 'failed')
      ? this.generation
      : undefined;
  }

  get viewerActive() {
    const doc = this.viewer?.active && this.panels.get(this.viewer);
    return !!doc && this.belongs(doc);
  }

  inspect(surface: string) {
    switch (surface) {
      case 'history':
        return {
          commands: this.history
            .map(({id, origin, fromSource, started, durationMs, cpuMs, plotPages, status}) => ({
              id,
              origin,
              fromSource,
              started,
              durationMs,
              cpuMs,
              plotPages,
              status
            }))
            .reverse()
        };
      case 'console':
        return {
          entries: this.entries.map(entry =>
            entry.type === 'command'
              ? {type: entry.type, id: entry.id, origin: entry.origin, text: entry.text}
              : {type: entry.type, text: entry.text}
          )
        };
      case 'environment': {
        // Local vector samples need a separate, named detail approval.
        const objects = this.objects.map(({name, kind, rows, cols, length, preview}) => ({
          name,
          kind,
          rows,
          cols,
          length,
          preview
        }));
        const expanded = objects.find(item => item.name === this.expansion?.name)?.name;
        return {count: this.count, objects, expanded};
      }
      case 'data': {
        if (!this.window || this.viewId === undefined)
          throw new Error('No confirmed table window. Refresh session status.');
        const {title, total, rows, cols, row, col, names, columns} = this.window;
        return {
          title,
          total,
          rows,
          cols,
          row,
          col,
          stale: this.refresh === 'failed',
          ...this.selection,
          summary: this.window.facet,
          names,
          columns: columns.map(({name, kind, cells}) => ({name, kind, cells}))
        };
      }
      default:
        throw new Error('Unknown workbench surface.');
    }
  }

  fullTableRequest(): Window {
    if (this.viewId === undefined || this.refresh) throw new Error('Refresh the table before sharing all rows.');
    return {...this.selection, row: 0, col: 0, full: true};
  }

  private async refreshTable(panel: vscode.WebviewPanel, doc: vscode.TextDocument, request: Window) {
    const generation = ++this.generation;
    this.refresh = 'loading';
    try {
      const {row, col} = request;
      if (![row, col].every(n => Number.isInteger(n) && n >= 0 && n < 2 ** 31))
        throw new Error('Invalid table window.');
      const selection = tableSelection(request);
      const {table} = await this.run({table: {row, col, ...selection}}, doc, this.state.session, panel);
      if (this.viewer !== panel || generation !== this.generation) return;
      if (!table) throw new Error('No table result.');
      // Wasm skips intermediate windows if the filter changed during the query.
      this.refresh = {table, selection};
      if (!(await panel.webview.postMessage({type: 'table', table, generation})))
        throw new Error('Data Viewer unavailable. Reopen the table.');
    } catch (error) {
      if (this.viewer !== panel || generation !== this.generation) return;
      this.refresh = 'failed';
      throw error;
    }
  }

  private displayed(panel: vscode.WebviewPanel, generation: number) {
    if (this.viewer !== panel || generation !== this.generation || typeof this.refresh !== 'object') return;
    this.window = this.refresh.table;
    this.selection = this.refresh.selection;
    this.refresh = undefined;
  }

  applySelection(table: Table, selection: Selection) {
    const panel = this.viewer;
    if (!panel) throw new Error('Data Viewer closed.');
    this.generation++;
    this.refresh = undefined;
    this.selection = selection;
    this.window = table;
    panel.reveal(panel.viewColumn);
    void panel.webview.postMessage({type: 'table', table, ...selection});
  }

  private showTable(table: Table, doc: vscode.TextDocument) {
    this.generation++;
    this.refresh = undefined;
    this.window = table;
    this.selection = {search: '', down: false, filters: []};
    const title = 'View: ' + table.title;
    if (this.viewer) {
      this.viewer.title = title;
      this.viewer.reveal(this.viewer.viewColumn);
      if (this.panels.has(this.viewer)) void this.viewer.webview.postMessage({type: 'table', table});
      return;
    }
    const source = [...this.panels].find(([panel, file]) => file === doc && panel.visible);
    const panel = vscode.window.createWebviewPanel(
      'r4vs.data',
      title,
      source?.[0].viewColumn ?? vscode.ViewColumn.Active,
      {retainContextWhenHidden: true}
    );
    this.viewer = panel;
    panel.iconPath = new vscode.ThemeIcon('table');
    this.connect(doc, panel, 'data');
  }

  constructor(
    private readonly root: vscode.Uri,
    private readonly belongs: (doc: vscode.TextDocument) => boolean,
    private readonly start: (doc: vscode.TextDocument) => Promise<void>,
    private readonly run: (
      command: string | Query | ConsoleInput,
      doc: vscode.TextDocument,
      session: string,
      sender?: vscode.WebviewPanel
    ) => Promise<Result & {image?: Uint8Array}>,
    private readonly stopApp: () => Promise<void>,
    private readonly control: (command: ConsoleResponse, origin: 'user' | 'agent') => Promise<void>,
    private readonly build: Build,
    // Ends the session and starts R again. rPath selects another R, null the default one.
    private readonly restart?: (rPath?: string | null) => Promise<void>
  ) {}

  buildChanged(message: object) {
    this.broadcast(message);
  }

  shinyChanged(id?: number) {
    this.shinyId = id;
    this.broadcast({type: 'shiny', id});
  }

  resolveCustomTextEditor(doc: vscode.TextDocument, panel: vscode.WebviewPanel) {
    this.connect(doc, panel, 'source');
    if (this.layoutStarted) return;
    this.layoutStarted = true;
    void this.layout(panel).catch(error => vscode.window.showWarningMessage('R4VS layout: ' + error.message));
  }

  private async layout(panel: vscode.WebviewPanel) {
    const commands = await vscode.commands.getCommands(true);
    if (!commands.includes('vscode.moveViews'))
      throw new Error('Use View: Move View to place Chat in the primary side bar.');
    await vscode.commands.executeCommand('workbench.action.moveSideBarLeft');
    await vscode.commands.executeCommand('vscode.moveViews', {
      viewIds: ['workbench.panel.chat.view.copilot'],
      destinationId: 'workbench.view.extension.r4vs-chat'
    });
    await vscode.commands.executeCommand('workbench.action.closeAuxiliaryBar');
    if (panel.visible) await vscode.commands.executeCommand('workbench.action.focusActiveEditorGroup');
  }

  private connect(doc: vscode.TextDocument, panel: vscode.WebviewPanel, kind: 'source' | 'data' | 'file') {
    // Data and file tabs show the workbench around another view and never edit the script.
    const viewer = kind !== 'source';
    // The host assigns the identity. Never accept an owner supplied by the webview.
    const owner = ++this.nextOwner;
    const name = viewer ? 'script' : (documentKind(doc.uri.path) ?? 'script');
    if (name === 'markdown' || name === 'sweave') this.chunked.add(panel);
    const report =
      name !== 'script' ? new DocumentPreview(doc, this.root, panel, () => this.connected(panel, doc)) : undefined;
    if (report) this.reports.set(panel, report);
    const releasePrompt = () => {
      if (this.active?.panel === panel) this.releaseCallback();
      if (this.prompt?.panel !== panel) return;
      void this.run({owner, cancel: this.prompt.id}, doc, this.state.session, panel).catch(error =>
        vscode.window.showErrorMessage('Could not release the Console prompt. ' + error.message)
      );
    };
    if (panel.active) void vscode.commands.executeCommand('workbench.action.closePanel');
    panel.onDidChangeViewState(() => {
      report?.invalidate();
      if (!viewer) this.feedbackRevision++;
      if (!viewer) this.sourceRevision++;
    });
    const web = panel.webview;
    const root = vscode.workspace.getWorkspaceFolder(doc.uri)?.uri ?? vscode.Uri.joinPath(doc.uri, '..');
    web.options = {
      enableScripts: true,
      localResourceRoots: ['out', 'resources', 'node_modules/@xterm'].map(dir => vscode.Uri.joinPath(this.root, dir))
    };
    const send = (message: object) => void web.postMessage(message);
    const terminal = new EmbeddedTerminal(web, this.root, root);
    const shortcuts = (opening = false) => {
      const value = vscode.workspace.getConfiguration('r4vs').get<unknown>('rstudioBindings');
      if (
        !value ||
        typeof value !== 'object' ||
        Array.isArray(value) ||
        Object.values(value).some(keys => typeof keys !== 'string')
      ) {
        this.reportShortcutError('Use an object with a shortcut string for each command.');
        return;
      }
      this.shortcutError = undefined;
      const bindings = Object.entries(value);
      if (!opening || bindings.length) send({type: 'shortcuts', bindings});
    };
    const sync = () =>
      send({
        type: 'document',
        text: doc.getText(),
        version: doc.version,
        crlf: doc.eol === vscode.EndOfLine.CRLF,
        kind: name
      });
    const preferences = () => {
      const settings = vscode.workspace.getConfiguration('r4vs');
      send({
        type: 'preferences',
        keys: settings.get('rstudioKeys'),
        nativePipe: settings.get('nativePipe'),
        sharing: !!settings.get('agentTools') && !!settings.get<string[]>('sharedSurfaces')?.includes('plot')
      });
    };
    // VS Code gives a webview the editor's font but none of these.
    const typography = () => {
      const editor = vscode.workspace.getConfiguration('editor', doc);
      const shell = vscode.workspace.getConfiguration('terminal.integrated');
      // Reports wrap like in RStudio until the user chooses otherwise.
      const {
        key: _,
        defaultValue: __,
        defaultLanguageValue: ___,
        languageIds: ____,
        ...set
      } = editor.inspect('wordWrap') ?? {key: ''};
      const chosen = Object.values(set).some(value => value !== undefined);
      send({
        type: 'typography',
        ...pick(editor, [
          'lineHeight',
          'letterSpacing',
          'tabSize',
          'lineNumbers',
          'cursorStyle',
          'cursorBlinking',
          'cursorWidth',
          'wordWrapColumn'
        ]),
        wordWrap: chosen || !report ? editor.get('wordWrap') : 'on',
        terminal: pick(shell, [
          'fontFamily',
          'fontSize',
          'fontWeight',
          'fontWeightBold',
          'lineHeight',
          'letterSpacing',
          'cursorStyle',
          'cursorStyleInactive',
          'cursorBlinking',
          'cursorWidth',
          'scrollback',
          'minimumContrastRatio',
          'drawBoldTextInBrightColors'
        ])
      });
    };
    const fixes = new Map<number, NonNullable<Feedback['fix']>>();
    let syntaxErrors = 0;
    const clearFeedback = () => {
      if (viewer) return;
      this.feedback.delete(panel);
      fixes.clear();
      syntaxErrors = 0;
      this.diagnostics.delete(doc.uri);
    };
    const changes = viewer
      ? undefined
      : vscode.workspace.onDidChangeTextDocument(event => {
          if (event.document !== doc || !event.contentChanges.length) return;
          report?.changed();
          clearFeedback();
          this.selectSource(panel);
          if (!this.applying.has(panel)) sync();
        });
    const config = vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rstudioBindings')) shortcuts();
      if (event.affectsConfiguration('r4vs')) preferences();
      // Choosing the default word wrap changes no value, but it is a choice.
      if (['editor.wordWrap', 'terminal.integrated'].some(key => event.affectsConfiguration(key))) typography();
      else if (event.affectsConfiguration('editor', doc)) typography();
    });
    const restore = () => {
      send(this.panelState(panel));
      send({type: 'shiny', id: this.shinyId});
      // Commands still in the transcript arrive with their output below.
      const first = this.entries.find(entry => entry.type === 'command');
      const older = first ? this.history.slice(0, this.history.indexOf(first)) : this.history;
      if (older.length) send({type: 'history', commands: older});
      for (const entry of this.entries) send(entry);
      if (kind === 'file') send(this.fileMessage(panel));
      send({type: 'directory', ...this.directory});
      if (kind === 'data') {
        if (typeof this.refresh === 'object') {
          send({type: 'table', ...this.refresh.selection, table: this.refresh.table, generation: this.generation});
        } else if (this.window) {
          send({type: 'table', ...this.selection, table: this.window, failed: this.refresh === 'failed'});
        } else send({type: 'refresh'});
      }
      send({
        type: 'snapshot',
        snapshot: this.snapshot,
        objects: this.objects,
        count: this.count,
        attached: this.attached
      });
      if (this.expansion) send({type: 'detail', ...this.expansion});
      if (this.plotId) send(this.plotMessage());
      send(this.build.message());
      const chunks = this.chunked.has(panel) ? this.restoredChunks(doc) : [];
      if (chunks.length) send({type: 'chunks', chunks});
    };
    let detached = false;
    const folders = vscode.workspace.onDidChangeWorkspaceFolders(() => {
      if (!this.panels.has(panel)) return;
      if (this.belongs(doc)) {
        if (detached) restore();
        detached = false;
        return;
      }
      terminal.close();
      if (viewer) return panel.dispose();
      detached = true;
      releasePrompt();
      send({type: 'state', phase: 'off', session: '', label: '', preserveDraft: true});
    });
    panel.onDidDispose(() => {
      report?.dispose();
      this.reports.delete(panel);
      clearFeedback();
      terminal.close(null);
      this.selectSource(panel);
      this.places.delete(panel);
      this.queued.delete(panel);
      this.panels.delete(panel);
      releasePrompt();
      if (this.previewPanel === panel) {
        this.previewPanel = undefined;
        this.resizePlot('preview', undefined);
      }
      if (!this.panels.size) this.plotSizes.delete('pane');
      if (this.viewer === panel) {
        this.viewer = undefined;
        this.window = undefined;
        this.refresh = undefined;
      }
      this.fileViews.get(panel)?.child?.kill();
      this.fileViews.delete(panel);
      changes?.dispose();
      config.dispose();
      folders.dispose();
    });
    web.onDidReceiveMessage(async message => {
      try {
        switch (message?.type) {
          case 'ready': {
            clearFeedback();
            terminal.close();
            this.selectSource(panel);
            // A page loaded again starts without a queue.
            this.queued.delete(panel);
            this.panels.set(panel, doc);
            shortcuts(true);
            preferences();
            typography();
            if (!viewer) sync();
            // Start R with the first workbench only. A stopped or crashed session never restarts by itself.
            const start = this.autoStart && this.state.phase === 'off' ? this.start(doc) : undefined;
            report?.open();
            this.autoStart = false;
            detached = !this.belongs(doc);
            if (!detached) restore();
            else send({type: 'state', phase: 'off', session: '', label: ''});
            await start;
            break;
          }
          case 'browse':
            if (report && Number.isSafeInteger(message.index)) await report.browse(message.version, message.index);
            break;
          case 'knit':
          case 'preview':
            if (report && panel.active && this.connected(panel, doc)) {
              try {
                if (message.type === 'knit') await report.knit(message.action, message.version, message.values);
                else await report.act(message.action);
              } catch (error) {
                void vscode.window.showWarningMessage(String(error));
              }
            }
            break;
          case 'shortcuts':
            if (typeof message.error === 'string') this.reportShortcutError(message.error);
            break;
          case 'start':
            await this.start(doc);
            break;
          case 'build': {
            const {action, session} = message;
            if (!this.connected(panel, doc)) return;
            if (session !== this.state.session) throw new Error('The R session changed. Start the build again.');
            if (action === 'stop') await this.build.stop();
            else if (Object.hasOwn(buildActions, action)) await this.build.run(action, 'user');
            break;
          }
          case 'stopshiny':
            if (
              panel.active &&
              panel.visible &&
              this.connected(panel, doc) &&
              this.state.phase === 'ready' &&
              this.state.session &&
              message.session === this.state.session &&
              this.shinyId !== undefined &&
              message.id === this.shinyId &&
              vscode.workspace.getConfiguration('r4vs').get('rstudioKeys')
            )
              await this.stopApp();
            break;
          case 'csv': {
            if (
              panel !== this.viewer ||
              !this.belongs(doc) ||
              !this.window ||
              this.refresh ||
              typeof message.text !== 'string'
            )
              return;
            const view = this.viewId;
            const file = await vscode.window.showSaveDialog({
              filters: {'CSV (displayed values)': ['csv']},
              saveLabel: 'Save loaded window'
            });
            if (!file) return;
            if (view !== this.viewId || !this.belongs(doc)) throw new Error('Data changed. Nothing was exported.');
            await vscode.workspace.fs.writeFile(file, Buffer.from(message.text, 'utf8'));
            break;
          }
          case 'chunks':
            if (this.chunked.has(panel)) this.keepChunks(doc, message.chunks, message.codes);
            break;
          case 'chunkPlot':
            if (this.chunked.has(panel)) send(await this.drawChunkPlot(doc, message));
            break;
          case 'popout':
            if (this.chunked.has(panel)) await this.openResult(doc, message.id);
            break;
          case 'plot':
            if (!this.belongs(doc) || message.session !== this.state.session) return;
            if (message.action !== 'export') {
              await this.plotAction(message, panel);
              break;
            }
            // The dialog stays open with its settings until R answers.
            try {
              send({type: 'exported', ...(await this.savePlot(message, doc))});
            } catch (error) {
              send({type: 'exported', error: error instanceof Error ? error.message : String(error)});
            }
            break;
          case 'openFile':
            if (kind === 'file') this.loadFile(panel, message.scale);
            break;
          case 'exportFolder': {
            if (!this.belongs(doc)) return;
            const home = this.plotFolder(doc);
            if (message.browse) {
              const [picked] =
                (await vscode.window.showOpenDialog({
                  canSelectFolders: true,
                  canSelectFiles: false,
                  defaultUri: home,
                  openLabel: 'Select Folder',
                  title: 'Save plots in'
                })) ?? [];
              // R writes on the workspace host. A folder on another file system would be elsewhere.
              if (picked && picked.scheme !== home.scheme)
                return send({type: 'exported', error: 'Choose a folder in the workspace file system.'});
              if (picked) this.chosenFolders.set(projectFolder(doc).toString(), picked);
            }
            send({type: 'exportFolder', label: folderLabel(this.plotFolder(doc))});
            break;
          }
          // The page holds a clipboard write open for this image, so every path answers.
          case 'copyPlot':
            try {
              if (!this.belongs(doc) || message.session !== this.state.session) throw new Error('The session changed.');
              const plot = this.currentPlot(message.id);
              const size = checkPlotSize({width: message.width, height: message.height, scale: message.scale});
              const {image, error} = await this.run(
                {render: {plot: plot.id, ...size, pane: false}},
                doc,
                message.session
              );
              if (error || !image) throw new Error(error ?? 'R returned no plot image.');
              send({type: 'clipboard', png: image});
            } catch (error) {
              send({type: 'clipboard', error: error instanceof Error ? error.message : String(error)});
            }
            break;
          case 'plotSize':
            if (!this.belongs(doc) || !['pane', 'preview'].includes(message.view)) return;
            if (message.view === 'preview') {
              if (message.closed && this.previewPanel !== panel) return;
              this.previewPanel = message.closed ? undefined : panel;
            }
            this.resizePlot(message.view, message.closed ? undefined : message);
            break;
          case 'terminal':
            terminal.handle(
              message,
              this.connected(panel, doc) &&
                this.state.session !== '' &&
                this.state.session === message.session &&
                vscode.workspace.isTrusted,
              panel.visible
            );
            break;
          case 'findInFiles':
            if (typeof message.query !== 'string') break;
            await vscode.commands.executeCommand('workbench.action.findInFiles', {
              query: message.query,
              triggerSearch: message.query !== ''
            });
            break;
          case 'explorer':
            await vscode.commands.executeCommand('workbench.view.explorer');
            break;
          case 'respond': {
            const active = this.active;
            const interrupt = message.interrupt === true;
            const frame = message.frame;
            const running = this.running;
            if (!active && interrupt && frame === undefined && running && !running.interrupting) {
              if (
                message.execution !== running.id ||
                message.session !== this.state.session ||
                !panel.visible ||
                !this.connected(panel, doc)
              ) {
                if (this.connected(panel, doc)) send(this.panelState(panel));
                throw new Error('That R execution already finished.');
              }
              running.interrupting = true;
              this.notifyPanels();
              try {
                await this.interrupter?.(running.id);
              } catch (error) {
                if (this.running !== running) break;
                running.interrupting = false;
                this.notifyPanels();
                throw error;
              }
              break;
            }
            if (
              !active ||
              active.sending ||
              (active.detached ? !interrupt : active.panel !== panel || active.owner !== owner) ||
              !panel.active ||
              !panel.visible ||
              !this.connected(panel, doc) ||
              message.session !== this.state.session ||
              message.execution !== active.id ||
              message.prompt !== active.request?.prompt ||
              (frame !== undefined
                ? !active.request?.scope ||
                  !Number.isInteger(frame) ||
                  frame < 1 ||
                  frame > active.request.scope.frames.length ||
                  interrupt ||
                  message.answer !== undefined
                : interrupt
                  ? message.answer !== undefined
                  : message.interrupt !== false ||
                    !active.request ||
                    typeof message.answer !== 'string' ||
                    !message.answer.isWellFormed())
            ) {
              if (this.connected(panel, doc)) send(this.panelState(panel));
              throw new Error('R input changed or is unavailable. Check the original Console.');
            }
            await this.respond(active, frame ?? message.answer);
            break;
          }
          case 'execute': {
            if (typeof message.code !== 'string' || typeof message.session !== 'string') return;
            if (
              name !== 'script' &&
              message.version !== undefined &&
              (this.applying.has(panel) || message.version !== doc.version)
            )
              throw new Error('Report changed. Review the current R chunk and run again.');
            const {code, continuation} = message;
            if (message.version !== undefined || message.sourceLine !== undefined) {
              if (
                viewer ||
                !Number.isSafeInteger(message.sourceLine) ||
                message.sourceLine < 1 ||
                !Number.isSafeInteger(message.version) ||
                (this.embedded &&
                  (this.applying.has(panel) ||
                    message.version !== doc.version ||
                    message.sourceLine > doc.lineCount)) ||
                message.prompt ||
                continuation ||
                message.cancel
              )
                throw new Error('Source changed. Review the selection and run it again.');
              const chunk = this.chunked.has(panel) && Number.isSafeInteger(message.chunk) ? message.chunk : undefined;
              await this.run(
                {owner, console: code, sourceLine: message.sourceLine, chunk},
                doc,
                message.session,
                panel
              );
              break;
            }
            if (continuation !== undefined && !Number.isSafeInteger(continuation)) throw new Error('Invalid prompt.');
            if (message.cancel === true && !continuation) throw new Error('No Console expression to cancel.');
            const command =
              message.cancel === true
                ? {owner, cancel: continuation}
                : message.prompt === true
                  ? {owner, console: code, continuation}
                  : code;
            await this.run(command, doc, message.session, panel);
            break;
          }
          case 'detail': {
            if (
              this.state.phase !== 'ready' ||
              message.session !== this.state.session ||
              !this.connected(panel, doc) ||
              message.command !== this.history.at(-1)?.id
            )
              throw new Error('Environment changed. Select the object again.');
            const name = message.name;
            this.checkObject(name);
            if (this.expansion?.name === name) {
              this.revision++;
              this.showObject();
            } else {
              await this.expand(name, () => this.run({object: {name, limit: 24}}, doc, message.session, panel), 'user');
            }
            break;
          }
          case 'setDirectory': {
            const code = await this.directoryCode(message.target, message.session, panel, doc);
            if (code) await this.run(code, doc, message.session, panel);
            else send(this.panelState(panel));
            break;
          }
          // Like RStudio, Clear runs rm() in the Console, so History, Copilot and the user see the
          // same command. The confirmed count must still describe this session's objects.
          case 'clearEnvironment':
            await this.run(this.clearCode(message, panel, doc), doc, message.session, panel);
            break;
          case 'versions':
            try {
              send({type: 'versions', versions: await this.findR()});
            } catch (error) {
              send({type: 'versions', error: error instanceof Error ? error.message : String(error)});
            }
            break;
          case 'restart':
            await this.restart?.(this.restartTarget(message, panel, doc).rPath);
            break;
          case 'reference': {
            const {package: name, topic, session, snapshot} = message;
            if (viewer || session !== this.state.session || snapshot !== this.snapshot) return;
            if (
              typeof name !== 'string' ||
              typeof topic !== 'string' ||
              !/^[a-z][a-z0-9.]*$/i.test(name) ||
              !/^[\p{L}\p{N}._]*$/u.test(topic)
            )
              throw new Error('Invalid reference name.');
            const {reference} = await this.run({reference: {package: name, topic}}, doc, session, panel);
            if (session === this.state.session && snapshot === this.snapshot)
              send({type: 'reference', package: name, topic, session, snapshot, reference});
            break;
          }
          case 'packages': {
            if (message.session !== this.state.session) return;
            const {packages} = await this.run({packages: {}}, doc, message.session, panel);
            send({type: 'packages', session: message.session, packages});
            break;
          }
          case 'table': {
            if (this.viewer !== panel) return;
            await this.refreshTable(panel, doc, message);
            break;
          }
          case 'displayed':
            this.displayed(panel, message.generation);
            break;
          case 'help': {
            const {topic, package: name} = message;
            if (typeof topic !== 'string' || (name !== undefined && typeof name !== 'string')) return;
            const {help} = await this.run({help: {topic, package: name}}, doc, this.state.session, panel);
            send({type: 'help', ...help});
            break;
          }
          case 'clear':
            if (!this.belongs(doc) || message.session !== this.state.session) return;
            this.revision++;
            this.entries = [];
            this.broadcast({type: 'clear'});
            break;
          case 'feedback': {
            const {version, errors, caret, evidence, fix} = message;
            if (viewer || this.applying.has(panel) || version !== doc.version || this.panels.get(panel) !== doc) break;
            this.feedback.delete(panel);
            if (errors != null) {
              if (!Array.isArray(errors)) throw new Error('Invalid Source diagnostics.');
              fixes.clear();
              const results = errors.map(entry => {
                if (!Array.isArray(entry)) throw new Error('Invalid Source finding.');
                const [offset, description, replacement, width] = entry;
                if (
                  !Number.isSafeInteger(offset) ||
                  offset < 0 ||
                  typeof description !== 'string' ||
                  !Number.isSafeInteger(width) ||
                  width < 1 ||
                  !Number.isSafeInteger(offset + width) ||
                  (replacement != null && !['', ')', ']', '}'].includes(replacement))
                )
                  throw new Error('Invalid Source diagnostic.');
                const range = new vscode.Range(sourcePosition(doc, offset), sourcePosition(doc, offset + width));
                if (!range.isSingleLine || range.end.character - range.start.character !== width)
                  throw new Error('Invalid Source range.');
                if (replacement != null) {
                  const found = doc.getText(range);
                  if (![')', ']', '}'].includes(found) || found === replacement) throw new Error('Invalid delimiter.');
                  fixes.set(offset, {offset, found, replacement});
                }
                const diagnostic = new vscode.Diagnostic(range, description, vscode.DiagnosticSeverity.Error);
                diagnostic.source = 'R4VS';
                return diagnostic;
              });
              syntaxErrors = results.length;
              this.diagnostics.set(doc.uri, results);
            }
            if (Number.isSafeInteger(caret) && caret >= 0 && (evidence == null || typeof evidence === 'string')) {
              const environment = message.environment !== false;
              if (message.snapshot !== this.snapshot) break;
              this.feedback.set(panel, {
                version,
                environment,
                errors: fixes.size,
                syntaxErrors,
                evidence,
                fix: evidence && (fix === caret || fix === caret - 1) ? fixes.get(fix) : undefined
              });
              this.feedbackRevision++;
            }
            break;
          }
          case 'queued':
            if (this.chunked.has(panel)) this.setQueued(panel, message.lines);
            break;
          case 'place':
            if (!viewer) this.setPlace(panel, message);
            break;
          case 'selection':
            if (!viewer && !this.applying.has(panel)) this.selectSource(panel, message);
            break;
          case 'edit': {
            if (viewer) return;
            clearFeedback();
            this.selectSource(panel);
            const {version, from, to, text} = message;
            if (
              version !== doc.version ||
              this.applying.has(panel) ||
              !Number.isSafeInteger(from) ||
              !Number.isSafeInteger(to) ||
              from < 0 ||
              from > to ||
              typeof text !== 'string'
            )
              return sync();
            const range = new vscode.Range(sourcePosition(doc, from), sourcePosition(doc, to));
            const ok = await this.editSource(doc, range, text, panel);
            if (ok && doc.version === version + 1) send({type: 'ack', version: doc.version});
            else sync();
            break;
          }
          case 'save':
            if (viewer) return;
            if (!(await doc.save())) throw new Error('File was not saved.');
            break;
        }
      } catch (error) {
        if (message?.type === 'execute' && !this.panels.has(panel)) return;
        if (['clearEnvironment', 'setDirectory', 'restart'].includes(message?.type) && this.panels.has(panel))
          send(this.panelState(panel));
        // A restart whose new R failed already says so in every Console.
        if (message?.type === 'restart' && !this.state.session) return;
        if (message?.type === 'execute' && this.belongs(doc)) {
          send({type: 'rejected', session: message.session});
          send(this.panelState(panel));
        }
        if (message?.type === 'edit' && !viewer) sync();
        const text = error instanceof Error ? error.message : String(error);
        // A refused build restores the status line that showed the request.
        if (message?.type === 'build') send({type: 'build', ...this.build.status()});
        if (message?.type === 'packages') send({type: 'packages', session: message.session, error: text});
        else
          send(
            ['help', 'table', 'reference'].includes(message?.type) ? {...message, error: text} : {type: 'error', text}
          );
      }
    });
    web.html = this.page(web, 'workbench');
  }

  private page(web: vscode.Webview, view: 'workbench' | 'zoom' | 'output') {
    const asset = (file: string) => web.asWebviewUri(vscode.Uri.joinPath(this.root, file));
    const nonce = randomBytes(16).toString('hex');
    const terminal =
      view === 'workbench' ? `<link rel="stylesheet" href="${asset('node_modules/@xterm/xterm/css/xterm.css')}">` : '';
    // xterm writes its text colors as style attributes.
    const attributes = view === 'workbench' ? " style-src-attr 'unsafe-inline';" : '';
    return `<!doctype html><html lang="en"><head>
      <meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-${nonce}' 'strict-dynamic' 'wasm-unsafe-eval'; connect-src ${web.cspSource}; style-src ${web.cspSource}; style-src-elem ${web.cspSource} 'unsafe-inline';${attributes} img-src blob: data:; form-action 'none'; base-uri 'none'">
      ${terminal}
      <link rel="stylesheet" href="${asset('resources/workbench.css')}">
      </head><body data-view="${view}"><script nonce="${nonce}" type="module" src="${asset('out/host.mjs')}"></script></body></html>`;
  }

  private panelState(panel: vscode.WebviewPanel) {
    const state = {...this.state, snapshot: this.snapshot};
    const active = this.active;
    if (active) {
      const phase =
        active.sending === 'interrupt'
          ? 'interrupting'
          : active.sending
            ? 'responding'
            : active.request
              ? 'waiting'
              : 'busy';
      if (active.detached && !active.sending)
        return {...state, phase: 'detached', execution: active.id, interruptPrompt: active.request?.prompt};
      if (panel === active.panel && active.sending === 'frame') return {...state, phase: 'switching'};
      if (panel === active.panel && !active.sending)
        return {...state, phase, execution: active.id, request: active.request};
      return {...state, phase};
    }
    const running = this.running;
    if (running && state.phase === 'busy')
      return running.interrupting ? {...state, phase: 'interrupting'} : {...state, execution: running.id};
    return this.prompt?.panel === panel ? {...state, continuation: this.prompt.id} : state;
  }

  status(
    phase: string,
    label: string,
    session: string,
    prompt?: {panel: vscode.WebviewPanel; id: number},
    keepConsole = false
  ) {
    if (this.state.session !== session) {
      // A new session reports its own folder when it is ready, and may run another R.
      this.directory = {};
      this.installs = undefined;
      this.listed = [];
      this.broadcast({type: 'directory'});
      for (const panel of this.resultWindows.keys()) void panel.webview.postMessage({type: 'plotsLost'});
      if (this.state.session) this.resetReports();
      this.snapshot++;
      this.feedback.clear();
    }
    // A manual start may finish before the first webview sends ready.
    if (phase === 'starting') this.autoStart = false;
    if (phase !== 'busy') this.running = undefined;
    this.state = {type: 'state', phase, label, session, keepConsole};
    this.prompt = prompt;
    if (prompt) this.invalidateApprovals();
    this.notifyPanels();
    // A plot that found R busy draws now.
    if (phase === 'ready')
      for (const panel of this.resultWindows.keys()) void panel.webview.postMessage({type: 'redraw'});
  }

  private notifyPanels(sameOutput = false) {
    for (const [panel, doc] of this.panels) {
      if (!this.belongs(doc)) continue;
      const state = this.panelState(panel);
      // The owner retains this stop's output during a frame change. A fresh
      // panelState still includes it on reload and for approved inspection.
      if (sameOutput && 'request' in state && state.request) state.request = {...state.request, segment: undefined};
      void panel.webview.postMessage(state);
    }
  }

  log(entry: Entry, sender?: vscode.WebviewPanel) {
    if (entry.type === 'command') {
      this.snapshot++;
      this.feedback.clear();
      this.revision++;
      if (this.expansion) this.showObject();
      this.history.push(entry);
      if (this.viewer) {
        this.window = undefined;
        this.refresh = undefined;
        this.generation++;
      }
    }
    this.entries.push(entry);
    this.broadcast(entry, sender);
  }

  finish(command: Command, status: Exclude<Command['status'], 'running'>, durationMs: number, result?: Result) {
    command.status = status;
    command.durationMs = durationMs;
    command.cpuMs = result?.cpuMs;
    command.plotPages = result && (result.pages?.length ?? 0) + Number(!!result.plot);
    this.broadcast({
      type: 'finished',
      id: command.id,
      status,
      durationMs,
      cpuMs: command.cpuMs,
      plotPages: command.plotPages
    });
  }

  update(
    {objects, count, attached, plot, pages, help, table, render, wd}: Result,
    image: Uint8Array | undefined,
    command: Command,
    source?: vscode.TextDocument
  ) {
    if (objects) this.objects = objects;
    this.setDirectory(wd);
    if (attached) this.attached = attached;
    for (const id of pages ?? []) this.plots.push({id, command, shared: false});
    if (plot && image && render)
      this.plots.push({
        id: plot,
        png: image,
        size: {
          width: render.width,
          height: render.height,
          scale: render.scale,
          ...(render.colors && {colors: render.colors})
        },
        command,
        shared: false
      });
    // The last page of the run is selected. An earlier page is drawn only when shown.
    if (pages?.length || (plot && image && render)) this.selectPlot(this.plots.length - 1);
    else this.renderPlots();
    // A changed count alone can leave the listed objects incomplete, which disables Clear.
    const counted = count !== this.count;
    this.count = count;
    if (objects || attached || counted)
      this.broadcast({type: 'snapshot', snapshot: this.snapshot, objects, count, attached});
    if (help) this.broadcast({type: 'help', ...help});
    if (table) {
      const doc = source ?? [...this.panels.values()].find(this.belongs);
      if (doc && this.belongs(doc)) this.showTable(table, doc);
    }
  }

  /** Ends the session's state. A restart keeps the Console lines, History and drafts, like RStudio,
   *  and so does a restart whose R fails to start. */
  reset(keep?: 'restart' | 'failed') {
    this.active = undefined;
    this.prompt = undefined;
    this.viewer?.dispose();
    // A command that R was running when the session ended never finishes. History says so.
    for (const command of this.history)
      if (command.status === 'running') {
        command.status = 'stopped';
        this.broadcast({type: 'finished', id: command.id, status: 'stopped'});
      }
    if (!keep) {
      this.entries = [];
      this.history = [];
    }
    this.objects = [];
    this.expansion = undefined;
    this.count = 0;
    this.attached = [];
    this.plots = [];
    this.plotIndex = -1;
    this.plotViews.clear();
    this.failedRender = undefined;
    this.broadcast(this.plotMessage());
    this.showViews();
    if (keep === 'restart') this.log({type: 'output', text: 'Restarting R session…'});
    this.status(keep === 'restart' ? 'restarting' : 'off', '', '', undefined, !!keep);
  }

  private broadcast(message: object, sender?: vscode.WebviewPanel) {
    for (const [panel, doc] of this.panels) {
      if (this.belongs(doc)) void panel.webview.postMessage(panel === sender ? {...message, submitted: true} : message);
    }
  }
}
