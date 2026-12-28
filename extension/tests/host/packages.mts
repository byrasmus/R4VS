import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, sessionStatus, waitForSession, type Json} from './tools.mts';

// End-to-end Extension Host test for Complete Package Management (§24):
// list, offline local source archive install into isolated temp library, attach, detach, remove, and refusals.
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for packages.mts');

  // Create a synthetic package and build a real .tar.gz archive inside the workspace folder.
  const pkgSrc = path.join(folder, 'pkgtest');
  fs.mkdirSync(path.join(pkgSrc, 'R'), {recursive: true});
  fs.writeFileSync(
    path.join(pkgSrc, 'DESCRIPTION'),
    'Package: pkgtest\nTitle: Synthetic Test Package\nVersion: 0.1.0\nAuthor: R4VS\nMaintainer: R4VS <r4vs@example.com>\nDescription: Offline package install/remove test.\nLicense: MIT\n',
    'utf8'
  );
  fs.writeFileSync(path.join(pkgSrc, 'NAMESPACE'), 'export(hello)\n', 'utf8');
  fs.writeFileSync(path.join(pkgSrc, 'R', 'hello.R'), 'hello <- function() "hej fra pkgtest"\n', 'utf8');
  execFileSync('R', ['CMD', 'build', '--no-manual', 'pkgtest'], {cwd: folder, stdio: 'pipe'});
  const archiveName = 'pkgtest_0.1.0.tar.gz';
  assert.ok(fs.existsSync(path.join(folder, archiveName)), 'Expected R CMD build to produce pkgtest_0.1.0.tar.gz');

  const tempLib = fs.mkdtempSync(path.join(os.tmpdir(), 'r4vs-pkg-lib-'));
  const scriptPath = path.join(folder, 'work.R');
  fs.writeFileSync(scriptPath, 'x <- 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  try {
    let st = await waitForSession();

    // Prepend our disposable temp library to .libPaths() so the user's R library is never touched.
    const normalizedLib = tempLib.replaceAll('\\', '/');
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: `.libPaths(c(${JSON.stringify(normalizedLib)}, .libPaths())); setwd(${JSON.stringify(pkgSrc.replaceAll('\\', '/'))})
        library <- detach <- c <- eval <- getOption <- \`%in%\` <- function(...) stop("masked package operation")`
    });
    st = await sessionStatus();

    // 1. list returns stats with version, priority 'base', libPath and attached state.
    const listed = parse(
      await invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'list', filter: 'stats'})
    );
    const stats = listed.packages.find((p: Json) => p.name === 'stats');
    assert.ok(stats, 'Expected stats in package list');
    assert.equal(stats.priority, 'base');
    assert.equal(stats.attached, true);
    assert.ok(stats.libPath);

    // 2. install local workspace archive into tempLib -> visible in list.
    const installed = parse(
      await invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'install',
        archive: archiveName
      })
    );
    assert.equal(installed.ok, true, `Install failed: ${installed.error ?? installed.output}`);
    st = await sessionStatus();
    const afterInstall = parse(
      await invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'list', filter: 'pkgtest'})
    );
    const pkgRow = afterInstall.packages.find((p: Json) => p.name === 'pkgtest');
    assert.ok(pkgRow, 'pkgtest must appear after install');
    assert.equal(pkgRow.version, '0.1.0');
    assert.equal(pkgRow.attached, false);

    // 3. attach -> call exported function -> detach.
    const attached = parse(
      await invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'attach',
        packages: ['pkgtest']
      })
    );
    assert.equal(attached.ok, true);
    assert.equal(attached.installed[0].attached, true);
    st = await sessionStatus();
    const callOut = parse(
      await invoke('r4vs_execute', {session: st.session, revision: st.revision, code: 'cat(hello())'})
    );
    assert.equal(callOut.output, 'hej fra pkgtest');
    st = await sessionStatus();
    const detached = parse(
      await invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'detach',
        packages: ['pkgtest']
      })
    );
    assert.equal(detached.ok, true);
    assert.equal(detached.installed[0].attached, false);

    // 3b. Offline file:// repository outdated check + update from 0.1.0 to 0.2.0.
    const repoDir = path.join(folder, 'local-repo');
    const contribDir = path.join(repoDir, 'src', 'contrib');
    fs.mkdirSync(contribDir, {recursive: true});
    fs.writeFileSync(
      path.join(pkgSrc, 'DESCRIPTION'),
      'Package: pkgtest\nTitle: Synthetic Test Package\nVersion: 0.2.0\nAuthor: R4VS\nMaintainer: R4VS <r4vs@example.com>\nDescription: Offline package update test.\nLicense: MIT\n',
      'utf8'
    );
    fs.writeFileSync(path.join(pkgSrc, 'R', 'hello.R'), 'hello <- function() "hej v2 fra pkgtest"\n', 'utf8');
    execFileSync('R', ['CMD', 'build', '--no-manual', pkgSrc], {cwd: contribDir, stdio: 'pipe'});
    execFileSync(
      'Rscript',
      [
        '--vanilla',
        '-e',
        `repo <- ${JSON.stringify(repoDir.replaceAll('\\', '/'))}; tools::write_PACKAGES(${JSON.stringify(contribDir.replaceAll('\\', '/'))}, type = "source"); bdir <- utils::contrib.url(repo, "binary"); if (!identical(bdir, utils::contrib.url(repo, "source"))) { dir.create(bdir, recursive = TRUE, showWarnings = FALSE); file.create(file.path(bdir, "PACKAGES")) }`
      ],
      {stdio: 'pipe'}
    );
    const repoUrl = `file:///${repoDir.replaceAll('\\', '/')}`;

    st = await sessionStatus();
    const outdatedRes = parse(
      await invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'outdated', repos: repoUrl})
    );
    const oldPkg = outdatedRes.outdated.find((p: Json) => p.name === 'pkgtest');
    assert.ok(oldPkg, `Expected pkgtest in outdated list: ${JSON.stringify(outdatedRes)}`);
    assert.equal(oldPkg.installed, '0.1.0');
    assert.equal(oldPkg.available, '0.2.0');

    const updatedRes = parse(
      await invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'update',
        packages: ['pkgtest'],
        repos: repoUrl
      })
    );
    assert.equal(updatedRes.ok, true, `Update failed: ${updatedRes.error ?? updatedRes.output}`);
    assert.equal(updatedRes.installed[0].version, '0.2.0');

    // 4. remove -> pkgtest disappears from installed packages.
    st = await sessionStatus();
    const removed = parse(
      await invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'remove',
        packages: ['pkgtest']
      })
    );
    assert.equal(removed.ok, true);
    assert.equal(removed.installed[0].installed, false);

    // 5. Refusals: base package removal, mutual exclusivity (archive + packages), outside-workspace archive,
    // invalid name, stale revision, disabled sharing.
    st = await sessionStatus();
    await assert.rejects(
      invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'remove', packages: ['stats']}),
      /Cannot remove base R package/
    );
    await assert.rejects(
      invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'install',
        packages: ['pkgtest'],
        archive: archiveName
      }),
      /not both/i
    );
    await assert.rejects(
      invoke('r4vs_packages', {
        session: st.session,
        revision: st.revision,
        action: 'install',
        archive: '../outside.tar.gz'
      }),
      /inside the workspace/i
    );
    await assert.rejects(
      invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'install', packages: ['bad pkg!']}),
      /R could not complete this query/
    );
    await assert.rejects(
      invoke('r4vs_packages', {session: st.session, revision: st.revision - 1, action: 'list'}),
      /changed R session/i
    );

    const config = vscode.workspace.getConfiguration('r4vs');
    const prevShared = config.get<string[]>('sharedSurfaces');
    try {
      await config.update('sharedSurfaces', ['packages'], vscode.ConfigurationTarget.Global);
      st = await sessionStatus();
      const request = {session: st.session, revision: st.revision};
      await invoke('r4vs_packages', {...request, action: 'list'});
      await assert.rejects(
        invoke('r4vs_packages', {...request, action: 'attach', packages: ['stats']}),
        /Sharing disabled/
      );
      assert.equal((await sessionStatus()).revision, st.revision);
      await config.update(
        'sharedSurfaces',
        (
          prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'help', 'packages', 'jobs']
        ).filter(s => s !== 'packages'),
        vscode.ConfigurationTarget.Global
      );
      await assert.rejects(
        invoke('r4vs_packages', {session: st.session, revision: st.revision, action: 'list'}),
        /Sharing disabled for this surface/
      );
    } finally {
      await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
    }

    console.log('R4VS packages host passed');
  } finally {
    fs.rmSync(tempLib, {recursive: true, force: true});
  }
}
