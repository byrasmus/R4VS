// Onboarding & Environment Diagnostics (§45).
// Shared by the `r4vs.diagnostics` Command Palette action and Copilot's `r4vs_inspect(surface: "diagnostics")`.
// Keep file contents and raw process errors out of shared diagnostics.
import * as vscode from 'vscode';
import {buildInstallCall} from './packages';
import {isRProjectFile} from './project';
import type {DiagnosticsResult, RInstall} from './workbench';

// R4VS owns which optional integrations it advertises. R resolves their versions.
const featurePackages = [
  {name: 'jsonlite', required: true, feature: 'Session protocol codec'},
  {name: 'ragg', required: false, feature: 'In-memory Plots & PNG/JPEG/TIFF export'},
  {name: 'rlang', required: false, feature: 'Safe Environment inspection & debugger locals'},
  {name: 'knitr', required: false, feature: 'R Markdown / Sweave chunk execution & rendering'},
  {name: 'rmarkdown', required: false, feature: 'R Markdown rendering & Pandoc discovery'},
  {name: 'tinytex', required: false, feature: 'LaTeX / PDF compilation via TinyTeX'},
  {name: 'styler', required: false, feature: 'Reformat Code & Reindent Lines'},
  {name: 'devtools', required: false, feature: 'Package Build (Load All, Test, Check, Document)'},
  {name: 'shiny', required: false, feature: 'Isolated Shiny app runner'},
  {name: 'plumber', required: false, feature: 'Isolated Plumber API runner'},
  {name: 'DBI', required: false, feature: 'Database Connections pane & previews'},
  {name: 'haven', required: false, feature: 'SPSS, Stata & SAS data import'},
  {name: 'readxl', required: false, feature: 'Excel (.xlsx/.xls) data import'},
  {name: 'renv', required: false, feature: 'Project library isolation (renv)'},
  {name: 'reticulate', required: false, feature: 'Python config & interactive Python REPL'},
  {name: 'rsconnect', required: false, feature: 'Publish Shiny apps & documents'}
] as const;

// These are file hints for a stopped session. They do not establish that
// a package, app or project is valid and must never authorize execution.
export async function projectMarkers(folder?: vscode.Uri) {
  let entries: [string, vscode.FileType][] = [];
  let unreadable = false;
  if (folder) {
    try {
      entries = await vscode.workspace.fs.readDirectory(folder);
    } catch {
      unreadable = true;
    }
  }
  const files = entries.filter(([, type]) => type & vscode.FileType.File).map(([name]) => name);
  const names = new Set(files.map(name => name.toLowerCase()));
  return {
    folder: folder?.fsPath,
    ...(unreadable ? {unreadable: true} : {}),
    rproj: files.filter(isRProjectFile).sort(),
    rPackage: files.includes('DESCRIPTION'),
    renv: files.includes('renv.lock'),
    quarto: files.includes('_quarto.yml') || files.includes('_quarto.yaml'),
    shiny: names.has('app.r') || names.has('server.r'),
    plumber: names.has('plumber.r') || names.has('entrypoint.r')
  };
}

export async function collectDiagnostics(source: {
  sessionState: 'ready' | 'busy' | 'stopped';
  embeddedKernel: boolean;
  folder?: vscode.Uri;
  listR: () => Promise<RInstall[]>;
  queryLive: (packages: string[]) => Promise<DiagnosticsResult>;
}) {
  const cfg = vscode.workspace.getConfiguration('r4vs');
  const [installs, project, liveRaw] = await Promise.all([
    vscode.workspace.isTrusted
      ? source.listR().then(
          list => ({list, error: undefined}),
          () => ({list: [], error: 'Could not list R installations on this workspace host.'})
        )
      : {list: [], error: 'Trust the workspace before checking R installations.'},
    projectMarkers(source.folder),
    source.sessionState === 'ready' ? source.queryLive(featurePackages.map(p => p.name)) : undefined
  ]);
  const live = liveRaw && {
    rVersion: liveRaw.rVersion,
    rHome: liveRaw.rHome,
    platform: liveRaw.platform,
    interactive: liveRaw.interactive,
    locale: liveRaw.locale,
    libPaths: liveRaw.libPaths,
    totalInstalled: liveRaw.totalInstalled,
    tools: liveRaw.tools,
    // R's match() keeps the requested order, including missing packages.
    packages: featurePackages.map((spec, i) => {
      const row = liveRaw.packages[i];
      if (
        row?.name !== spec.name ||
        typeof row.installed !== 'boolean' ||
        (row.installed ? typeof row.version !== 'string' : row.version !== null)
      )
        throw new Error('R returned an incomplete diagnostics report.');
      return {...spec, installed: row.installed, version: row.version};
    })
  };

  return {
    workspaceTrusted: vscode.workspace.isTrusted,
    sessionState: source.sessionState,
    embeddedKernel: source.embeddedKernel,
    rInstallations: installs.list,
    rInstallError: installs.error,
    project,
    settings: {
      rPath: cfg.get<string>('rPath') ?? '',
      rstudioKeys: cfg.get<boolean>('rstudioKeys') ?? true,
      nativePipe: cfg.get<boolean>('nativePipe') ?? true,
      agentTools: cfg.get<boolean>('agentTools') ?? true,
      sharedSurfaces: cfg.get<string[]>('sharedSurfaces') ?? []
    },
    live
  };
}

type DiagPickItem = vscode.QuickPickItem & {action?: () => Promise<void>};

