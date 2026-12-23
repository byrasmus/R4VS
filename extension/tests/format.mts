import {execFileSync} from 'node:child_process';
import {existsSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = join(import.meta.dirname, '../..');

export default function format(check: boolean) {
  const run = (bin: string, ...args: string[]) => execFileSync(bin, args, {cwd: root, stdio: 'inherit'});
  const files = [
    ...new Set(
      execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {
        cwd: root,
        encoding: 'utf8'
      }).split('\0')
    )
  ].filter(file => file && existsSync(join(root, file)));

  run('cargo', 'fmt', '--all', ...(check ? ['--check'] : []));

  const web = files.filter(file => /\.(?:[cm]?js|[cm]?ts|jsx|tsx|html|css|jsonc?|ya?ml)$/i.test(file));
  if (web.length)
    run(
      process.execPath,
      fileURLToPath(import.meta.resolve('prettier/bin/prettier.cjs')),
      check ? '--check' : '--write',
      '--',
      ...web
    );

  const r = files.filter(file => /\.(?:r|rmd|qmd)$/i.test(file));
  if (r.length) {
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
    run(rscript, '--vanilla', '-e', script, ...r);
  }
}

if (import.meta.main) format(process.argv.includes('--check'));
