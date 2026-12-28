import * as vscode from 'vscode';
import {exportEditor, fileGroup, fileTab, isCurrent, isPane, Panes, type Pane} from './panes';
import {BusyError, type Mark, type Reply} from './reply';
import {EmbeddedTerminal} from './terminal';
import {type Build, type BuildAction, buildActions, isInstallAction} from './build';
import {type Jobs, type JobResultsMode, jobResultsModes} from './jobs';
import {
  buildAttachCall,
  buildDetachCall,
  buildInstallCall,
  buildRemoveCall,
  buildUpdateCall,
  packageFile,
  parsePackageNames,
  type InstalledPackage,
  type OutdatedPackage
} from './packages';
import {documentKind, DocumentPreview} from './preview';
import {
  findProjectDefinition,
  findProjectSymbols,
  findProjectUsages,
  type ProjectQuery,
  type ProjectSearch,
  type ScriptIndex
} from './project';
import {
  buildSourceCall,
  errorMessage,
  formatRHistory,
  fileIdentity,
  hostPath,
  opensInCode,
  isOutsideRelative,
  parseRHistory,
  runtimeBinary
} from './runtime';
import {randomBytes} from 'node:crypto';
import {execFile} from 'node:child_process';
import {existsSync, mkdtempSync, rmSync, statSync} from 'node:fs';
import {stat} from 'node:fs/promises';
import {isDeepStrictEqual} from 'node:util';
import {tmpdir} from 'node:os';
import * as path from 'node:path';

