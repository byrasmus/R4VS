import {execFileSync, spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {existsSync, readFileSync, statSync, writeFileSync} from 'node:fs';
import {availableParallelism} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = join(import.meta.dirname, '../..');
const cacheDir = join(root, 'target');
const stylerCachePath = join(cacheDir, 'styler-cache.json');

function run(bin: string, ...args: string[]): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, {cwd: root, stdio: 'inherit'});
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`${bin} failed (${signal || code})`));
    });
  });
}

function hashFile(file: string) {
  return createHash('sha256')
    .update(readFileSync(join(root, file)))
    .digest('hex');
}

function readStylerCache(): Record<string, string> {
  if (process.env.CI || !existsSync(stylerCachePath)) return {};
  try {
    const parsed = JSON.parse(readFileSync(stylerCachePath, 'utf8'));
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, string>) : {};
  } catch {
    return {};
  }
}

async function runStyler(files: string[], check: boolean) {
  const cache = readStylerCache();
  const pending = files.filter(file => cache[file] !== hashFile(file));
  if (!pending.length) return;
  const bin = process.platform === 'win32' ? 'Rscript.exe' : 'Rscript';
  const rscript = process.env.R_HOME ? join(process.env.R_HOME, 'bin', bin) : bin;
  const dry = check ? 'fail' : 'off';
  // R uses the native encoding when parsing comments, including on Windows.
  const script = [
    "if (!l10n_info()[['UTF-8']]) Sys.setlocale('LC_CTYPE', if (.Platform$OS.type == 'windows') '.UTF-8' else 'C.UTF-8')",
    "if (!l10n_info()[['UTF-8']]) stop('Styler requires a UTF-8 locale to preserve source text.')",
    "if (!requireNamespace('styler', quietly = TRUE)) stop('Install styler with install.packages(\"styler\").')",
    'styler::cache_deactivate()',
    `result <- styler::style_file(commandArgs(TRUE), scope = 'line_breaks', dry = '${dry}')`,
    'if (anyNA(result$changed)) quit(status = 1)'
  ].join('; ');
  // Balance files by byte size across R workers so one large script does not block the rest.
  const workers = Math.min(pending.length, Math.max(1, Math.min(4, Math.floor(availableParallelism() / 2))));
  const buckets = Array.from({length: workers}, () => ({size: 0, files: [] as string[]}));
  const sized = pending.map(file => ({file, size: statSync(join(root, file)).size})).sort((a, b) => b.size - a.size);
  for (const item of sized) {
    const target = buckets.reduce((a, b) => (a.size <= b.size ? a : b));
    target.files.push(item.file);
    target.size += item.size;
  }
  await Promise.all(buckets.filter(b => b.files.length).map(b => run(rscript, '--vanilla', '-e', script, ...b.files)));
  if (!process.env.CI && existsSync(cacheDir)) {
    for (const file of pending) cache[file] = hashFile(file);
    writeFileSync(stylerCachePath, JSON.stringify(cache));
  }
}

export default async function format(check: boolean, {rust = true} = {}) {
  const files = [
    ...new Set(
      execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {
        cwd: root,
        encoding: 'utf8'
      }).split('\0')
    )
  ].filter(file => file && existsSync(join(root, file)));

  const tasks: Promise<void>[] = [];
  if (rust) tasks.push(run('cargo', 'fmt', '--all', ...(check ? ['--check'] : [])));

  const web = files.filter(file => /\.(?:[cm]?js|[cm]?ts|jsx|tsx|html|css|jsonc?|ya?ml)$/i.test(file));
  if (web.length)
    tasks.push(
      run(
        process.execPath,
        fileURLToPath(import.meta.resolve('prettier/bin/prettier.cjs')),
        check ? '--check' : '--write',
        '--',
        ...web
      )
    );

  const r = files.filter(file => /\.(?:r|rmd|qmd)$/i.test(file));
  if (r.length) tasks.push(runStyler(r, check));

  await Promise.all(tasks);
}

if (import.meta.main) await format(process.argv.includes('--check'));
