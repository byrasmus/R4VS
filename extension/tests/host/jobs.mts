import assert from 'node:assert/strict';
import fs from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Background Jobs (§29): tool discovery, status metadata,
// start, >100 KB unbounded log, import into Global Environment and a named environment,
// busy-session independence, dirty/outside-workspace/stale/sharing refusals and cleanup.
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for jobs.mts');
  const scriptName = 'compute.R';
  const slowName = 'slow.R';
  const scriptPath = path.join(folder, scriptName);
  const slowPath = path.join(folder, slowName);
  fs.writeFileSync(
    scriptPath,
    [
      'job_val <- 12345L',
      'job_con <- textConnection("temp")',
      'cat(paste(rep("æøå0123456789", 8000), collapse = ""), "\\n", sep = "")',
      'cat("TAIL_MARKER_END\\n")'
    ].join('\n'),
    'utf8'
  );
  fs.writeFileSync(slowPath, 'cat("slow-running\\n"); flush.console(); Sys.sleep(60)\n', 'utf8');

  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});
  const initial = await waitForSession(st => st.jobs?.available);
  assert.ok(
    vscode.lm.tools.some(t => t.name === 'r4vs_job'),
    'Expected r4vs_job to be registered'
  );
  assert.equal(initial.jobs.defaultScript, scriptName);

  const session: string = initial.session;
  const runJob = (input: Json, token?: vscode.CancellationToken) => invoke('r4vs_job', input, token);

  // 1. Refuses stale revision, outside-workspace script, outside-workspace workingDirectory and dirty script.
  await assert.rejects(
    runJob({session, revision: initial.jobs.revision + 99, action: 'start', script: scriptName}),
    /Background jobs changed/
  );
  await assert.rejects(
    runJob({session, revision: initial.jobs.revision, action: 'start', script: '../outside.R'}),
    /inside the project folder/
  );
  await assert.rejects(
    runJob({session, revision: initial.jobs.revision, action: 'start', script: scriptName, workingDirectory: '..'}),
    /Working directory must be inside the project folder/
  );
  const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(scriptPath));
  const edit = new vscode.WorkspaceEdit();
  edit.insert(doc.uri, new vscode.Position(0, 0), '# unsaved\n');
  assert.ok(await vscode.workspace.applyEdit(edit));
  assert.equal(doc.isDirty, true);
  await assert.rejects(
    runJob({session, revision: initial.jobs.revision, action: 'start', script: scriptName}),
    /Unsaved changes/
  );
  assert.ok(await doc.save());

  // 2. Start a real background job, wait for completion, verify captured + skipped metadata.
  const started = parse(
    await runJob({session, revision: initial.jobs.revision, action: 'start', script: scriptName, resultsMode: 'global'})
  );
  assert.equal(started.job.phase, 'running');
  const jobId: string = started.job.id;
  const finished = await waitForStatus(
    current => current.jobs.items.some((job: Json) => job.id === jobId && job.phase !== 'running'),
    'Background job did not finish'
  );
  const latestJobs = finished.jobs;
  const jobItem = latestJobs.items.find((job: Json) => job.id === jobId);
  assert.equal(jobItem.phase, 'succeeded');
  assert.equal(jobItem.resultsReady, true);
  assert.deepEqual(jobItem.resultsObjects, ['job_val']);
  assert.equal(jobItem.skippedObjects?.[0]?.name, 'job_con');
  assert.equal(jobItem.skippedObjects?.[0]?.reason, 'connection');

  // 3. Complete unbounded output log (> 100 KB UTF-8 with tail marker intact).
  const logPayload = parse(await runJob({session, revision: latestJobs.revision, action: 'log', jobId}));
  assert.ok(logPayload.outputBytes > 100_000, `expected > 100 KB, got ${logPayload.outputBytes}`);
  assert.match(logPayload.log, /TAIL_MARKER_END/);

  // 4. Import into both Global Environment and a named results environment, and verify via r4vs_inspect.
  const config = vscode.workspace.getConfiguration('r4vs');
  const original = config.inspect<string[]>('sharedSurfaces')?.globalValue;
  try {
    await config.update('sharedSurfaces', ['jobs'], vscode.ConfigurationTarget.Global);
    await assert.rejects(runJob({session, revision: latestJobs.revision, action: 'import', jobId}), /Sharing disabled/);
  } finally {
    await config.update('sharedSurfaces', original, vscode.ConfigurationTarget.Global);
  }
  const importedGlobal = parse(
    await runJob({session, revision: latestJobs.revision, action: 'import', jobId, target: 'global'})
  );
  assert.equal(importedGlobal.imported, true);
  assert.deepEqual(importedGlobal.objects, ['job_val']);

  const importedEnv = parse(
    await runJob({
      session,
      revision: importedGlobal.revision,
      action: 'import',
      jobId,
      target: 'env',
      resultsName: 'bg_job_env'
    })
  );
  assert.equal(importedEnv.imported, true);
  assert.equal(importedEnv.target, 'bg_job_env');

  const afterImport = await sessionStatus();
  const envPayload = parse(
    await invoke('r4vs_inspect', {session: afterImport.session, revision: afterImport.revision, surface: 'environment'})
  );
  assert.ok(
    envPayload.objects.some((o: Json) => o.name === 'job_val'),
    'imported job_val must appear in Global Environment'
  );
  assert.ok(
    envPayload.objects.some((o: Json) => o.name === 'bg_job_env'),
    'imported bg_job_env must appear in Global Environment'
  );

  // 5. While live R is busy, r4vs_job start/stop succeed while import is refused.
  const busyExec = invoke('r4vs_execute', {
    session: afterImport.session,
    revision: afterImport.revision,
    code: 'Sys.sleep(2)'
  });
  const busySt = await waitForStatus(current => current.busy, 'R never became busy');
  assert.ok(busySt.jobs, 'jobs must remain visible while live R is busy');
  await assert.rejects(
    runJob({session, revision: busySt.jobs.revision, action: 'import', jobId, target: 'global'}),
    /R is busy/
  );
  const slowStart = parse(
    await runJob({session, revision: busySt.jobs.revision, action: 'start', script: slowName, resultsMode: 'none'})
  );
  const stopped = parse(await runJob({session, revision: slowStart.revision, action: 'stop', jobId: slowStart.job.id}));
  assert.equal(stopped.job.phase, 'stopped');
  await busyExec;

  // 6. Remove finished jobs and verify sharing revocation.
  const rem1 = parse(await runJob({session, revision: stopped.revision, action: 'remove', jobId}));
  await runJob({session, revision: rem1.revision, action: 'remove', jobId: slowStart.job.id});
  assert.equal((await sessionStatus()).jobs.items.length, 0);

  // Cancelled token is refused before starting.
  const cts = new vscode.CancellationTokenSource();
  cts.cancel();
  try {
    const cur = await sessionStatus();
    await assert.rejects(
      runJob({session, revision: cur.jobs.revision, action: 'start', script: scriptName}, cts.token),
      /Cancel+ed/
    );
  } finally {
    cts.dispose();
  }

  const settings = vscode.workspace.getConfiguration('r4vs');
  const prevSurfaces = settings.get<string[]>('sharedSurfaces');
  try {
    await settings.update(
      'sharedSurfaces',
      (prevSurfaces ?? []).filter(s => s !== 'jobs'),
      vscode.ConfigurationTarget.Global
    );
    const hidden = await sessionStatus();
    assert.equal(hidden.jobs, undefined);
    await assert.rejects(
      runJob({session, revision: 1, action: 'start', script: scriptName}),
      /Sharing disabled for this surface/
    );
  } finally {
    await settings.update('sharedSurfaces', prevSurfaces, vscode.ConfigurationTarget.Global);
  }
  console.log('R4VS jobs host passed:', path.basename(tmpdir()));
}
