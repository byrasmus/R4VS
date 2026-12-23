// Link the registered R routine with the same Rust build as the supervisor.
import {execFileSync, type ExecFileSyncOptions, type ExecFileSyncOptionsWithStringEncoding} from 'node:child_process';
import fs from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import cargoBuild from './cargo.mts';
const win = process.platform === 'win32';
const root = path.dirname(import.meta.dirname);
const out = process.argv[2] === '--out' && process.argv[3] ? process.argv[3] : path.join(root, 'extension', 'out');
const run = (bin: string, args: string[], options?: ExecFileSyncOptions) =>
  execFileSync(bin, args, {cwd: root, stdio: 'inherit', ...options});
const read = (bin: string, args: string[]) => execFileSync(bin, args, {encoding: 'utf8'}).trim();

const artifact = cargoBuild('runtime');
const binary = artifact('bin').executable;
const [archive] = artifact('staticlib').filenames;
if (!binary || !archive) throw new Error('Cargo did not produce the runtime and its library.');
const release = path.dirname(binary);
const tmp = fs.mkdtempSync(path.join(tmpdir(), 'r4vs-view-'));
const library = win ? 'r4vsview.dll' : 'r4vsview.so';
const trial = process.argv[2] === '--callback-test';
const probe = path.join(tmp, win ? 'embedded.exe' : 'embedded');
const source = path.join(import.meta.dirname, 'tests', 'embedded.c');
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
    const home = env.R_HOME || read('Rscript.exe', ['--vanilla', '-e', 'cat(R.home())']);
    // R for Windows ships no MSVC import library.
    const callbacks = `getDLLVersion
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
R_BaseEnv DATA`;
    fs.writeFileSync(
      path.join(tmp, 'R.def'),
      `LIBRARY R.dll
EXPORTS
TYPEOF
ALTREP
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
UserBreak DATA
${trial ? callbacks.replace(/^UserBreak DATA\n/m, '') : ''}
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
    if (trial) {
      process.env.R_HOME = home;
      const bin = path.join(home, 'bin', machine === 'arm64' ? 'aarch64' : 'x64');
      process.env.PATH = bin + path.delimiter + process.env.PATH;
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
          source,
          'R.lib',
          'graph.lib',
          '/link',
          '/manifest:embed',
          '/manifestinput:utf8.manifest'
        ],
        {cwd, env}
      );
    }
  } else {
    fs.copyFileSync(path.join(import.meta.dirname, 'view.c'), path.join(tmp, 'view.c'));
    fs.copyFileSync(archive, path.join(tmp, 'runtime.a'));
    const r = process.env.R_HOME ? path.join(process.env.R_HOME, 'bin', 'R') : 'R';
    run(r, ['CMD', 'SHLIB', '-o', library, 'view.c'], {cwd, env: {...process.env, PKG_LIBS: 'runtime.a'}});
    if (trial) {
      const home = read(r, ['RHOME']);
      run(
        'cc',
        [
          source,
          '-I' + read(path.join(home, 'bin', 'Rscript'), ['--vanilla', '-e', 'cat(R.home("include"))']),
          '-L' + path.join(home, 'lib'),
          '-Wl,-rpath,' + path.join(home, 'lib'),
          '-lR',
          '-o',
          probe
        ],
        {cwd}
      );
      process.env.R_HOME = home;
    }
  }
  fs.copyFileSync(path.join(tmp, library), path.join(release, library));
  if (trial) {
    run(process.execPath, ['--test', 'runtime/tests/embedded.mts'], {
      env: {...process.env, R4VS_PROBE: probe, R4VS_RUNTIME: binary}
    });
    // Stage only for an explicitly selected disposable development host.
    if (process.argv[3]) {
      const stage = fs.realpathSync(process.argv[3]);
      if (!path.relative(root, stage).startsWith('..' + path.sep))
        throw new Error('Use a disposable directory outside the repository.');
      for (const file of [probe, binary, path.join(tmp, library)])
        fs.copyFileSync(file, path.join(stage, path.basename(file)), fs.constants.COPYFILE_EXCL);
    }
  } else {
    fs.mkdirSync(out, {recursive: true});
    fs.copyFileSync(binary, path.join(out, path.basename(binary)));
    fs.copyFileSync(path.join(tmp, library), path.join(out, library));
  }
} finally {
  fs.rmSync(tmp, {recursive: true, force: true});
}
