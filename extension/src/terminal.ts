import * as vscode from 'vscode';
import {ChildProcessWithoutNullStreams, spawn} from 'node:child_process';
import {join} from 'node:path';

type Input = {id: string; action: string; data?: string; rows?: number; cols?: number};

// Each retained webview owns one PTY. Never deliver late input to its replacement.
export class EmbeddedTerminal {
  private current?: {id: string; child: ChildProcessWithoutNullStreams};

  constructor(
    private readonly web: vscode.Webview,
    private readonly extension: vscode.Uri,
    private readonly cwd: vscode.Uri
  ) {}

  close(reason: string | null = 'Terminal closed.') {
    if (!this.current) return;
    const {id, child} = this.current;
    this.current = undefined;
    child.stdin.end();
    child.stdout.resume();
    if (reason) void this.web.postMessage({type: 'terminal', id, reason});
  }

  handle({id, action, data, rows, cols}: Input, connected: boolean, visible: boolean) {
    if (typeof id !== 'string' || id.length > 64) return;
    if (action === 'open') {
      if (!connected || !visible || this.current) {
        void this.web.postMessage({
          type: 'terminal',
          id,
          reason: 'Select a trusted active R project to open a terminal.'
        });
        return;
      }
      const binary = process.platform === 'win32' ? 'r4vs-runtime.exe' : 'r4vs-runtime';
      const child = spawn(join(this.extension.fsPath, 'out', binary), ['--terminal'], {
        cwd: this.cwd.fsPath,
        windowsHide: true,
        stdio: 'pipe'
      });
      this.current = {id, child};
      const finish = (reason?: string) => {
        if (this.current?.child === child) this.close(reason);
      };
      let error = '';
      child.stderr.setEncoding('utf8').on('data', text => {
        error = (error + text).slice(-1024);
      });
      child.on('error', e => finish(e.message));
      child.stdin.on('error', e => finish(e.message));
      child.on('close', code => finish(error.trim() || (code ? 'Shell exited with code ' + code : undefined)));
      // Let xterm acknowledge a chunk before reading the next one.
      child.stdout.on('data', (bytes: Buffer) => {
        if (this.current?.child !== child) return;
        child.stdout.pause();
        void this.web
          .postMessage({type: 'terminal', id, bytes: new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length)})
          .then(
            ok => {
              if (!ok) finish('Terminal disconnected.');
            },
            () => finish('Terminal disconnected.')
          );
      });
    }
    if (this.current?.id !== id) return;
    if (!connected || action === 'close') return this.close();
    const {child} = this.current;
    if (action === 'read') return child.stdout.resume();
    if (action === 'write' && typeof data === 'string') {
      if (!visible || !data) return;
      const frame = JSON.stringify({data}) + '\n';
      if (Buffer.byteLength(frame) > 65536 || child.stdin.writableNeedDrain) {
        void this.web.postMessage({type: 'terminal', id, warning: 'Input refused. Wait or paste a smaller selection.'});
        return;
      }
      child.stdin.write(frame);
    } else if (
      (action === 'open' || action === 'resize') &&
      typeof rows === 'number' &&
      Number.isInteger(rows) &&
      rows >= 1 &&
      rows <= 500 &&
      typeof cols === 'number' &&
      Number.isInteger(cols) &&
      cols >= 2 &&
      cols <= 1000
    ) {
      child.stdin.write(JSON.stringify({rows, cols}) + '\n');
    }
  }
}
