import {spawn} from 'node:child_process';
import {existsSync, lstatSync, readFileSync, realpathSync, type BigIntStats} from 'node:fs';
import * as path from 'node:path';

/** Path to the packaged r4vs-runtime executable under the extension root. */
export const runtimeBinary = (root: {fsPath: string}) =>
  path.join(root.fsPath, 'out', process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');

// Build and Jobs use the same Rust supervisor. EOF asks it to stop its tree.
// Finalize only on close, after both UTF-8 streams deliver their last bytes.
export function runTask(
  binary: string,
  args: string[],
  cwd: string,
  append: (text: string) => void,
  finish: (code: number | null, stopped: boolean, durationMs: number) => void
) {
  const started = performance.now();
  const proc = spawn(binary, args, {cwd, windowsHide: true, stdio: 'pipe'});
  let stopped = false;
  let failed = false;
  const report = (error: Error) => {
    failed = true;
    append(`\n${error.message}\n`);
  };
  proc.on('error', report);
  proc.stdin.on('error', report);
  for (const stream of [proc.stdout, proc.stderr]) {
    stream.setEncoding('utf8').on('data', append).on('error', report);
  }
  const done = new Promise<number | null>(resolve => proc.once('close', resolve)).then(code =>
    finish(failed ? null : code, stopped, Math.round(performance.now() - started))
  );
  return {
    done,
    stop() {
      if (stopped) return;
      stopped = true;
      proc.stdin.end();
    }
  };
}

/** True when a path.relative() result escapes the base directory or crosses roots. */
export const isOutsideRelative = (rel: string) =>
  rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel);

/**
 * Checks that `fileFsPath` stays inside `folderFsPath` after resolving links on the
 * target itself (catching leaf and dangling symlinks) or its deepest existing ancestor.
 */
export function verifyPathInsideFolder(
  folderFsPath: string,
  fileFsPath: string,
  options?: {allowRoot?: boolean; message?: string}
) {
  const message = options?.message ?? 'Export inside the project folder.';
  const relative = path.relative(folderFsPath, fileFsPath);
  if ((!relative && !options?.allowRoot) || isOutsideRelative(relative)) throw new Error(message);
  let existing = fileFsPath;
  for (;;) {
    try {
      lstatSync(existing);
      break;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code;
      if (code !== 'ENOENT' && code !== 'ENOTDIR') throw new Error(message);
      const next = path.dirname(existing);
      if (next === existing) throw new Error(message);
      existing = next;
    }
  }
  let inside: string;
  try {
    inside = path.relative(realpathSync.native(folderFsPath), realpathSync.native(existing));
  } catch {
    throw new Error(message);
  }
  if (isOutsideRelative(inside)) throw new Error(message);
  return relative;
}

// Compare the native file, not just its name, across an approval or a wait.
// Directory timestamps also change whenever unrelated files are saved.
export function fileIdentity(stat: BigIntStats) {
  const {dev, ino, size, mtimeNs, ctimeNs} = stat;
  return stat.isDirectory() ? {dev, ino} : {dev, ino, size, mtimeNs, ctimeNs};
}

/**
 * A path as R spells it on the workspace host. On Windows VS Code lowers the drive letter
 * and R reports its home with an upper-case one, so the bar's ~ form needs them to agree.
 */
export const hostPath = (fsPath: string) =>
  process.platform === 'win32' ? fsPath.replaceAll('\\', '/').replace(/^[a-z]:/, drive => drive.toUpperCase()) : fsPath;

/** What the file name says about how the document is written. Rust holds the grammar of each kind. */
export function documentKind(file: string) {
  const extension = /\.(r|qmd|rmd|rnw|snw|tex)$/i.exec(file)?.[1]?.toLowerCase();
  if (extension === 'r') return 'script';
  if (extension === 'tex') return 'latex';
  if (extension === 'rnw' || extension === 'snw') return 'sweave';
  return extension && 'markdown';
}

