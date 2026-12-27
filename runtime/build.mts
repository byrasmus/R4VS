// Link the registered R routine with the same Rust build as the supervisor.
import {execFileSync, type ExecFileSyncOptions, type ExecFileSyncOptionsWithStringEncoding} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {parseArgs} from 'node:util';
import cargoBuild, {cachedArtifacts} from './cargo.mts';
const win = process.platform === 'win32';
const root = path.dirname(import.meta.dirname);
const {values} = parseArgs({
  args: process.argv.slice(2),
  options: {
    dev: {type: 'boolean', default: false},
    out: {type: 'string'}
  }
});
const dev = values.dev;
const out = values.out || path.join(root, 'extension', 'out');
const run = (bin: string, args: string[], options?: ExecFileSyncOptions) =>
  execFileSync(bin, args, {cwd: root, stdio: 'inherit', ...options});
const read = (bin: string, args: string[]) => execFileSync(bin, args, {encoding: 'utf8'}).trim();

const artifact = cargoBuild('runtime', {dev});
const binary = artifact('bin').executable;
const [archive] = artifact('staticlib').filenames;
if (!binary || !archive) throw new Error('Cargo did not produce the runtime and its library.');
const profileDir = path.dirname(binary);
const library = win ? 'r4vsview.dll' : 'r4vsview.so';
const embed = win ? 'r4vs-embed.exe' : 'r4vs-embed';
const stampPath = path.join(profileDir, 'r4vsview.stamp');
// R itself says which one it is, since an upgrade can keep its folder.
const rscript = win ? 'Rscript.exe' : 'Rscript';
// The Windows bin/Rscript launcher truncates multiline -e arguments at the first newline.
const [rHome, r, ...tags] = execFileSync(
  process.env.R_HOME ? path.join(process.env.R_HOME, 'bin', rscript) : rscript,
  ['--vanilla', '-'],
  {
    encoding: 'utf8',
    input: `writeLines(c(R.home(), paste(R.home(), R.version.string, R.version[['platform']])))
  if (requireNamespace('plumber', quietly = TRUE)) {
    capture <- function(x) {
      if (!is.call(x)) return(NULL)
      if (identical(x[[1]], as.name('<-')) && is.symbol(x[[2]]) &&
          as.character(x[[2]]) %in% c('epMat', 'filterMat', 'routerModifierMat')) return(x[[3]][['regex']])
      unlist(lapply(as.list(x), capture))
    }
    patterns <- capture(body(plumber:::plumbBlock))
    stopifnot(length(patterns) == 3L)
    writeLines(patterns)
  }`
  }
)
  .trim()
  .split(/\r?\n/);
if (!rHome || !r) throw new Error('Rscript did not report its installation and version.');
// Plumber has no public annotation grammar. Its parser also recognises @use,
// which is not an HTTP verb. Never evaluate the user's source to classify it.
fs.mkdirSync(out, {recursive: true});
fs.writeFileSync(path.join(out, 'plumber.json'), JSON.stringify(tags));
const source = path.join(import.meta.dirname, 'embedded.c');
const stamp = createHash('sha256')
  .update(process.platform + '\0' + process.arch + '\0')
  .update(r + '\0')
  .update(fs.readFileSync(path.join(import.meta.dirname, 'view.c')))
  .update(fs.readFileSync(source))
  .update(fs.readFileSync(path.join(import.meta.dirname, 'build.mts')))
  .update(fs.readFileSync(archive))
  .digest('hex');

