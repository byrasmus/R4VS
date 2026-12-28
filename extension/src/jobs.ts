import * as vscode from 'vscode';
import {lstatSync, mkdtempSync, readFileSync, rmSync, statSync} from 'node:fs';
import {isDeepStrictEqual} from 'node:util';
import {tmpdir} from 'node:os';
import * as path from 'node:path';
import {documentKind, errorMessage, fileIdentity, hostPath, runTask, verifyPathInsideFolder} from './runtime';

export const jobResultsModes = {
  none: {
    label: "Don't copy results",
    description: 'Runs in an isolated R process without saving workspace objects.'
  },
  global: {
    label: 'Copy to Global Environment',
    description: 'Captures serializable top-level objects so you can import them into Global Environment.'
  },
  env: {
    label: 'Copy into results environment',
    description: 'Captures serializable top-level objects so you can import them into a named environment.'
  }
} as const;
export type JobResultsMode = keyof typeof jobResultsModes;
export type JobPhase = 'running' | 'succeeded' | 'failed' | 'stopped';
export type JobOrigin = 'user' | 'agent';

export type SkippedObject = {name: string; reason: string};

export type JobSummary = {
  id: string;
  name: string;
  script: string;
  workingDirectory: string;
  phase: JobPhase;
  origin: JobOrigin;
  resultsMode: JobResultsMode;
  resultsName?: string;
  resultsReady: boolean;
  resultsObjects?: string[];
  skippedObjects?: SkippedObject[];
  imported: boolean;
  importedTarget?: string;
  exitCode?: number;
  durationMs?: number;
  startedAt: string;
  outputBytes: number;
};

export type JobsState = {
  revision: number;
  available: boolean;
  defaultScript?: string;
  defaultDir?: string;
  items: JobSummary[];
};

export type StartJobOptions = {
  script: string;
  workingDirectory?: string;
  name?: string;
  resultsMode?: JobResultsMode;
  resultsName?: string;
};

type JobRecord = {
  summary: JobSummary;
  scriptPath: string;
  workingDirPath: string;
  resultsDir?: string;
  resultsRds?: string;
  resultsMeta?: string;
  resultsIdentity?: ReturnType<typeof fileIdentity>;
  chunks: string[];
  child?: ReturnType<typeof runTask>;
};

/** Parses and validates the UTF-8 JSON metadata written by runtime/src/job.R via jsonlite. */
export function parseJobMeta(text: string): {saved: string[]; skipped: SkippedObject[]} {
  const raw: unknown = JSON.parse(text);
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new Error('Invalid job metadata.');
  const {saved, skipped} = raw as {saved?: unknown; skipped?: unknown};
  if (
    !Array.isArray(saved) ||
    !saved.every(name => typeof name === 'string') ||
    !Array.isArray(skipped) ||
    !skipped.every(item => item && typeof item.name === 'string' && typeof item.reason === 'string')
  )
    throw new Error('Invalid job metadata.');
  return {saved, skipped};
}

/** Default R results environment name derived from a script file name. */
export function defaultResultsName(scriptPath: string) {
  const stem = path.basename(scriptPath, path.extname(scriptPath)).trim() || 'job';
  return `${stem}_results`;
}

/** Builds the explicit R call that imports captured job results into the live session. */
export function buildImportCall(rdsPath: string, target: 'global' | 'env', envName?: string) {
  const file = JSON.stringify(hostPath(rdsPath));
  if (target === 'global')
    return `local({ e <- readRDS(${file}); list2env(as.list(e, all.names = TRUE), envir = .GlobalEnv); invisible(ls(e, all.names = TRUE)) })`;
  const name = envName?.trim();
  if (!name) throw new Error('Results environment name cannot be empty.');
  return `local({ e <- readRDS(${file}); parent.env(e) <- globalenv(); assign(${JSON.stringify(name)}, e, envir = .GlobalEnv); invisible(ls(e, all.names = TRUE)) })`;
}

// Manages multiple simultaneous isolated R background jobs for the selected project/session.
// Complete job logs remain in memory without artificial size caps until the job is removed
// or the session ends. Temporary results folders are cleaned up on removal and shutdown.
export class Jobs {
  private revision = 1;
  private nextId = 1;
  private folder?: vscode.Uri;
  private r?: string;
  private records = new Map<string, JobRecord>();

  constructor(
    private readonly binary: string,
    private readonly changed: (message: object) => void,
    private readonly activeScript: () => vscode.Uri | undefined = () => undefined
  ) {}

