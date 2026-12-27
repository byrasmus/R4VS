import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {watch} from 'node:fs/promises';
import {join} from 'node:path';

export const out = process.env.R4VS_TEST_OUT || join(import.meta.dirname, '../../extension/out');
export const binary = join(out, process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime');

// Keep the runtime's diagnostics separate from the R log in command-line tests.
export function task(cwd: string, args: string[], env?: NodeJS.ProcessEnv) {
  const child = spawn(binary, args, {cwd, env: {...process.env, ...env}});
  let log = '';
  let errors = '';
  child.stdout.setEncoding('utf8').on('data', text => {
    log += text;
  });
  child.stderr.setEncoding('utf8').on('data', text => {
    errors += text;
  });
  return {child, done: once(child, 'close').then(([code]) => ({code, log, errors}))};
}

// Start listening before sending the command. Only the expected file can
// release Stop. R and SQLite can write other files in the same folder.
export async function fileMarker(cwd: string, name: string, signal = AbortSignal.timeout(15000)) {
  for await (const {filename} of watch(cwd, {signal})) {
    if (filename === name) return;
  }
  throw new Error('No file event for ' + name);
}

// Start watching before launch. The name is complete on creation, even when
// the process has no time to flush a file or exits before we see the event.
export async function runningProcess(cwd: string, signal = AbortSignal.timeout(15000)) {
  for await (const {filename} of watch(cwd, {signal})) {
    const match = /^running-(?:(\d+)-)?(\d+)$/.exec(filename ?? '');
    if (match) return {parent: Number(match[1]), pid: Number(match[2])};
  }
  throw new Error('No process marker in ' + cwd);
}
