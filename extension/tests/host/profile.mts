import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Interactive R Profiler & r4vs_profile (§27).
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for profile.mts');
  const scriptPath = path.join(folder, 'prof.R');
  fs.writeFileSync(
    scriptPath,
    'slow_fn <- function(n) {\n  acc <- 0\n  for (i in seq_len(n)) acc <- acc + sum(rnorm(1500))\n  acc\n}\n',
    'utf8'
  );
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();
  assert.equal(st.profile?.active, false);

  // 1. Inspecting before any profile is recorded is refused cleanly.
  await assert.rejects(
    invoke('r4vs_profile', {session: st.session, revision: st.revision, action: 'inspect'}),
    /No profile has been recorded/i
  );

  // 2. r4vs_profile(action: 'run') profiles code, opens Flame Graph tab, and keeps session connected while Profile tab is focused.
  const srcR = scriptPath.replaceAll('\\', '/');
  await invoke('r4vs_execute', {
    session: st.session,
    revision: st.revision,
    code: `source(${JSON.stringify(srcR)}, keep.source = TRUE)`
  });
  st = await sessionStatus();
  const staleRev = st.revision;

  const profRun = parse(
    await invoke('r4vs_profile', {
      session: st.session,
      revision: st.revision,
      action: 'run',
      code: 'invisible(slow_fn(8000))',
      interval: 0.005,
      open: true
    })
  );
  assert.equal(profRun.measured, true);
  assert.equal(profRun.source, 'utils::Rprof');
  assert.equal(profRun.opened, true);
  assert.ok(profRun.totalSamples > 0, 'Expected measured samples');
  assert.ok(profRun.byTotal.some((row: Json) => row.name === 'slow_fn'));
  assert.ok(profRun.byLine.some((row: Json) => row.line > 0));
  const profTabs = vscode.window.tabGroups.all.flatMap(g => g.tabs).filter(t => t.label.startsWith('R Profile ·'));
  assert.ok(profTabs.length >= 1, 'Expected interactive R Profile editor tab');

  // Verify profileActive keeps r4vs_session_status and r4vs_profile(inspect) connected while Profile tab is focused!
  st = await sessionStatus();
  assert.equal(st.profile?.active, false);
  assert.ok(st.profile?.totalSamples > 0);
  const inspected = parse(
    await invoke('r4vs_profile', {
      session: st.session,
      revision: st.revision,
      action: 'inspect',
      open: false
    })
  );
  assert.equal(inspected.totalSamples, profRun.totalSamples);

  // 3. Manual start -> duplicate start refused -> r4vs_execute -> stop workflow.
  await invoke('r4vs_profile', {session: st.session, revision: st.revision, action: 'start', interval: 0.005});
  st = await sessionStatus();
  assert.equal(st.profile?.active, true);
  await assert.rejects(
    invoke('r4vs_profile', {session: st.session, revision: st.revision, action: 'start'}),
    /already running/i
  );
  await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'invisible(slow_fn(5000))'});
  st = await sessionStatus();
  const stopped = parse(
    await invoke('r4vs_profile', {session: st.session, revision: st.revision, action: 'stop', open: false})
  );
  assert.equal(stopped.measured, true);
  assert.equal(stopped.active, false);
  assert.ok(stopped.totalSamples > 0);

  // 4. Error inside profiled run still stops Rprof() cleanly via finally!
  st = await sessionStatus();
  const errProf = parse(
    await invoke('r4vs_profile', {
      session: st.session,
      revision: st.revision,
      action: 'run',
      code: 'invisible(slow_fn(200)); stop("boom_prof")',
      interval: 0.005,
      open: false
    })
  );
  assert.match(errProf.error, /boom_prof/);
  assert.equal(errProf.opened, undefined);
  st = await sessionStatus();
  assert.equal(st.profile?.active, false, 'Profiler must be stopped after profiled code throws');

  // 5. Refusals: stale revision and disabled 'profile' sharing surface.
  await assert.rejects(
    invoke('r4vs_profile', {session: st.session, revision: staleRev, action: 'inspect'}),
    /Busy or stale R session/i
  );

  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update('sharedSurfaces', ['profile'], vscode.ConfigurationTarget.Global);
    const privateConsole = await sessionStatus();
    await assert.rejects(
      invoke('r4vs_profile', {
        session: st.session,
        revision: privateConsole.revision,
        action: 'run',
        code: 'cat("private")',
        open: false
      }),
      /Sharing disabled/
    );
    await config.update(
      'sharedSurfaces',
      (
        prevShared ?? [
          'source',
          'data',
          'console',
          'environment',
          'history',
          'plot',
          'help',
          'packages',
          'jobs',
          'profile'
        ]
      ).filter(s => s !== 'profile'),
      vscode.ConfigurationTarget.Global
    );
    const hiddenSt = await sessionStatus();
    assert.equal('profile' in hiddenSt, false, 'status.profile must be omitted when profile sharing is disabled');
    await assert.rejects(
      invoke('r4vs_profile', {
        session: hiddenSt.session,
        revision: hiddenSt.revision,
        action: 'inspect'
      }),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS profile host passed');
}
