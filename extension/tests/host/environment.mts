import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Environment object sizes and expandable environments / S4 objects (§13).
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for environment.mts');
  const scriptPath = path.join(folder, 'env.R');
  fs.writeFileSync(scriptPath, 'x <- 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();

  await invoke('r4vs_execute', {
    session: st.session,
    revision: st.revision,
    code: [
      'df_big <- mtcars',
      'env_box <- new.env(parent = emptyenv())',
      'env_box$x <- 1:5',
      'delayedAssign("lazy_trap", stop("FORCED"), assign.env = env_box)',
      'makeActiveBinding("act_trap", function() stop("CALLED"), env_box)',
      'methods::setClass("HostPerson", slots = c(name = "character", age = "numeric"))',
      'person <- methods::new("HostPerson", name = "Ada", age = 36)'
    ].join('\n')
  });
  st = await sessionStatus();

  // 1. r4vs_inspect(environment) exposes byte sizes and s4 metadata.
  const env = parse(await invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'environment'}));
  const df = env.objects.find((o: Json) => o.name === 'df_big');
  const box = env.objects.find((o: Json) => o.name === 'env_box');
  const person = env.objects.find((o: Json) => o.name === 'person');
  assert.ok(df?.bytes > 1000, 'df_big should report byte size');
  assert.equal(box?.kind, 'environment');
  assert.equal(box?.length, 3);
  assert.ok(box?.bytes > 0);
  assert.equal(person?.kind, 'HostPerson');
  assert.equal(person?.s4, true);
  assert.equal(person?.length, 2);
  assert.ok(person?.bytes > 0);

  // 2. Expanding env_box via r4vs_inspect(environment, object) never forces lazy_trap or act_trap.
  const boxDetail = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'environment',
      object: 'env_box'
    })
  );
  assert.equal(boxDetail.total, 3);
  assert.deepEqual(
    boxDetail.fields.find((f: Json) => f.name === 'x'),
    {
      name: 'x',
      kind: 'integer',
      preview: '1 2 3 4 5'
    }
  );
  assert.equal(boxDetail.fields.find((f: Json) => f.name === 'lazy_trap')?.kind, 'promise');
  assert.equal(boxDetail.fields.find((f: Json) => f.name === 'act_trap')?.kind, 'active binding');

  // 3. Expanding S4 person returns all @slot names, types and exact values.
  st = await sessionStatus();
  const personDetail = parse(
    await invoke('r4vs_inspect', {
      session: st.session,
      revision: st.revision,
      surface: 'environment',
      object: 'person'
    })
  );
  assert.deepEqual(personDetail.fields, [
    {name: '@name', kind: 'character', preview: '"Ada"'},
    {name: '@age', kind: 'double', preview: '36'}
  ]);

  // 4. Empty environment, 0-slot S4 object, stale revision and disabled sharing refusals.
  st = await sessionStatus();
  const extraExec = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: 'empty_env <- new.env(parent = emptyenv()); zero_s4 <- asS4(1:3)'
    })
  );
  assert.equal(extraExec.error, null);
  const staleRev = st.revision;
  st = await sessionStatus();
  assert.deepEqual(
    parse(
      await invoke('r4vs_inspect', {
        session: st.session,
        revision: st.revision,
        surface: 'environment',
        object: 'empty_env'
      })
    ),
    {name: 'empty_env', total: 0, fields: []}
  );
  st = await sessionStatus();
  assert.deepEqual(
    parse(
      await invoke('r4vs_inspect', {
        session: st.session,
        revision: st.revision,
        surface: 'environment',
        object: 'zero_s4'
      })
    ),
    {name: 'zero_s4', total: 0, fields: []}
  );
  st = await sessionStatus();
  await assert.rejects(
    invoke('r4vs_inspect', {session: st.session, revision: staleRev, surface: 'environment', object: 'env_box'}),
    /stale R revision/i
  );
  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update(
      'sharedSurfaces',
      (
        prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'help', 'packages', 'jobs']
      ).filter(s => s !== 'environment'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_inspect', {session: st.session, revision: st.revision, surface: 'environment', object: 'env_box'}),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS environment host passed');
}
