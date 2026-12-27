import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import * as vscode from 'vscode';

import {invoke, parse, waitForStatus, waitForSession} from './tools.mts';

// End-to-end Extension Host test for Data Viewer full filtered/sorted CSV & Excel (.xlsx) export (§14).
export async function run() {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  assert.ok(folder, 'Open a disposable workspace folder for data_export.mts');
  const scriptPath = path.join(folder, 'data.R');
  fs.writeFileSync(scriptPath, 'x <- 1\n', 'utf8');
  await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(scriptPath), {preview: false});

  let st = await waitForSession();

  // Create a 180-row x 34-column dataset (beyond the former 100x30 window cap) with Danish UTF-8 and open View(df).
  const exec = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: [
        'n <- 180L',
        'df <- data.frame(id = seq_len(n), navn = paste0("ræk_", seq_len(n), "_æøå"), flag = seq_len(n) %% 2L == 0L, stringsAsFactors = FALSE)',
        'for (k in seq_len(31L)) df[[paste0("c", k)]] <- seq_len(n) + k',
        'View(df)'
      ].join('\n')
    })
  );
  assert.equal(exec.error, null);

  // Wait for the Data Viewer webview to connect and finish its initial load, then apply filter & sort.
  // Opening counts once. Wait for the first rows before replacing the filter.
  st = await waitForStatus(current => current.view >= 2 && !current.busy, 'Data Viewer did not connect');
  await invoke('r4vs_inspect', {
    session: st.session,
    surface: 'data',
    view: st.view,
    apply: {
      search: '',
      sort: 0,
      down: true,
      filters: [{col: 0, name: 'id', min: 1, max: 140, text: '', values: []}]
    }
  });
  st = await waitForStatus(current => !current.busy, 'Waiting for filtered rows and column summaries');
  const viewId = st.view;
  assert.ok(viewId, 'Expected connected Data Viewer after applying filter and sort');

  // 1. Export all 140 filtered & sorted rows x 34 cols as CSV via r4vs_export_data.
  const csvRes = parse(
    await invoke('r4vs_export_data', {
      session: st.session,
      view: viewId,
      format: 'csv',
      path: 'exports/filtered_æøå.csv'
    })
  );
  assert.equal(csvRes.format, 'csv');
  assert.equal(csvRes.rows, 140);
  assert.equal(csvRes.cols, 34);
  assert.ok(csvRes.bytes > 2000);
  const csvText = fs.readFileSync(path.join(folder, 'exports', 'filtered_æøå.csv'), 'utf8');
  const csvLines = csvText.trimEnd().split('\r\n');
  assert.equal(csvLines.length, 141, 'Header + 140 matching rows');
  assert.ok(csvLines[0]?.startsWith('"Row","id","navn","flag","c1"'));
  assert.ok(csvLines[0]?.endsWith('"c31"'));
  assert.ok(csvLines[1]?.startsWith('"140",140,"ræk_140_æøå",TRUE,141'));
  assert.ok(csvLines[140]?.startsWith('"1",1,"ræk_1_æøå",FALSE,2'));

  // 2. Export the exact same filtered & sorted table as Excel (.xlsx) via r4vs_export_data.
  const xlsxRes = parse(
    await invoke('r4vs_export_data', {
      session: st.session,
      view: viewId,
      format: 'xlsx',
      path: 'exports/filtered_æøå.xlsx'
    })
  );
  assert.equal(xlsxRes.format, 'xlsx');
  assert.equal(xlsxRes.rows, 140);
  assert.equal(xlsxRes.cols, 34);
  assert.ok(xlsxRes.bytes > 1000);
  const xlsxFile = path.join(folder, 'exports', 'filtered_æøå.xlsx');
  const head = fs.readFileSync(xlsxFile).subarray(0, 4);
  assert.deepEqual([...head], [0x50, 0x4b, 0x03, 0x04], 'Expected valid ZIP/XLSX signature');

  // Verify the exported .xlsx parses cleanly in R via unzip + xml2 and contains all 140 rows + Danish UTF-8.
  st = await waitForStatus(current => !current.busy, 'Waiting for R after export');
  const checkXlsx = parse(
    await invoke('r4vs_execute', {
      session: st.session,
      revision: st.revision,
      code: [
        `p <- ${JSON.stringify(xlsxFile.replaceAll('\\', '/'))}`,
        'e <- utils::unzip(p, list = TRUE)$Name',
        'stopifnot("xl/worksheets/sheet1.xml" %in% e)',
        'tmp <- tempfile("host_xlsx_"); dir.create(tmp); on.exit(unlink(tmp, recursive = TRUE))',
        'utils::unzip(p, exdir = tmp)',
        'xml <- paste(readLines(file.path(tmp, "xl/worksheets/sheet1.xml"), encoding = "UTF-8", warn = FALSE), collapse = "")',
        'stopifnot(grepl("ræk_140_æøå", xml, fixed = TRUE), grepl("ræk_1_æøå", xml, fixed = TRUE), grepl("c31", xml, fixed = TRUE))',
        'cat("HOST_XLSX_OK")'
      ].join('\n')
    })
  );
  assert.equal(checkXlsx.error, null, checkXlsx.error ?? '');
  assert.equal(checkXlsx.output.trim(), 'HOST_XLSX_OK');

  // Refresh viewId after checkXlsx execution (which bumped generation); verify old viewId is rejected as stale.
  const staleViewId = viewId;
  st = await waitForStatus(
    current => current.view && current.view !== staleViewId && !current.busy,
    'Expected refreshed Data Viewer after execution'
  );
  const freshViewId = st.view;

  // 3. Refusals: stale view ID, wrong extension, path traversal outside project, disabled data sharing.
  await assert.rejects(
    invoke('r4vs_export_data', {
      session: st.session,
      view: staleViewId,
      format: 'csv',
      path: 'exports/stale.csv'
    }),
    /Closed or stale Data Viewer/i
  );
  await assert.rejects(
    invoke('r4vs_export_data', {
      session: st.session,
      view: freshViewId,
      format: 'xlsx',
      path: 'exports/wrong.csv'
    }),
    /End the file name with \.xlsx/i
  );
  await assert.rejects(
    invoke('r4vs_export_data', {
      session: st.session,
      view: freshViewId,
      format: 'csv',
      path: '../outside.csv'
    }),
    /portable file name|project folder|outside/i
  );
  await assert.rejects(
    invoke('r4vs_export_data', {
      session: st.session,
      view: freshViewId,
      format: 'csv',
      path: path.join(folder, 'abs.csv')
    }),
    /relative to the project folder/i
  );

  const config = vscode.workspace.getConfiguration('r4vs');
  const prevShared = config.get<string[]>('sharedSurfaces');
  try {
    await config.update(
      'sharedSurfaces',
      (
        prevShared ?? ['source', 'data', 'console', 'environment', 'history', 'plot', 'help', 'packages', 'jobs']
      ).filter(s => s !== 'data'),
      vscode.ConfigurationTarget.Global
    );
    await assert.rejects(
      invoke('r4vs_export_data', {
        session: st.session,
        view: freshViewId,
        format: 'csv',
        path: 'exports/denied.csv'
      }),
      /Sharing disabled for this surface/
    );
  } finally {
    await config.update('sharedSurfaces', prevShared, vscode.ConfigurationTarget.Global);
  }

  console.log('R4VS data export host passed');
}
