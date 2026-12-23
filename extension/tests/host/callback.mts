import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import path from 'node:path';
import * as vscode from 'vscode';

// The disposable host drives the same workbench instance as the registered tools.
const {Workbench} = createRequire(import.meta.url)('../../out/workbench.js');

export async function run() {
  const settings = vscode.workspace.getConfiguration('r4vs');
  const shared = settings.inspect<string[]>('sharedSurfaces')!.globalValue;
  const ready = Promise.withResolvers<typeof Workbench.prototype>();
  const original = Workbench.prototype.status;
  Workbench.prototype.status = function (phase: string, ...args: unknown[]) {
    original.call(this, phase, ...args);
    if (phase === 'ready') ready.resolve(this);
    if (phase === 'failed') ready.reject(new Error('Callback host failed to start'));
  };
  const deadline = AbortSignal.timeout(30000);
  const timeout = new Promise<never>((_, reject) => deadline.addEventListener('abort', () => reject(deadline.reason)));
  try {
    const file = vscode.Uri.file(path.resolve(import.meta.dirname, '../../../debug.R'));
    await vscode.commands.executeCommand('vscode.open', file);
    const ui = await Promise.race([ready.promise, timeout]);
    assert.ok(ui.embedded);
    const [[panel, doc]] = ui.panels;
    assert.equal(doc.uri.toString(), file.toString());
    const status = async () => {
      const result = await vscode.lm.invokeTool('r4vs_session_status', {input: {}, toolInvocationToken: undefined});
      const part = result.content[0];
      assert.ok(part instanceof vscode.LanguageModelTextPart);
      return JSON.parse(part.value);
    };
    const {session} = await status();
    const step = async (stop: string) =>
      vscode.lm.invokeTool('r4vs_debug', {input: {session, stop, action: 'next'}, toolInvocationToken: undefined});
    let prompt = Promise.withResolvers<string>();
    const callback = ui.callback;
    ui.callback = function (owner: unknown, reply: {kind?: string}) {
      const accepted = callback.call(this, owner, reply);
      if (accepted && reply.kind) prompt.resolve(reply.kind);
      return accepted;
    };
    let execution = ui.run(
      {
        owner: ui.nextOwner,
        console: `pid <- Sys.getpid()
          browser()
          ok <- identical(readline("private-question"), "private-answer")
          browser()
          stopifnot(ok, pid == Sys.getpid())
          cat("verified", pid)
          browser()`
      },
      doc,
      session,
      panel
    );
    async function expectPrompt(kind: string) {
      assert.equal(await Promise.race([prompt.promise, execution, timeout]), kind);
      prompt = Promise.withResolvers<string>();
    }
    try {
      await expectPrompt('debug');
      const initial = await status();
      assert.ok(initial.actions.includes('next'));
      await ui.respond(ui.active, 'c');
      await expectPrompt('input');
      const waiting = await status();
      assert.equal(waiting.waitingFor, 'input');
      assert.equal(waiting.session, session);
      assert.equal(waiting.busy, true);
      for (const key of ['stop', 'actions', 'frame', 'question', 'output', 'rVersions', 'workingDirectory'])
        assert.equal(key in waiting, false, key);
      assert.doesNotMatch(JSON.stringify(waiting), /private-question/);
      await assert.rejects(step(initial.stop), /original paused Console/);
      await ui.respond(ui.active, 'private-answer');
      await expectPrompt('debug');
      const current = await status();
      assert.ok(current.actions.includes('next'));
      assert.notEqual(current.stop, initial.stop);
      assert.doesNotMatch(JSON.stringify(current), /private-question|private-answer/);
      await assert.rejects(step(initial.stop), /original paused Console/);
      const pending = ui.debugStop;
      assert.equal(pending.stop, current.stop);
      assert.doesNotMatch(pending.output, /private-question|private-answer/);
      await settings.update('sharedSurfaces', [], vscode.ConfigurationTarget.Global);
      const hidden = await status();
      for (const key of ['stop', 'actions', 'frame']) assert.equal(key in hidden, false, key);
      await assert.rejects(step(current.stop), /Sharing disabled/);
      await settings.update('sharedSurfaces', shared, vscode.ConfigurationTarget.Global);
      await assert.rejects(step(current.stop), /original paused Console/);
      assert.throws(() => pending.send('n'), /debugger has moved/);
      const restored = await status();
      assert.ok(restored.actions.includes('next'));
      assert.notEqual(restored.stop, current.stop);
      // Exercise the agent dispatch path separately from native Chat confirmation.
      assert.equal(ui.debugStop.stop, restored.stop);
      await ui.debugStop.send('c');
      await expectPrompt('debug');
      const advanced = await status();
      assert.equal(advanced.session, session);
      assert.notEqual(advanced.stop, restored.stop);
      assert.match(ui.debugStop.output, /verified \d+/);
      await ui.respond(ui.active, 'c');
      assert.equal((await Promise.race([execution, timeout])).error, null);

      // Edit the disposable Source while R is paused inside the original function.
      const code = `trial <- function() {
  browser()
  value <- 41L
  value <- value + 1L
  cat("original", value)
  browser()
}
trial()`;
      const replace = async (text: string) => {
        const edit = new vscode.WorkspaceEdit();
        edit.replace(file, new vscode.Range(doc.positionAt(0), doc.positionAt(doc.getText().length)), text);
        assert.ok(await vscode.workspace.applyEdit(edit));
        assert.equal(doc.getText().replaceAll('\r\n', '\n'), text);
      };
      await replace(code);
      const version = doc.version;
      execution = ui.run({owner: ui.nextOwner, console: code, sourceLine: 1}, doc, session, panel);
      await expectPrompt('debug');
      const before = await status();
      assert.equal(before.stop, ui.debugStop.stop);
      assert.equal(ui.debugStop.sourceVersion, version);
      assert.equal(ui.debugStop.sourceChanged, false);
      await replace(code.replace('41L', '99L'));
      await assert.rejects(step(before.stop), /original paused Console/);
      const edited = await status();
      assert.notEqual(edited.stop, before.stop);
      assert.equal(ui.debugStop.stop, edited.stop);
      assert.equal(ui.debugStop.sourceChanged, true);
      assert.equal(ui.debugStop.sourceVersion, version);
      await ui.debugStop.send('n');
      await expectPrompt('debug');
      const stepped = await status();
      assert.notEqual(stepped.stop, edited.stop);
      assert.equal(stepped.frame, 1);
      assert.match(ui.debugStop.output, /value <- 41L/);
      assert.ok(ui.entries.some(({text}: {text: string}) => text === 'Copilot · R debugger · n'));
      await ui.respond(ui.active, 'c');
      await expectPrompt('debug');
      assert.match(ui.debugStop.output, /original 42/);
      assert.equal(ui.debugStop.sourceVersion, version);
      await ui.respond(ui.active, 'c');
      assert.equal((await Promise.race([execution, timeout])).error, null);
      const idle = await status();
      assert.equal(idle.session, session);
      assert.equal(idle.busy, false);
    } finally {
      ui.callback = callback;
      if (ui.active && !ui.active.sending) await ui.respond(ui.active);
    }
  } finally {
    Workbench.prototype.status = original;
    await settings.update('sharedSurfaces', shared, vscode.ConfigurationTarget.Global);
  }
  console.log('R4VS callback host passed');
}
