// Build a local preview from named inputs only. Never publish or modify an R library.
import fs from 'node:fs';
import path from 'node:path';
import {execSync, execFileSync} from 'node:child_process';
import {tmpdir} from 'node:os';
const manifest = JSON.parse(fs.readFileSync(path.join(import.meta.dirname, 'package.json'), 'utf8'));
const [codec, output] = process.argv.slice(2);
if (!codec || !path.isAbsolute(codec) || !output || !path.isAbsolute(output) || !output.endsWith('.vsix'))
  throw new Error('Provide absolute paths to a reviewed jsonlite package directory and a new .vsix file.');

const win = process.platform === 'win32';
const alpine =
  process.platform === 'linux' && !('glibcVersionRuntime' in (process.report.getReport() as {header: object}).header);
const target = (alpine ? 'alpine' : process.platform) + '-' + process.arch;
const stage = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-vsix-'));
try {
  function copy(file: string, source = path.join(import.meta.dirname, file)) {
    const dest = path.join(stage, file);
    fs.mkdirSync(path.dirname(dest), {recursive: true});
    fs.copyFileSync(source, dest, fs.constants.COPYFILE_EXCL);
  }
  // The Marketplace publisher is an owner decision. Keep this identity local.
  delete manifest.devDependencies;
  delete manifest.scripts;
  manifest.publisher = 'r4vs-local';
  manifest.files = ['LICENSE', 'out/**', 'resources/**', 'node_modules/@xterm/**'];
  fs.writeFileSync(path.join(stage, 'package.json'), JSON.stringify(manifest, null, 2));
  copy('LICENSE', path.join(import.meta.dirname, '../LICENSE'));
  copy('README.md');
  for (const file of ['workbench.css', 'live-r.instructions.md', 'icon.png', 'activity-icon.svg'])
    copy('resources/' + file);
  for (const guide of manifest.contributes.walkthroughs) for (const step of guide.steps) copy(step.media.markdown);
  for (const file of fs.readdirSync(path.join(import.meta.dirname, 'src'))) {
    if (/\.m?ts$/.test(file) && !file.endsWith('.d.ts')) copy('out/' + file.replace(/ts$/, 'js'));
  }
  copy('out/r4vs_ui.js');
  copy('out/r4vs_ui_bg.wasm');
  copy('out/plumber.json');
  copy(win ? 'out/r4vs-runtime.exe' : 'out/r4vs-runtime');
  copy(win ? 'out/r4vs-embed.exe' : 'out/r4vs-embed');
  copy(win ? 'out/r4vsview.dll' : 'out/r4vsview.so');
  for (const name of ['xterm', 'addon-fit']) {
    const dir = 'node_modules/@xterm/' + name + '/';
    for (const file of ['LICENSE', 'package.json', 'lib/' + name + '.mjs']) copy(dir + file);
  }
  copy('node_modules/@xterm/xterm/css/xterm.css');

  const library = 'out/r-library';
  const bin = win ? 'Rscript.exe' : 'Rscript';
  const r = process.env.R_HOME ? path.join(process.env.R_HOME, 'bin', bin) : bin;
  const arch = execFileSync(r, ['--vanilla', '-e', 'cat(.Platform$r_arch)'], {encoding: 'utf8'}).trim();
  const native = path.join('libs', arch, win ? 'jsonlite.dll' : 'jsonlite.so');
  for (const file of [
    'DESCRIPTION',
    'NAMESPACE',
    'LICENSE',
    'Meta/package.rds',
    'Meta/nsInfo.rds',
    'Meta/features.rds',
    'R/jsonlite',
    'R/jsonlite.rdb',
    'R/jsonlite.rdx',
    native
  ])
    copy(library + '/jsonlite/' + file, path.join(codec, file));

  execFileSync(
    r,
    [
      '--vanilla',
      '-e',
      `loadNamespace('jsonlite', lib.loc=normalizePath('${library}')); stopifnot(jsonlite::fromJSON('[42]') == 42)`
    ],
    {cwd: stage, stdio: 'inherit'}
  );
  execSync(`vsce package --target ${target} --out preview.vsix`, {cwd: stage, stdio: 'inherit'});
  fs.copyFileSync(path.join(stage, 'preview.vsix'), output, fs.constants.COPYFILE_EXCL);
} finally {
  fs.rmSync(stage, {recursive: true, force: true});
}