export function buildDiagnosticsItems(
  report: Awaited<ReturnType<typeof collectDiagnostics>>,
  handlers: {
    startR: () => Promise<void>;
    installPackage: (code: string) => Promise<void>;
  }
): DiagPickItem[] {
  const items: DiagPickItem[] = [];

  items.push({label: 'R & Embedded Kernel', kind: vscode.QuickPickItemKind.Separator});
  if (report.live) {
    items.push({
      label: `$(check) ${report.live.rVersion}`,
      description: report.embeddedKernel ? 'Embedded libR kernel (interactive)' : 'Standard R process',
      detail: `${report.live.rHome} · ${report.live.platform} · ${report.live.totalInstalled} packages installed`
    });
  } else if (report.sessionState === 'busy') {
    items.push({
      label: '$(sync~spin) R session is busy',
      description: 'Wait until R is idle for live package and tool details'
    });
  } else if (report.workspaceTrusted) {
    items.push({
      label: '$(play) Start R session',
      description: 'No active R session',
      detail: 'Start R, then run diagnostics again to check packages and tools',
      action: () => handlers.startR()
    });
  }
  if (report.rInstallError) {
    items.push({
      label: report.workspaceTrusted
        ? '$(warning) R installation search failed'
        : '$(shield) R installation search skipped',
      detail: report.rInstallError
    });
  } else if (!report.rInstallations.length) {
    items.push({
      label: '$(warning) No R installation found',
      detail: 'Install R or set r4vs.rPath in Settings',
      action: async () => {
        await vscode.commands.executeCommand('workbench.action.openSettings', 'r4vs.rPath');
      }
    });
  } else {
    for (const r of report.rInstallations) {
      items.push({
        label: `${r.current ? '$(check)' : '$(circle-outline)'} R ${r.version || '(unknown)'}`,
        description: r.current ? 'Selected' : r.default ? 'Default' : undefined,
        detail: r.path
      });
    }
  }

  items.push({label: 'Workspace & Project', kind: vscode.QuickPickItemKind.Separator});
  const tags: string[] = [];
  if (report.project.rproj.length) tags.push(report.project.rproj.join(', '));
  if (report.project.rPackage) tags.push('R Package (DESCRIPTION)');
  if (report.project.renv) tags.push('renv');
  if (report.project.quarto) tags.push('Quarto');
  if (report.project.shiny) tags.push('Shiny');
  if (report.project.plumber) tags.push('Plumber');
  items.push({
    label: report.workspaceTrusted ? '$(shield) Trusted workspace' : '$(warning) Untrusted workspace',
    description: tags.length ? tags.join(' · ') : 'Standard folder',
    detail: report.project.folder ?? 'No folder open'
  });

  if (report.live) {
    items.push({label: 'R4VS Feature Packages', kind: vscode.QuickPickItemKind.Separator});
    for (const pkg of report.live.packages) {
      if (pkg.installed) {
        items.push({
          label: `$(check) ${pkg.name} ${pkg.version ?? ''}`.trim(),
          description: pkg.required ? 'Required' : 'Optional',
          detail: pkg.feature
        });
      } else {
        const code = buildInstallCall({packages: [pkg.name]});
        items.push({
          label: `${pkg.required ? '$(error)' : '$(warning)'} ${pkg.name} (not installed)`,
          description: 'Install from configured R repositories',
          detail: `${pkg.feature} · ${code}`,
          action: async () => {
            const answer = await vscode.window.showInformationMessage(
              `Install R package "${pkg.name}"?`,
              {modal: true, detail: `Runs in the live R Console:\n${code}`},
              'Install'
            );
            if (answer === 'Install') await handlers.installPackage(code);
          }
        });
      }
    }

    items.push({label: 'External tools', kind: vscode.QuickPickItemKind.Separator});
    for (const [tool, location] of Object.entries(report.live.tools)) {
      items.push({
        label: location ? `$(check) ${tool}` : `$(circle-outline) ${tool} (not found)`,
        detail: location ?? 'Not found on R PATH or standard RStudio/TinyTeX locations.'
      });
    }
  }

  items.push({label: 'Layout, Shortcuts & Copilot', kind: vscode.QuickPickItemKind.Separator});
  items.push({
    label: '$(layout) Setup RStudio 4-Pane Layout',
    description: 'R4VS: Setup Layout',
    action: async () => {
      await vscode.commands.executeCommand('r4vs.setupLayout');
    }
  });
  items.push({
    label: `${report.settings.rstudioKeys ? '$(check)' : '$(circle-outline)'} RStudio Keyboard Shortcuts`,
    description: report.settings.rstudioKeys ? 'Enabled' : 'Disabled',
    detail: 'Click to open custom RStudio shortcut overrides',
    action: async () => {
      await vscode.commands.executeCommand('r4vs.openShortcuts');
    }
  });
  items.push({
    label: `${report.settings.agentTools ? '$(check)' : '$(circle-outline)'} Native GitHub Copilot Tools`,
    description: `${report.settings.sharedSurfaces.length} shared surfaces`,
    detail: report.settings.sharedSurfaces.join(', ') || 'No surfaces shared',
    action: async () => {
      await vscode.commands.executeCommand('workbench.action.openSettings', 'r4vs.agentTools');
    }
  });

  return items;
}

export async function showDiagnosticsPicker(
  report: Awaited<ReturnType<typeof collectDiagnostics>>,
  handlers: {
    startR: () => Promise<void>;
    installPackage: (code: string) => Promise<void>;
  }
) {
  const items = buildDiagnosticsItems(report, handlers);
  const picked = await vscode.window.showQuickPick(items, {
    title: 'R4VS Environment & Toolchain Diagnostics',
    placeHolder: 'Inspect R, packages and tools, or select an item to take action',
    matchOnDescription: true,
    matchOnDetail: true
  });
  if (picked?.action) await picked.action();
}