  /** Binds Jobs to the selected session folder and R executable. Undefined stops and clears all jobs. */
  async select(folder: vscode.Uri | undefined, r?: string) {
    await this.stopAll();
    this.cleanupAllTemp();
    this.records.clear();
    this.folder = folder;
    this.r = r;
    this.revision++;
    this.changed(this.message());
  }

  /** Preserves jobs when the live session restarts for the same project and R (e.g. Install and Restart). */
  async rebind(folder: vscode.Uri | undefined, r?: string) {
    if (folder && this.folder && folder.toString() === this.folder.toString() && r === this.r) {
      this.changed(this.message());
      return;
    }
    await this.select(folder, r);
  }

  private defaults() {
    const folder = this.folder?.scheme === 'file' ? this.folder.fsPath : undefined;
    if (!folder) return {defaultScript: undefined, defaultDir: undefined};
    const active = this.activeScript();
    let defaultScript: string | undefined;
    if (active?.scheme === 'file' && documentKind(active.path) === 'script') {
      try {
        const rel = verifyPathInsideFolder(folder, active.fsPath, {
          message: 'Background job script must be inside the project folder.'
        });
        defaultScript = hostPath(rel);
      } catch {
        // Active file is outside the project folder; leave default empty.
      }
    }
    return {defaultScript, defaultDir: '.'};
  }

  get anyFinished() {
    return [...this.records.values()].some(({summary}) => summary.phase !== 'running');
  }

  get currentRevision() {
    return this.revision;
  }

  status(): JobsState {
    const {defaultScript, defaultDir} = this.defaults();
    return {
      revision: this.revision,
      available: this.folder?.scheme === 'file',
      defaultScript,
      defaultDir,
      items: [...this.records.values()].map(record => ({
        ...record.summary,
        resultsObjects: record.summary.resultsObjects ? [...record.summary.resultsObjects] : undefined,
        skippedObjects: record.summary.skippedObjects ? record.summary.skippedObjects.map(s => ({...s})) : undefined
      }))
    };
  }

  /** Snapshot message for the Jobs pane (logs are fetched on demand and streamed as deltas). */
  message() {
    return {type: 'jobs', ...this.status()};
  }

  /** Resolves and validates a job start request before approval or launch. */
  resolveStart(options: StartJobOptions, origin: JobOrigin) {
    const folder = this.folder;
    if (!folder || folder.scheme !== 'file')
      throw new Error('Background jobs require a local project folder on the workspace host.');
    if (typeof options.script !== 'string' || !options.script.trim())
      throw new Error('Choose an R script to run as a background job.');
    const mode = options.resultsMode ?? 'none';
    if (!Object.hasOwn(jobResultsModes, mode)) throw new Error('Use resultsMode: none, global or env.');
    const resolve = (raw: string, label: string, directory: boolean) => {
      const absolute = path.resolve(folder.fsPath, raw);
      let relative: string;
      try {
        relative =
          verifyPathInsideFolder(folder.fsPath, absolute, {
            allowRoot: directory,
            message: `${label} must be inside the project folder.`
          }) || '.';
      } catch (error) {
        if (origin === 'agent') throw error;
        relative = absolute;
      }
      const stat = statSync(absolute, {bigint: true, throwIfNoEntry: false});
      if (!stat || !(directory ? stat.isDirectory() : stat.isFile()))
        throw new Error(`${label} ${stat ? 'has the wrong file type' : 'not found'}: ${raw}`);
      return {absolute, relative: hostPath(relative), stat};
    };
    const script = resolve(options.script.trim(), 'Background job script', false);
    const dir = resolve(options.workingDirectory?.trim() || '.', 'Working directory', true);
    const scriptPath = script.absolute;
    const dirtyDoc = vscode.workspace.textDocuments.find(
      doc => doc.isDirty && doc.uri.scheme === 'file' && path.relative(doc.uri.fsPath, scriptPath) === ''
    );
    if (dirtyDoc && origin === 'agent') {
      throw new Error(
        `Unsaved changes in ${vscode.workspace.asRelativePath(dirtyDoc.uri, false)} would not be run. Save the script first.`
      );
    }

    const name = options.name?.trim() || path.basename(scriptPath);
    const resultsName = mode === 'env' ? options.resultsName?.trim() || defaultResultsName(scriptPath) : undefined;
    return {
      scriptPath,
      relScript: script.relative,
      workingDirPath: dir.absolute,
      relDir: dir.relative,
      scriptIdentity: fileIdentity(script.stat),
      directoryIdentity: fileIdentity(dir.stat),
      name,
      resultsMode: mode,
      resultsName,
      dirtyDoc
    };
  }