type Binding = {
  name: string;
  // The name as R code, only when R does not read it bare.
  code?: string;
  kind: string;
  rows?: number;
  cols?: number;
  preview?: string;
  sample?: string;
  length?: number;
  bytes?: number;
  s4?: boolean;
  dbi?: boolean;
  /** A fitted model or test that R4VS can describe with statistics. */
  model?: boolean;
};
type StatSummary = {
  title: string;
  metrics: {label: string; value: string}[];
  terms: {term: string; estimate: string; stdError: string; statistic: string; pValue: string}[];
};
type Detail = {
  total: number;
  fields: {name: string; kind: string; preview: string; bins?: number[]}[];
  stats?: StatSummary;
};
type Filter = {
  col: number;
  name: string;
  text: string;
  values: string[];
  min?: number;
  max?: number;
  missing?: boolean;
  exclude?: boolean;
};
export type Selection = {sort?: number; down: boolean; search: string; filters: Filter[]; facet?: number};
type Window = Selection & {
  // Asks for these columns' header distributions instead of cells.
  summaries?: number[];
  row: number;
  col: number;
  full?: boolean;
  export?: {path: string; format: DataFormat};
  copy?: {row: number; col?: number};
};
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
type Place = {version: number; offset: number; line: number; part?: [number, number]};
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
    filters: filters.map(({col, name, min, max, text = '', values = [], missing, exclude}) => {
      if (
        !index(col) ||
        typeof name !== 'string' ||
        typeof text !== 'string' ||
        !Array.isArray(values) ||
        !values.every(v => typeof v === 'string') ||
        (missing != null && typeof missing !== 'boolean') ||
        (exclude != null && typeof exclude !== 'boolean') ||
        !Number.isFinite(min ?? 0) ||
        !Number.isFinite(max ?? 0) ||
        (min != null && max != null && min > max)
      )
        throw new Error('Invalid column filter.');
      return {col, name, min, max, text, values, missing, ...(exclude && {exclude})};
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
  summaries?: object[];
  filterCode?: string;
  names: string[];
  columns: {name: string; kind: string; cells: (string | null)[]}[];
};
const pick = (settings: vscode.WorkspaceConfiguration, keys: string[]) =>
  Object.fromEntries(keys.map(key => [key, settings.get(key)]));

export type SourceActionKind = (typeof sourceActionKinds)[number];
export type SourceUiCommand =
  | SourceActionKind
  | 'goToFileFunction'
  | 'sourceFile'
  | 'moveLinesUp'
  | 'moveLinesDown'
  | 'copyLinesDown'
  | 'removeLine'
  | 'joinLines'
  | 'jumpToMatching'
  | 'expandSelection'
  | 'shrinkSelection';
export type SourceCommandOptions = {
  title?: string;
  newName?: string;
  width?: number;
  line?: number;
  snippet?: string;
  echo?: boolean;
};

export const sourceActionKinds = [
  'insertSection',
  'insertRoxygen',
  'reflowComment',
  'runSection',
  'runToLine',
  'runFromLine',
  'runFunction',
  'goToDefinition',
  'findUsages',
  'findProjectSymbols',
  'sourceDocument',
  'renameInScope',
  'extractFunction',
  'extractVariable',
  'reformatCode',
  'reindent',
  'insertSnippet',
  'toggleBreakpoint',
  'clearBreakpoints',
  'setErrorMode',
  'setEditorMode'
] as const;
export const errorModeCode = {
  default: 'base::options(error = NULL)',
  trace: 'base::options(error = function() base::traceback(2L))',
  recover: 'base::options(error = utils::recover)'
};
export type ErrorMode = keyof typeof errorModeCode;
export const RSTUDIO_SNIPPETS: readonly {trigger: string; description: string}[] = [
  {trigger: 'fun', description: 'Function definition'},
  {trigger: 'lib', description: 'Load package with library()'},
  {trigger: 'req', description: 'Load package with require()'},
  {trigger: 'if', description: 'if block'},
  {trigger: 'el', description: 'else block'},
  {trigger: 'ei', description: 'else if block'},
  {trigger: 'for', description: 'for loop'},
  {trigger: 'while', description: 'while loop'},
  {trigger: 'switch', description: 'switch expression'},
  {trigger: 'apply', description: 'apply() call'},
  {trigger: 'lapply', description: 'lapply() call'},
  {trigger: 'sapply', description: 'sapply() call'},
  {trigger: 'mat', description: 'matrix() call'},
  {trigger: 'ts', description: 'Timestamp comment'},
  {trigger: 'shinyapp', description: 'Minimal Shiny app'},
  {trigger: 's4', description: 'S4 class definition'}
];
export type SourceActionPlan = {
  ok: boolean;
  version: number;
  summary?: string;
  from?: number;
  to?: number;
  replacement?: string;
  changed?: boolean;
  code?: string;
  baseIndent?: string;
  chunks?: [number, string][];
  firstLine?: number;
  lastLine?: number;
  count?: number;
  name?: string;
  origin?: string;
  topic?: string;
  targetLine?: number;
  targetColumn?: number;
  error?: string;
};

export type HelpQuery = {
  topic?: string;
  package?: string;
  search?: string;
  vignette?: string;
  openInEditor?: boolean;
};
export type HelpResult = {
  topic?: string;
  package?: string;
  version?: string;
  search?: string;
  vignette?: string;
  title?: string;
  vignetteFile?: string;
  hasExamples?: boolean;
  exampleCode?: string;
  html?: string;
  text?: string;
  vignettes?: {package: string; item: string; title: string}[];
  matches?: {package: string; topic: string; title: string; type: string}[];
};
const importFormats = ['csv', 'csv2', 'tsv', 'rds', 'xlsx', 'sav', 'dta', 'sas', 'xpt'] as const;
type ImportFormat = (typeof importFormats)[number];
export type ImportOptions = {
  path: string;
  format?: ImportFormat;
  name?: string;
  header?: boolean;
  skip?: number;
  sheet?: string;
  view?: boolean;
  colTypes?: Record<string, string>;
};
type ImportScope = 'preview' | 'all' | 'plan';
export type RenvStatusResult = {
  installed: boolean;
  active: boolean;
  lockfile: boolean;
  synchronized: boolean | null;
  summary: string;
};
export type ConnectionEntry = {name: string; driver: string; valid: boolean};
export type ConnectionsResult = {
  available: boolean;
  message?: string;
  connections?: ConnectionEntry[];
  name?: string;
  tables?: string[];
  table?: string;
  fields?: string[];
  limit?: number;
  totalShown?: number;
  cols?: {name: string; kind: string}[];
  rows?: string[][];
  code?: string;
};
const validImportColTypes = ['auto', 'character', 'numeric', 'integer', 'logical', 'Date', 'skip'];

// The wizard and native tool send only supported options. Keep file identity
// private and recheck it synchronously at dispatch, including after a wait.
export function importTarget(file: vscode.Uri, input: ImportOptions, scope?: ImportScope) {
  const {format, header, skip, name, sheet, view, colTypes} = input;
  if (file.scheme !== 'file') throw new Error('Choose a dataset on the workspace host.');
  if (format !== undefined && !importFormats.includes(format))
    throw new Error('Use format ' + importFormats.join(', ') + '.');
  if (skip !== undefined && (!Number.isSafeInteger(skip) || skip < 0))
    throw new Error('skip must be a non-negative integer.');
  if (name !== undefined && (typeof name !== 'string' || !name.trim()))
    throw new Error('name must be a non-empty string.');
  if (sheet !== undefined && typeof sheet !== 'string') throw new Error('sheet must be a string.');
  if ((header !== undefined && typeof header !== 'boolean') || (view !== undefined && typeof view !== 'boolean'))
    throw new Error('header and view must be boolean.');
  if (colTypes !== undefined) {
    if (!colTypes || typeof colTypes !== 'object' || Array.isArray(colTypes))
      throw new Error('colTypes must be an object mapping column names to types.');
    for (const [col, type] of Object.entries(colTypes)) {
      if (!col.trim() || !validImportColTypes.includes(type))
        throw new Error(`Invalid column type for "${col}". Use ${validImportColTypes.join(', ')}.`);
    }
  }
  const state = diskFile(file);
  if (!state) throw new Error('Choose an existing dataset file.');
  const query: Query = {
    importPreview: {
      path: hostPath(file.fsPath),
      format,
      header,
      skip,
      name: name?.trim(),
      sheet,
      view,
      colTypes,
      scope
    }
  };
  return {
    query,
    verify() {
      if (!isDeepStrictEqual(state, diskFile(file)))
        throw new Error('Dataset changed. Refresh the preview before importing.');
    }
  };
}

// The rest of the preview travels straight to Wasm or the approved caller.
// A command-only reply has no row, column or worksheet payload.
export type ImportPreviewResult = {
  format: ImportFormat;
  name: string;
  exists: boolean;
  code: string;
};
export type EnvInventoryResult = {
  name: string;
  count: number;
  objects: Binding[];
};
export type ProfileLoc = {file: string; line: number};
export type ProfileFnRow = {
  name: string;
  selfTimeSec: number;
  selfPct: number;
  totalTimeSec: number;
  totalPct: number;
  memTotalMb: number;
};
export type ProfileLineRow = {
  location: string;
  file?: string;
  line?: number;
  selfTimeSec: number;
  selfPct: number;
  totalTimeSec: number;
  totalPct: number;
};
export type ProfileSpan = {
  stack: string[];
  locs: (ProfileLoc | null)[];
  startMs: number;
  durationMs: number;
  samples: number;
  gc: boolean;
};
export type ProfileResult = {
  active: boolean;
  measured: boolean;
  source: string;
  sampleIntervalSec: number;
  samplingTimeSec?: number;
  totalSamples?: number;
  gcSamples?: number;
  totalMemMb?: number;
  bySelf?: ProfileFnRow[];
  byTotal?: ProfileFnRow[];
  byLine?: ProfileLineRow[];
  files?: {id: string; path: string}[];
  spans?: ProfileSpan[];
};
export type DiagnosticsResult = {
  rVersion: string;
  rHome: string;
  platform: string;
  interactive: boolean;
  locale: string;
  libPaths: string[];
  totalInstalled: number;
  packages: {name: string; installed: boolean; version: string | null}[];
  tools: Record<string, string | null>;
};

export type Query =
  | ProjectQuery
  | {diagnostics: {packages: string[]}}
  | {breakpoints: {path: string; lines: number[]}}
  | {packages: object}
  | {packageNames: string[]}
  | {description: {text: string}}
  | {outdated: {repos?: string}}
  | {renvStatus: {project: string; resolveOnly?: boolean}}
  | {env: {name: string}}
  | {profile: {action: 'start' | 'stop' | 'discard'; interval?: number}}
  | {
      format: {
        code: string;
        mode: 'reformat' | 'reindent';
        indent?: number;
        baseIndent?: string;
        firstLine?: number;
        lastLine?: number;
      };
    }
  | {
      importPreview: ImportOptions & {scope?: ImportScope};
    }
  | {
      connections: {
        action: 'list' | 'tables' | 'fields' | 'preview' | 'connectCode' | 'disconnectCode';
        name?: string;
        table?: string;
        limit?: number;
        driver?: string;
        path?: string;
        codeOnly?: boolean;
      };
    }
  | {reference: {package: string; topic: string}}
  | {help: {topic: string; package?: string; search?: string; vignette?: string; text?: boolean}}
  | {table: Window}
  | {object: {name: string; limit?: number; env?: string}}
  | {render: {plot: string; pane: boolean} & PlotSize}
  | {parameters: string}
  | {forget: {plot: string} | {plots: string[]}}
  | {export: {plot: string; format: PlotFormat; path: string} & PlotSize};
export type ConsoleInput =
  | {owner: number; console: string; continuation?: number; sourceLine?: number; sourcePath?: string; chunk?: number}
  | {owner: number; cancel: number};
export type ConsoleResponse = {owner: number; execution: number; prompt?: number} & (
  {answer: string} | {frame: number} | {interrupt: true}
);
export type Surface = vscode.WebviewPanel;
// Save Plot as Image opens over the window, since its pane has no room for the preview.
type PaneView = Pane | 'export';
type ViewKind = 'source' | 'data' | PaneView;
// A pane that VS Code has loaded. It takes messages once its page is ready.
type View = {panel: Surface; owner: number; ready: boolean};

// The panes that show a message. Every view gets the others.
const destinations: Partial<Record<string, ViewKind[]>> = {
  directory: ['console'],
  shiny: ['console'],
  output: ['console'],
  error: ['console'],
  clear: ['console'],
  plot: ['plots', 'export'],
  plotStatus: ['plots'],
  shared: ['plots'],
  detail: ['environment'],
  env: ['environment'],
  importBrowse: ['environment'],
  importPreview: ['environment'],
  connections: ['connections'],
  connectionBrowse: ['connections'],
  packages: ['packages'],
  outdated: ['packages'],
  packageBrowse: ['packages'],
  build: ['build'],
  buildOutput: ['build'],
  history: ['history', 'console'],
  commandId: ['environment'],
  jobs: ['jobs'],
  jobOutput: ['jobs'],
  jobLog: ['jobs'],
  jobSelected: ['jobs'],
  jobBrowse: ['jobs'],
  jobError: ['jobs'],
  snapshot: ['environment', 'packages', 'source', 'console', 'build']
};

export type ConsoleOwner = {
  owner: number;
  panel: Surface;
  doc?: vscode.TextDocument;
  /** The code came from an open document, so what it prints can show that document. */
  fromSource?: boolean;
};
type Callback = ConsoleOwner & {
  id: number;
  last: number;
  pausedDoc?: vscode.TextDocument;
  pausedRevision?: number;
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
  searchPath?: string[];
  layers?: string[];
  plot?: string;
  // Earlier pages of the same run, recorded in R without an image.
  pages?: string[];
  error?: string;
  project?: ScriptIndex[];
  breakpoints?: number[];
  packages?: InstalledPackage[];
  packageName?: string;
  outdated?: OutdatedPackage[];
  env?: EnvInventoryResult;
  importPreview?: ImportPreviewResult;
  profile?: ProfileResult;
  formatted?: {text: string; formatter: string};
  renvStatus?: RenvStatusResult | {lockPath: string};
  connections?: ConnectionsResult;
  diagnostics?: DiagnosticsResult;
  reference?: object;
  help?: HelpResult;
  table?: Table;
  detail?: Detail;
  render?: {width: number; height: number; scale: number; colors: [number, number] | null};
  exported?: {path?: string; bytes?: number; format?: DataFormat; rows?: number; cols?: number; text?: string};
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
export const dataFormats = {csv: 'CSV', xlsx: 'Excel (.xlsx)'} as const;
export type DataFormat = keyof typeof dataFormats;
const dataExtensions = {csv: ['.csv'], xlsx: ['.xlsx']};
function checkPortableParts(parts: string[]) {
  if (
    !parts.length ||
    parts.some(part => /[<>:"|?*\u0000-\u001f]|[. ]$/.test(part) || /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(part))
  )
    throw new Error('Use a portable file name without : < > " | ? * or reserved names such as CON.');
}
// Run the final check synchronously so no other command can interleave with dispatch.
export function diskFile(file: vscode.Uri) {
  if (file.scheme !== 'file') throw new Error('Choose a file on the workspace host.');
  const current = statSync(file.fsPath, {bigint: true, throwIfNoEntry: false});
  if (!current) return;
  if (!current.isFile()) throw new Error('Choose a regular file.');
  return fileIdentity(current);
}

export function verifyFile(file: vscode.Uri, state: ReturnType<typeof diskFile>) {
  if (!isDeepStrictEqual(state, diskFile(file))) throw new Error('The file changed. Confirm again.');
}

export async function fileState(file: vscode.Uri) {
  if (file.scheme !== 'file') throw new Error('Choose a file on the workspace host.');
  try {
    return fileIdentity(await stat(file.fsPath, {bigint: true}));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw error;
  }
}
export function checkPlotFile(parts: string[], format: PlotFormat) {
  checkPortableParts(parts);
  if (!plotExtensions[format].includes(path.extname(parts.at(-1)!).toLowerCase()))
    throw new Error(`End the file name with ${plotExtensions[format].join(' or ')}.`);
}
export function checkDataFile(parts: string[], format: DataFormat) {
  checkPortableParts(parts);
  if (!dataExtensions[format].includes(path.extname(parts.at(-1)!).toLowerCase()))
    throw new Error(`End the file name with ${dataExtensions[format].join(' or ')}.`);
}
// R's agg devices take the resolution as a scale of 96 dpi.
export function checkPlotResolution(width: number, height: number, dpi: unknown = 96) {
  if (!Number.isInteger(dpi)) throw new Error('Give the resolution as whole dots per inch.');
  return checkPlotSize({width, height, scale: (dpi as number) / 96});
}
// A script's project: its workspace folder, or else the script's own folder.
const projectFolder = (doc: vscode.TextDocument) =>
  vscode.workspace.getWorkspaceFolder(doc.uri)?.uri ?? vscode.Uri.joinPath(doc.uri, '..');
// R runs on the workspace host and reads only its local paths.
/** Whether VS Code shows a pane's own buttons beside its tabs. Otherwise the pane shows them itself. */
function hasTabLine() {
  const editor = vscode.workspace.getConfiguration('workbench.editor');
  return editor.get('editorActionsLocation') === 'default' && editor.get('showTabs') !== 'none';
}

/** The name R keeps for the code of a document. Unsaved text has no path, so its address stands in. */
const sourcePath = (uri: vscode.Uri) => (uri.scheme === 'file' ? hostPath(uri.fsPath) : uri.toString());

/** Whether two paths lead to one file. The file system knows about case, links and short names. */
function sameFile(a: string, b: string) {
  try {
    const [one, two] = [a, b].map(file => statSync(file, {bigint: true}));
    return one!.ino === two!.ino && one!.dev === two!.dev;
  } catch {
    return false;
  }
}

/** Where the selected frame stands in an open document, and whether that document still has R's code. */
function stopIn(scope?: Reply['scope']) {
  const frame = scope?.frames[scope.frame - 1];
  if (!scope?.here || !frame?.path || !frame.line) return;
  const {here} = scope;
  const docs = vscode.workspace.textDocuments;
  const doc =
    docs.find(({uri}) => sourcePath(uri) === frame.path) ??
    docs.find(({uri}) => uri.scheme === 'file' && sameFile(uri.fsPath, frame.path!));
  if (!doc) return;
  const code = here.text.split('\n');
  const changed = code.some(
    (text, i) => here.start - 1 + i >= doc.lineCount || doc.lineAt(here.start - 1 + i).text !== text
  );
  return {doc, changed, lines: [frame.line, frame.end!] as const};
}

const hostFolder = (folder: vscode.Uri) => (folder.scheme === 'file' ? hostPath(folder.fsPath) : undefined);

const folderLabel = (folder: vscode.Uri) => {
  const root = vscode.workspace.getWorkspaceFolder(folder);
  if (!root) return folder.fsPath;
  return [root.name, ...path.relative(root.uri.fsPath, folder.fsPath).split(path.sep).filter(Boolean)].join('/');
};
// The R installations on the workspace host, the one R starts without r4vs.rPath first. Rust
// marks the current one by comparing the files themselves, and lists a selected R it did not find.
export type RInstall = {version: string; path: string; default: boolean; current: boolean};
const findR = (root: vscode.Uri, selected: string) =>
  new Promise<RInstall[]>((resolve, reject) =>
    execFile(
      runtimeBinary(root),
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
type EnvChanges = {created: string[]; modified: string[]; removed: string[]};
type Command = {
  type: 'command';
  id: number;
  text: string;
  origin: 'user' | 'agent';
  started: string;
  fromSource: boolean;
  cpuMs?: number;
  plotPages?: number;
  changes?: EnvChanges;
  status: 'running' | 'completed' | 'error' | 'rejected' | 'stopped' | 'loaded';
  durationMs?: number;
};
export type HistoryFilter = {
  origin?: 'user' | 'agent';
  status?: Command['status'];
  query?: string;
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
    const tab = fileTab()?.input;
    if (!(tab instanceof vscode.TabInputCustom) || tab.viewType !== 'r4vs.workbench') return;
    for (const [panel, report] of this.reports)
      if (isCurrent(panel) && this.belongs(report.doc) && report.doc.uri.toString() === tab.uri.toString())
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
  private viewKinds = new WeakMap<Surface, ViewKind>();
  private imports = new WeakMap<Surface, {request: number; verify: () => void; code?: string}>();
  readonly panes = new Panes(
    (pane, panel) => this.connectPane(pane, panel),
    () => {
      const pages = [...[...this.views.values()].map(view => view.panel), ...this.panels.keys()];
      for (const {webview} of pages) void webview.postMessage({type: 'typing'});
    }
  );
  private views = new Map<PaneView, View>();
  // The page's own choices, kept for the next export.
  private exportSettings?: object;
  // Messages for panes that have not loaded yet.
  private waiting = new Map<PaneView, object[]>();
  private loaded = new vscode.EventEmitter<PaneView>();
  // The report whose page Viewer holds.
  private shownReport?: DocumentPreview;
  private sessionFolder?: vscode.Uri;
  private viewerConnected = false;
  private sourceRanges = new Map<vscode.WebviewPanel, SourceRange>();
  private places = new Map<vscode.WebviewPanel, Place>();
  private queued = new Map<vscode.WebviewPanel, number[]>();
  private applying = new WeakSet<vscode.WebviewPanel>();
  private sourceRevision = 0;
  private nextSourceAction = 0;
  private breakpoints = new Map<string, {lines: number[]; installed: number[]}>();
  private editorModes = new Map<vscode.WebviewPanel, 'source' | 'visual'>();
  private pendingGoto = new Map<string, {line: number; column: number}>();
  private _errorMode: ErrorMode = 'default';
  private pendingSourceActions = new Map<
    number,
    {
      panel: vscode.WebviewPanel;
      resolve: (reply: SourceActionPlan) => void;
      reject: (error: Error) => void;
      timer: ReturnType<typeof setTimeout>;
      cancel?: vscode.Disposable;
    }
  >();

  get errorMode(): ErrorMode {
    return this._errorMode;
  }

  get breakpointsStatus() {
    const list: {file: string; lines: number[]; installed: number[]}[] = [];
    for (const [uriStr, state] of this.breakpoints) {
      const uri = vscode.Uri.parse(uriStr);
      const file = this.sessionFolder ? path.relative(this.sessionFolder.fsPath, uri.fsPath) : path.basename(uri.path);
      if (!isOutsideRelative(file)) list.push({file: file.split(path.sep).join('/'), ...state});
    }
    return list.length ? list : undefined;
  }

  /** Active Markdown editor mode ('source' or 'visual') for .qmd / .Rmd files. */
  get activeEditorMode(): 'source' | 'visual' | undefined {
    const active = this.activeSourcePanel();
    if (!active || documentKind(active.doc.uri.path) !== 'markdown') return;
    return this.editorModes.get(active.panel) ?? 'source';
  }

  async setEditorMode(mode?: 'source' | 'visual') {
    const active = this.activeSourcePanel();
    if (!active || documentKind(active.doc.uri.path) !== 'markdown')
      throw new Error('Visual Markdown Mode is available only for .qmd and .Rmd documents.');
    const {panel} = active;
    const next = mode ?? (this.editorModes.get(panel) === 'visual' ? 'source' : 'visual');
    if (!(await panel.webview.postMessage({type: 'setEditorMode', mode: next})) || !this.panels.has(panel))
      throw new Error('Source tab closed. Select the report again.');
    this.editorModes.set(panel, next);
    return next;
  }

  breakpointsFor(doc: vscode.TextDocument): number[] {
    return this.breakpoints.get(doc.uri.toString())?.lines ?? [];
  }

  /** Returns the active or id-matched open document and 1-based rstudioapi context. */
  private sourceForContext(id?: string) {
    const active = this.activeSourcePanel();
    if (!id || active?.doc.uri.toString() === id) return active;
    const matches = [...this.panels].filter(
      ([p, d]) => p !== this.viewer && p.visible && !d.isClosed && d.uri.toString() === id
    );
    if (matches.length === 1) {
      const [panel, doc] = matches[0]!;
      return {panel, doc};
    }
  }

  rstudioDocument(id?: string) {
    const describe = (doc: vscode.TextDocument, selections: readonly vscode.Range[]) => ({
      doc,
      context: {
        id: doc.uri.toString(),
        path: doc.uri.scheme === 'file' ? hostPath(doc.uri.fsPath) : doc.uri.toString(),
        contents: doc.getText().split(/\r?\n/),
        selection: selections.map(range => ({
          range: {
            start: [range.start.line + 1, range.start.character + 1] as [number, number],
            end: [range.end.line + 1, range.end.character + 1] as [number, number]
          },
          text: doc.getText(range)
        }))
      }
    });
    const source = this.sourceForContext(id);
    if (source) {
      const {panel, doc} = source;
      const selection = this.sourceRanges.get(panel);
      if (selection?.version === doc.version && !selection.whole)
        return describe(doc, [
          new vscode.Range(sourcePosition(doc, selection.start), sourcePosition(doc, selection.end))
        ]);
      const place = this.places.get(panel);
      if (place?.version !== doc.version) return;
      const pos = sourcePosition(doc, place.offset);
      return describe(doc, [new vscode.Range(pos, pos)]);
    }
    const editor = id
      ? vscode.window.visibleTextEditors.find(e => e.document.uri.toString() === id)
      : vscode.window.activeTextEditor;
    if (editor && !editor.document.isClosed) return describe(editor.document, editor.selections);
  }

  async setDocumentSelection(id: string, range: vscode.Range) {
    const source = this.sourceForContext(id);
    const {start, end} = range;
    if (source) {
      const sent = await source.panel.webview.postMessage({
        type: 'gotoLine',
        line: start.line,
        column: start.character,
        end: [end.line, end.character]
      });
      if (!sent) throw new Error('Source closed before the selection could be delivered.');
      return;
    }
    const editor = vscode.window.visibleTextEditors.find(e => e.document.uri.toString() === id);
    if (!editor) throw new Error('The requested editor is no longer visible.');
    editor.selection = new vscode.Selection(start, end);
    editor.revealRange(range, vscode.TextEditorRevealType.InCenter);
  }

  async openRStudioViewer(rawUrl: string) {
    if (!path.isAbsolute(rawUrl) && URL.canParse(rawUrl)) {
      const parsed = new URL(rawUrl);
      if (
        !['http:', 'https:'].includes(parsed.protocol) ||
        !['127.0.0.1', 'localhost', '[::1]'].includes(parsed.hostname)
      )
        throw new Error('rstudioapi::viewer() only opens loopback HTTP URLs or local HTML files.');
      await vscode.commands.executeCommand('simpleBrowser.show', parsed.href);
      return;
    }
    const file = path.resolve(this.sessionFolder?.fsPath ?? '.', rawUrl);
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(file));
    if (doc.languageId !== 'html') throw new Error('Select an HTML file for rstudioapi::viewer().');
    await vscode.commands.executeCommand('vscode.open', doc.uri);
  }

  /** Opens a workspace R/report file in R4VS Source and jumps to the 0-based (line, column). */
  async openFileAt(uri: vscode.Uri, line: number, column = 0) {
    const key = uri.toString();
    const existing = [...this.panels.entries()].find(
      ([p, d]) => p !== this.viewer && !d.isClosed && d.uri.toString() === key
    );
    if (existing) {
      const [panel] = existing;
      panel.reveal(panel.viewColumn, false);
      await panel.webview.postMessage({type: 'gotoLine', line, column});
      return;
    }
    if (documentKind(uri.path)) {
      const target = {line, column};
      this.pendingGoto.set(key, target);
      try {
        await vscode.commands.executeCommand('vscode.openWith', uri, 'r4vs.workbench');
      } catch (error) {
        if (this.pendingGoto.get(key) === target) this.pendingGoto.delete(key);
        throw error;
      }
    } else {
      const doc = await vscode.workspace.openTextDocument(uri);
      const editor = await vscode.window.showTextDocument(doc);
      const pos = new vscode.Position(line, column);
      editor.selection = new vscode.Selection(pos, pos);
      editor.revealRange(new vscode.Range(pos, pos), vscode.TextEditorRevealType.InCenter);
    }
  }

  private async searchProject<T>(search: (project: ProjectSearch) => Promise<T>) {
    const root = this.sessionRoot();
    if (!root || !this.belongs()) throw new Error('Select an R project before searching.');
    const {session} = this.state;
    const verify = () => {
      if (this.state.session !== session || !this.belongs() || root.toString() !== this.sessionRoot()?.toString())
        throw new Error('Project changed. Search again.');
    };
    const result = await vscode.window.withProgress(
      {location: vscode.ProgressLocation.Notification, title: 'Searching project files…', cancellable: true},
      async (_, token) => {
        const value = await search({
          root,
          glob: this.sourceFiles,
          token,
          run: query => {
            verify();
            if (!session || this.state.phase !== 'ready')
              throw new Error('Start R and wait until it is ready to index scripts.');
            return this.run(query, undefined, session, undefined, token);
          }
        });
        if (token.isCancellationRequested) throw new vscode.CancellationError();
        return value;
      }
    );
    verify();
    return {result, verify};
  }

  /** Shows the RStudio-style Go to File/Function QuickPick across the project. */
  async goToFileFunction() {
    const {result: items, verify} = await this.searchProject(findProjectSymbols);
    if (!items.length) {
      void vscode.window.showInformationMessage('No R files or functions found in this workspace.');
      return;
    }
    const picked = await vscode.window.showQuickPick(
      items.map(item => ({
        label:
          item.kind === 'function' ? `$(symbol-method) ${item.signature ?? item.name}` : `$(file-code) ${item.name}`,
        description: item.kind === 'function' ? `${item.file}:${item.line + 1}` : item.file,
        item
      })),
      {placeHolder: 'Go to File or Function in Project…', matchOnDescription: true}
    );
    if (!picked) return;
    verify();
    await this.openFileAt(picked.item.uri, picked.item.line, picked.item.column);
  }

  /** Resolves a symbol definition across project `.R` files and navigates to it if found. */
  async goToProjectDefinition(symbol: string, currentDoc?: vscode.TextDocument) {
    const {result: hit} = await this.searchProject(search => findProjectDefinition(search, symbol, currentDoc?.uri));
    if (!hit) {
      void vscode.window.showInformationMessage(`No definition found for '${symbol}' in project R files.`);
      return undefined;
    }
    await this.openFileAt(hit.uri, hit.line, hit.column);
    return hit;
  }

  /** Searches project `.R` files for usages of `symbol` and presents a QuickPick to jump to any hit. */
  async findUsagesUI(symbol: string) {
    const {result: usages, verify} = await this.searchProject(search => findProjectUsages(search, symbol));
    if (!usages.length) {
      void vscode.window.showInformationMessage(`No usages found for '${symbol}' in project R files.`);
      return;
    }
    const picked = await vscode.window.showQuickPick(
      usages.map(hit => ({
        label: `${hit.isDefinition ? '$(symbol-method)' : '$(references)'} ${hit.file}:${hit.line + 1}`,
        description: hit.preview,
        hit
      })),
      {placeHolder: `Usages of '${symbol}' (${usages.length})`, matchOnDescription: true}
    );
    if (!picked) return;
    verify();
    await this.openFileAt(picked.hit.uri, picked.hit.line, picked.hit.column);
  }

  // A dirty script can request stops, but R can only install them after Source.
  private async syncBreakpoints(
    uri: vscode.Uri,
    lines: number[],
    session?: string,
    doc?: vscode.TextDocument,
    panel?: Surface,
    exec?: (query: Query) => Promise<Result>
  ) {
    const key = uri.toString();
    const previous = this.breakpoints.get(key);
    const version = doc?.version;
    let installed: number[] = [];
    try {
      if (session !== undefined && session !== this.state.session)
        throw new Error('R session changed. Check breakpoints again.');
      if (session && uri.scheme === 'file' && (!doc?.isDirty || previous?.installed.length)) {
        if (this.state.phase !== 'ready') throw new Error('Wait for R to be ready before changing breakpoints.');
        const command = {breakpoints: {path: hostPath(uri.fsPath), lines: doc?.isDirty ? [] : lines}};
        const result = exec ? await exec(command) : await this.run(command, doc, session, panel);
        if (!result.breakpoints || result.error) throw new Error(result.error ?? 'R could not verify breakpoints.');
        if (session !== this.state.session || doc?.version !== version || this.breakpoints.get(key) !== previous)
          throw new Error('Source or session changed. Review breakpoints again.');
        installed = result.breakpoints;
      }
      if (lines.length) this.breakpoints.set(key, {lines, installed});
      else this.breakpoints.delete(key);
      return installed;
    } finally {
      // Reconcile optimistic gutter changes after failures too.
      const current = this.breakpoints.get(key);
      for (const [p, d] of this.panels)
        if (d.uri.toString() === key)
          void p.webview.postMessage({
            type: 'breakpoints',
            lines: current?.lines ?? [],
            installed: current?.installed ?? []
          });
    }
  }

  async toggleBreakpoint(
    doc: vscode.TextDocument,
    line: number,
    session?: string,
    panel?: Surface,
    exec?: (query: Query) => Promise<Result>
  ) {
    if (!Number.isSafeInteger(line) || line < 1 || line > doc.lineCount)
      throw new Error('Select a line in this script.');
    const requested = new Set(this.breakpointsFor(doc));
    if (!requested.delete(line)) requested.add(line);
    const lines = [...requested].sort((a, b) => a - b);
    const installed = await this.syncBreakpoints(doc.uri, lines, session, doc, panel, exec);
    return {active: installed.includes(line), requested: requested.has(line), lines, installed};
  }

  async clearBreakpoints(
    doc?: vscode.TextDocument,
    session?: string,
    panel?: Surface,
    exec?: (query: Query) => Promise<Result>
  ) {
    const targets = doc ? [doc.uri] : [...this.breakpoints.keys()].map(key => vscode.Uri.parse(key));
    let removed = 0;
    for (const uri of targets) {
      const current = this.breakpoints.get(uri.toString());
      if (!current) continue;
      await this.syncBreakpoints(uri, [], session, doc, panel, exec);
      removed += current.lines.length;
    }
    return removed;
  }

  /** Sets R's global options(error = ...) debugging mode. */
  async setErrorMode(
    mode: ErrorMode,
    session: string,
    panel?: Surface,
    exec?: (code: string) => Promise<Result & {output?: string}>
  ) {
    if (session !== this.state.session || this.state.phase !== 'ready')
      throw new Error('R must be ready to change error debugging mode.');
    const code = errorModeCode[mode];
    const result = exec ? await exec(code) : await this.run(code, undefined, session, panel);
    if (result.error) throw new Error(result.error);
    if (session !== this.state.session) throw new Error('R session changed. Check the current error mode.');
    this._errorMode = mode;
    return {mode, code};
  }

  /** Runs base::source(..., keep.source = TRUE) in the Console and re-applies any breakpoints on that file. */
  async sourceDocument(
    doc: vscode.TextDocument | undefined,
    echo: boolean,
    pickFile: boolean,
    session: string,
    panel?: Surface,
    exec?: (code: string | Query) => Promise<Result & {output?: string}>
  ) {
    if (session !== this.state.session || this.state.phase !== 'ready')
      throw new Error('R is busy or not running. Wait until R is ready to source a file.');
    const revision = this.executionRevision;
    let targetUri: vscode.Uri | undefined;
    let version: number | undefined;
    if (pickFile) {
      const picked = await vscode.window.showOpenDialog({
        defaultUri: this.sessionFolder,
        canSelectMany: false,
        filters: {'R Scripts': ['R', 'r'], 'All Files': ['*']},
        openLabel: 'Source File'
      });
      targetUri = picked?.[0];
      if (!targetUri) return undefined;
    } else {
      const targetDoc = doc ?? this.activeSourcePanel()?.doc;
      if (!targetDoc) throw new Error('Select an R script to source.');
      if (documentKind(targetDoc.uri.path) !== 'script')
        throw new Error('Source Active Document is available for R scripts.');
      doc = targetDoc;
      version = doc.version;
      if (targetDoc.isDirty && !(await targetDoc.save())) throw new Error('Save the R script before sourcing it.');
      targetUri = targetDoc.uri;
    }
    if (targetUri.scheme !== 'file') throw new Error('Only local workspace files can be sourced.');
    const file = targetUri;
    const state = exec ? undefined : await fileState(file);
    if (!exec && !state) throw new Error('The script no longer exists.');
    await this.revealConsole();
    if (
      session !== this.state.session ||
      (!pickFile && doc && (doc.isClosed || doc.isDirty || doc.version !== version))
    )
      throw new Error('Source or session changed. Review the saved script before sourcing it.');
    const call = buildSourceCall(targetUri.fsPath, echo);
    const res = exec
      ? await exec(call)
      : await this.run(call, doc, session, panel, undefined, () => {
          if (
            revision !== this.executionRevision ||
            !this.belongs(doc) ||
            (!pickFile && (doc !== this.activeSourceDocument() || doc?.isDirty || doc?.version !== version))
          )
            throw new Error('Source or session changed. Review the saved script before sourcing it.');
          verifyFile(file, state);
        });
    const bps = this.breakpoints.get(targetUri.toString());
    if (bps && session === this.state.session && this.state.phase === 'ready' && !res.error)
      await this.syncBreakpoints(targetUri, bps.lines, session, pickFile ? undefined : doc, panel, exec);
    return {call, uri: targetUri, result: res, output: 'output' in res ? (res.output ?? '') : ''};
  }

  /** Reveals the embedded Console tab when running user-initiated Console commands. */
  async revealConsole() {
    if (this.embedded) await this.openConsole();
  }

  /** Bind the picker to the current Environment and the file the user selected. */
  async workspaceFile(action: 'load' | 'save', session: string, panel?: Surface) {
    if (session !== this.state.session || this.state.phase !== 'ready' || !this.belongs())
      throw new Error('Wait until R is ready in the selected project.');
    const revision = this.executionRevision;
    const filters = {'R Workspace': ['RData', 'rda'], 'All Files': ['*']};
    const file =
      action === 'load'
        ? (
            await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectMany: false,
              filters,
              openLabel: 'Load Workspace'
            })
          )?.[0]
        : await vscode.window.showSaveDialog({
            defaultUri: this.sessionFolder && vscode.Uri.joinPath(this.sessionFolder, '.RData'),
            filters,
            saveLabel: 'Save Workspace'
          });
    if (!file) return;
    const state = await fileState(file);
    if (action === 'load' && !state) throw new Error('The selected workspace file no longer exists.');
    const path = JSON.stringify(hostPath(file.fsPath));
    const code = action === 'load' ? `base::load(${path}, envir = .GlobalEnv)` : `base::save.image(file = ${path})`;
    await this.revealConsole();
    await this.run(code, undefined, session, panel, undefined, () => {
      if (this.executionRevision !== revision || !this.belongs() || (panel && !this.connected(panel)))
        throw new Error('The Environment changed. Choose the workspace file again.');
      verifyFile(file, state);
    });
  }

  /** Runs R's garbage collector `invisible(gc())` visibly in the Console. */
  async freeUnusedMemory(session: string, panel?: Surface) {
    if (session !== this.state.session || this.state.phase !== 'ready') throw new Error('R must be ready to run gc().');
    if (this.embedded) await this.openConsole();
    await this.run('invisible(gc())', undefined, session, panel);
  }

  activeSourceDocument(): vscode.TextDocument | undefined {
    return this.activeSourcePanel()?.doc;
  }

  private activeSourcePanel() {
    const tab = fileTab()?.input;
    if (!(tab instanceof vscode.TabInputCustom) || tab.viewType !== 'r4vs.workbench') return;
    for (const [panel, doc] of this.panels) {
      if (
        panel !== this.viewer &&
        isCurrent(panel) &&
        !doc.isClosed &&
        doc.uri.toString() === tab.uri.toString() &&
        this.belongs(doc)
      )
        return {panel, doc};
    }
  }

  /** Routes a Source code command directly to the active R4VS Source editor tab. */
  sendSourceCommand(action: SourceUiCommand, opts?: SourceCommandOptions) {
    const active = this.activeSourcePanel();
    if (!active) throw new Error('Select an R script or report in the R4VS editor first.');
    active.panel.reveal(active.panel.viewColumn);
    return active.panel.webview.postMessage({type: 'sourceCommand', action, ...opts}).then(posted => {
      if (!posted) throw new Error('Source editor is unavailable.');
    });
  }

  /** Asks the active Source webview's Rust engine to plan a Source action without mutating the document. */
  async planSourceAction(
    action: SourceActionKind,
    version: number,
    opts?: SourceCommandOptions,
    token?: vscode.CancellationToken
  ) {
    const active = this.activeSourcePanel();
    if (!active) throw new Error('Select an R script or report in the R4VS editor first.');
    const {panel, doc} = active;
    if (doc.version !== version || this.applying.has(panel))
      throw new Error('Source document version changed. Refresh session status and try again.');
    if (token?.isCancellationRequested) throw new Error('Cancelled.');
    // The native tool input can contain additional fields. Never forward its
    // session, routing fields or a caller-supplied request ID to the webview.
    const {title, newName, width, line, snippet, echo} = opts ?? {};
    const requestId = ++this.nextSourceAction;
    const reply = await new Promise<SourceActionPlan>((resolve, reject) => {
      const cleanup = () => {
        const entry = this.pendingSourceActions.get(requestId);
        if (!entry) return;
        this.pendingSourceActions.delete(requestId);
        clearTimeout(entry.timer);
        entry.cancel?.dispose();
      };
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error('Source editor did not respond in time.'));
      }, 5000);
      const cancel = token?.onCancellationRequested(() => {
        cleanup();
        reject(new Error('Cancelled.'));
      });
      this.pendingSourceActions.set(requestId, {
        panel,
        resolve: result => {
          cleanup();
          resolve(result);
        },
        reject: error => {
          cleanup();
          reject(error);
        },
        timer,
        cancel
      });
      void panel.webview
        .postMessage({type: 'sourceCommand', action, requestId, title, newName, width, line, snippet, echo})
        .then(
          posted => {
            if (!posted) this.pendingSourceActions.get(requestId)?.reject(new Error('Source editor is unavailable.'));
          },
          error => this.pendingSourceActions.get(requestId)?.reject(error)
        );
    });
    if (
      doc.isClosed ||
      this.activeSourcePanel()?.panel !== panel ||
      doc.version !== version ||
      reply.version !== version
    )
      throw new Error('Source document changed during planning. Refresh session status and try again.');
    if (!reply.ok) throw new Error(reply.error ?? 'Source action unavailable.');
    return {panel, doc, plan: reply};
  }

  /** Reads an explicit editor.tabSize setting (clamped 1..8), defaulting to R/RStudio's 2 spaces. */
  formatIndent(doc?: vscode.TextDocument) {
    const inspected = vscode.workspace.getConfiguration('editor', doc).inspect<number>('tabSize');
    const chosen =
      inspected?.workspaceFolderLanguageValue ??
      inspected?.workspaceLanguageValue ??
      inspected?.globalLanguageValue ??
      inspected?.workspaceFolderValue ??
      inspected?.workspaceValue ??
      inspected?.globalValue;
    return typeof chosen === 'number' && Number.isInteger(chosen) && chosen >= 1 && chosen <= 8 ? chosen : 2;
  }

  /** Reads the LF-normalized text of a UTF-16 offset range from a TextDocument. */
  sourceSlice(doc: vscode.TextDocument, from: number, to: number) {
    const range = new vscode.Range(sourcePosition(doc, from), sourcePosition(doc, to));
    return doc.getText(range).replaceAll('\r\n', '\n');
  }

  /** Applies a Rust-planned UTF-16 range edit via WorkspaceEdit so it works even while Chat has focus. */
  async applySourceEdit(
    panel: vscode.WebviewPanel,
    doc: vscode.TextDocument,
    version: number,
    from: number,
    to: number,
    replacement: string
  ) {
    if (doc.isClosed || doc.version !== version || !this.inFront(doc) || !this.belongs(doc) || this.applying.has(panel))
      throw new Error('Source changed before the edit. Review the document and try again.');
    if (!Number.isSafeInteger(from) || !Number.isSafeInteger(to) || from < 0 || to < from)
      throw new Error('Invalid Source edit range.');
    const range = new vscode.Range(sourcePosition(doc, from), sourcePosition(doc, to));
    if (!(await this.editSource(doc, range, replacement))) throw new Error('VS Code refused the Source edit.');
    if (doc.isClosed || doc.version !== version + 1)
      throw new Error('Source changed during the edit. Review the document before continuing.');
    return {version: doc.version, lineCount: doc.lineCount};
  }

  /** Navigates the active Source editor to a 0-based (line, column) via assistance::jump (preserving trail). */
  async jumpSource(
    panel: vscode.WebviewPanel,
    doc: vscode.TextDocument,
    version: number,
    line: number,
    column: number
  ) {
    if (doc.isClosed || doc.version !== version || !this.inFront(doc) || !this.belongs(doc))
      throw new Error('Source changed before navigation.');
    panel.reveal(panel.viewColumn, true);
    await panel.webview.postMessage({type: 'gotoLine', line, column});
  }

  private currentFeedback() {
    const tab = fileTab()?.input;
    if (!(tab instanceof vscode.TabInputCustom) || tab.viewType !== 'r4vs.workbench') return;
    for (const [panel, feedback] of this.feedback) {
      const doc = this.panels.get(panel);
      if (
        isCurrent(panel) &&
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
    if (isCurrent(panel)) this.sourceRevision++;
  }

  private selectedSource() {
    let active;
    for (const [panel, range] of this.sourceRanges) {
      const doc = this.panels.get(panel);
      if (!isCurrent(panel) || !doc || doc.isClosed || doc.version !== range.version || !this.belongs(doc)) continue;
      if (active) return;
      active = {doc, range};
    }
    return active;
  }

  get sourceId() {
    if (this.inFront(this.selectedSource()?.doc)) return this.sourceRevision;
  }

  private inFront(doc?: vscode.TextDocument) {
    const tab = fileTab()?.input;
    return (
      tab instanceof vscode.TabInputCustom &&
      tab.viewType === 'r4vs.workbench' &&
      tab.uri.toString() === doc?.uri.toString()
    );
  }

  /** Where the caret stands, as lines only. The names and the code stay in the document. */
  get caret() {
    const [shown, other] = [...this.places].filter(([panel]) => isCurrent(panel));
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

  private setPlace(panel: vscode.WebviewPanel, {version, line, offset, part}: Place) {
    const doc = this.panels.get(panel);
    const inside = (n: unknown) => Number.isSafeInteger(n) && Number(n) >= 1 && Number(n) <= doc!.lineCount;
    if (!doc || version !== doc.version) return;
    // A refused position must not leave the one before it.
    this.places.delete(panel);
    const whole = part == null || (part.length === 2 && part.every(inside) && part[0] <= line && line <= part[1]);
    if (!inside(line) || !whole || !Number.isSafeInteger(offset) || offset < 0)
      throw new Error('Invalid Source position.');
    this.places.set(panel, {version, line, offset, part: part ?? undefined});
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
  showChunk(doc: vscode.TextDocument, message: object, sender?: Surface) {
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
  private helpWindows = new Map<vscode.WebviewPanel, {ready: boolean; help?: HelpResult}>();
  private profileWindows = new Map<vscode.WebviewPanel, {ready: boolean; profile?: ProfileResult}>();
  private profiling = false;
  private lastProfile?: ProfileResult;
  private profileRevision = 0;
  private history: Command[] = [];

  private publishHistory() {
    this.revision++;
    this.broadcast({type: 'history', commands: this.history});
    this.broadcast({type: 'commandId', command: this.history.at(-1)?.id ?? null});
  }

  private state = {type: 'state', phase: 'off', label: '', session: '', keepConsole: false};
  private prompt?: {panel: Surface; id: number};
  private active?: Callback;
  // The execution R is evaluating, which any Console of the session may interrupt.
  private running?: {id: number; interrupting: boolean};
  interrupter?: (id: number) => Promise<void>;

  setRunning(id: number) {
    this.running = {id, interrupting: false};
  }
  private shinyId?: number;
  private objects: Binding[] = [];
  private expansion?: {name: string; env?: string; detail?: Detail; error?: string};
  private count = 0;
  private attached: string[] = [];
  private searchPath: string[] = [];
  private envObjects = new Map<string, Binding[]>();
  // The names that can join a plot with +.
  private layers: string[] = [];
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
    const doc = shareSource ? this.activeSourceDoc() : undefined;
    const project = this.sessionRoot();
    if (!project && !doc) return;
    return {
      project: project && hostFolder(project),
      source: doc && !doc.isUntitled ? hostFolder(vscode.Uri.joinPath(doc.uri, '..')) : undefined
    };
  }

  private activeSourceDoc() {
    const source = this.activeSourceDocument();
    if (source) return source;
    const editor = vscode.window.activeTextEditor?.document;
    if (editor && !editor.isClosed && this.belongs(editor)) return editor;
    const viewer = this.viewer && this.panels.get(this.viewer);
    if (viewer && !viewer.isClosed && this.viewer && isCurrent(this.viewer) && this.belongs(viewer)) return viewer;
  }

  private sessionDocument() {
    for (const doc of this.panels.values()) if (!doc.isClosed && this.belongs(doc)) return doc;
  }

  private sessionRoot(doc?: vscode.TextDocument) {
    return this.sessionFolder ?? vscode.workspace.workspaceFolders?.[0]?.uri ?? (doc ? projectFolder(doc) : undefined);
  }

  /** Sets the authoritative project or loose-script root for the live R session. */
  setSessionFolder(folder?: vscode.Uri) {
    this.sessionFolder = folder;
  }

  /** Whether this window has loaded any pane. */
  get hasPanes() {
    return this.views.size > 0;
  }

  /** The Console takes the questions of code that Source runs. */
  consoleSurface(fallback: Surface): Surface {
    return this.views.get('console')?.panel ?? fallback;
  }

  // A pane that can show something now.
  private ready(pane: PaneView) {
    const view = this.views.get(pane);
    return view?.ready ? view.panel : undefined;
  }

  private viewOf(panel: Surface) {
    const kind = this.viewKinds.get(panel);
    if (!kind || kind === 'source' || kind === 'data') return;
    const view = this.views.get(kind);
    return view?.panel === panel ? view : undefined;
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
    this.describeConsole();
    this.broadcast({type: 'directory', ...this.directory});
  }

  private describeConsole() {
    const {wd, stale} = this.directory;
    this.panes.describeConsole(wd ? `Working directory: ${wd}${stale ? ' (R cannot read it)' : ''}` : '');
  }

  /** Populates R's initial search path on startup ready so Environment and Copilot see it immediately. */
  setSearchPath(paths?: unknown) {
    if (!Array.isArray(paths) || !paths.every(p => typeof p === 'string')) return;
    this.searchPath = paths;
    this.broadcast({
      type: 'snapshot',
      snapshot: this.snapshot,
      objects: this.objects,
      count: this.count,
      attached: this.attached,
      searchPath: this.searchPath,
      layers: this.layers,
      command: this.history.at(-1)?.id
    });
  }

  /** The setwd() call for a Console bar choice. It runs visibly in the Console, like RStudio's. */
  async directoryCode(target: unknown, session: unknown, panel: Surface, doc?: vscode.TextDocument) {
    const check = () => {
      if (session !== this.state.session || !this.connected(panel, doc))
        throw new Error('The R session changed. The working directory was not changed.');
      if (this.active?.request?.kind === 'debug')
        throw new Error('R is paused in the debugger. The working directory was not changed.');
      if (this.state.phase !== 'ready') throw new Error('R is busy. The working directory was not changed.');
    };
    check();
    const activeDoc = doc ?? this.activeSourceDoc();
    let folder: vscode.Uri | undefined;
    if (target === 'project') folder = this.sessionRoot();
    else if (target === 'source') {
      if (!activeDoc || activeDoc.isUntitled) throw new Error('Save the script first. It has no folder yet.');
      folder = vscode.Uri.joinPath(activeDoc.uri, '..');
    } else if (target === 'choose') {
      [folder] =
        (await vscode.window.showOpenDialog({
          canSelectFolders: true,
          canSelectFiles: false,
          defaultUri: this.directory.wd ? vscode.Uri.file(this.directory.wd) : this.sessionRoot(activeDoc),
          openLabel: 'Set Working Directory',
          title: 'Choose Working Directory'
        })) ?? [];
      if (!folder) return;
      check();
    } else throw new Error('Unknown working directory choice.');
    if (!folder) throw new Error('Choose a folder on the workspace host, where R runs.');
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
  private failedRenders = new WeakMap<PlotSize, string>();
  private previewPanel?: Surface;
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
      (active.fromSource &&
        !vscode.workspace.getConfiguration('r4vs').get<string[]>('sharedSurfaces')?.includes('source')) ||
      active.sending ||
      active.request?.kind !== 'debug' ||
      !isCurrent(active.panel) ||
      !this.connected(active.panel, active.doc)
    )
      return;
    // The paused function can belong to a different file than the submitting editor.
    const paused = stopIn(active.request.scope);
    // Reopening the same URI can reuse the version number, but never the document.
    if (paused?.doc !== active.pausedDoc) {
      active.pausedDoc = paused?.doc;
      active.pausedRevision = (active.pausedRevision ?? 0) + 1;
    }
    const stop = [
      active.id,
      active.last,
      this.sourceRevision,
      active.doc?.version ?? 0,
      active.pausedRevision ?? 0,
      paused?.doc.version ?? 0
    ].join('/');
    return {
      stop,
      output: active.request.segment!,
      scope: active.request.scope,
      sourceChanged: paused?.changed,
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
        ...(kind === 'debug' && {segment, scope})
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
      vscode.window.showErrorMessage('Could not interrupt the detached Console. ' + errorMessage(error))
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

  checkPrompt(sender: Surface | undefined, id: number | undefined) {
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

  connected(panel: Surface, doc?: vscode.TextDocument) {
    const view = this.viewOf(panel);
    if (view) return view.ready && this.belongs(doc);
    const window =
      this.helpWindows.get(panel as vscode.WebviewPanel) ?? this.profileWindows.get(panel as vscode.WebviewPanel);
    if (window) return window.ready && this.belongs();
    if (panel === this.viewer)
      return (this.viewerConnected || this.panels.has(panel as vscode.WebviewPanel)) && this.belongs(doc);
    return !!doc && this.panels.get(panel as vscode.WebviewPanel) === doc && this.belongs(doc);
  }

  private currentHelp?: {
    topic: string;
    package?: string;
    search?: string;
    vignette?: string;
    version?: string;
    title?: string;
    hasExamples?: boolean;
    exampleCode?: string;
    html?: string;
  };
  private helpRevision = 0;

  private activeHelp() {
    for (const [panel, entry] of this.helpWindows) {
      if (entry.help && isCurrent(panel) && this.belongs()) return entry.help;
    }
    return this.currentHelp;
  }

  get helpTarget() {
    const current = this.activeHelp();
    if (!current) return undefined;
    const {topic, package: pkg, search, vignette, version, title, hasExamples} = current;
    return {
      topic: topic ?? '',
      ...(pkg !== undefined ? {package: pkg} : {}),
      ...(search !== undefined ? {search} : {}),
      ...(vignette !== undefined ? {vignette} : {}),
      ...(version !== undefined ? {version} : {}),
      ...(title !== undefined ? {title} : {}),
      hasExamples: Boolean(hasExamples)
    };
  }

  get helpRevisionId() {
    return this.helpRevision;
  }

  resolveHelpQuery(request?: HelpQuery): {
    topic: string;
    package?: string;
    search?: string;
    vignette?: string;
    implicit: boolean;
  } {
    const fallback = () => {
      const current = this.activeHelp();
      if (!current) throw new Error('No Help page is open. Pass help: {topic, package, search, or vignette}.');
      return {
        topic: current.topic ?? '',
        ...(current.package ? {package: current.package} : {}),
        ...(current.search ? {search: current.search} : {}),
        ...(current.vignette ? {vignette: current.vignette} : {}),
        implicit: true
      };
    };
    if (!request) return fallback();
    if (request.openInEditor !== undefined && typeof request.openInEditor !== 'boolean')
      throw new Error('help.openInEditor must be a boolean.');
    const trimOpt = (value: unknown, field: string) => {
      if (value === undefined) return undefined;
      if (typeof value !== 'string') throw new Error(`help.${field} must be a string.`);
      return value.trim();
    };
    let topic = trimOpt(request.topic, 'topic') ?? '';
    let pkg = trimOpt(request.package, 'package');
    const search = trimOpt(request.search, 'search');
    const vignette = trimOpt(request.vignette, 'vignette');
    if (pkg === '') pkg = undefined;
    if (search !== undefined && !search) throw new Error('help.search cannot be empty.');
    if (vignette !== undefined && !vignette) throw new Error('help.vignette cannot be empty.');
    if (search && (topic || vignette)) throw new Error('Pass help.search separately from topic or vignette.');
    if (vignette && topic) throw new Error('Pass help.vignette separately from topic.');
    if (!search && !vignette && !topic && !pkg) {
      if (this.activeHelp()) return fallback();
      throw new Error('Pass at least one of help.topic, help.package, help.search, or help.vignette.');
    }
    const at = topic.indexOf('::');
    if (at >= 0 && !pkg) {
      const p = topic.slice(0, at);
      if (p) pkg = p;
      topic = topic.slice(at + 2).replace(/^:+/, '');
    }
    return {
      topic,
      ...(pkg ? {package: pkg} : {}),
      ...(search ? {search} : {}),
      ...(vignette ? {vignette} : {}),
      implicit: false
    };
  }

  private helpTitle(help: HelpResult) {
    if (help.search) return `Help: ??${help.package ? `${help.package}::` : ''}${help.search}`;
    if (help.vignette) return `Help: ${help.package ? `${help.package} (${help.vignette})` : help.vignette}`;
    if (help.topic) return `Help: ${help.package ? `${help.package}::` : ''}${help.topic}`;
    if (help.package) return `Help: ${help.package}`;
    return 'R Help';
  }

  private helpPayload(help: HelpResult) {
    return {
      type: 'help',
      topic: help.topic ?? '',
      package: help.package,
      search: help.search,
      vignette: help.vignette,
      html: help.html,
      hasExamples: Boolean(help.hasExamples)
    };
  }

  private connectWindow<T extends {ready: boolean}>(
    panel: vscode.WebviewPanel,
    kind: 'help-window' | 'profile',
    windows: Map<vscode.WebviewPanel, T>,
    entry: T,
    payload: () => object | undefined,
    receive: (message: Record<string, unknown>) => Promise<void>
  ) {
    windows.set(panel, entry);
    const web = panel.webview;
    const config = vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rstudioBindings')) this.sendShortcuts(web);
      if (['r4vs', 'workbench.editor'].some(key => event.affectsConfiguration(key))) this.sendPreferences(web);
      if (event.affectsConfiguration('editor') || event.affectsConfiguration('terminal.integrated'))
        this.sendTypography(web);
    });
    const restore = () => {
      if (!entry.ready) return;
      if (!this.belongs()) {
        void web.postMessage({type: 'state', phase: 'off', label: '', session: ''});
        return;
      }
      void web.postMessage(this.panelState(panel));
      const data = payload();
      if (data) void web.postMessage(data);
    };
    const folders = vscode.workspace.onDidChangeWorkspaceFolders(restore);
    panel.onDidDispose(() => {
      windows.delete(panel);
      config.dispose();
      folders.dispose();
    });
    web.onDidReceiveMessage(async message => {
      if (!message || typeof message.type !== 'string') return;
      try {
        if (message.type === 'ready') {
          entry.ready = true;
          this.sendShortcuts(web, true);
          this.sendPreferences(web);
          this.sendTypography(web);
          restore();
        } else if (message.type === 'shortcuts') {
          await vscode.commands.executeCommand('r4vs.openShortcuts');
        } else if (!this.connected(panel)) {
          return;
        } else if (message.type === 'route') {
          await this.routeMessage(message);
        } else if (message.type === 'profile') {
          if (message.session === this.state.session && (message.action === 'start' || message.action === 'stop'))
            await this.profileOp?.(message.action, message.session, undefined, undefined, panel);
        } else {
          await receive(message);
        }
      } catch (error) {
        void vscode.window.showErrorMessage(errorMessage(error));
      }
    });
    web.html = this.page(web, kind);
  }

  private routeMessage({target, button, focus}: Record<string, unknown>) {
    if (target === 'source' || isPane(target))
      return this.routeTo(target, typeof button === 'string' ? button : undefined, focus === true);
  }

  async openHelpWindow(help?: HelpResult) {
    const page = help ?? this.activeHelp();
    if (!page?.html) throw new Error('No Help page is open.');
    const panel = this.viewPanel('r4vs.helpWindow', this.helpTitle(page), true);
    const entry: {ready: boolean; help?: HelpResult} = {ready: false, help: {...page}};
    this.connectWindow(
      panel,
      'help-window',
      this.helpWindows,
      entry,
      () => entry.help && this.helpPayload(entry.help),
      async message => {
        if (message.type === 'start') {
          await this.start();
          return;
        }
        if (message.type === 'help') {
          const {topic, package: name, search, vignette} = message;
          if (
            typeof topic !== 'string' ||
            (name !== undefined && typeof name !== 'string') ||
            (search !== undefined && typeof search !== 'string') ||
            (vignette !== undefined && typeof vignette !== 'string')
          )
            return;
          try {
            const res = await this.run(
              {help: {topic, package: name, search, vignette}},
              undefined,
              this.state.session,
              panel
            );
            if (!this.helpWindows.has(panel)) return;
            if (res.help) {
              this.helpRevision++;
              this.revision++;
              entry.help = res.help;
              panel.title = this.helpTitle(res.help);
              void panel.webview.postMessage(this.helpPayload(res.help));
              if (res.help.vignetteFile) {
                void this.showFile(vscode.Uri.file(res.help.vignetteFile)).catch(
                  error => void vscode.window.showErrorMessage(errorMessage(error))
                );
              }
            }
          } catch (error) {
            if (this.helpWindows.has(panel))
              void panel.webview.postMessage({
                type: 'help',
                topic,
                package: name,
                search,
                vignette,
                error: errorMessage(error)
              });
          }
          return;
        }
        if (message.type === 'helpAction' && message.action === 'examples') {
          if (this.state.phase !== 'ready' || message.session !== this.state.session || !entry.help?.exampleCode)
            return;
          await this.run(entry.help.exampleCode, undefined, message.session, panel);
          return;
        }
      }
    );
  }

  async showHelp(help: HelpResult, openVignetteFile = false, bumpRevision = false) {
    this.helpRevision++;
    if (bumpRevision) this.revision++;
    this.currentHelp = {
      topic: help.topic ?? '',
      package: help.package,
      search: help.search,
      vignette: help.vignette,
      version: help.version,
      title: help.title,
      hasExamples: Boolean(help.hasExamples),
      exampleCode: help.exampleCode,
      html: help.html
    };
    await this.deliver('help', this.helpPayload(help));
    if (openVignetteFile && help.vignetteFile) {
      void this.showFile(vscode.Uri.file(help.vignetteFile)).catch(
        error => void vscode.window.showErrorMessage(errorMessage(error))
      );
    }
  }

  disclosure(
    surface: 'console' | 'environment' | 'history' | 'help',
    options?: {includeCode?: boolean; historyFilter?: HistoryFilter; help?: HelpQuery; env?: string}
  ) {
    if (surface === 'help') {
      const target = this.resolveHelpQuery(options?.help);
      const what = target.search
        ? `full-text help.search("${target.search}")${target.package ? ` in package ${target.package}` : ''}`
        : target.vignette
          ? `vignette ${target.package ? `${target.package}::` : ''}${target.vignette}`
          : target.topic
            ? `Help topic ${target.package ? `${target.package}::` : ''}${target.topic}`
            : `package index for ${target.package}`;
      const openNote = options?.help?.openInEditor ? ' and open it in a standalone editor tab,' : '';
      return `Look up ${what} in the installed R library, display it in the Help pane,${openNote} and share the complete installed documentation text and package version with the model.`;
    }
    if (surface === 'history') {
      const scope = options?.historyFilter
        ? `${this.filteredHistory(options.historyFilter).length} matching of ${this.history.length}`
        : `all ${this.history.length}`;
      const changes = vscode.workspace.getConfiguration('r4vs').get<string[]>('sharedSurfaces')?.includes('environment')
        ? ' Includes names of created, modified and removed objects.'
        : '';
      return options?.includeCode
        ? `Share command code, origin, Source use, start time, elapsed time, R process CPU, plot page counts and status for ${scope} commands in this session.${changes} Output stays local.`
        : `Share origin, Source use, start time, elapsed time, R process CPU, plot page counts and status for ${scope} commands in this session.${changes} Code and output stay local.`;
    }
    if (surface === 'console')
      return `Share ${this.entries.length} recent Console entries including commands, output and errors.`;
    if (options?.env && options.env !== '.GlobalEnv') {
      const cached = this.envObjects.get(options.env);
      const countPart = cached ? `${cached.length} object descriptions` : 'object descriptions';
      return `Share the count and ${countPart} from attached environment "${options.env}", including field names and function arguments. Sample values stay local.`;
    }
    return `Share the count, expanded name and ${this.objects.length} object descriptions, including field names and function arguments. Sample values stay local.`;
  }

  private filteredHistory(filter?: HistoryFilter) {
    if (!filter) return this.history;
    const query = filter.query?.trim().toLowerCase();
    return this.history.filter(command => {
      if (filter.origin && command.origin !== filter.origin) return false;
      if (filter.status && command.status !== filter.status) return false;
      if (query && !command.text.toLowerCase().includes(query)) return false;
      return true;
    });
  }

  // The executable the running session started, empty for the default R.
  rPath = '';
  // One search per session, a failed one included, unless the bar's menu looks again.
  private installs?: Promise<RInstall[]>;
  private listed: RInstall[] = [];

  /** Lists R on the workspace host, so the bar and Copilot offer the same installations. */
  findR(rPath = this.rPath) {
    const search = findR(this.root, rPath).then(
      found => (this.listed = found),
      error => {
        if (this.installs === search) this.installs = undefined;
        throw error;
      }
    );
    this.installs = search;
    return search;
  }

  clearRInstalls() {
    this.installs = undefined;
  }

  /** What a confirmed restart may do, or a refusal when the session or Environment the user saw changed. */
  restartTarget(
    message: {session?: unknown; count?: unknown; path?: unknown},
    panel?: Surface,
    doc?: vscode.TextDocument
  ) {
    if (!this.state.session || message.session !== this.state.session || (panel && !this.connected(panel, doc)))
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

  get connectionObjects() {
    return this.objects.filter(o => o.dbi).map(o => ({name: o.name, driver: o.kind}));
  }

  rInstalls() {
    return this.installs ?? this.findR();
  }

  /** The rm() call the user confirmed, or a refusal when the Environment they saw is no longer current. */
  clearCode(message: Record<string, unknown>, panel: Surface, doc?: vscode.TextDocument) {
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

  checkObject(name: string, env?: string) {
    const list = env && env !== '.GlobalEnv' ? (this.envObjects.get(env) ?? undefined) : this.objects;
    if (env && env !== '.GlobalEnv') {
      if (this.searchPath.length && !this.searchPath.includes(env))
        throw new Error(`Environment "${env}" is not on the R search path.`);
      if (!list) return;
    }
    const index = (list ?? this.objects).findIndex(item => item.name === name);
    if (index < 0) throw new Error('Object unavailable in this Environment window.');
    const item = (list ?? this.objects)[index];
    if (!item || !(item.length != null || item.rows != null || item.s4 === true || item.model === true))
      throw new Error('No safe preview for this binding.');
  }

  get envSearchPath(): readonly string[] {
    return this.searchPath;
  }

  publishEnv(session: string, env: EnvInventoryResult) {
    this.envObjects.set(env.name, env.objects);
    this.broadcast({type: 'env', session, name: env.name, objects: env.objects, count: env.count});
  }

  private installedPackages: InstalledPackage[] = [];

  get attachedPackages(): readonly string[] {
    return this.attached;
  }

  installedPackage(name: string): InstalledPackage | undefined {
    return this.installedPackages.find(p => p.name === name);
  }

  publishPackages(session: string, packages: InstalledPackage[]) {
    this.installedPackages = packages;
    this.broadcast({type: 'packages', session, packages});
  }

  private showObject(expansion?: Workbench['expansion']) {
    this.expansion = expansion;
    this.broadcast({type: 'detail', ...expansion});
  }

  async expand(name: string, read: () => Promise<Result>, origin: 'user' | 'agent', env?: string) {
    const scopeEnv = env && env !== '.GlobalEnv' ? env : undefined;
    const target = scopeEnv ? {name, env: scopeEnv} : {name};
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
              ...(detail.stats ? {stats: detail.stats} : {}),
              fields: detail.fields.slice(0, 24).map(field => ({
                ...field,
                preview: field.preview.length > 160 ? field.preview.slice(0, 160) + '…' : field.preview
              }))
            };
      this.showObject(scopeEnv ? {name, env: scopeEnv, detail: preview} : {name, detail: preview});
      return {name, ...(scopeEnv ? {env: scopeEnv} : {}), ...detail};
    } catch (error) {
      if (this.expansion === target)
        this.showObject(
          scopeEnv ? {name, env: scopeEnv, error: errorMessage(error)} : {name, error: errorMessage(error)}
        );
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

  private showView(view: 'zoom' | 'preview', keep: boolean) {
    const panel = view === 'zoom' ? this.zoom : this.previewPanel;
    if (panel && this.plotSizes.has(view)) void panel.webview.postMessage(this.viewMessage(view, keep));
  }

  private showViews(keep = false) {
    this.showView('zoom', keep);
    this.showView('preview', keep);
  }

  private async replay(
    plot: Plot,
    size: PlotSize,
    doc: vscode.TextDocument | undefined,
    pane: boolean,
    draw?: (command: Query) => Promise<Result & {image?: Uint8Array}>
  ) {
    const query: Query = {render: {plot: plot.id, ...size, pane}};
    const {image, render, error} = await (draw ? draw(query) : this.run(query, doc, this.state.session));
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
    const doc = this.sessionDocument();
    if (!doc && !this.ready('plots') && !this.ready('export')) return;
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
            if (this.failedRenders.get(size) === plot.id) continue;
            const current = () => plot === this.plots[this.plotIndex] && this.plotSizes.get(view) === size;
            const pending = this.replay(plot, size, doc, view === 'pane');
            if (view === 'pane') this.paneRender = {plot, size, image: pending};
            let image;
            try {
              image = await pending;
            } catch (error) {
              if (!current()) continue;
              if (error instanceof BusyError) {
                // Execution has priority. The finished run requests the latest size.
                if (!this.plotMessage().png)
                  this.broadcast({type: 'plotStatus', text: 'Waiting for R to finish before drawing this page…'});
                return;
              }
              this.failedRenders.set(size, plot.id);
              this.broadcast({type: 'plotStatus', text: errorMessage(error)});
              // A device failure at one size must not strand the other views.
              continue;
            } finally {
              if (view === 'pane') this.paneRender = undefined;
            }
            if (!current()) continue;
            this.failedRenders.delete(size);
            if (view === 'pane') {
              plot.png = image;
              plot.size = size;
              plot.shared = false;
              this.broadcast(this.plotMessage());
            } else {
              this.plotViews.set(view, {plot, png: image, size});
              this.showView(view, false);
            }
          }
        } while (this.renderAgain);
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
    if (view !== 'pane') this.showView(view, true);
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

  // Like RStudio's Save Plot as Image: a dialog over the whole window.
  private async openExport() {
    const shown = this.views.get('export')?.panel;
    if (shown) return shown.reveal();
    await this.panes.openExport();
  }

  registerExport() {
    return vscode.window.registerCustomEditorProvider(
      exportEditor,
      {
        openCustomDocument: uri => ({uri, dispose() {}}),
        resolveCustomEditor: (_, panel) => this.connectPane('export', panel)
      } satisfies vscode.CustomReadonlyEditorProvider,
      {webviewOptions: {retainContextWhenHidden: true}}
    );
  }

  private viewPanel(type: string, title: string, retainContextWhenHidden = false) {
    const panel = vscode.window.createWebviewPanel(type, title, fileGroup()?.viewColumn ?? vscode.ViewColumn.Active, {
      enableScripts: true,
      retainContextWhenHidden,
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
    if (!closed && panel.active) await vscode.commands.executeCommand('workbench.action.moveEditorToNewWindow');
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
      return {type: 'chunkPlot', id, plot, error: errorMessage(error), busy: error instanceof BusyError};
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
    if (!Object.hasOwn(plotFormats, format)) throw new Error('Unsupported image format.');
    const {exported, error} = await run({export: {plot: target.id, format, ...checkPlotSize(size), path: file.fsPath}});
    if (error || !exported) throw new Error(error ?? 'R did not export the plot.');
    const written = await vscode.workspace.fs.stat(file);
    if (written.size !== exported.bytes || !written.size)
      throw new Error('The exported file is missing or incomplete.');
    const name = path.basename(file.fsPath);
    const by = origin === 'agent' ? 'Copilot saved' : 'Saved';
    const dpi = Math.round(size.scale * 96);
    this.broadcast({
      type: 'plotStatus',
      text: `${by} ${name} · ${size.width} × ${size.height} ${plotFormats[format]} · ${dpi} dpi`
    });
    return {path: file.fsPath, bytes: written.size, format, width: size.width, height: size.height, dpi, origin};
  }

  /** Whether a saved plot opens in VS Code. The desktop's own program is out of reach from a remote or web client. */
  staysInCode(uri: vscode.Uri) {
    const remote = !!vscode.env.remoteName || vscode.env.uiKind === vscode.UIKind.Web;
    return remote || opensInCode(uri.path, vscode.extensions.all);
  }

  /** Open a saved plot file in VS Code, or in the system viewer when VS Code cannot show it. */
  async showFile(uri: vscode.Uri) {
    if (uri.scheme !== 'file') throw new Error('R4VS opens saved plot files from the workspace host only.');
    if (this.staysInCode(uri)) {
      await vscode.commands.executeCommand('vscode.open', uri, {viewColumn: fileGroup()?.viewColumn});
      return;
    }
    if (!(await vscode.env.openExternal(vscode.Uri.file(uri.fsPath)))) throw new Error('Could not open ' + uri.fsPath);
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

  async inspectPlot(
    move: 'previous' | 'next' | undefined,
    includeCode: boolean,
    recheck: () => void,
    draw?: (command: Query) => Promise<Result & {image?: Uint8Array}>
  ) {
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
      const doc = this.sessionDocument();
      if (!size || (!doc && !this.ready('plots'))) throw new Error('Open Plots to draw this page.');
      const pending = this.paneRender;
      bytes = await (pending?.plot === plot && pending.size === pane
        ? pending.image
        : this.replay(plot, size, doc, false, draw));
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
    panel: Surface,
    message: {id: number; format: PlotFormat; width: number; height: number; dpi: number; name: unknown; open: unknown},
    doc?: vscode.TextDocument
  ) {
    const current = this.currentPlot(message.id);
    const {format, name} = message;
    if (!Object.hasOwn(plotFormats, format)) throw new Error('Unsupported image format.');
    const size = checkPlotResolution(message.width, message.height, message.dpi);
    if (typeof name !== 'string' || name !== path.win32.basename(name))
      throw new Error('Enter a file name without a folder.');
    checkPlotFile([name], format);
    const folder = this.plotFolder(doc);
    if (!folder) throw new Error('Open a project folder before saving plots.');
    const file = vscode.Uri.joinPath(folder, name);
    const session = this.state.session;
    const existing = await fileState(file);
    if (existing) {
      const answer = await vscode.window.showWarningMessage(
        `Replace ${name}?`,
        {modal: true, detail: `${name} already exists in ${folderLabel(folder)}.`},
        'Replace'
      );
      if (answer !== 'Replace') return {cancelled: true};
    }
    const currentTarget = () =>
      this.connected(panel, doc) &&
      session === this.state.session &&
      this.selectionRevision === message.id &&
      this.plots[this.plotIndex] === current &&
      folder.toString() === this.plotFolder(doc)?.toString();
    if (!currentTarget()) throw new Error('Plot or destination changed. Nothing was exported.');
    await this.exportPlot(current, format, size, file, 'user', command =>
      this.run(command, doc, session, panel, undefined, () => {
        if (!currentTarget()) throw new Error('Plot or destination changed. Nothing was exported.');
        verifyFile(file, existing);
      })
    );
    if (message.open === true && currentTarget())
      try {
        // Never dispose a replacement dialog if the user closed this one while R drew the plot.
        if (this.views.get('export')?.panel === panel) panel.dispose();
        await this.showFile(file);
      } catch (error) {
        // The file is saved, so the dialog closes and the status says why it could not be opened.
        const reason = errorMessage(error);
        this.broadcast({type: 'plotStatus', text: `Saved ${name}, but it could not be opened. ${reason}`});
      }
    return {};
  }

  // The folder chosen with Browse, for each project. Another project starts in its own folder.
  private chosenFolders = new Map<string, vscode.Uri>();
  private plotFolder(doc?: vscode.TextDocument) {
    const project = this.sessionRoot(doc);
    return project && (this.chosenFolders.get(project.toString()) ?? project);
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
        const reason = errorMessage(error);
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

  private async plotAction(message: {action: string; id: number}, panel: Surface) {
    if (!Number.isSafeInteger(message.id)) throw new Error('Missing plot selection.');
    this.currentPlot(message.id);
    const {action} = message;
    if (action === 'zoom') return this.openZoom();
    if (action === 'openExport') return this.openExport();
    if (action === 'clear') {
      const revision = this.revision;
      const {session} = this.state;
      const {title, detail} = this.plotRemoval('selected');
      const answer = await vscode.window.showWarningMessage(title, {modal: true, detail}, 'Remove');
      if (answer !== 'Remove') return;
      const doc = this.panels.get(panel as vscode.WebviewPanel);
      if (!isCurrent(panel) || !this.connected(panel, doc) || session !== this.state.session)
        throw new Error('The original plot or editor is no longer active.');
      await this.removePlots('selected', revision, 'user', command => this.run(command, doc, session, panel));
    } else if (action === 'prev' || action === 'next') {
      this.selectPlot(this.plotTarget(action === 'prev' ? 'previous' : 'next').index);
    }
  }
  private layoutStarted = false;
  private layoutRun?: Promise<void>;
  private autoStart = true;
  private viewer?: vscode.WebviewPanel;
  private window?: Table;
  private refresh?: 'loading' | 'failed' | {table: Table; selection: Selection};
  private selection: Selection = {search: '', down: false, filters: []};
  private generation = 0;

  get viewId() {
    return this.viewer &&
      (this.panels.has(this.viewer) || this.viewerConnected) &&
      this.window &&
      (!this.refresh || this.refresh === 'failed')
      ? this.generation
      : undefined;
  }

  /** The selected plot in a tab or window of its own is what the user works with. */
  get plotActive() {
    return [this.zoom, this.views.get('export')?.panel].some(panel => panel && isCurrent(panel)) && this.belongs();
  }

  /** A standalone Help editor tab belongs to the live R session while it is active. */
  get helpActive() {
    return [...this.helpWindows.keys()].some(panel => isCurrent(panel)) && this.belongs();
  }

  /** A standalone R Profiler editor tab belongs to the live R session while it is active. */
  get profileActive() {
    return [...this.profileWindows.keys()].some(panel => isCurrent(panel)) && this.belongs();
  }

  get profileStatus() {
    return {
      active: this.profiling,
      ...(this.lastProfile
        ? {
            revision: this.profileRevision,
            measured: this.lastProfile.measured,
            source: this.lastProfile.source,
            samplingTimeSec: this.lastProfile.samplingTimeSec ?? 0,
            totalSamples: this.lastProfile.totalSamples ?? 0,
            gcSamples: this.lastProfile.gcSamples ?? 0,
            totalMemMb: this.lastProfile.totalMemMb ?? 0,
            topFunction: this.lastProfile.bySelf?.[0]?.name
          }
        : {})
    };
  }

  get latestProfile() {
    return this.lastProfile;
  }

  setProfiling(active: boolean) {
    if (this.profiling !== active) this.revision++;
    this.profiling = active;
  }

  recordProfile(profile: ProfileResult) {
    this.profiling = false;
    this.lastProfile = profile;
    this.profileRevision++;
    this.revision++;
    const title = `R Profile · ${Math.round((profile.samplingTimeSec ?? 0) * 1000)} ms`;
    for (const [panel, entry] of this.profileWindows) {
      entry.profile = profile;
      panel.title = title;
      if (entry.ready && this.belongs()) {
        void panel.webview.postMessage({type: 'profile', ...profile});
      }
    }
  }

  async openProfileWindow(profile?: ProfileResult) {
    const data = profile ?? this.lastProfile;
    if (!data) throw new Error('No profile has been recorded yet.');
    const ms = Math.round((data.samplingTimeSec ?? 0) * 1000);
    const title = `R Profile · ${ms} ms`;
    const panel = this.viewPanel('r4vs.profileWindow', title, true);
    const entry: {ready: boolean; profile?: ProfileResult} = {ready: false, profile: data};
    this.connectWindow(
      panel,
      'profile',
      this.profileWindows,
      entry,
      () => entry.profile && {type: 'profile', ...entry.profile},
      async message => {
        const {file, line} = message;
        if (
          message.type !== 'gotoFile' ||
          typeof file !== 'string' ||
          typeof line !== 'number' ||
          !Number.isSafeInteger(line) ||
          line < 1
        )
          return;
        const profile = entry.profile;
        if (
          !profile ||
          !(
            profile.files?.some(f => f.path === file) ||
            profile.byLine?.some(row => row.file === file) ||
            profile.spans?.some(span => span.locs?.some(loc => loc?.file === file))
          )
        )
          return;
        if (!existsSync(file)) throw new Error('The profiled file no longer exists.');
        await this.openFileAt(vscode.Uri.file(file), line - 1);
      }
    );
  }

  get viewerActive() {
    // A viewer that still loads is the user's place too. It has no viewId until it is connected.
    return !!this.viewer && isCurrent(this.viewer) && this.belongs(this.panels.get(this.viewer));
  }

  inspect(surface: string, options?: {includeCode?: boolean; historyFilter?: HistoryFilter}) {
    switch (surface) {
      case 'history': {
        const environment = vscode.workspace
          .getConfiguration('r4vs')
          .get<string[]>('sharedSurfaces')
          ?.includes('environment');
        return {
          commands: this.filteredHistory(options?.historyFilter)
            .map(({id, origin, fromSource, started, durationMs, cpuMs, plotPages, status, changes, text}) => ({
              id,
              origin,
              fromSource,
              started,
              durationMs,
              cpuMs,
              plotPages,
              status,
              ...(environment && changes ? {changes} : {}),
              ...(options?.includeCode ? {text} : {})
            }))
            .reverse()
        };
      }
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
        const objects = this.objects.map(({name, kind, rows, cols, length, preview, bytes, s4}) => ({
          name,
          kind,
          rows,
          cols,
          length,
          preview,
          ...(bytes !== undefined ? {bytes} : {}),
          ...(s4 ? {s4} : {})
        }));
        const expanded = objects.find(item => !this.expansion?.env && item.name === this.expansion?.name)?.name;
        return {count: this.count, objects, expanded, searchPath: this.searchPath};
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

  dataExportTarget() {
    if (this.viewId === undefined || !this.window || this.refresh)
      throw new Error('Refresh the table before exporting.');
    return {
      title: this.window.title,
      rows: this.window.rows,
      total: this.window.total,
      cols: this.window.cols,
      selection: this.selection
    };
  }

  async exportData(
    format: DataFormat,
    file: vscode.Uri,
    origin: 'user' | 'agent',
    execute: (command: Query) => Promise<Result>
  ) {
    const view = this.viewId;
    const viewer = this.viewer;
    const session = this.state.session;
    const request = this.fullTableRequest();
    const {rows, cols} = this.dataExportTarget();
    const verify = () => {
      if (this.viewer !== viewer || this.viewId !== view || this.state.session !== session || this.refresh)
        throw new Error('The session or Data Viewer changed during export. Check the destination before retrying.');
    };
    const notify = (msg: {type: 'dataExported'; busy: boolean; message?: string; error?: string}) => {
      if (viewer && this.viewer === viewer) void viewer.webview.postMessage(msg);
    };
    notify({type: 'dataExported', busy: true});
    let tempDir: string | undefined;
    try {
      await vscode.workspace.fs.createDirectory(vscode.Uri.joinPath(file, '..'));
      verify();
      if (file.scheme !== 'file') tempDir = mkdtempSync(path.join(tmpdir(), 'r4vs-data-export-'));
      const destination = tempDir ? path.join(tempDir, `export.${format}`) : file.fsPath;
      const {exported, error} = await execute({table: {...request, export: {path: hostPath(destination), format}}});
      if (error) throw new Error(error);
      if (
        !exported?.path ||
        !exported.bytes ||
        exported.rows !== rows ||
        exported.cols !== cols ||
        exported.format !== format
      )
        throw new Error('The export result does not match the requested table.');
      verify();
      if (tempDir) await vscode.workspace.fs.copy(vscode.Uri.file(destination), file, {overwrite: true});
      const {bytes} = exported;
      if ((await vscode.workspace.fs.stat(file)).size !== bytes) throw new Error('The exported file is incomplete.');
      verify();
      const by = origin === 'agent' ? 'Copilot exported' : 'Exported';
      notify({
        type: 'dataExported',
        busy: false,
        message: `${by} ${rows} row${rows === 1 ? '' : 's'} × ${cols} col${cols === 1 ? '' : 's'} (${dataFormats[format]})`
      });
      return {path: file.fsPath, format, rows, cols, bytes};
    } catch (error) {
      notify({type: 'dataExported', busy: false, error: errorMessage(error)});
      throw error;
    } finally {
      if (tempDir) rmSync(tempDir, {recursive: true, force: true});
    }
  }

  private async refreshTable(panel: vscode.WebviewPanel, doc: vscode.TextDocument | undefined, request: Window) {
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

  // Column headers show how the matching rows are distributed. The cells never wait for them.
  private async columnSummaries(
    panel: vscode.WebviewPanel,
    doc: vscode.TextDocument | undefined,
    {request, cols, search, filters}: {request: number; cols: number[]; search: string; filters: Filter[]}
  ) {
    const reply = (value: {summaries?: object[]; error?: string}) =>
      panel.webview.postMessage({type: 'summaries', request, ...value});
    try {
      if (!Array.isArray(cols) || !cols.length || !cols.every(n => Number.isInteger(n) && n >= 0 && n < 2 ** 31))
        throw new Error('Invalid table columns.');
      const selection = tableSelection({search, filters, down: false});
      const {table} = await this.run(
        {table: {row: 0, col: 0, ...selection, summaries: cols}},
        doc,
        this.state.session,
        panel
      );
      if (this.viewer === panel) void reply({summaries: table?.summaries ?? []});
    } catch (error) {
      // The table itself is intact. Its headers keep the names and types and drop the old bars.
      if (this.viewer === panel) void reply({error: errorMessage(error)});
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

  private showTable(table: Table, doc?: vscode.TextDocument) {
    this.generation++;
    this.refresh = undefined;
    this.window = table;
    this.selection = {search: '', down: false, filters: []};
    const title = 'View: ' + table.title;
    if (this.viewer) {
      this.viewer.title = title;
      this.viewer.reveal(this.viewer.viewColumn);
      if (this.panels.has(this.viewer) || this.viewerConnected)
        void this.viewer.webview.postMessage({type: 'table', table});
      return;
    }
    const source = doc && [...this.panels].find(([panel, file]) => file === doc && panel.visible);
    const panel = vscode.window.createWebviewPanel(
      'r4vs.data',
      title,
      source?.[0].viewColumn ?? fileGroup()?.viewColumn ?? vscode.ViewColumn.Active,
      {retainContextWhenHidden: true}
    );
    this.viewer = panel;
    panel.iconPath = new vscode.ThemeIcon('table');
    this.connect(doc, panel, 'data');
  }

  constructor(
    private readonly root: vscode.Uri,
    private readonly belongs: (doc?: vscode.TextDocument) => boolean,
    private readonly start: (doc?: vscode.TextDocument) => Promise<void>,
    private readonly run: (
      command: string | Query | ConsoleInput,
      doc: vscode.TextDocument | undefined,
      session: string,
      sender?: Surface,
      token?: vscode.CancellationToken,
      verify?: () => void
    ) => Promise<Result & {image?: Uint8Array}>,
    private readonly stopApp: () => Promise<void>,
    private readonly control: (command: ConsoleResponse, origin: 'user' | 'agent') => Promise<void>,
    private readonly build: Build,
    private readonly jobs: Jobs,
    private readonly sourceFiles: string,
    private readonly nextCommandId: () => number,
    // Ends the session and starts R again. rPath selects another R, null the default one.
    private readonly restart?: (rPath?: string | null) => Promise<void>,
    private readonly runBuild?: (
      action: BuildAction,
      session: string,
      revision: number,
      count?: number
    ) => Promise<unknown>,
    private readonly importJob?: (
      id: string,
      session: string,
      target?: 'global' | 'env',
      envName?: string
    ) => Promise<unknown>,
    private readonly profileOp?: (
      action: 'run' | 'start' | 'stop',
      session: string,
      code?: string,
      doc?: vscode.TextDocument,
      sender?: Surface
    ) => Promise<unknown>
  ) {}

  /** Selects a pane, and presses a button in it. The page knows which ones exist. */
  async routeTo(target: 'source' | Pane, button?: string, focus = false) {
    if (target !== 'source') return this.deliver(target, {type: 'route', pane: target, button, focus}, focus);
    const candidates =
      button === 'profile-run'
        ? [...this.panels.keys()].filter(p => p !== this.viewer)
        : [this.viewer, ...this.panels.keys()];
    const panel = candidates.find(panel => panel && isCurrent(panel));
    if (!panel) {
      if (button === 'profile-run') throw new Error('Select an R script or report to profile.');
      return this.panes.focusFiles();
    }
    panel.reveal(panel.viewColumn);
    if (focus || button) void panel.webview.postMessage({type: 'route', ...(button ? {button} : {}), focus});
  }

  /** Shows a pane and hands it a message, which waits until the pane has loaded. */
  private async deliver(pane: Pane, message: object, focus = false) {
    const panel = this.ready(pane);
    if (panel) void panel.webview.postMessage(message);
    else this.waiting.set(pane, [...(this.waiting.get(pane) ?? []), message]);
    await this.panes.show(pane, focus);
  }

  recallConsole(text: string, focus: boolean, id?: number) {
    return this.deliver('console', {type: 'recall', id, text, focus}, focus);
  }

  // Code from Source needs the Console for its questions, also when its tab has not been open yet.
  private async openConsole() {
    if (this.ready('console')) return;
    const loaded = new Promise<void>(resolve => {
      const wait = this.loaded.event(pane => {
        if (pane !== 'console') return;
        wait.dispose();
        resolve();
      });
    });
    await this.panes.show('console');
    await loaded;
  }

  clearConsole() {
    if (!this.state.session) return;
    this.revision++;
    this.entries = [];
    this.broadcast({type: 'clear'});
  }

  // A new page of the shown report arrives by itself, so only another report needs its page here.
  private syncViewer() {
    const viewer = this.ready('viewer');
    if (!viewer) return;
    const active = this.report;
    if (active) active.publishTo(viewer.webview, active !== this.shownReport);
    else if (this.shownReport) void viewer.webview.postMessage({type: 'preview', active: false});
    this.shownReport = active;
  }

  private sendShortcuts(web: vscode.Webview, opening = false) {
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
    if (!opening || bindings.length) void web.postMessage({type: 'shortcuts', bindings});
  }

  private sendPreferences(web: vscode.Webview) {
    const settings = vscode.workspace.getConfiguration('r4vs');
    void web.postMessage({
      type: 'preferences',
      tabLine: hasTabLine(),
      keys: settings.get('rstudioKeys'),
      nativePipe: settings.get('nativePipe'),
      sharing: !!settings.get('agentTools') && !!settings.get<string[]>('sharedSurfaces')?.includes('plot')
    });
  }

  // VS Code gives a webview the editor's font but none of these.
  private sendTypography(web: vscode.Webview, doc?: vscode.TextDocument, isReport = false) {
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
    void web.postMessage({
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
      wordWrap: chosen || !isReport ? editor.get('wordWrap') : 'on',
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
  }

  private restoreSurface(surface: Surface, kind: ViewKind, doc?: vscode.TextDocument) {
    const send = (message: object) => void surface.webview.postMessage(message);
    send(this.panelState(surface));
    if (kind === 'console') {
      send({type: 'shiny', id: this.shinyId});
      for (const entry of this.entries) send(entry);
      send({type: 'directory', ...this.directory});
    }
    // A command can remain in the transcript after deletion from History.
    if (kind === 'console' || kind === 'history') send({type: 'history', commands: this.history});
    if (kind === 'data') {
      if (typeof this.refresh === 'object') {
        send({type: 'table', ...this.refresh.selection, table: this.refresh.table, generation: this.generation});
      } else if (this.window) {
        send({type: 'table', ...this.selection, table: this.window, failed: this.refresh === 'failed'});
      } else send({type: 'refresh'});
    } else {
      send({
        type: 'snapshot',
        snapshot: this.snapshot,
        objects: this.objects,
        count: this.count,
        attached: this.attached,
        ...(this.searchPath.length ? {searchPath: this.searchPath} : {}),
        layers: this.layers,
        command: this.history.at(-1)?.id
      });
    }
    if (kind === 'environment' && this.expansion) send({type: 'detail', ...this.expansion});
    if (kind === 'plots' && this.plotId) send(this.plotMessage());
    if (kind === 'export') {
      if (this.plotId) send({...this.plotMessage(), png: undefined});
      const {width, height, scale} = this.plotSizes.get('pane') ?? {width: 672, height: 504, scale: 1};
      const [paneWidth, paneHeight] = [width, height].map(n => Math.max(1, Math.round(n / scale)));
      send({type: 'exportOpen', settings: this.exportSettings, width: paneWidth, height: paneHeight});
    }
    if (kind === 'build') send(this.build.message());
    if (kind === 'jobs') send(this.jobs.message());
    if (kind === 'viewer') {
      this.shownReport = undefined;
      this.syncViewer();
    }
    if (isPane(kind)) send({type: 'route', pane: kind});
    if (kind === 'source' && doc && this.chunked.has(surface as vscode.WebviewPanel)) {
      const chunks = this.restoredChunks(doc);
      if (chunks.length) send({type: 'chunks', chunks});
    }
    if (kind === 'source' && doc) {
      const bps = this.breakpoints.get(doc.uri.toString());
      if (bps) send({type: 'breakpoints', ...bps});
      const pending = this.pendingGoto.get(doc.uri.toString());
      if (pending) {
        this.pendingGoto.delete(doc.uri.toString());
        send({type: 'gotoLine', line: pending.line, column: pending.column});
      }
    }
  }

  buildChanged(message: object) {
    this.broadcast(message);
  }

  jobsChanged(message: object) {
    this.setTabLine('r4vs.finishedJobs', this.jobs.anyFinished);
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
    void this.runLayout(panel).catch(error => vscode.window.showWarningMessage('R4VS layout: ' + errorMessage(error)));
  }

  async applyLayout() {
    this.layoutStarted = true;
    await this.runLayout([...this.panels.keys()].find(isCurrent));
  }

  private runLayout(panel?: vscode.WebviewPanel) {
    return (this.layoutRun ??= this.layout(panel).finally(() => (this.layoutRun = undefined)));
  }

  private async layout(panel?: vscode.WebviewPanel) {
    const first = await this.panes.arrange();
    const commands = await vscode.commands.getCommands(true);
    if (commands.includes('workbench.action.moveSideBarLeft'))
      await vscode.commands.executeCommand('workbench.action.moveSideBarLeft');
    const moved =
      commands.includes('vscode.moveViews') &&
      (await vscode.commands
        .executeCommand('vscode.moveViews', {
          viewIds: ['workbench.panel.chat.view.copilot'],
          destinationId: 'workbench.view.extension.r4vs-chat'
        })
        .then(
          () => true,
          () => false
        ));
    // Without Chat the other side bar is empty. Later it is the user's.
    if (first && moved) await vscode.commands.executeCommand('workbench.action.closeAuxiliaryBar');
    if (panel?.visible) panel.reveal(panel.viewColumn);
    else await this.panes.focusFiles();
    if (!moved) throw new Error('Use View: Move View to place Chat in the primary side bar.');
  }

  private connectPane(kind: PaneView, panel: Surface) {
    const owner = ++this.nextOwner;
    const view: View = {panel, owner, ready: false};
    this.views.set(kind, view);
    this.viewKinds.set(panel, kind);
    const web = panel.webview;
    web.options = {
      enableScripts: true,
      localResourceRoots: (kind === 'terminal'
        ? ['out', 'resources', 'node_modules/@xterm']
        : ['out', 'resources']
      ).map(dir => vscode.Uri.joinPath(this.root, dir))
    };
    const terminal = kind === 'terminal' ? new EmbeddedTerminal(web, this.root, () => this.sessionRoot()) : undefined;
    const releasePrompt = () => {
      if (this.active?.panel === panel) this.releaseCallback();
      if (this.prompt?.panel !== panel) return;
      void this.run({owner, cancel: this.prompt.id}, undefined, this.state.session, panel).catch(error =>
        vscode.window.showErrorMessage('Could not release the Console prompt. ' + errorMessage(error))
      );
    };
    const config = vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rstudioBindings')) this.sendShortcuts(web);
      if (['r4vs', 'workbench.editor'].some(key => event.affectsConfiguration(key))) this.sendPreferences(web);
      if (
        ['editor.wordWrap', 'terminal.integrated'].some(key => event.affectsConfiguration(key)) ||
        event.affectsConfiguration('editor')
      )
        this.sendTypography(web);
    });
    const shown = panel.onDidChangeViewState(() => {
      if (panel.visible && view.ready) void web.postMessage({type: 'route', pane: kind});
    });
    const files =
      kind === 'viewer'
        ? [
            vscode.window.tabGroups.onDidChangeTabs(() => this.syncViewer()),
            vscode.window.tabGroups.onDidChangeTabGroups(() => this.syncViewer())
          ]
        : [];
    let detached = false;
    const folders = vscode.workspace.onDidChangeWorkspaceFolders(() => {
      if (!view.ready) return;
      if (this.belongs()) {
        if (detached) this.restoreSurface(panel, kind);
        detached = false;
        return;
      }
      terminal?.close();
      detached = true;
      releasePrompt();
      void web.postMessage({type: 'state', phase: 'off', session: '', label: '', preserveDraft: true});
    });
    panel.onDidDispose(() => {
      if (this.views.get(kind) === view) {
        this.views.delete(kind);
        if (kind === 'plots') this.plotSizes.delete('pane');
      }
      if (this.previewPanel === panel) {
        this.previewPanel = undefined;
        this.resizePlot('preview', undefined);
      }
      terminal?.close(null);
      releasePrompt();
      config.dispose();
      vscode.Disposable.from(shown, ...files).dispose();
      folders.dispose();
    });
    web.onDidReceiveMessage(message =>
      this.handleMessage(panel, kind, owner, message, undefined, terminal, {
        name: 'script',
        sync: () => {},
        clearFeedback: () => {},
        fixes: new Map(),
        getSyntaxErrors: () => 0,
        setSyntaxErrors: () => {},
        setDetached: value => (detached = value)
      })
    );
    web.html = this.page(web, kind);
  }

  private connect(doc: vscode.TextDocument | undefined, panel: vscode.WebviewPanel, kind: 'source' | 'data') {
    const viewer = kind !== 'source';
    const owner = ++this.nextOwner;
    this.viewKinds.set(panel, kind);
    const name = viewer || !doc ? 'script' : (documentKind(doc.uri.path) ?? 'script');
    if (name === 'markdown' || name === 'sweave') this.chunked.add(panel);
    const report =
      doc && name !== 'script'
        ? new DocumentPreview(
            doc,
            this.root,
            panel,
            () => this.connected(panel, doc),
            message => {
              if (this.report === report) void this.ready('viewer')?.webview.postMessage(message);
            }
          )
        : undefined;
    if (report) this.reports.set(panel, report);
    const releasePrompt = () => {
      if (this.active?.panel === panel) this.releaseCallback();
      if (this.prompt?.panel !== panel) return;
      void this.run({owner, cancel: this.prompt.id}, doc, this.state.session, panel).catch(error =>
        vscode.window.showErrorMessage('Could not release the Console prompt. ' + errorMessage(error))
      );
    };
    panel.onDidChangeViewState(() => {
      report?.invalidate();
      if (!viewer) this.feedbackRevision++;
      if (!viewer) this.sourceRevision++;
      if (isCurrent(panel)) this.syncViewer();
    });
    const web = panel.webview;
    web.options = {
      enableScripts: true,
      localResourceRoots: ['out', 'resources'].map(dir => vscode.Uri.joinPath(this.root, dir))
    };
    const send = (message: object) => void web.postMessage(message);
    let eol = doc?.eol;
    const sync = () => {
      if (!doc) return;
      eol = doc.eol;
      send({
        type: 'document',
        text: doc.getText(),
        version: doc.version,
        crlf: doc.eol === vscode.EndOfLine.CRLF,
        kind: name
      });
    };
    const fixes = new Map<number, NonNullable<Feedback['fix']>>();
    let syntaxErrors = 0;
    const clearFeedback = () => {
      if (viewer || !doc) return;
      this.feedback.delete(panel);
      fixes.clear();
      syntaxErrors = 0;
      this.diagnostics.delete(doc.uri);
    };
    const changes =
      viewer || !doc
        ? undefined
        : vscode.workspace.onDidChangeTextDocument(event => {
            if (event.document !== doc || (!event.contentChanges.length && doc.eol === eol)) return;
            report?.changed();
            clearFeedback();
            this.selectSource(panel);
            if (!this.applying.has(panel)) sync();
            if (this.active?.request?.scope) this.notifyPanels(true);
          });
    const config = vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('r4vs.rstudioBindings')) this.sendShortcuts(web);
      if (['r4vs', 'workbench.editor'].some(key => event.affectsConfiguration(key))) this.sendPreferences(web);
      // Choosing the default word wrap changes no value, but it is a choice.
      if (['editor.wordWrap', 'terminal.integrated'].some(key => event.affectsConfiguration(key)))
        this.sendTypography(web, doc, !!report);
      else if (event.affectsConfiguration('editor', doc)) this.sendTypography(web, doc, !!report);
    });
    let detached = false;
    const folders = vscode.workspace.onDidChangeWorkspaceFolders(() => {
      if (!this.panels.has(panel) && panel !== this.viewer) return;
      if (this.belongs(doc)) {
        if (detached) this.restoreSurface(panel, kind, doc);
        detached = false;
        return;
      }
      if (viewer) return panel.dispose();
      detached = true;
      releasePrompt();
      send({type: 'state', phase: 'off', session: '', label: '', preserveDraft: true});
    });
    panel.onDidDispose(() => {
      report?.dispose();
      this.reports.delete(panel);
      clearFeedback();
      this.selectSource(panel);
      this.places.delete(panel);
      this.queued.delete(panel);
      this.panels.delete(panel);
      this.editorModes.delete(panel);
      for (const [reqId, entry] of [...this.pendingSourceActions]) {
        if (entry.panel === panel) {
          this.pendingSourceActions.delete(reqId);
          clearTimeout(entry.timer);
          entry.cancel?.dispose();
          entry.reject(new Error('Source tab closed.'));
        }
      }
      releasePrompt();
      if (this.previewPanel === panel) {
        this.previewPanel = undefined;
        this.resizePlot('preview', undefined);
      }
      if (!this.panels.size && !this.views.has('plots')) this.plotSizes.delete('pane');
      if (this.viewer === panel) {
        this.viewer = undefined;
        this.viewerConnected = false;
        this.window = undefined;
        this.refresh = undefined;
      }
      changes?.dispose();
      config.dispose();
      folders.dispose();
      this.syncViewer();
    });
    web.onDidReceiveMessage(message =>
      this.handleMessage(panel, kind, owner, message, doc, undefined, {
        name,
        report,
        sync,
        clearFeedback,
        fixes,
        getSyntaxErrors: () => syntaxErrors,
        setSyntaxErrors: value => (syntaxErrors = value),
        setDetached: value => (detached = value)
      })
    );
    web.html = this.page(web, kind);
  }

  private async handleMessage(
    panel: Surface,
    kind: ViewKind,
    owner: number,
    message: any,
    doc?: vscode.TextDocument,
    terminal?: EmbeddedTerminal,
    source?: {
      name: string;
      report?: DocumentPreview;
      sync: () => void;
      clearFeedback: () => void;
      fixes: Map<number, NonNullable<Feedback['fix']>>;
      getSyntaxErrors: () => number;
      setSyntaxErrors: (value: number) => void;
      setDetached: (value: boolean) => void;
    }
  ) {
    const viewer = kind !== 'source';
    const web = panel.webview;
    const send = (payload: object) => void web.postMessage(payload);
    const report = source?.report;
    const activeDoc = () => doc ?? this.activeSourceDoc();
    try {
      switch (message?.type) {
        // Commands such as Save act on the active editor, which is the one the user types in.
        case 'left':
          if (isPane(kind)) await this.panes.leave(panel);
          return;
        case 'typing':
          if (!panel.active) panel.reveal(panel.viewColumn);
          return;
        case 'sourceActionReply': {
          const {requestId: reqId, ...plan} = message;
          if (typeof reqId === 'number') {
            const entry = this.pendingSourceActions.get(reqId);
            if (entry && entry.panel === panel) entry.resolve(plan as SourceActionPlan);
          }
          return;
        }
        case 'formatCode': {
          if (
            kind !== 'source' ||
            !doc ||
            !this.connected(panel, doc) ||
            message.session !== this.state.session ||
            typeof message.code !== 'string' ||
            (message.mode !== 'reformat' && message.mode !== 'reindent') ||
            !Number.isSafeInteger(message.version) ||
            !Number.isSafeInteger(message.from) ||
            !Number.isSafeInteger(message.to)
          )
            return;
          try {
            const res = await this.run(
              {
                format: {
                  code: message.code,
                  mode: message.mode,
                  indent: this.formatIndent(doc),
                  ...(typeof message.baseIndent === 'string' && message.baseIndent
                    ? {baseIndent: message.baseIndent}
                    : {}),
                  ...(Number.isSafeInteger(message.firstLine) ? {firstLine: message.firstLine} : {}),
                  ...(Number.isSafeInteger(message.lastLine) ? {lastLine: message.lastLine} : {})
                }
              },
              doc,
              message.session,
              panel
            );
            if (res.error) throw new Error(res.error);
            if (typeof res.formatted?.text !== 'string') throw new Error('Formatter returned no text.');
            send({
              type: 'formatted',
              version: message.version,
              from: message.from,
              to: message.to,
              text: res.formatted.text
            });
          } catch (error) {
            send({
              type: 'formatted',
              version: message.version,
              from: message.from,
              to: message.to,
              error: errorMessage(error)
            });
          }
          return;
        }
        case 'ready': {
          this.imports.delete(panel);
          source?.clearFeedback();
          terminal?.close();
          if (kind !== 'source' && kind !== 'data') {
            const view = this.views.get(kind);
            if (view?.panel !== panel) return;
            view.ready = true;
            this.sendShortcuts(web, true);
            this.sendPreferences(web);
            this.sendTypography(web);
            const detached = !this.belongs();
            source?.setDetached(detached);
            if (!detached) this.restoreSurface(panel, kind);
            else send({type: 'state', phase: 'off', session: '', label: ''});
            for (const queued of this.waiting.get(kind) ?? []) send(queued);
            this.waiting.delete(kind);
            this.loaded.fire(kind);
            break;
          }
          const editorPanel = panel as vscode.WebviewPanel;
          this.selectSource(editorPanel);
          // A page loaded again starts without a queue.
          this.queued.delete(editorPanel);
          if (panel === this.viewer) this.viewerConnected = true;
          else if (doc) this.panels.set(editorPanel, doc);
          this.sendShortcuts(web, true);
          this.sendPreferences(web);
          this.sendTypography(web, doc, !!report);
          if (!viewer) source?.sync();
          // Start R with the first workbench only. A stopped or crashed session never restarts by itself.
          const start = this.autoStart && this.state.phase === 'off' ? this.start(doc) : undefined;
          report?.open();
          this.autoStart = false;
          const detached = !this.belongs(doc);
          source?.setDetached(detached);
          if (!detached) this.restoreSurface(panel, kind, doc);
          else send({type: 'state', phase: 'off', session: '', label: ''});
          await start;
          break;
        }
        case 'route':
          await this.routeMessage(message);
          break;
        case 'recall': {
          if (typeof message.text !== 'string') break;
          await this.recallConsole(message.text, true, Number.isSafeInteger(message.id) ? message.id : undefined);
          break;
        }
        case 'history': {
          if (!this.connected(panel, doc)) return;
          const revision = this.revision;
          const checkHistory = () => {
            if (message.session !== this.state.session || !this.connected(panel, doc) || revision !== this.revision)
              throw new Error('The R session or History changed. Refresh History and try again.');
          };
          checkHistory();
          const action = message.action;
          if (action === 'toSource') {
            if (typeof message.text !== 'string' || !message.text) break;
            const source = this.activeSourcePanel();
            if (!source) throw new Error('Open a Source file before sending commands to Source.');
            source.panel.reveal(source.panel.viewColumn);
            if (!(await source.panel.webview.postMessage({type: 'insert', text: message.text})))
              throw new Error('Source closed before the commands could be sent.');
          } else if (action === 'remove') {
            if (!Array.isArray(message.ids)) break;
            const drop = new Set(message.ids.filter((n: unknown): n is number => Number.isSafeInteger(n)));
            if (!drop.size) break;
            const before = this.history.length;
            this.history = this.history.filter(cmd => !drop.has(cmd.id));
            if (this.history.length !== before) this.publishHistory();
          } else if (action === 'clear') {
            if (!this.history.length) break;
            if (message.count !== this.history.length)
              throw new Error('History changed while confirming. Check the count and try again.');
            this.history = [];
            this.publishHistory();
          } else if (action === 'load') {
            const picked = await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectMany: false,
              filters: {'R History': ['Rhistory', 'txt', 'R'], 'All Files': ['*']},
              openLabel: 'Load History'
            });
            const uri = picked?.[0];
            if (!uri) break;
            checkHistory();
            const bytes = await vscode.workspace.fs.readFile(uri);
            checkHistory();
            const lines = parseRHistory(new TextDecoder().decode(bytes));
            if (!lines.length) break;
            for (const line of lines) {
              this.history.push({
                type: 'command',
                id: this.nextCommandId(),
                text: line,
                origin: 'user',
                started: '',
                fromSource: false,
                status: 'loaded'
              });
            }
            this.publishHistory();
          } else if (action === 'save') {
            if (!this.history.length) break;
            const defaultUri = this.sessionFolder ? vscode.Uri.joinPath(this.sessionFolder, '.Rhistory') : undefined;
            const dest = await vscode.window.showSaveDialog({
              defaultUri,
              filters: {'R History': ['Rhistory'], 'All Files': ['*']},
              saveLabel: 'Save History'
            });
            if (!dest) break;
            checkHistory();
            const content = formatRHistory(this.history);
            if (!content) break;
            await vscode.workspace.fs.writeFile(dest, new TextEncoder().encode(content));
          }
          break;
        }
        case 'gotoLine': {
          if (!Number.isSafeInteger(message.line) || message.line < 0) break;
          const active = this.report;
          const targetPanel = active && [...this.reports].find(([, value]) => value === active)?.[0];
          if (!targetPanel) break;
          targetPanel.reveal(targetPanel.viewColumn, false);
          void targetPanel.webview.postMessage({type: 'gotoLine', line: message.line});
          break;
        }
        case 'browse':
          if (report && Number.isSafeInteger(message.index)) await report.browse(message.id, message.index);
          break;
        case 'knit':
        case 'preview': {
          const targetReport = report ?? (kind === 'viewer' ? this.report : undefined);
          if (targetReport && (kind === 'viewer' || (isCurrent(panel) && this.connected(panel, doc)))) {
            try {
              if (message.type === 'knit') await targetReport.knit(message.action, message.id, message.values);
              else await targetReport.act(message.action);
            } catch (error) {
              void vscode.window.showWarningMessage(errorMessage(error));
            }
          }
          break;
        }
        case 'shortcuts':
          if (typeof message.error === 'string') this.reportShortcutError(message.error);
          break;
        case 'start':
          await this.start(activeDoc());
          break;
        case 'build': {
          const {action, session, count, revision} = message;
          if (!this.connected(panel, doc)) return;
          if (session !== this.state.session) throw new Error('The R session changed. Start the build again.');
          this.build.checkRevision(revision);
          if (action === 'stop') await this.build.stop();
          else if (action === 'clear') this.build.clear();
          else if (action === 'load') {
            if (this.active?.request?.kind === 'debug')
              throw new Error('R is paused in the debugger. Load All again after continuing.');
            if (this.state.phase !== 'ready') throw new Error('R is busy. Load All again when R is ready.');
            await this.build.saveDirty();
            const status = await this.build.refresh(true);
            this.build.checkRevision(revision);
            if (!status.loadAll) throw new Error('Open an R package project with a DESCRIPTION file.');
            if (session !== this.state.session) throw new Error('The R session changed. Load All again.');
            if (this.state.phase !== 'ready') throw new Error('R is busy. Load All again when R is ready.');
            await this.run(status.loadAll, doc, session, panel);
          } else if (typeof action === 'string' && Object.hasOwn(buildActions, action)) {
            if (!this.runBuild) throw new Error('Build is unavailable.');
            const confirmed = typeof count === 'number' && Number.isSafeInteger(count) ? count : undefined;
            const install = isInstallAction(action as BuildAction);
            if (install && (confirmed === undefined || message.snapshot !== this.snapshot))
              throw new Error('The Environment changed. Confirm installation again.');
            await this.build.saveDirty();
            const target = await this.build.target(action, revision);
            if (session !== this.state.session) throw new Error('The R session changed. Start the build again.');
            if (install && message.snapshot !== this.snapshot)
              throw new Error('The Environment changed. Confirm installation again.');
            await this.runBuild(target, session, revision, confirmed);
          }
          break;
        }
        case 'job': {
          const {action, session, id} = message;
          if (!this.connected(panel, doc)) return;
          if (session !== this.state.session) throw new Error('The R session changed. Refresh and try again.');
          if (action === 'defaults') {
            send(this.jobs.message());
          } else if (action === 'log' && typeof id === 'string') {
            const log = this.jobs.log(id);
            send({type: 'jobLog', id: log.id, text: log.log, outputBytes: log.outputBytes});
          } else if (action === 'start') {
            const mode: JobResultsMode =
              typeof message.resultsMode === 'string' && Object.hasOwn(jobResultsModes, message.resultsMode)
                ? (message.resultsMode as JobResultsMode)
                : 'none';
            const started = await this.jobs.start(
              {
                script: typeof message.script === 'string' ? message.script : '',
                workingDirectory: typeof message.workingDirectory === 'string' ? message.workingDirectory : undefined,
                name: typeof message.name === 'string' ? message.name : undefined,
                resultsMode: mode,
                resultsName: typeof message.resultsName === 'string' ? message.resultsName : undefined
              },
              'user'
            );
            send({type: 'jobSelected', id: started.id});
          } else if (action === 'stop' && typeof id === 'string') {
            await this.jobs.stop(id);
          } else if (action === 'restart' && typeof id === 'string') {
            const started = await this.jobs.restart(id, 'user');
            send({type: 'jobSelected', id: started.id});
          } else if (action === 'remove' && typeof id === 'string') {
            this.jobs.remove(id);
          } else if (action === 'clear') {
            this.jobs.clearFinished();
          } else if (action === 'import' && typeof id === 'string') {
            if (!this.importJob) throw new Error('Job import is unavailable.');
            if (message.snapshot !== this.snapshot || message.revision !== this.jobs.currentRevision)
              throw new Error('The Environment or background jobs changed. Confirm job import again.');
            const target = message.target === 'global' || message.target === 'env' ? message.target : undefined;
            const envName = typeof message.resultsName === 'string' ? message.resultsName : undefined;
            await this.importJob(id, session, target, envName);
          } else if (action === 'browseScript') {
            const picked = await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectMany: false,
              filters: {'R Scripts': ['R', 'r']},
              openLabel: 'Select R Script'
            });
            const uri = picked?.[0];
            if (uri?.scheme === 'file') {
              const value =
                this.sessionFolder?.scheme === 'file'
                  ? path.relative(this.sessionFolder.fsPath, uri.fsPath).replaceAll('\\', '/')
                  : hostPath(uri.fsPath);
              send({type: 'jobBrowse', field: 'script', value});
            }
          } else if (action === 'browseDir') {
            const picked = await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectFiles: false,
              canSelectFolders: true,
              canSelectMany: false,
              openLabel: 'Select Working Directory'
            });
            const uri = picked?.[0];
            if (uri?.scheme === 'file') {
              const rel =
                this.sessionFolder?.scheme === 'file'
                  ? path.relative(this.sessionFolder.fsPath, uri.fsPath).replaceAll('\\', '/') || '.'
                  : hostPath(uri.fsPath);
              send({type: 'jobBrowse', field: 'dir', value: rel});
            }
          }
          break;
        }
        case 'stopshiny':
          if (
            isCurrent(panel) &&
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
        case 'exportData': {
          const format: DataFormat | undefined =
            message.format === 'csv' || message.format === 'xlsx' ? message.format : undefined;
          if (panel !== this.viewer || !this.belongs(doc) || !this.window || this.refresh || !format) return;
          const view = this.viewId;
          const baseName =
            this.window.title.replace(/[<>:"/\\|?*\u0000-\u001f]+/g, '_').replace(/^[.\s]+|[.\s]+$/g, '') || 'data';
          const defaultUri = this.sessionFolder
            ? vscode.Uri.joinPath(this.sessionFolder, `${baseName}.${format}`)
            : undefined;
          const filters: Record<string, string[]> =
            format === 'xlsx' ? {'Excel Workbook (.xlsx)': ['xlsx']} : {'CSV (all matching rows)': ['csv']};
          const file = await vscode.window.showSaveDialog({
            defaultUri,
            filters,
            saveLabel: format === 'xlsx' ? 'Export Excel (.xlsx)' : 'Export CSV'
          });
          if (!file) return;
          if (view !== this.viewId || !this.belongs(doc)) throw new Error('Data changed. Nothing was exported.');
          await vscode.window.withProgress(
            {
              location: vscode.ProgressLocation.Window,
              title: `Exporting ${this.window.title} as ${dataFormats[format]}…`
            },
            () => this.exportData(format, file, 'user', command => this.run(command, doc, this.state.session, panel))
          );
          break;
        }
        case 'copyFilterCode': {
          if (panel !== this.viewer || !this.belongs(doc) || this.refresh || !this.window?.filterCode) return;
          await vscode.env.clipboard.writeText(this.window.filterCode);
          send({type: 'dataExported', busy: false, message: 'Copied R filter code'});
          break;
        }
        case 'copyCell': {
          if (
            panel !== this.viewer ||
            !this.belongs(doc) ||
            !this.window ||
            this.refresh ||
            !Number.isInteger(message.row) ||
            message.row < 0 ||
            (message.col !== undefined && (!Number.isInteger(message.col) || message.col < 0))
          )
            return;
          const copy = message.col === undefined ? {row: message.row} : {row: message.row, col: message.col};
          const res = await this.run(
            {table: {...this.selection, row: 0, col: 0, copy}},
            doc,
            this.state.session,
            panel
          );
          if (res.error) throw new Error(res.error);
          if (typeof res.exported?.text === 'string') await vscode.env.clipboard.writeText(res.exported.text);
          break;
        }
        case 'chunks':
          if (doc && this.chunked.has(panel as vscode.WebviewPanel))
            this.keepChunks(doc, message.chunks, message.codes);
          break;
        case 'chunkPlot':
          if (doc && this.chunked.has(panel as vscode.WebviewPanel)) send(await this.drawChunkPlot(doc, message));
          break;
        case 'popout':
          if (doc && this.chunked.has(panel as vscode.WebviewPanel)) await this.openResult(doc, message.id);
          break;
        case 'plot':
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          if (message.action !== 'export') {
            await this.plotAction(message, panel);
            break;
          }
          // The dialog stays open with its settings until R answers.
          try {
            const result = await this.savePlot(panel, message, doc);
            if (this.connected(panel, doc)) send({type: 'exported', ...result});
          } catch (error) {
            send({type: 'exported', error: errorMessage(error)});
          }
          break;
        // The page can close without a word, so it tells each change.
        case 'exportSettings': {
          if (kind !== 'export' || this.views.get('export')?.panel !== panel) return;
          // An incomplete draft would prevent Wasm from opening the next dialog.
          const settings = message.settings;
          if (
            !settings ||
            typeof settings.file !== 'string' ||
            typeof settings.format !== 'string' ||
            !Object.hasOwn(plotFormats, settings.format) ||
            typeof settings.unit !== 'string' ||
            typeof settings.linked !== 'boolean' ||
            typeof settings.open !== 'boolean' ||
            !Number.isInteger(settings.dpi)
          )
            return;
          checkPlotResolution(settings.width, settings.height, settings.dpi);
          this.exportSettings = settings;
          return;
        }
        case 'exportClosed': {
          if (kind !== 'export' || this.views.get('export')?.panel !== panel) return;
          const back = panel.active;
          panel.dispose();
          // A saved file that opened keeps the focus.
          if (back) await this.panes.show('plots', true);
          break;
        }
        case 'exportFolder': {
          if (!this.connected(panel, doc)) return;
          const home = this.plotFolder(doc);
          if (!home) return send({type: 'exported', error: 'Open a project folder before saving plots.'});
          if (message.browse) {
            const session = this.state.session;
            const root = this.sessionRoot(doc);
            const [picked] =
              (await vscode.window.showOpenDialog({
                canSelectFolders: true,
                canSelectFiles: false,
                defaultUri: home,
                openLabel: 'Select Folder',
                title: 'Save plots in'
              })) ?? [];
            if (
              !this.connected(panel, doc) ||
              session !== this.state.session ||
              root?.toString() !== this.sessionRoot(doc)?.toString()
            )
              return;
            if (picked && picked.scheme !== 'file')
              return send({type: 'exported', error: 'Choose a folder in the workspace file system.'});
            if (picked && root) this.chosenFolders.set(root.toString(), picked);
          }
          const current = this.plotFolder(doc);
          if (current) send({type: 'exportFolder', label: folderLabel(current)});
          break;
        }
        // The page holds a clipboard write open for this image, so every path answers.
        case 'copyPlot':
          try {
            if (!this.connected(panel, doc) || message.session !== this.state.session)
              throw new Error('The session changed.');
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
            send({type: 'clipboard', error: errorMessage(error)});
          }
          break;
        case 'plotSize':
          if (!this.connected(panel, doc) || !['pane', 'preview'].includes(message.view)) return;
          if (message.view === 'preview') {
            if (message.closed && this.previewPanel !== panel) return;
            if (this.previewPanel && this.previewPanel !== panel) {
              this.plotSizes.delete('preview');
              this.plotViews.delete('preview');
            }
            this.previewPanel = message.closed ? undefined : panel;
          }
          this.resizePlot(message.view, message.closed ? undefined : message);
          break;
        case 'terminal':
          terminal?.handle(
            message,
            this.connected(panel, doc) &&
              this.state.session !== '' &&
              this.state.session === message.session &&
              vscode.workspace.isTrusted,
            panel.visible
          );
          break;
        case 'projectNav': {
          if (message.action === 'goToFileFunction') {
            await this.goToFileFunction();
          } else if (message.action === 'goToDefinition' && typeof message.symbol === 'string') {
            await this.goToProjectDefinition(message.symbol, doc);
          } else if (message.action === 'findUsages' && typeof message.symbol === 'string') {
            await this.findUsagesUI(message.symbol);
          }
          break;
        }
        case 'sourceExec': {
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          await this.sourceDocument(doc, message.echo === true, message.pickFile === true, message.session, panel);
          break;
        }
        case 'workspace': {
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          if (message.action === 'load' || message.action === 'save')
            await this.workspaceFile(message.action, message.session, panel);
          else if (message.action === 'gc') await this.freeUnusedMemory(message.session, panel);
          break;
        }
        case 'breakpoint': {
          if (kind !== 'source' || !doc || !this.connected(panel, doc)) return;
          const sess = typeof message.session === 'string' ? message.session : this.state.session;
          if (message.action === 'toggle' && Number.isSafeInteger(message.line) && message.line >= 1) {
            await this.toggleBreakpoint(doc, message.line, sess, panel);
          } else if (message.action === 'clear') {
            await this.clearBreakpoints(doc, sess, panel);
          }
          break;
        }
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
          const frameOwner =
            frame !== undefined && !active?.detached && (panel === active?.panel || kind === 'environment');
          const ownerMatches =
            active && (frameOwner || (active.detached ? interrupt : active.panel === panel && active.owner === owner));
          if (
            !active ||
            active.sending ||
            !ownerMatches ||
            !isCurrent(panel) ||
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
            doc &&
            source &&
            source.name !== 'script' &&
            message.version !== undefined &&
            (this.applying.has(panel as vscode.WebviewPanel) || message.version !== doc.version)
          )
            throw new Error('Report changed. Review the current R chunk and run again.');
          const {code, continuation} = message;
          if (message.version !== undefined || message.sourceLine !== undefined) {
            if (this.embedded && kind === 'source' && this.connected(panel, doc)) await this.openConsole();
            if (
              viewer ||
              !doc ||
              !Number.isSafeInteger(message.sourceLine) ||
              message.sourceLine < 1 ||
              !Number.isSafeInteger(message.version) ||
              (this.embedded &&
                (this.applying.has(panel as vscode.WebviewPanel) ||
                  message.version !== doc.version ||
                  message.sourceLine > doc.lineCount)) ||
              message.prompt ||
              continuation ||
              message.cancel
            )
              throw new Error('Source changed. Review the selection and run it again.');
            const chunk =
              this.chunked.has(panel as vscode.WebviewPanel) && Number.isSafeInteger(message.chunk)
                ? message.chunk
                : undefined;
            await this.run(
              {
                owner: this.views.get('console')?.owner ?? owner,
                console: code,
                sourceLine: message.sourceLine,
                sourcePath: sourcePath(doc.uri),
                chunk
              },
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
            (message.command ?? undefined) !== this.history.at(-1)?.id
          )
            throw new Error('Environment changed. Select the object again.');
          const name = message.name;
          const env =
            typeof message.env === 'string' && message.env && message.env !== '.GlobalEnv' ? message.env : undefined;
          this.checkObject(name, env);
          if (this.expansion?.name === name && (this.expansion?.env ?? undefined) === env) {
            this.revision++;
            this.showObject();
          } else {
            await this.expand(
              name,
              () => this.run({object: {name, limit: 24, ...(env ? {env} : {})}}, doc, message.session, panel),
              'user',
              env
            );
          }
          break;
        }
        case 'env': {
          if (
            this.state.phase !== 'ready' ||
            message.session !== this.state.session ||
            !this.connected(panel, doc) ||
            typeof message.name !== 'string' ||
            !message.name
          )
            return;
          if (this.expansion) {
            this.revision++;
            this.showObject();
          }
          try {
            const res = await this.run({env: {name: message.name}}, doc, message.session, panel);
            if (res.error) throw new Error(res.error);
            if (res.env) this.publishEnv(message.session, res.env);
          } catch (error) {
            send({type: 'env', session: message.session, name: message.name, error: errorMessage(error)});
          }
          break;
        }
        case 'importBrowse': {
          if (!this.connected(panel, doc)) return;
          const session = this.state.session;
          const picked = await vscode.window.showOpenDialog({
            defaultUri: this.sessionFolder,
            canSelectFiles: true,
            canSelectFolders: false,
            canSelectMany: false,
            filters: {
              'Data files': ['csv', 'tsv', 'tab', 'txt', 'rds', 'xlsx', 'xls', 'sav', 'dta', 'sas7bdat', 'xpt'],
              'CSV / Delimited': ['csv', 'tsv', 'tab', 'txt'],
              'Excel Workbooks': ['xlsx', 'xls'],
              'SPSS / Stata / SAS (haven)': ['sav', 'dta', 'sas7bdat', 'xpt'],
              'RDS Files': ['rds'],
              'All Files': ['*']
            },
            openLabel: 'Select Dataset'
          });
          const uri = picked?.[0];
          if (uri?.scheme === 'file' && session === this.state.session && this.connected(panel, doc))
            send({type: 'importBrowse', path: hostPath(uri.fsPath)});
          break;
        }
        case 'importPreview':
        case 'importRun': {
          const {request, session} = message;
          if (!Number.isSafeInteger(request) || session !== this.state.session || !this.connected(panel, doc)) return;
          const reply = (result: object) => send({type: 'importPreview', session, request, ...result});
          try {
            if (this.state.phase !== 'ready') throw new Error('Wait for R to finish, then refresh the preview.');
            if (message.type === 'importRun') {
              const plan = this.imports.get(panel);
              if (!plan?.code || plan.request !== request) throw new Error('Refresh the preview before importing.');
              this.imports.delete(panel);
              const result = await this.run(plan.code, doc, session, panel, undefined, plan.verify);
              if (result.error) throw new Error(result.error);
              reply({imported: true});
              break;
            }
            this.imports.delete(panel);
            const raw = typeof message.path === 'string' && message.path.trim();
            if (!raw) throw new Error('Choose a file to preview.');
            const root = this.sessionFolder;
            if (!path.isAbsolute(raw) && root?.scheme !== 'file')
              throw new Error('Choose a dataset on the workspace host.');
            const file = vscode.Uri.file(root?.scheme === 'file' ? path.resolve(root.fsPath, raw) : raw);
            const target = importTarget(file, message);
            const revision = this.executionRevision;
            const plan = {
              request,
              code: '',
              verify: () => {
                if (
                  revision !== this.executionRevision ||
                  session !== this.state.session ||
                  !this.connected(panel, doc)
                )
                  throw new Error('The session changed. Refresh the import preview.');
                target.verify();
              }
            };
            this.imports.set(panel, plan);
            const {error, importPreview} = await this.run(target.query, doc, session, panel);
            if (this.imports.get(panel) !== plan) return;
            if (error || !importPreview?.code) throw new Error(error ?? 'Could not preview dataset.');
            plan.verify();
            plan.code = importPreview.code;
            reply({preview: importPreview});
          } catch (error) {
            reply({error: errorMessage(error)});
          }
          break;
        }
        case 'connection': {
          if (!this.connected(panel, doc)) return;
          if (message.action === 'browse') {
            const picked = await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectMany: false,
              filters: {'Database files': ['sqlite', 'sqlite3', 'db', 'duckdb'], 'All Files': ['*']},
              openLabel: 'Select Database File'
            });
            const uri = picked?.[0];
            if (uri?.scheme === 'file') send({type: 'connectionBrowse', path: hostPath(uri.fsPath)});
            break;
          }
          if (message.session !== this.state.session) return;
          const preview = message.action === 'connectCode';
          try {
            if (this.state.phase !== 'ready') throw new Error('R is busy. Try again when R is ready.');
            if (preview || message.action === 'connect' || message.action === 'disconnect') {
              const {driver, name, path} = message;
              const disconnect = message.action === 'disconnect';
              if (
                typeof name !== 'string' ||
                (disconnect ? !name.trim() : typeof driver !== 'string' || typeof path !== 'string')
              )
                throw new Error('Invalid database connection request.');
              const connections = disconnect
                ? {action: 'disconnectCode' as const, name}
                : {action: 'connectCode' as const, driver, name, path};
              const result = await this.run({connections}, doc, message.session, panel);
              const code = result.connections?.code;
              if (result.error || !code) throw new Error(result.error ?? 'Could not prepare DBI code.');
              if (preview) {
                send({type: 'connectionCode', session: message.session, code});
                break;
              }
              if (this.embedded) await this.openConsole();
              const execRes = await this.run(code, doc, message.session, panel);
              if (execRes.error) throw new Error(execRes.error);
              const listRes = await this.run({connections: {action: 'list'}}, doc, message.session, panel);
              send({type: 'connections', session: message.session, data: listRes.connections, error: listRes.error});
            } else if (message.action === 'list' || message.action === 'tables' || message.action === 'fields') {
              const res = await this.run(
                {
                  connections: {
                    action: message.action,
                    ...(typeof message.name === 'string' ? {name: message.name} : {}),
                    ...(typeof message.table === 'string' ? {table: message.table} : {})
                  }
                },
                doc,
                message.session,
                panel
              );
              if (res.error) throw new Error(res.error);
              send({type: 'connections', session: message.session, data: res.connections});
            } else if (
              message.action === 'preview' &&
              typeof message.name === 'string' &&
              typeof message.table === 'string'
            ) {
              const res = await this.run(
                {
                  connections: {action: 'preview', name: message.name, table: message.table, limit: 100, codeOnly: true}
                },
                doc,
                message.session,
                panel
              );
              if (res.error || !res.connections?.code)
                throw new Error(res.error ?? 'Could not preview database table.');
              await this.run(res.connections.code, doc, message.session, panel);
            }
          } catch (error) {
            send({
              type: preview ? 'connectionCode' : 'connections',
              session: message.session,
              error: errorMessage(error)
            });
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
            send({type: 'versions', error: errorMessage(error)});
          }
          break;
        case 'restart':
          await this.restart?.(this.restartTarget(message, panel, doc).rPath);
          break;
        case 'reference': {
          const {package: name, topic, session, snapshot} = message;
          if (viewer || session !== this.state.session || snapshot !== this.snapshot) return;
          if (typeof name !== 'string' || typeof topic !== 'string') throw new Error('Invalid reference name.');
          const {reference} = await this.run({reference: {package: name, topic}}, doc, session, panel);
          if (session === this.state.session && snapshot === this.snapshot)
            send({type: 'reference', package: name, topic, session, snapshot, reference});
          break;
        }
        case 'packages': {
          if (message.session !== this.state.session) return;
          const {packages} = await this.run({packages: {}}, doc, message.session, panel);
          if (message.session !== this.state.session) return;
          if (packages) this.installedPackages = packages;
          send({type: 'packages', session: message.session, packages});
          break;
        }
        case 'packageOp': {
          if (!this.connected(panel, doc) || message.session !== this.state.session)
            throw new Error('The R session changed. Refresh Packages and try again.');
          const action = message.action;
          if (action === 'browse') {
            const picked = await vscode.window.showOpenDialog({
              defaultUri: this.sessionFolder,
              canSelectMany: false,
              filters: {'R Package Archive': ['tar.gz', 'tgz', 'zip'], 'All Files': ['*']},
              openLabel: 'Select Package Archive'
            });
            const uri = picked?.[0];
            if (!uri || message.session !== this.state.session || !this.connected(panel, doc)) return;
            if (uri.scheme !== 'file') throw new Error('Choose an archive on the R workspace host.');
            send({type: 'packageBrowse', path: uri.fsPath});
            break;
          }
          if (action === 'outdated') {
            try {
              const {outdated} = await this.run({outdated: {}}, doc, message.session, panel);
              send({type: 'outdated', session: message.session, packages: outdated ?? []});
            } catch (error) {
              send({type: 'outdated', session: message.session, error: errorMessage(error)});
            }
            break;
          }
          const revision = this.executionRevision;
          const packages = message.packages?.length ? parsePackageNames(message.packages) : undefined;
          if (packages) {
            const {error} = await this.run({packageNames: packages}, doc, message.session, panel);
            if (error) throw new Error(error);
          }
          let code: string;
          let disk: ReturnType<typeof packageFile> | undefined;
          if (action === 'install') {
            const raw = typeof message.archive === 'string' ? message.archive.trim() : undefined;
            if (raw) {
              if (!path.isAbsolute(raw) && this.sessionFolder?.scheme !== 'file')
                throw new Error('Choose an archive on the R workspace host.');
              disk = packageFile(path.isAbsolute(raw) ? raw : path.resolve(this.sessionFolder!.fsPath, raw), true);
            }
            code = buildInstallCall({
              packages,
              archive: disk?.file,
              dependencies: typeof message.dependencies === 'boolean' ? message.dependencies : undefined
            });
          } else if (action === 'update') {
            code = buildUpdateCall({packages});
          } else {
            if (packages?.length !== 1) throw new Error('Select one package.');
            const name = packages[0]!;
            if (action === 'remove') {
              const cached = this.installedPackage(name);
              const fresh = await this.run({packages: {}}, doc, message.session, panel);
              const found = fresh.packages?.find(pkg => pkg.name === name);
              if (
                !found?.libPath ||
                found.libPath !== cached?.libPath ||
                found.version !== cached.version ||
                (message.libPath && message.libPath !== found.libPath)
              )
                throw new Error('Package or library changed. Refresh Packages and confirm again.');
              code = buildRemoveCall(name, {priority: found.priority, lib: found.libPath});
            } else if (action === 'attach') code = buildAttachCall(name);
            else if (action === 'detach') code = buildDetachCall(name);
            else return;
          }
          await this.run(code, doc, message.session, panel, undefined, () => {
            if (revision !== this.executionRevision || (disk && !isDeepStrictEqual(disk, packageFile(disk.file, true))))
              throw new Error('Package file or R session changed. Refresh Packages and confirm again.');
          });
          if (action !== 'attach' && action !== 'detach' && message.session === this.state.session) {
            const {packages} = await this.run({packages: {}}, doc, message.session, panel);
            if (packages && message.session === this.state.session) this.publishPackages(message.session, packages);
          }
          break;
        }
        case 'table': {
          if (this.viewer !== panel) return;
          await this.refreshTable(panel as vscode.WebviewPanel, doc, message);
          break;
        }
        case 'summaries':
          await this.columnSummaries(panel as vscode.WebviewPanel, doc, message);
          break;
        case 'displayed':
          this.displayed(panel as vscode.WebviewPanel, message.generation);
          break;
        case 'help': {
          const {topic, package: name, search, vignette} = message;
          if (
            typeof topic !== 'string' ||
            (name !== undefined && typeof name !== 'string') ||
            (search !== undefined && typeof search !== 'string') ||
            (vignette !== undefined && typeof vignette !== 'string')
          )
            return;
          const {help} = await this.run(
            {help: {topic, package: name, search, vignette}},
            doc,
            this.state.session,
            panel
          );
          if (help) await this.showHelp(help, true, true);
          break;
        }
        case 'helpAction': {
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          if (message.action === 'examples') {
            if (this.state.phase !== 'ready' || !this.currentHelp?.exampleCode) return;
            await this.run(this.currentHelp.exampleCode, doc, message.session, panel);
          } else if (message.action === 'popout') {
            if (!this.currentHelp?.html) return;
            await this.openHelpWindow(this.currentHelp);
          }
          break;
        }
        case 'profile': {
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          if (message.action === 'run' || message.action === 'start' || message.action === 'stop') {
            await this.profileOp?.(
              message.action,
              message.session,
              typeof message.code === 'string' ? message.code : undefined,
              doc,
              panel
            );
          }
          break;
        }
        case 'clear':
          if (!this.connected(panel, doc) || message.session !== this.state.session) return;
          this.clearConsole();
          break;
        case 'feedback': {
          const editorPanel = panel as vscode.WebviewPanel;
          const {version, errors, caret, evidence, fix} = message;
          if (
            viewer ||
            !doc ||
            !source ||
            this.applying.has(editorPanel) ||
            version !== doc.version ||
            this.panels.get(editorPanel) !== doc
          )
            break;
          this.feedback.delete(editorPanel);
          if (errors != null) {
            if (!Array.isArray(errors)) throw new Error('Invalid Source diagnostics.');
            source.fixes.clear();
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
                source.fixes.set(offset, {offset, found, replacement});
              }
              const diagnostic = new vscode.Diagnostic(range, description, vscode.DiagnosticSeverity.Error);
              diagnostic.source = 'R4VS';
              return diagnostic;
            });
            source.setSyntaxErrors(results.length);
            this.diagnostics.set(doc.uri, results);
          }
          if (Number.isSafeInteger(caret) && caret >= 0 && (evidence == null || typeof evidence === 'string')) {
            const environment = message.environment !== false;
            if (message.snapshot !== this.snapshot) break;
            this.feedback.set(editorPanel, {
              version,
              environment,
              errors: source.fixes.size,
              syntaxErrors: source.getSyntaxErrors(),
              evidence,
              fix: evidence && (fix === caret || fix === caret - 1) ? source.fixes.get(fix) : undefined
            });
            this.feedbackRevision++;
          }
          break;
        }
        case 'queued':
          if (this.chunked.has(panel as vscode.WebviewPanel))
            this.setQueued(panel as vscode.WebviewPanel, message.lines);
          break;
        case 'place':
          if (!viewer) this.setPlace(panel as vscode.WebviewPanel, message);
          break;
        case 'selection':
          if (!viewer && !this.applying.has(panel as vscode.WebviewPanel))
            this.selectSource(panel as vscode.WebviewPanel, message);
          break;
        case 'edit': {
          const editorPanel = panel as vscode.WebviewPanel;
          if (viewer || !doc || !source) return;
          source.clearFeedback();
          this.selectSource(editorPanel);
          const {version, from, to, text} = message;
          if (
            version !== doc.version ||
            this.applying.has(editorPanel) ||
            !Number.isSafeInteger(from) ||
            !Number.isSafeInteger(to) ||
            from < 0 ||
            from > to ||
            typeof text !== 'string' ||
            !text.isWellFormed()
          )
            return source.sync();
          const range = new vscode.Range(sourcePosition(doc, from), sourcePosition(doc, to));
          const ok = await this.editSource(doc, range, text, editorPanel);
          if (ok && doc.version === version + 1) send({type: 'ack', version: doc.version});
          else source.sync();
          break;
        }
        case 'editorMode':
          if (!viewer && (message.mode === 'source' || message.mode === 'visual')) {
            this.editorModes.set(panel as vscode.WebviewPanel, message.mode);
          }
          break;
        case 'save':
          if (viewer || !doc) return;
          if (!(await doc.save())) throw new Error('File was not saved.');
          break;
      }
    } catch (error) {
      const alive = this.viewOf(panel)?.ready ?? (this.panels.has(panel) || panel === this.viewer);
      if (message?.type === 'execute' && !alive) return;
      if (['clearEnvironment', 'setDirectory', 'restart'].includes(message?.type) && alive)
        send(this.panelState(panel));
      // A restart whose new R failed already says so in every Console.
      if (message?.type === 'restart' && !this.state.session) return;
      if (message?.type === 'execute' && (!doc || this.belongs(doc))) {
        send({type: 'rejected', session: message.session});
        send(this.panelState(panel));
      }
      if (message?.type === 'edit' && !viewer) source?.sync();
      const text = errorMessage(error);
      // A refused build or job restores the status line that showed the request.
      if (message?.type === 'build') send({type: 'build', ...this.build.status()});
      if (message?.type === 'job') send({type: 'jobError', text});
      else if (message?.type === 'packages') send({type: 'packages', session: message.session, error: text});
      else if (message?.type === 'help') await this.deliver('help', {...message, error: text});
      else if (['table', 'reference'].includes(message?.type)) send({...message, error: text});
      // Only the Console has a place for errors, and it can be behind another tab.
      else if (this.ready('console')?.visible) void this.ready('console')!.webview.postMessage({type: 'error', text});
      else void vscode.window.showErrorMessage(text);
    }
  }

  private page(web: vscode.Webview, view: ViewKind | 'zoom' | 'output' | 'help-window' | 'profile') {
    const asset = (file: string) => web.asWebviewUri(vscode.Uri.joinPath(this.root, file));
    const nonce = randomBytes(16).toString('hex');
    const needsTerminal = view === 'terminal';
    const terminal = needsTerminal
      ? `<link rel="stylesheet" href="${asset('node_modules/@xterm/xterm/css/xterm.css')}">`
      : '';
    // xterm writes its text colors as style attributes.
    const attributes = needsTerminal ? " style-src-attr 'unsafe-inline';" : '';
    return `<!doctype html><html lang="en"><head>
      <meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-${nonce}' 'strict-dynamic' 'wasm-unsafe-eval'; connect-src ${web.cspSource}; style-src ${web.cspSource}; style-src-elem ${web.cspSource} 'unsafe-inline';${attributes} img-src blob: data:; form-action 'none'; base-uri 'none'">
      ${terminal}
      <link rel="stylesheet" href="${asset('resources/workbench.css')}">
      </head><body data-view="${view}"${hasTabLine() ? ' class="tab-line"' : ''}><script nonce="${nonce}" type="module" src="${asset('out/host.mjs')}"></script></body></html>`;
  }

  private panelState(panel?: Surface) {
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
      const stop = stopIn(active.request?.scope);
      const scope = active.request?.scope && {
        ...active.request.scope,
        here: undefined,
        sourceChanged: stop?.changed
      };
      // The document that holds the code shows the line, whoever started the command. The execution and
      // prompt tell its page a new stop from the same one after an edit.
      if (stop && !stop.changed && !active.sending && stop.doc === this.panels.get(panel as vscode.WebviewPanel))
        Object.assign(state, {stopped: [...stop.lines, active.id, active.last]});
      if (panel === active.panel && active.sending === 'frame') return {...state, phase: 'switching'};
      if (panel === active.panel && !active.sending)
        return {
          ...state,
          phase,
          execution: active.id,
          request: active.request && {...active.request, ...(scope && {scope})}
        };
      if (panel && panel === this.ready('environment') && active.request?.kind === 'debug') {
        if (active.sending === 'frame') return {...state, phase: 'switching'};
        if (!active.sending)
          return {
            ...state,
            phase,
            execution: active.id,
            request: {
              prompt: active.request.prompt,
              kind: 'debug' as const,
              question: '',
              segment: undefined as string | undefined,
              scope
            }
          };
      }
      return {...state, phase};
    }
    const running = this.running;
    if (running && state.phase === 'busy')
      return running.interrupting ? {...state, phase: 'interrupting'} : {...state, execution: running.id};
    return panel && this.prompt?.panel === panel ? {...state, continuation: this.prompt.id} : state;
  }

  status(phase: string, label: string, session: string, prompt?: {panel: Surface; id: number}, keepConsole = false) {
    if (this.state.session !== session) {
      // A new session reports its own folder when it is ready, and may run another R.
      this.directory = {};
      this.describeConsole();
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

  /** What the Console's and Jobs' buttons in VS Code's tab line depend on. */
  private tabLine = new Map<string, unknown>();
  /** The R releases whose number the manifest has a button for. */
  rVersions: ReadonlySet<string> = new Set();
  /** The release the running R names itself. */
  rVersion = '';
  setTabLine(key: string, value: unknown) {
    if (this.tabLine.get(key) === value) return;
    this.tabLine.set(key, value);
    void vscode.commands.executeCommand('setContext', key, value);
  }

  /** The buttons name what the Console page itself offers in the same state. */
  private updateTabLine() {
    const state: ReturnType<Workbench['panelState']> & {execution?: number; continuation?: number; request?: object} =
      this.panelState(this.ready('console'));
    const request = this.active?.request;
    const stepping = state.phase === 'waiting' && request?.kind === 'debug' && (request.scope?.frame ?? 1) === 1;
    this.setTabLine(
      'r4vs.console',
      stepping && 'request' in state
        ? 'paused'
        : state.execution !== undefined
          ? 'running'
          : state.continuation !== undefined
            ? 'unfinished'
            : 'idle'
    );
    // A release this build has no name for still opens the list.
    const shown = this.rVersions.has(this.rVersion) ? this.rVersion : 'other';
    this.setTabLine('r4vs.rVersion', this.state.session ? shown : '');
  }

  private notifyPanels(sameOutput = false) {
    this.updateTabLine();
    const post = (surface: Surface) => {
      const state = this.panelState(surface);
      // The owner retains this stop's output during a frame change. A fresh
      // panelState still includes it on reload and for approved inspection.
      if (sameOutput && 'request' in state && state.request) state.request = {...state.request, segment: undefined};
      void surface.webview.postMessage(state);
    };
    for (const {panel, ready} of this.views.values()) if (ready && this.belongs()) post(panel);
    for (const [panel, doc] of this.panels) {
      if (this.belongs(doc)) post(panel);
    }
    if (this.viewer && this.viewerConnected && !this.panels.has(this.viewer) && this.belongs()) post(this.viewer);
    for (const windows of [this.helpWindows, this.profileWindows]) {
      for (const [panel, entry] of windows) {
        if (!entry.ready) continue;
        if (this.belongs()) post(panel);
        else void panel.webview.postMessage({type: 'state', phase: 'off', label: '', session: ''});
      }
    }
  }

  log(entry: Entry, sender?: Surface) {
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

  /** Last execution's lightweight Global Environment change summary (§40). */
  get lastEnvChanges(): EnvChanges | undefined {
    return this.history.at(-1)?.changes;
  }

  finish(command: Command, status: Exclude<Command['status'], 'running'>, durationMs: number, result?: Result) {
    command.status = status;
    command.durationMs = durationMs;
    command.cpuMs = result?.cpuMs;
    command.plotPages = result && (result.pages?.length ?? 0) + Number(!!result.plot);
    if (result?.objects) {
      const prev = new Map(this.objects.map(o => [o.name, o]));
      const next = new Map(result.objects.map(o => [o.name, o]));
      const created: string[] = [];
      const modified: string[] = [];
      const removed: string[] = [];
      for (const [name, obj] of next) {
        const old = prev.get(name);
        if (!old) created.push(name);
        else if (
          old.kind !== obj.kind ||
          old.rows !== obj.rows ||
          old.cols !== obj.cols ||
          old.length !== obj.length ||
          old.bytes !== obj.bytes ||
          old.sample !== obj.sample ||
          old.preview !== obj.preview
        )
          modified.push(name);
      }
      for (const name of prev.keys()) {
        if (!next.has(name)) removed.push(name);
      }
      if (created.length || modified.length || removed.length) {
        command.changes = {created, modified, removed};
      }
    }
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
    {objects, count, attached, searchPath, layers, plot, pages, help, table, render, wd}: Result,
    image: Uint8Array | undefined,
    command: Command,
    source?: vscode.TextDocument
  ) {
    if (objects) this.objects = objects;
    this.setDirectory(wd);
    if (attached) this.attached = attached;
    if (searchPath) {
      this.searchPath = searchPath;
      for (const key of [...this.envObjects.keys()]) {
        if (!searchPath.includes(key)) this.envObjects.delete(key);
      }
    }
    if (layers) this.layers = layers;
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
    if (pages?.length || (plot && image && render)) {
      this.selectPlot(this.plots.length - 1);
      // A page of a report in Viewer stays.
      if (this.belongs() && !(this.ready('viewer')?.visible && this.shownReport?.hasPage))
        void this.panes.show('plots');
    } else this.renderPlots();
    // A changed count alone can leave the listed objects incomplete, which disables Clear.
    const counted = count !== this.count;
    this.count = count;
    if (objects || attached || searchPath || layers || counted)
      this.broadcast({
        type: 'snapshot',
        snapshot: this.snapshot,
        objects,
        count,
        attached,
        searchPath,
        layers,
        command: this.history.at(-1)?.id
      });
    if (help && this.belongs()) void this.showHelp(help, true);
    if (table) {
      const doc = source ?? this.sessionDocument();
      if (this.belongs(doc)) this.showTable(table, doc);
    }
  }

  /** Ends the session's state. A restart keeps the Console lines, History and drafts, like RStudio,
   *  and so does a restart whose R fails to start. */
  reset(keep?: 'restart' | 'failed') {
    this.embedded = false;
    this.active = undefined;
    this.prompt = undefined;
    this.sessionFolder = undefined;
    this.waiting.clear();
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
    this._errorMode = 'default';
    for (const state of this.breakpoints.values()) state.installed = [];
    this.expansion = undefined;
    this.installedPackages = [];
    this.currentHelp = undefined;
    for (const entry of this.helpWindows.values()) entry.help = undefined;
    this.helpRevision++;
    this.profiling = false;
    this.lastProfile = undefined;
    for (const entry of this.profileWindows.values()) entry.profile = undefined;
    this.profileRevision++;
    this.count = 0;
    this.attached = [];
    this.searchPath = [];
    this.envObjects.clear();
    this.layers = [];
    this.plots = [];
    this.plotIndex = -1;
    this.plotViews.clear();
    this.failedRenders = new WeakMap();
    this.broadcast(this.plotMessage());
    this.showViews();
    if (keep === 'restart') this.log({type: 'output', text: 'Restarting R session…'});
    this.status(keep === 'restart' ? 'restarting' : 'off', '', '', undefined, !!keep);
  }

  private broadcast(message: object, sender?: Surface) {
    const raw = (message as {type?: unknown}).type;
    const type = typeof raw === 'string' ? raw : '';
    const post = (surface: Surface, kind: ViewKind) => {
      if (destinations[type]?.includes(kind) === false) return;
      // The export page draws its own preview. Only selection metadata belongs there.
      const payload = type === 'plot' && kind === 'export' ? {...message, png: undefined} : message;
      void surface.webview.postMessage(surface === sender ? {...payload, submitted: true} : payload);
    };
    for (const [pane, {panel, ready}] of this.views) if (ready && this.belongs()) post(panel, pane);
    for (const [panel, doc] of this.panels) {
      if (this.belongs(doc)) post(panel, this.viewKinds.get(panel) ?? 'source');
    }
    if (this.viewer && this.viewerConnected && !this.panels.has(this.viewer) && this.belongs())
      post(this.viewer, 'data');
  }
}
