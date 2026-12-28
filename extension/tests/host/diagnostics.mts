// Real VS Code Extension Host E2E test for Onboarding Walkthrough & Live Diagnostics.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {mkdtemp, mkdir, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {pathToFileURL} from 'node:url';
import * as vscode from 'vscode';
import {invoke, parse, until, waitForSession} from './tools.mts';

const diagMod = createRequire(import.meta.url)('../../out/diagnostics.js');

export async function run() {
  await until(() => vscode.workspace.isTrusted, 'Trust only the synthetic project', 90000);
  const workspaceFolder = vscode.workspace.workspaceFolders?.[0]?.uri;
  const tempFolder = workspaceFolder ? undefined : await mkdtemp(path.join(tmpdir(), 'r4vs-diag-ws-'));
  const folder = workspaceFolder ?? vscode.Uri.file(tempFolder!);
  const settings = vscode.workspace.getConfiguration('r4vs');
  const originalShared = settings.inspect<string[]>('sharedSurfaces')?.globalValue;
  const originalRPath = settings.inspect<string>('rPath')?.globalValue;
  const emptyRepo = await mkdtemp(path.join(tmpdir(), 'r4vs-empty-cran-'));
  await mkdir(path.join(emptyRepo, 'src', 'contrib'), {recursive: true});
  await writeFile(path.join(emptyRepo, 'src', 'contrib', 'PACKAGES'), '');

  try {
    const script = vscode.Uri.joinPath(folder, 'analysis.R');
    const inputs = {
      'analysis.R': 'x <- 1\n',
      DESCRIPTION: 'Package: demo\nVersion: 0.1.0\n',
      'demo.RpRoJ': 'Version: 1.0\n',
      'demo.Rproj.bak': '',
      'renv.lock': '{}',
      'SERVER.r': '',
      'EntryPoint.r': '',
      '_quarto.yml': 'project:\n  type: default\n'
    };
    for (const [file, text] of Object.entries(inputs))
      await writeFile(vscode.Uri.joinPath(folder, file).fsPath, text, {flag: 'wx'});
    await vscode.commands.executeCommand('vscode.open', script);
    const status = await waitForSession();
    assert.ok(status.session);

    const commands = await vscode.commands.getCommands(true);
    assert.ok(commands.includes('r4vs.diagnostics'), 'Expected r4vs.diagnostics command');
    assert.ok(commands.includes('r4vs.openWalkthrough'), 'Expected r4vs.openWalkthrough command');

    // 1. Approved r4vs_inspect(surface: "diagnostics") returns live R, embedded kernel, packages, tools & project markers.
    const report = parse(
      await invoke('r4vs_inspect', {
        session: status.session,
        revision: status.revision,
        surface: 'diagnostics'
      })
    );
    assert.equal(report.workspaceTrusted, true);
    assert.equal(report.sessionState, 'ready');
    assert.equal(report.embeddedKernel, true);
    assert.ok(Array.isArray(report.rInstallations) && report.rInstallations.length >= 1);
    const markers = workspaceFolder ? report.project : await diagMod.projectMarkers(folder);
    assert.equal(markers.rPackage, true);
    assert.equal(markers.renv, true);
    assert.equal(markers.shiny, true);
    assert.equal(markers.plumber, true);
    assert.equal(markers.quarto, true);
    assert.deepEqual(markers.rproj, ['demo.RpRoJ']);
    assert.ok(report.live);
    assert.equal(report.live.interactive, true);
    const jsonlite = report.live.packages.find((p: {name: string}) => p.name === 'jsonlite');
    assert.ok(jsonlite && jsonlite.installed === true && typeof jsonlite.version === 'string');
    assert.ok('quarto' in report.live.tools && 'pandoc' in report.live.tools);

    // 2. Stale revision is rejected.
    await assert.rejects(
      invoke('r4vs_inspect', {
        session: status.session,
        revision: status.revision + 99,
        surface: 'diagnostics'
      }),
      /stale|revision/i
    );

    // 3. CancellationToken cancels diagnostics inspection cleanly.
    const cts = new vscode.CancellationTokenSource();
    cts.cancel();
    await assert.rejects(
      invoke(
        'r4vs_inspect',
        {
          session: status.session,
          revision: status.revision,
          surface: 'diagnostics'
        },
        cts.token
      ),
      /cancel/i
    );
    cts.dispose();

    // 4. Walkthrough -> r4vs.diagnostics -> installPackage works while the Walkthrough tab is active.
    const repoUrl = pathToFileURL(emptyRepo).href;
    await invoke('r4vs_execute', {
      session: status.session,
      revision: status.revision,
      code: `options(repos = c(CRAN = ${JSON.stringify(repoUrl)}))`
    });
    const afterRepos = await waitForSession();

    await vscode.commands.executeCommand('r4vs.openWalkthrough');
    const origPicker = diagMod.showDiagnosticsPicker;
    let capturedReport: any;
    let capturedItems: vscode.QuickPickItem[] = [];
    try {
      diagMod.showDiagnosticsPicker = async (
        diagReport: any,
        handlers: {startR: () => Promise<void>; installPackage: (code: string) => Promise<void>}
      ) => {
        capturedReport = diagReport;
        capturedItems = diagMod.buildDiagnosticsItems(diagReport, handlers);
        // Exercise the exact installPackage handler from the Walkthrough tab against our offline empty CRAN repo.
        await handlers.installPackage('utils::install.packages("r4vs_missing_offline_pkg")');
      };
      await vscode.commands.executeCommand('r4vs.diagnostics');
    } finally {
      diagMod.showDiagnosticsPicker = origPicker;
    }
    assert.ok(capturedReport?.live, 'Expected r4vs.diagnostics to collect live report from Walkthrough tab');
    assert.ok(
      capturedItems.some(i => i.label.includes('R version')) &&
        capturedItems.some(i => i.label.includes('Setup RStudio')),
      'Expected diagnostics picker items to include R version and layout action'
    );
    await vscode.commands.executeCommand('vscode.open', script);
    const afterInstall = await waitForSession();
    assert.ok(
      afterInstall.revision > afterRepos.revision,
      'Expected installPackage from Walkthrough tab to execute in the live Console'
    );

    // 5. collectDiagnostics unit checks: malformed reply, listR failure, unreadable folder, stopped/busy states.
    await assert.rejects(
      diagMod.collectDiagnostics({
        sessionState: 'ready',
        embeddedKernel: true,
        folder,
        listR: async () => [],
        queryLive: async () => ({
          rVersion: 'R',
          rHome: '/r',
          platform: 'x64',
          interactive: true,
          locale: 'C',
          libPaths: [],
          totalInstalled: 0,
          packages: [{name: 'wrong', installed: true, version: '1.0'}],
          tools: {}
        })
      }),
      /incomplete diagnostics report/i
    );
    const failedList = await diagMod.collectDiagnostics({
      sessionState: 'stopped',
      embeddedKernel: false,
      folder: vscode.Uri.joinPath(folder, 'does-not-exist-subdir'),
      listR: async () => {
        throw new Error('boom');
      },
      queryLive: async () => {
        throw new Error('must not query live when stopped');
      }
    });
    assert.equal(failedList.live, undefined);
    assert.equal(failedList.rInstallError, 'Could not list R installations on this workspace host.');
    assert.equal(failedList.project.unreadable, true);
    const busyReport = await diagMod.collectDiagnostics({
      sessionState: 'busy',
      embeddedKernel: true,
      folder,
      listR: async () => [],
      queryLive: async () => {
        throw new Error('must not query live when busy');
      }
    });
    assert.equal(busyReport.live, undefined);

    // 6. Disabling 'diagnostics' in r4vs.sharedSurfaces refuses inspection.
    await settings.update(
      'sharedSurfaces',
      (afterInstall.sharedSurfaces as string[]).filter(s => s !== 'diagnostics'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_inspect', {
        session: afterInstall.session,
        revision: afterInstall.revision,
        surface: 'diagnostics'
      }),
      /Sharing disabled/i
    );

    console.log('R4VS diagnostics host passed');
  } finally {
    await settings.update('sharedSurfaces', originalShared, vscode.ConfigurationTarget.Global);
    await settings.update('rPath', originalRPath, vscode.ConfigurationTarget.Global);
    await rm(emptyRepo, {recursive: true, force: true});
    if (tempFolder) await rm(tempFolder, {recursive: true, force: true});
  }
}