  /** Starts an isolated background R job. Returns immediately with the running job summary. */
  async start(
    options: StartJobOptions,
    origin: JobOrigin,
    verify?: (resolved: ReturnType<Jobs['resolveStart']>) => void
  ) {
    let resolved = this.resolveStart(options, origin);
    const {folder, r} = this;
    if (origin === 'user' && resolved.dirtyDoc) {
      const doc = resolved.dirtyDoc;
      const version = doc.version;
      if (!(await doc.save()) || doc.isClosed || doc.isDirty || doc.version !== version)
        throw new Error('The script changed or could not be saved. Review it before starting the job.');
      resolved = this.resolveStart(options, origin);
      if (folder !== this.folder || r !== this.r) throw new Error('The R session changed. Start the job again.');
    }
    verify?.(resolved);
    let resultsDir: string | undefined;
    let resultsRds: string | undefined;
    let resultsMeta: string | undefined;
    const args = ['--job', resolved.scriptPath, resolved.resultsMode];
    if (resolved.resultsMode !== 'none') {
      resultsDir = mkdtempSync(path.join(tmpdir(), 'r4vs-job-'));
      resultsRds = path.join(resultsDir, 'results.rds');
      resultsMeta = path.join(resultsDir, 'meta.json');
      args.push(resultsRds, resultsMeta);
    }
    if (r) args.push(r);

    const id = `j${this.nextId++}`;
    const summary: JobSummary = {
      id,
      name: resolved.name,
      script: resolved.relScript,
      workingDirectory: resolved.relDir,
      phase: 'running',
      origin,
      resultsMode: resolved.resultsMode,
      resultsName: resolved.resultsName,
      resultsReady: false,
      imported: false,
      startedAt: new Date().toISOString(),
      outputBytes: 0
    };

    const record: JobRecord = {
      summary,
      scriptPath: resolved.scriptPath,
      workingDirPath: resolved.workingDirPath,
      resultsDir,
      resultsRds,
      resultsMeta,
      chunks: []
    };

    const append = (text: string) => {
      record.chunks.push(text);
      summary.outputBytes += Buffer.byteLength(text, 'utf8');
      this.changed({type: 'jobOutput', id, text, outputBytes: summary.outputBytes});
    };
    const finish = (code: number | null, stopped: boolean, durationMs: number) => {
      record.child = undefined;
      summary.durationMs = durationMs;
      summary.phase = stopped ? 'stopped' : code === 0 ? 'succeeded' : 'failed';
      if (!stopped && code !== null) summary.exitCode = code;
      if (summary.phase === 'succeeded') this.finalizeResults(record, append);
      else this.cleanupTemp(record);
      this.revision++;
      this.changed(this.message());
    };
    try {
      record.child = runTask(this.binary, args, resolved.workingDirPath, append, finish);
    } catch (error) {
      this.cleanupTemp(record);
      throw error;
    }
    this.records.set(id, record);
    this.revision++;
    this.changed(this.message());
    return {...record.summary};
  }

  private finalizeResults(record: JobRecord, append: (text: string) => void) {
    if (!record.resultsRds || !record.resultsMeta) return;
    try {
      const metaText = readFileSync(record.resultsMeta, 'utf8');
      const {saved, skipped} = parseJobMeta(metaText);
      if (skipped.length) record.summary.skippedObjects = skipped;
      if (saved.length) {
        const file = lstatSync(record.resultsRds, {bigint: true});
        if (!file.isFile()) throw new Error('Expected a regular job results file.');
        record.resultsIdentity = fileIdentity(file);
        record.summary.resultsObjects = saved;
        record.summary.resultsReady = true;
      } else {
        record.summary.resultsObjects = [];
        record.summary.resultsReady = false;
        this.cleanupTemp(record);
      }
    } catch (error) {
      record.summary.phase = 'failed';
      append(`\nCould not load job results: ${errorMessage(error)}\n`);
      record.summary.resultsReady = false;
      this.cleanupTemp(record);
    }
  }

  private cleanupTemp(record: JobRecord) {
    if (record.resultsDir) {
      try {
        rmSync(record.resultsDir, {recursive: true, force: true});
      } catch (error) {
        void vscode.window.showWarningMessage(
          `Could not clean up job results in ${record.resultsDir}: ${errorMessage(error)}`
        );
        return;
      }
      record.resultsDir = undefined;
      record.resultsRds = undefined;
      record.resultsMeta = undefined;
      record.resultsIdentity = undefined;
    }
  }