cachedArtifacts(stampPath, stamp, [library, embed], out, () => {
  const tmp = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-view-'));
  const embeddedOut = path.join(tmp, embed);
  try {
    const cwd = tmp;
    if (win) {
      const env = {...process.env};
      const machine = process.arch === 'arm64' ? 'arm64' : 'x64';
      if (!env.VCToolsInstallDir) {
        const vswhere = path.join(env['ProgramFiles(x86)']!, 'Microsoft Visual Studio/Installer/vswhere.exe');
        const tools = machine === 'arm64' ? 'ARM64' : 'x86.x64';
        const vs = read(vswhere, [
          '-latest',
          '-products',
          '*',
          '-requires',
          'Microsoft.VisualStudio.Component.VC.Tools.' + tools,
          '-property',
          'installationPath'
        ]);
        if (!vs) throw new Error('Install the MSVC build tools for ' + machine);
        const setup = path.join(vs, 'VC/Auxiliary/Build/vcvarsall.bat');
        const settings = execFileSync('cmd.exe', ['/d', '/c', `call "${setup}" ${machine} >nul && set`], {
          encoding: 'utf8',
          windowsVerbatimArguments: true
        } as ExecFileSyncOptionsWithStringEncoding);
        for (const line of settings.split(/\r?\n/)) {
          const pos = line.indexOf('=');
          if (pos > 0) env[line.slice(0, pos)] = line.slice(pos + 1);
        }
      }
      const home = env.R_HOME || rHome;
      // R for Windows ships no MSVC import library, and PE export tables do not distinguish
      // DATA symbols (UserBreak, R_BaseEnv, R_NaString, R_NilValue) from code exports without
      // PE section inspection, so list the exact imported R C API symbols explicitly.
      fs.writeFileSync(
        path.join(tmp, 'R.def'),
        `LIBRARY R.dll
EXPORTS
getDLLVersion
R_setStartTime
R_DefParamsEx
get_R_HOME
getRUser
R_SetParams
freeRUser
free_R_HOME
R_set_command_line_arguments
readconsolecfg
setup_Rmainloop
Rf_endEmbeddedR
R_CheckUserInterrupt
UserBreak DATA
R_ToplevelExec
R_getEmbeddingDllInfo
R_RegisterCCallable
R_ParseEvalString
Rf_install
Rf_lang2
Rf_eval
R_PreserveObject
R_ReleaseObject
R_BaseEnv DATA
TYPEOF
ALTREP
DATAPTR_OR_NULL
INTEGER_GET_REGION
LOGICAL_GET_REGION
LOGICAL
LOGICAL_RO
RAW_GET_REGION
RAW
RAW_RO
REAL_GET_REGION
COMPLEX_GET_REGION
COMPLEX
COMPLEX_RO
SET_STRING_ELT
REAL
Rf_xlength
INTEGER_ELT
STRING_ELT
VECTOR_ELT
SET_VECTOR_ELT
INTEGER
INTEGER_RO
REAL_RO
STRING_PTR_RO
R_CHAR
R_NaString DATA
R_NilValue DATA
R_ParseVector
R_tryCatchError
Rf_ScalarLogical
R_alloc
R_ExecWithCleanup
Rf_error
Rf_allocVector
Rf_protect
Rf_unprotect
Rf_mkCharCE
Rf_getCharCE
Rf_ScalarString
Rf_ScalarInteger
R_registerRoutines
R_GetCCallable
Rf_asLogical
R_useDynamicSymbols
R_forceSymbols
`
      );
      run('lib.exe', ['/nologo', '/machine:' + machine, '/def:R.def', '/out:R.lib'], {cwd, env});
      run(
        'cl.exe',
        [
          '/nologo',
          '/c',
          '/O2',
          '/MD',
          '/std:c11',
          '/DR_LEGACY_RCOMPLEX',
          '/I' + path.join(home, 'include'),
          path.join(import.meta.dirname, 'view.c')
        ],
        {cwd, env}
      );
      run(
        'link.exe',
        [
          '/nologo',
          '/dll',
          '/out:' + library,
          'view.obj',
          archive,
          'R.lib',
          'kernel32.lib',
          'ntdll.lib',
          'advapi32.lib',
          'ws2_32.lib',
          'userenv.lib',
          'bcrypt.lib',
          'synchronization.lib'
        ],
        {cwd, env}
      );
      fs.writeFileSync(path.join(tmp, 'graph.def'), 'LIBRARY Rgraphapp.dll\nEXPORTS\nGA_initapp\n');
      run('lib.exe', ['/nologo', '/machine:' + machine, '/def:graph.def', '/out:graph.lib'], {cwd, env});
      fs.writeFileSync(
        path.join(tmp, 'utf8.manifest'),
        `<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <application><windowsSettings>
    <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
  </windowsSettings></application>
</assembly>`
      );
      run(
        'cl.exe',
        [
          '/nologo',
          '/O2',
          '/MD',
          '/std:c11',
          '/DR_LEGACY_RCOMPLEX',
          '/I' + path.join(home, 'include'),
          '/Fe:' + embeddedOut,
          source,
          'R.lib',
          'graph.lib',
          '/link',
          '/manifest:embed',
          '/manifestinput:utf8.manifest'
        ],
        {cwd, env}
      );
    } else {
      fs.copyFileSync(path.join(import.meta.dirname, 'view.c'), path.join(tmp, 'view.c'));
      fs.copyFileSync(archive, path.join(tmp, 'runtime.a'));
      const r = process.env.R_HOME ? path.join(process.env.R_HOME, 'bin', 'R') : 'R';
      run(r, ['CMD', 'SHLIB', '-o', library, 'view.c'], {cwd, env: {...process.env, PKG_LIBS: 'runtime.a'}});
      // R supplies make variables, including shell quoting, not argv. Use the same
      // toolchain as R CMD SHLIB and keep our own paths out of the recipe.
      fs.copyFileSync(source, path.join(tmp, 'embedded.c'));
      const config = (key: string) => read(r, ['CMD', 'config', key]);
      const flags = [config('CC'), config('CFLAGS'), config('--cppflags')];
      const link = config('--ldflags');
      run('make', ['-f', '-'], {
        cwd,
        input: `all:\n\t${flags.join(' ')} -std=c11 embedded.c -o r4vs-embed ${link}\n`,
        stdio: ['pipe', 'inherit', 'inherit']
      });
    }
    for (const file of [library, embed]) fs.copyFileSync(path.join(tmp, file), path.join(out, file));
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});
fs.copyFileSync(binary, path.join(out, path.basename(binary)));