/**
 * The front matter of a Markdown report that declares parameters, for R to read.
 * Pre-R synchronous heuristic mirroring `r4vs_report::front_matter` and `knitr:::yaml_front_matter`
 * so VS Code's synchronous tool confirmation can display declared YAML before starting R;
 * compared directly against live `knitr::knit_params` in `extension/tests/preview.test.mts`.
 */
export function frontMatterText(kind: ReturnType<typeof documentKind>, text: string) {
  if (kind !== 'markdown') return;
  const lines = text.replaceAll('\r\n', '\n').split('\n');
  let start = 0;
  while (start < lines.length && /^[ \t]*$/.test(lines[start]!)) start++;
  if (!/^---[ \t]*$/.test(lines[start] ?? '')) return;
  const end = lines.findIndex((line, i) => i > start && /^(?:---|\.\.\.)[ \t]*$/.test(line));
  if (end <= start + 1) return;
  const front = lines.slice(start, end + 1).join('\n');
  return /^params:/m.test(front) ? front : undefined;
}

/** Parses newline-delimited R history files (.Rhistory) into non-empty command lines. */
export function parseRHistory(text: string) {
  return text
    .replaceAll('\r\n', '\n')
    .replaceAll('\r', '\n')
    .split('\n')
    .filter(line => line.trim().length > 0);
}

/** Formats session commands into a UTF-8 LF .Rhistory file compatible with R's loadhistory(). */
export function formatRHistory(commands: readonly {text: string}[]) {
  const lines = commands
    .map(c => c.text.replaceAll('\r\n', '\n').replaceAll('\r', '\n').trimEnd())
    .filter(line => line.trim().length > 0);
  return lines.length ? lines.join('\n') + '\n' : '';
}

/** Human-readable text for an unknown thrown value. */
export const errorMessage = (error: unknown) => (error instanceof Error ? error.message : String(error));

type Manifest = {
  contributes?: {
    customEditors?: {priority?: string | {textEditor?: string}; selector?: {filenamePattern?: string}[]}[];
  };
};

/**
 * Whether VS Code shows a saved plot. It draws images and SVG itself. A viewer for PDF or TIFF is an extension, built in
 * since 1.151 for PDF, and its manifest says so. No public API lists the viewers inside VS Code, so the two are named here.
 */
export function opensInCode(filePath: string, extensions: readonly {packageJSON: Manifest}[]) {
  const name = path.basename(filePath).toLowerCase();
  if (!['.pdf', '.tif', '.tiff', '.xlsx'].includes(path.extname(name))) return true;
  return extensions.some(({packageJSON}) =>
    packageJSON.contributes?.customEditors?.some(
      ({priority, selector}) =>
        // An optional editor opens only when the user picks it.
        (typeof priority === 'object' ? priority.textEditor : priority) !== 'option' &&
        selector?.some(({filenamePattern: glob}) => glob && path.matchesGlob(name, glob.toLowerCase()))
    )
  );
}

/** Builds a safe `base::source()` R call using normalized host paths. */
export function buildSourceCall(fsPath: string, echo: boolean): string {
  return `base::source(${JSON.stringify(hostPath(fsPath))}, echo = ${echo ? 'TRUE' : 'FALSE'}, keep.source = TRUE)`;
}

// A synchronous hint for status only. Without build-time Plumber, only plumber.R
// is recognised. Executing a router still requires approval and plumber::pr().
const plumberGrammar = path.join(__dirname, 'plumber.json');
const plumberTags: string[] = existsSync(plumberGrammar) ? JSON.parse(readFileSync(plumberGrammar, 'utf8')) : [];
const plumberTag = plumberTags.length ? new RegExp(plumberTags.join('|'), 'm') : undefined;

export function isPlumberScript(fileName: string, text: string): boolean {
  const base = path.basename(fileName).toLowerCase();
  if (!base.endsWith('.r')) return false;
  if (base === 'plumber.r') return true;
  return plumberTag?.test(text) ?? false;
}
