import {statSync} from 'node:fs';
import {fileIdentity, hostPath, verifyPathInsideFolder} from './runtime';

// The user can pick an external archive. Agent file operations are project-scoped.
export function packageFile(file: string, required: boolean, project?: string) {
  if (project) verifyPathInsideFolder(project, file, {message: 'Select a file inside the workspace folder.'});
  const stat = statSync(file, {bigint: true, throwIfNoEntry: false});
  if (stat ? !stat.isFile() : required) throw new Error('Select an existing package file.');
  return {file, identity: stat && fileIdentity(stat)};
}

export type InstalledPackage = {
  name: string;
  version: string;
  title?: string;
  priority?: string;
  libPath?: string;
};

export type OutdatedPackage = {
  name: string;
  installed: string;
  available: string;
  libPath?: string;
};

export const packageActions = [
  'list',
  'outdated',
  'install',
  'update',
  'remove',
  'attach',
  'detach',
  'renvStatus',
  'renvSnapshot',
  'renvRestore'
] as const;
export type PackageAction = (typeof packageActions)[number];

/** Only split the UI input here. The selected R process validates names in its locale. */
export function parsePackageNames(input: string | readonly string[]): string[] {
  const raw = typeof input === 'string' ? input.split(/[\s,]+/) : input;
  if (!Array.isArray(raw) || raw.some(item => typeof item !== 'string'))
    throw new Error('Package names must be strings.');
  const names = [...new Set(raw.map(name => name.trim()).filter(Boolean))];
  if (!names.length) throw new Error('Provide at least one R package name.');
  return names;
}

function repoExpr(repos?: string): string {
  if (repos !== undefined) {
    const trimmed = repos.trim();
    if (!URL.canParse(trimmed) || !['https:', 'http:', 'file:'].includes(new URL(trimmed).protocol))
      throw new Error('Repository URL must start with https://, http://, or file://.');
    return JSON.stringify(trimmed);
  }
  return 'local({ r <- getOption("repos"); if (is.null(r) || !length(r)) r <- c(CRAN = "https://cloud.r-project.org") else r[r == "@CRAN@"] <- "https://cloud.r-project.org"; r })';
}

function rCharVec(items: readonly string[]): string {
  return `c(${items.map(item => JSON.stringify(item)).join(', ')})`;
}

// Resolve helpers in base, even when the user has defined c, eval or getOption.
function packageCommand(code: string) {
  return `base::evalq({ ${code} }, base::list(), base::baseenv())`;
}

/** Builds a live-R `utils::install.packages()` call for a repository or a local archive. */
export function buildInstallCall(options: {
  packages?: string | readonly string[];
  archive?: string;
  dependencies?: boolean;
  repos?: string;
  lib?: string;
}): string {
  const hasPackages =
    typeof options.packages === 'string'
      ? options.packages.trim().length > 0
      : options.packages !== undefined && options.packages.length > 0;
  const archive = options.archive?.trim();
  if (hasPackages && archive) throw new Error('Provide either package names or a local archive path, not both.');
  if (!hasPackages && !archive) throw new Error('Provide package names or a local archive path to install.');
  const libArg = options.lib ? `, lib = ${JSON.stringify(hostPath(options.lib))}` : '';
  if (archive) {
    const pathLit = JSON.stringify(hostPath(archive));
    // For one local archive install.packages(type = "both") resolves the native binary or source.
    return packageCommand(
      `utils::install.packages(${pathLit}, repos = NULL, type = if (.Platform$pkgType == "source") "source" else "both"${libArg})`
    );
  }
  const names = parsePackageNames(options.packages!);
  const deps = options.dependencies === false ? 'FALSE' : 'NA';
  return packageCommand(
    `utils::install.packages(${rCharVec(names)}, repos = ${repoExpr(options.repos)}, dependencies = ${deps}${libArg})`
  );
}

/** Builds a safe live-R `utils::update.packages(..., ask = FALSE)` call. */
export function buildUpdateCall(options: {packages?: string | readonly string[]; repos?: string} = {}): string {
  const hasPackages =
    typeof options.packages === 'string'
      ? options.packages.trim().length > 0
      : options.packages !== undefined && options.packages.length > 0;
  const names = hasPackages ? parsePackageNames(options.packages!) : undefined;
  const oldArg = names ? `, oldPkgs = ${rCharVec(names)}` : '';
  return packageCommand(`utils::update.packages(ask = FALSE, repos = ${repoExpr(options.repos)}${oldArg})`);
}

/** Builds a safe live-R `utils::remove.packages()` call, detaching first if loaded and refusing base packages. */
export function buildRemoveCall(pkg: string, options?: {priority?: string; lib?: string}): string {
  const [name] = parsePackageNames([pkg]);
  if (options?.priority === 'base' || name === 'base') throw new Error(`Cannot remove base R package "${name}".`);
  const libArg = options?.lib ? `, lib = ${JSON.stringify(hostPath(options.lib))}` : '';
  return packageCommand(
    `p <- ${JSON.stringify(name)}; s <- paste0("package:", p); if (s %in% search()) detach(s, unload = TRUE, character.only = TRUE); utils::remove.packages(p${libArg})`
  );
}

/** Builds a safe live-R `library()` call. */
export function buildAttachCall(pkg: string): string {
  const [name] = parsePackageNames([pkg]);
  return `base::library(${JSON.stringify(name)}, character.only = TRUE)`;
}

/** Builds a safe live-R `detach()` call, refusing the base package. */
export function buildDetachCall(pkg: string): string {
  const [name] = parsePackageNames([pkg]);
  if (name === 'base') throw new Error('Cannot detach the base package.');
  return `base::detach(${JSON.stringify(`package:${name}`)}, unload = TRUE, character.only = TRUE)`;
}

/** Target the approved project even if the user changed getwd() in the Console. */
export function buildRenvCall(action: 'renvSnapshot' | 'renvRestore', root: string, lockPath?: string): string {
  const operation = action === 'renvSnapshot' ? 'snapshot' : 'restore';
  const lock = lockPath ? `, lockfile = ${JSON.stringify(hostPath(lockPath))}` : '';
  return `if (!requireNamespace("renv", quietly = TRUE)) stop('Install renv with install.packages("renv").') else renv::${operation}(project = ${JSON.stringify(hostPath(root))}${lock}, prompt = FALSE)`;
}