  private cleanupAllTemp() {
    for (const record of this.records.values()) this.cleanupTemp(record);
  }

  /** Stops a single running job and waits for its process tree to exit. */
  async stop(id: string) {
    const record = this.job(id);
    const child = record.child;
    if (!child) return {...record.summary};
    child.stop();
    await child.done;
    return {...record.summary};
  }

  /** Stops all running jobs and waits for them to terminate. */
  async stopAll() {
    const running = [...this.records.values()].map(r => r.child).filter((c): c is NonNullable<typeof c> => !!c);
    for (const child of running) child.stop();
    await Promise.all(running.map(child => child.done));
  }

  summary(id: string): Readonly<JobSummary> {
    return this.job(id).summary;
  }

  private job(id: string) {
    const record = this.records.get(id);
    if (!record) throw new Error(`Unknown background job: ${id}. Refresh session status.`);
    return record;
  }

  /** Returns the complete output log of a job without truncation. */
  log(id: string, expectedRevision?: number) {
    if (expectedRevision !== undefined && expectedRevision !== this.revision)
      throw new Error('Background jobs changed. Refresh session status.');
    const record = this.job(id);
    return {
      id,
      name: record.summary.name,
      phase: record.summary.phase,
      exitCode: record.summary.exitCode,
      outputBytes: record.summary.outputBytes,
      log: record.chunks.join('')
    };
  }

  /** Validates and builds the R import call for a job's captured results. */
  prepareImport(id: string, target?: 'global' | 'env', envName?: string) {
    const record = this.job(id);
    if (record.summary.phase !== 'succeeded') throw new Error('Only a succeeded background job can import results.');
    if (!record.summary.resultsReady || !record.resultsRds || !record.resultsIdentity)
      throw new Error('This job has no captured results to import.');
    const file = lstatSync(record.resultsRds, {bigint: true, throwIfNoEntry: false});
    if (!file?.isFile() || !isDeepStrictEqual(record.resultsIdentity, fileIdentity(file)))
      throw new Error('Job results changed or disappeared. Run the job again before importing.');
    const resolvedTarget = target ?? (record.summary.resultsMode === 'env' ? 'env' : 'global');
    if (resolvedTarget !== 'env' && resolvedTarget !== 'global') throw new Error('Choose a valid job import target.');
    const resolvedName =
      resolvedTarget === 'env'
        ? envName?.trim() || record.summary.resultsName || defaultResultsName(record.scriptPath)
        : undefined;
    const call = buildImportCall(record.resultsRds, resolvedTarget, resolvedName);
    return {
      job: {...record.summary},
      target: resolvedTarget,
      targetLabel: resolvedTarget === 'global' ? 'Global Environment' : resolvedName!,
      objects: [...(record.summary.resultsObjects ?? [])],
      skipped: record.summary.skippedObjects ? record.summary.skippedObjects.map(s => ({...s})) : [],
      call
    };
  }

  markImported(id: string, targetLabel: string) {
    const record = this.records.get(id);
    if (!record) return;
    record.summary.imported = true;
    record.summary.importedTarget = targetLabel;
    this.revision++;
    this.changed(this.message());
  }

  /** Restarts a finished job using its original script, working directory, name and results mode. */
  restart(id: string, origin: JobOrigin) {
    const record = this.job(id);
    if (record.summary.phase === 'running') throw new Error('Stop the running job before restarting it.');
    return this.start(
      {
        script: record.scriptPath,
        workingDirectory: record.workingDirPath,
        name: record.summary.name,
        resultsMode: record.summary.resultsMode,
        resultsName: record.summary.resultsName
      },
      origin
    );
  }

  /** Removes a single finished job and cleans up its temporary results folder. */
  remove(id: string) {
    const record = this.job(id);
    if (record.child) throw new Error('Cannot remove a running background job. Stop it first.');
    this.cleanupTemp(record);
    this.records.delete(id);
    this.revision++;
    this.changed(this.message());
    return this.status();
  }

  /** Removes all finished (non-running) jobs and cleans up their temporary results folders. */
  clearFinished() {
    let removed = 0;
    for (const [id, record] of this.records) {
      if (record.child) continue;
      this.cleanupTemp(record);
      this.records.delete(id);
      removed++;
    }
    if (removed) {
      this.revision++;
      this.changed(this.message());
    }
    return this.status();
  }
}
