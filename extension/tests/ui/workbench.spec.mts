import {test, expect} from '@playwright/test';
import path from 'node:path';

// Replies and messages are parsed JSON. The assertions check their shape.
type Json = any;

// The fake VS Code port keeps the last message of each type here for the tests to read.
declare global {
  interface Window {
    [message: string]: Json;
  }
}

// Serve the built webview entirely in memory. Only the VS Code message port is synthetic.
test.beforeEach(async ({page}) => {
  const assets = [
    '/resources/workbench.css',
    '/out/host.mjs',
    '/out/r4vs_ui.js',
    '/out/r4vs_ui_bg.wasm',
    '/node_modules/@xterm/xterm/css/xterm.css',
    '/node_modules/@xterm/xterm/lib/xterm.mjs',
    '/node_modules/@xterm/addon-fit/lib/addon-fit.mjs'
  ];
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'https://r4vs.test') return route.abort();
    if (assets.includes(url.pathname)) {
      if (process.env.R4VS_TEST_OUT && url.pathname.startsWith('/out/'))
        return route.fulfill({path: path.join(process.env.R4VS_TEST_OUT, path.basename(url.pathname))});
      return route.fulfill({path: path.join(import.meta.dirname, '../..', url.pathname)});
    }
    if (url.pathname !== '/') return route.abort();
    return route.fulfill({
      contentType: 'text/html',
      body: `<!doctype html>
      <meta charset="utf-8">
      <link rel="stylesheet" href="/node_modules/@xterm/xterm/css/xterm.css">
      <link rel="stylesheet" href="/resources/workbench.css">
      <style>:root {
        --vscode-editor-background:#1f1f1f; --vscode-sideBar-background:#181818;
        --vscode-editor-foreground:#ccc; --vscode-descriptionForeground:#aaa;
        --vscode-focusBorder:#0078d4; --vscode-font-family:system-ui;
        --vscode-editor-font-size:14px; --vscode-editor-font-family:monospace;
      }</style>
      <body class="vscode-dark" data-view="${url.searchParams.get('view') ?? 'workbench'}"><script type="module" src="/out/host.mjs"></script>`
    });
  });
  await page.addInitScript(() => {
    window.acquireVsCodeApi = () => ({
      postMessage(message: Json) {
        if (message.type === 'ready') {
          if (document.body.dataset.view !== 'workbench') return;
          window.postMessage({type: 'preferences', keys: true, sharing: false, nativePipe: true}, location.origin);
          window.postMessage({type: 'state', phase: 'ready', session: 'fixture', label: 'R'}, location.origin);
        } else if (message.type === 'explorer') {
          window.nativeView = message.type;
        } else if (message.type === 'terminal') {
          window.shell = message;
        } else if (message.type === 'edit') {
          window.edit = message;
          if (!window.holdEdit) window.postMessage({type: 'ack', version: message.version + 1}, location.origin);
        } else if (message.type === 'save') {
          window.savedVersion = window.edit.version;
        } else if (message.type === 'feedback') {
          window.feedback = message;
        } else if (message.type === 'restart') {
          // window.restart is the Restart R button's element.
          window.restartRequest = message;
        } else if (message.type === 'plotSize') {
          window.plotSize = {...window.plotSize, [message.view]: message};
        } else if (
          [
            'findInFiles',
            'selection',
            'place',
            'queued',
            'knit',
            'browse',
            'preview',
            'execute',
            'chunkPlot',
            'chunks',
            'popout',
            'respond',
            'detail',
            'clearEnvironment',
            'setDirectory',
            'versions',
            'exportFolder',
            'copyPlot',
            'openFile',
            'table',
            'displayed',
            'stopshiny',
            'shortcuts',
            'plot',
            'help',
            'reference',
            'build'
          ].includes(message.type)
        ) {
          window[message.type] = message;
        }
      }
    });
  });
  await page.goto('https://r4vs.test/');
  await expect(page.locator('#desk')).toHaveAttribute('data-phase', 'ready');
});

test('Run Chunk targets only the closed R body and keeps the caret and Console draft', async ({page}) => {
  const script = page.locator('#script');
  const prefix = '🌊\n```{python}\nstop()\n```\n```{r test}\n';
  const body = 'x <- "Æø🧪"\nprint(x)\n';
  const text = prefix + body + '```\nProse\n```{r}\nstop()';
  const place = (start: number, end = start) =>
    script.evaluate((s: HTMLTextAreaElement, [start, end]) => s.setSelectionRange(start!, end!), [start, end]);
  await page.evaluate(
    text => window.postMessage({type: 'document', text, crlf: false, kind: 'markdown', version: 3}, location.origin),
    text
  );
  await expect(script).toHaveValue(text);
  await page.locator('#input').fill('keep draft');
  await script.focus();
  await place(text.indexOf('stop'));
  await script.press('Control+Shift+Enter');
  await expect(page.locator('#state')).toContainText('complete R chunk');
  await place(text.lastIndexOf('stop'));
  await script.press('Control+Shift+Enter');
  expect(await page.evaluate(() => window.execute?.code)).toBeUndefined();
  // Like RStudio, the button sits on the chunk itself. Only a closed R chunk has one.
  const action = page.locator('#chunk-actions button');
  await expect(action).toHaveCount(1);
  await expect(action).toHaveAccessibleName('Run chunk at line 5');
  const line = await page.locator('#gutter').evaluate((g: HTMLElement) => {
    const range = document.createRange();
    range.setStart(g.firstChild!, g.innerText.indexOf('5'));
    range.setEnd(g.firstChild!, g.innerText.indexOf('5') + 1);
    return range.getBoundingClientRect().y;
  });
  expect(Math.abs((await action.boundingBox())!.y - line)).toBeLessThan(4);
  // The band spans the fences of every chunk, whatever its language.
  const bands = await page
    .locator('#chunk-bands div')
    .evaluateAll(all => all.map(b => b.getBoundingClientRect().toJSON()));
  const row = (await action.boundingBox())!.height;
  expect(bands.map(b => Math.round(b.height / row))).toEqual([3, 4, 2]);
  expect(Math.abs(bands[1].y - (await action.boundingBox())!.y)).toBeLessThan(1);
  // Render and the chunks' own buttons replace the script's Run button.
  await expect(page.locator('#execute')).toBeHidden();
  const outside = await script.evaluate((s: HTMLTextAreaElement) => s.selectionStart);
  await action.click();
  await expect
    .poll(() => page.evaluate(() => window.execute))
    .toMatchObject({code: body, version: 3, sourceLine: 6, prompt: false});
  expect(await script.evaluate((s: HTMLTextAreaElement) => s.selectionStart)).toBe(outside);
  await expect(script).toBeFocused();
  await page.evaluate(() => {
    window.execute = undefined;
    window.postMessage({type: 'rejected', session: 'fixture'}, location.origin);
    window.postMessage({type: 'state', phase: 'starting', session: 'fixture', label: 'R'}, location.origin);
  });
  await expect(action).toBeDisabled();
  await page.evaluate(() => {
    window.postMessage({type: 'state', phase: 'ready', session: 'fixture', label: 'R'}, location.origin);
  });
  await expect(action).toBeEnabled();
  const start = prefix.length;
  await place(start, start + 1);
  await expect
    .poll(() => page.evaluate(() => window.selection))
    .toEqual({type: 'selection', version: 3, start, end: start + 1, chunk: true});
  await place(start + 2);
  await expect
    .poll(() => page.evaluate(() => window.selection))
    .toEqual({type: 'selection', version: 3, start, end: start + body.length, chunk: true, whole: true});
  await script.press('Control+Alt+c');
  await expect
    .poll(() => page.evaluate(() => window.execute))
    .toMatchObject({code: body, version: 3, session: 'fixture', prompt: false});
  expect(await script.evaluate((s: HTMLTextAreaElement) => s.selectionStart)).toBe(start + 2);
  await expect(script).toBeFocused();
  await expect(page.locator('#input')).toHaveValue('keep draft');
  await place(0);
  await expect.poll(() => page.evaluate(() => window.selection.end)).toBe(0);
});

test('report preview keeps the last page, blocks active markup and toggles in Source', async ({page}) => {
  const post = (data: object) => page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const state = {
    type: 'preview',
    name: 'rapport.Rmd',
    saved: true,
    auto: true,
    reuse: false,
    running: false,
    stale: false,
    data: false,
    kind: 'draft'
  };
  await post({type: 'document', version: 1, crlf: false, kind: 'markdown', text: 'Dansk )\n'});
  const source = page.locator('#script');
  await source.focus();
  await post({
    ...state,
    html: '<header><h1>Øer</h1></header><math display="block"><mi>x</mi></math><script>window.injected=true</script><img src="https://invalid/" onerror="alert(1)"><a id="bad" href="javascript:void()">Link</a>'
  });
  await expect(source).toBeFocused();
  await post({type: 'plot', id: 41, page: 1, total: 1, shared: false, png: new Uint8Array([0])});
  await expect(page.locator('#preview-refresh')).toHaveText('Knit');
  await expect(page.locator('#paper h1')).toHaveText('Øer');
  await expect(page.locator('#paper math')).toBeVisible();
  await expect(page.locator('#paper :is([href], [id], [src], [onerror],script)')).toHaveCount(0);
  await source.press('Control+Enter');
  await expect(page.locator('#state')).toContainText('inside one R chunk');
  const control = page.getByRole('switch', {name: 'Knit on save'});
  await control.click();
  expect(await page.evaluate(() => window.preview.action)).toBe('pause');
  await post({...state, auto: false, stale: true});
  await expect(control).not.toBeChecked();
  await page.locator('#tab-plots').click();
  await page.evaluate(() => {
    window.holdEdit = true;
  });
  await source.fill('Ny tekst');
  await page.locator('#preview-refresh').click();
  await expect(page.locator('#preview-state')).toContainText('Waiting for edits');
  expect(await page.evaluate(() => window.preview.action)).toBe('pause');
  await post({type: 'ack', version: 2});
  expect(await page.evaluate(() => window.preview.action)).toBe('refresh');
  await post({...state, running: true, stale: true});
  await expect(page.locator('#preview-state')).toContainText('earlier preview');
  await page.locator('#preview-cancel').click();
  expect(await page.evaluate(() => window.preview.action)).toBe('cancel');
  await post({...state, stale: true, error: 'Line 1 · Clean R render failed'});
  await expect(page.locator('#preview-error')).toContainText('Clean R render failed');
  await page.locator('#preview-jump').click();
  await expect(source).toBeFocused();
  await expect(page.locator('#paper h1')).toBeVisible();
  await post({...state, html: '<h1>Ny side</h1>'});
  await expect(page.locator('#preview-error')).toBeHidden();
  await expect(page.locator('#paper h1')).toHaveText('Ny side');
  await page.locator('#preview-more').click();
  await expect(page.locator('#preview-size')).toHaveText('110%');

  // The menu shows the choice the host reports, whoever made it, and sends its own.
  const menu = page.locator('#render-menu');
  await page.locator('#render-more').click();
  await expect(menu.getByRole('menuitemradio', {checked: true})).toHaveText('Text and code, nothing run');
  await post({...state, reuse: true});
  await expect(menu.getByRole('menuitemradio', {checked: true})).toHaveText('Results from the last run');
  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await expect(page.locator('#render-more')).toBeFocused();
  await page.keyboard.press('Enter');
  await page.keyboard.press('End');
  await expect(menu.getByRole('menuitem', {name: 'with Parameters'})).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Enter');
  await expect(menu).toBeHidden();
  expect(await page.evaluate(() => window.preview.action)).toBe('word');
  await post({...state, running: true, data: true, format: 'word'});
  await expect(page.locator('#preview-state')).toContainText('Writing Word');
  await expect(page.locator('#preview-open')).toBeHidden();
  await page.locator('#render-more').click();
  await expect(menu.getByRole('menuitem', {name: 'PDF'})).toBeDisabled();
  await page.keyboard.press('Escape');
  await post({...state, version: 4, file: {name: 'rapport æ.docx', format: 'word', version: 3}});
  const written = page.getByRole('button', {name: 'rapport æ.docx'});
  await expect(written).toHaveAttribute('title', 'Open the file from an earlier version');
  await written.click();
  expect(await page.evaluate(() => window.preview.action)).toBe('open');
  await page.locator('#render-more').click();
  await menu.getByRole('menuitem', {name: 'Run all code'}).click();
  expect(await page.evaluate(() => window.preview.action)).toBe('data');
  await post({...state, saved: false, stale: true});
  await page.locator('#render-more').click();
  await expect(menu.getByRole('menuitem', {name: 'Run all code'})).toBeDisabled();
  await expect(menu.getByRole('menuitem', {name: 'HTML'})).toBeEnabled();
  await source.click({position: {x: 5, y: 5}});
  await expect(menu).toBeHidden();
  await expect(page.locator('#source-save')).toBeEnabled();

  // The first keystroke reaches the host before its answer. A format waits for it and then saves.
  await source.fill('Mere tekst');
  await post({...state, saved: false, stale: true});
  await page.locator('#render-more').click();
  await menu.getByRole('menuitem', {name: 'HTML'}).click();
  await expect(page.locator('#preview-state')).toContainText('Waiting for edits');
  expect(await page.evaluate(() => window.preview.action)).toBe('data');
  await post({type: 'ack', version: 3});
  expect(await page.evaluate(() => window.preview.action)).toBe('html');
});

test('Source goes back and forward between jumps and inserts chunks in other languages', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text = '# Æ\n\nTekst\n\n# To\n\n' + 'linje\n'.repeat(80) + '# Tre\n';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  const script = page.locator('#script');
  const row = () => script.evaluate((e: HTMLTextAreaElement) => e.value.slice(0, e.selectionStart).split('\n').length);
  const [back, forward] = [page.locator('#source-back'), page.locator('#source-forward')];
  await expect(back).toBeDisabled();
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(5, 5)));
  await page.locator('#outline-toggle').click();
  await page.locator('#outline').getByText('Tre').click();
  await expect.poll(row).toBe(87);
  // A line typed above moves the place to return to.
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(0, 0));
  await page.keyboard.type('ny\n');
  await back.click();
  await expect.poll(row).toBe(4);
  await expect(back).toBeDisabled();
  await page.keyboard.press('Control+F10');
  await expect.poll(row).toBe(2);
  await expect(forward).toBeDisabled();
  await page.keyboard.press('Control+F9');
  await expect.poll(row).toBe(4);
  // A new jump ends the way forward.
  await page.keyboard.press('Control+PageDown');
  await expect(forward).toBeDisabled();
  await page.keyboard.press('Control+F9');
  await page.locator('#chunk-more').click();
  await page.getByRole('menuitem', {name: 'Python'}).click();
  await expect(script).toHaveValue(/```\{python\}\n\n```/);
  await expect(script).toBeFocused();
});

test('The status line names the section or chunk of the caret and goes to another', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const script = page.locator('#script');
  const [place, section] = [page.locator('#caret-place'), page.locator('#caret-section')];
  const text = 'æø\n\n# En\n\n```{r a}\n1\n```\n\n## To <b>\n\n```{r}\n2\n```\n\n```{r}\n3\n```\n';
  const caret = (at: number) =>
    script.evaluate((e: HTMLTextAreaElement, n) => (e.focus(), e.setSelectionRange(n, n)), at);
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await post({type: 'status', state: 'ready', session: 's', executable: true});
  await caret(2);
  await expect(place).toHaveText('1:3');
  await expect(section).toHaveText('(Top Level)');
  await caret(text.indexOf('1\n'));
  await expect(section).toHaveText('Chunk 1: a');
  await section.click();
  const items = page.locator('#section-menu').getByRole('menuitem');
  await expect(items).toHaveText(['En', 'Chunk 1: a', 'To <b>', 'Chunk 2', 'Chunk 3']);
  await expect(items.nth(1)).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(section).toBeFocused();
  await section.click();
  await items.nth(2).click();
  await expect(script).toBeFocused();
  await expect(place).toHaveText('9:1');
  await expect(section).toHaveText('To <b>');
  // Below leaves out the chunk that holds the caret.
  // The code starts after its first line, and the caret's own chunk must still stay out.
  await caret(text.indexOf('```{r}\n2'));
  await page.locator('#chunk-more').click();
  await page.locator('#chunks-below').click();
  await expect.poll(() => page.evaluate(() => window.execute?.code)).toMatch(/^3\s*$/);
  await expect(script).toBeFocused();
  // The open list closes when the text under it changes.
  await section.click();
  await expect(items.first()).toBeVisible();
  await post({type: 'document', kind: 'markdown', text: `# Ny\n\n${text}`, crlf: false, version: 2});
  await expect(items.first()).toBeHidden();
});

test("Source follows VS Code's typography, caret and line numbers", async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const script = page.locator('#script');
  const sheet = page.locator('#source-sheet');
  const css = (id: string, name: string) =>
    page.locator('#' + id).evaluate((e, n) => getComputedStyle(e).getPropertyValue(n), name);
  const settings = {
    type: 'typography',
    lineHeight: 0,
    letterSpacing: 0,
    tabSize: 4,
    lineNumbers: 'on',
    cursorStyle: 'line',
    cursorBlinking: 'blink',
    cursorWidth: 0,
    terminal: {}
  };
  const text = Array.from({length: 300}, (_, i) => '\tx <- ' + (i + 1)).join('\n');
  await post({type: 'document', text, crlf: false, version: 1});
  await post(settings);
  await expect.poll(() => css('script', 'line-height')).toBe('19px');
  await expect(page.locator('#caret-section')).toBeHidden();
  await expect(page.locator('#selection .caret')).toHaveCount(0);
  await sheet.evaluate(e => (e.scrollTop = 100 * 19));
  await expect(page.locator('#gutter')).toContainText('101');
  await post({...settings, lineHeight: 1.7, letterSpacing: 0.5, cursorStyle: 'block', cursorBlinking: 'solid'});
  for (const id of ['script', 'paint', 'gutter', 'selection']) {
    await expect.poll(() => css(id, 'line-height')).toBe('24px');
    expect(await css(id, 'letter-spacing')).toBe('0.5px');
    expect(await css(id, 'tab-size')).toBe('4');
  }
  // The line that was on top stays there, and the page fits every line at the new height.
  await expect.poll(() => sheet.evaluate(e => e.scrollTop)).toBe(100 * 24);
  expect(await page.locator('#source-page').evaluate(e => e.getBoundingClientRect().height)).toBeGreaterThanOrEqual(
    300 * 24
  );
  await sheet.evaluate(e => (e.scrollTop = 0));
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(3, 3)));
  const caret = page.locator('#selection .caret');
  await expect(caret).toHaveCSS('animation-name', 'none');
  expect((await caret.boundingBox())!.width).toBeGreaterThan(5);
  await expect(script).toHaveCSS('caret-color', 'rgba(0, 0, 0, 0)');
  await post({...settings, lineHeight: 30, lineNumbers: 'off'});
  await expect.poll(() => css('script', 'line-height')).toBe('30px');
  await expect(page.locator('#gutter')).toBeHidden();
  await expect(caret).toHaveCount(0);
  await page.evaluate(() => document.documentElement.style.setProperty('--vscode-editor-font-size', '20px'));
  await post(settings);
  await expect.poll(() => css('script', 'line-height')).toBe('27px');
});

test('Sweave and LaTeX show only the report tools they can use', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const script = page.locator('#script');
  const text = '\\section{Æ}\n<<a>>=\nx <- 1\n@\n';
  await post({type: 'document', text, crlf: false, kind: 'sweave', version: 1});
  await expect(script).toHaveAttribute('aria-label', 'Report source');
  await expect(page.locator('#preview-refresh')).toHaveAttribute('title', /run all code, replace the \.tex and \.pdf/);
  for (const id of ['render-more', 'preview-auto', 'chunk-more', 'report-view', 'execute'])
    await expect(page.locator('#' + id)).toBeHidden();
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, 0)));
  await page.locator('#insert-chunk').click();
  await expect(script).toHaveValue('<<>>=\n\n@\n' + text);
  await page.keyboard.type('y');
  await expect(script).toHaveValue('<<>>=\ny\n@\n' + text);
  await page.locator('#outline-toggle').click();
  await page.locator('#outline').getByText('Æ').click();
  await expect.poll(() => script.evaluate((e: HTMLTextAreaElement) => e.selectionStart)).toBe(10);
});

test('Chunk options change the header like RStudio, as one step to undo', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const script = page.locator('#script');
  const text = '# Æ\n\n```{r a, fig.cap="x, y"}\n1\n```\n\n```{python b}\n2\n```\n';
  const open = (name: string) => post({type: 'preview', ...idle, name});
  const idle = {
    version: 1,
    auto: true,
    reuse: false,
    running: false,
    saved: true,
    data: false,
    stale: false
  };
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await open('a.Rmd');
  const gears = page.locator('#chunk-gears button');
  await expect(gears).toHaveCount(2);
  const panel = page.getByRole('dialog', {name: 'Chunk Options'});
  const apply = panel.getByRole('button', {name: 'Apply'});
  await gears.first().click();
  await expect(panel.getByLabel('Name')).toHaveValue('a');
  await expect(panel.getByLabel('Name')).toBeFocused();
  await panel.getByLabel('Output').selectOption('Show output only');
  await panel.getByLabel('Warnings').selectOption('Hide');
  await panel.getByLabel('Figure width').fill('4');
  const head = '```{r a, fig.cap="x, y", echo=FALSE, warning=FALSE, fig.width=4}';
  await expect(page.locator('#chunk-head')).toHaveText(head);
  await expect(script).toHaveValue(text);
  await panel.getByLabel('Name').fill('b');
  await expect(panel.getByRole('alert')).toHaveText('Another chunk has this name.');
  await expect(apply).toBeDisabled();
  await panel.getByLabel('Name').fill('a');
  await apply.click();
  await expect(panel).toBeHidden();
  await expect(script).toBeFocused();
  const changed = text.replace(/^```\{r.*$/m, head);
  await expect(script).toHaveValue(changed);
  await page.keyboard.press('Control+z');
  await expect(script).toHaveValue(text);
  await page.keyboard.press('Control+y');
  // Escape drops the choices. A click outside keeps them, as in RStudio.
  await gears.first().click();
  await expect(panel.getByLabel('Warnings')).toHaveValue('FALSE');
  await panel.getByLabel('Warnings').selectOption('Document default');
  await page.keyboard.press('Escape');
  await expect(script).toHaveValue(changed);
  await gears.first().click();
  await panel.getByLabel('Warnings').selectOption('Document default');
  await page.locator('#gutter').click({position: {x: 4, y: 200}, force: true});
  await expect(script).toHaveValue(changed.replace(', warning=FALSE', ''));
  // An invalid size does not cost the other choices.
  await gears.first().click();
  await panel.getByLabel('Messages').selectOption('Hide');
  await panel.getByLabel('Figure width').fill('abc');
  await page.locator('#gutter').click({position: {x: 4, y: 200}, force: true});
  await expect(script).toHaveValue(/fig\.width=4, message=FALSE\}/);
  await expect(page.locator('#state')).toContainText('Not saved: Give the figure size');
  // Quarto gets new options as lines. They move the chunk whose gear is clicked next.
  await open('a.qmd');
  await gears.first().click();
  await panel.getByLabel('Data frames').selectOption('Plain table');
  // The open panel covers this gear, but the keyboard reaches it.
  await gears.last().press('Enter');
  await expect(panel.getByLabel('Name')).toHaveValue('b');
  await expect(script).toHaveValue(/\n#\| paged-print: false\n1\n/);
  await panel.getByLabel('Output').selectOption("Show nothing (don't run code)");
  await panel.getByLabel('Name').press('Enter');
  await expect(script).toHaveValue(/```\{python b\}\n#\| eval: false\n#\| include: false\n2\n/);
  // The report toolbar drops its texts before it needs a scrollbar.
  const header = page.locator('#source-header');
  for (const width of [1500, 1200, 1100, 1024, 960, 900, 860]) {
    await page.setViewportSize({width, height: 640});
    expect(await header.evaluate(e => e.scrollWidth - e.clientWidth), `${width}`).toBe(0);
  }
});

test('LaTeX has sections and no chunks', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: '\\section{Æ}\n<<a>>=\n1\n@\n', crlf: false, kind: 'latex', version: 1});
  await expect(page.locator('#outline-toggle')).toBeVisible();
  await expect(page.locator('#section-next')).toBeVisible();
  for (const id of ['insert-chunk', 'preview-auto', 'execute']) await expect(page.locator('#' + id)).toBeHidden();
  const status = {
    type: 'preview',
    name: 'a.tex',
    version: 1,
    auto: false,
    reuse: false,
    running: false,
    saved: true,
    data: false,
    stale: true
  };
  await post(status);
  const compile = page.getByRole('button', {name: 'Compile PDF'});
  await expect(compile).toBeVisible();
  await expect(page.locator('#report-view')).toBeHidden();
  await page.locator('#script').press('Control+Shift+K');
  await expect.poll(() => page.evaluate(() => window.preview?.action)).toBe('pdf');
  const state = page.locator('#preview-state');
  await post({...status, running: true, data: true, format: 'pdf'});
  await expect(state).toHaveText('Writing PDF…');
  await expect(compile).toBeDisabled();
  // Viewer only holds the status here, so a new plot still comes forward.
  await post({type: 'plot', id: 7, png: 'data:image/png;base64,', page: 1, total: 1, shared: false});
  await expect(page.locator('#plots')).toBeVisible();
  await post({...status, error: 'Line 2 · Render failed\n! Undefined control sequence.'});
  await page.getByRole('tab', {name: 'Viewer'}).click();
  await expect(state).toHaveText('Compile failed');
  await page.getByRole('button', {name: 'Go to line'}).click();
  await expect(page.locator('#script')).toBeFocused();
  await post({...status, stale: false, file: {name: 'a.pdf', version: 1}});
  await expect(state).toHaveText('PDF written');
  await expect(page.getByRole('button', {name: 'a.pdf'})).toBeVisible();
  await expect(page.locator('#paper-scroll')).toBeHidden();
  await expect(page.locator('#chunk-actions button')).toHaveCount(0);
});

test('Explorer shortcut preserves the output selection and Console draft', async ({page}) => {
  const tabs = page.getByRole('tablist', {name: 'Output'}).getByRole('tab');
  await expect(tabs).toHaveText(['Plots', 'Packages', 'Help', 'Viewer']);
  await tabs.last().click();
  await page.keyboard.press('ArrowRight');
  await expect(tabs.first()).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  const input = page.locator('#input');
  await input.fill('sum(x,');
  await input.press('Control+Alt+5');
  expect(await page.evaluate(() => window.nativeView)).toBeUndefined();
  const keys = (enabled: boolean) =>
    page.evaluate(
      keys =>
        window.dispatchEvent(
          new MessageEvent('message', {data: {type: 'preferences', keys, sharing: false, nativePipe: true}})
        ),
      enabled
    );
  await keys(false);
  await input.press('Control+5');
  expect(await page.evaluate(() => window.nativeView)).toBeUndefined();
  await keys(true);
  await input.press('Control+5');
  expect(await page.evaluate(() => window.nativeView)).toBe('explorer');
  await expect(tabs.last()).toHaveAttribute('aria-selected', 'true');
  await expect(input).toHaveValue('sum(x,');
});

test('JSON settings apply atomically and clearing overrides restores defaults without losing a draft', async ({
  page
}) => {
  const notify = (bindings: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), {type: 'shortcuts', bindings});
  const bindings = [
    ['insertAssignmentOperator', 'F8|F9'],
    ['activateConsole', '']
  ];
  const input = page.locator('#input');
  await input.fill('ø');
  await notify([...bindings, ['sourceActiveDocument', 'F7']]);
  expect(await page.evaluate(() => window.shortcuts.error)).toContain('not yet mapped');
  await notify([...bindings, ['unknown', 'F10']]);
  expect(await page.evaluate(() => window.shortcuts.error)).toContain('Unknown RStudio command');
  await input.press('F8');
  await expect(input).toHaveValue('ø');
  await notify(bindings);
  await input.press('Alt+-');
  await expect(input).toHaveValue('ø');
  await input.press('F9');
  await expect(input).toHaveValue('ø <- ');
  await notify([['activateSource', 'Ctrl+2']]);
  expect(await page.evaluate(() => window.shortcuts.error)).toContain('conflicts');
  await input.pressSequentially('x');
  await input.press('F8');
  await expect(input).toHaveValue('ø <- x <- ');
  await notify([]);
  await input.pressSequentially('y');
  await input.press('Alt+-');
  await expect(input).toHaveValue('ø <- x <- y <- ');
  await expect(input).toBeFocused();
});

test('Plot shortcuts use enabled toolbar actions and the selected plot identity', async ({page}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const script = page.locator('#script');
  await script.press('ControlOrMeta+Shift+PageUp');
  expect(await page.evaluate(() => window.plot)).toBeUndefined();
  await notify({type: 'plot', id: 41, page: 2, total: 2, shared: false, png: new Uint8Array([0])});
  await script.press('ControlOrMeta+Shift+PageUp');
  expect(await page.evaluate(() => window.plot)).toEqual({type: 'plot', action: 'prev', id: 41, session: 'fixture'});
  await expect(script).toBeFocused();
  await notify({type: 'plot', id: 42, page: 1, total: 2, shared: false, png: new Uint8Array([0])});
  await notify({
    type: 'shortcuts',
    bindings: [
      ['nextPlot', 'F8'],
      ['zoomPlot', 'F9']
    ]
  });
  await script.press('ControlOrMeta+Shift+PageDown');
  expect(await page.evaluate(() => window.plot.id)).toBe(41);
  await script.press('F8');
  expect(await page.evaluate(() => window.plot)).toEqual({type: 'plot', action: 'next', id: 42, session: 'fixture'});
  await notify({type: 'refresh'});
  const expand = page.getByRole('button', {name: 'Maximize table'});
  await expand.click();
  await expect(page.locator('#output')).toBeHidden();
  await page.keyboard.press('F9');
  await expect(page.locator('#expand-data')).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('#plots')).toBeVisible();
  expect(await page.evaluate(() => window.plot)).toEqual({type: 'plot', action: 'zoom', id: 42, session: 'fixture'});
});

test('An undrawn page of a run keeps its position and actions until R draws it', async ({page}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const status = page.locator('#plot-status');
  const image = page.locator('#image');
  await notify({type: 'plot', id: 50, page: 1, total: 3, shared: false});
  await expect(status).toHaveText('Drawing plot…');
  await expect(page.locator('#page')).toHaveText('1 / 3');
  await expect(image).not.toHaveAttribute('src');
  await expect(page.locator('#empty')).toBeHidden();
  await expect(page.locator('#prev')).toBeDisabled();
  for (const button of ['#next', '#zoom', '#export', '#clear-plot']) await expect(page.locator(button)).toBeEnabled();
  await page.locator('#zoom').click();
  expect(await page.evaluate(() => window.plot)).toEqual({type: 'plot', action: 'zoom', id: 50, session: 'fixture'});
  await notify({type: 'plot', id: 51, page: 1, total: 3, shared: false, png: new Uint8Array([0])});
  await expect(status).toHaveText('');
  await expect(image).toHaveAttribute('src', /./);
  await notify({type: 'plot', page: 0, total: 0, shared: false});
  await expect(status).toHaveText('');
  await expect(page.locator('#page')).toHaveText('');
  await expect(page.locator('#zoom')).toBeDisabled();
  await expect(page.locator('#empty')).toBeVisible();
});

test('Plots reports its device-pixel size and exports at an exact size like RStudio', async ({page, context}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const size = (view: string) => () => page.evaluate(view => window.plotSize?.[view], view);
  // The preview keeps the file's layout in inches (scale = shown fraction × dpi / 96) but draws
  // no more pixels than its box shows.
  const previewOf = (width: number, height: number, dpi: number) =>
    expect
      .poll(async () => {
        const s = await size('preview')();
        const fit = s.width / width;
        return (
          !s.closed &&
          Math.abs(s.height / height - fit) < 2 / height &&
          Math.abs(s.scale - (fit * dpi) / 96) < 0.01 &&
          fit <= 1
        );
      })
      .toBe(true);
  await notify({type: 'plot', id: 7, page: 1, total: 2, shared: false, png: new Uint8Array([0])});
  const canvas = await page
    .locator('#plot-canvas')
    .evaluate(node => ({width: node.clientWidth, height: node.clientHeight}));
  const ratio = await page.evaluate(() => devicePixelRatio);
  await expect.poll(size('pane')).toMatchObject({
    view: 'pane',
    scale: ratio,
    closed: false,
    width: Math.round(canvas.width * ratio),
    height: Math.round(canvas.height * ratio)
  });
  await page.getByRole('button', {name: 'Save plot as image'}).click();
  const dialog = page.getByRole('dialog', {name: 'Save Plot as Image'});
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('Plot 1 of 2');
  await expect(page.locator('#export-file')).toBeFocused();
  await expect(page.locator('#export-file')).toHaveValue('Rplot.png');
  expect(await page.evaluate(() => window.exportFolder)).toEqual({type: 'exportFolder', browse: false});
  await notify({type: 'exportFolder', label: 'motor-trends/figures'});
  await expect(page.locator('#export-folder')).toHaveValue('motor-trends/figures');
  // It opens at the pane's size, as RStudio does.
  await expect(page.locator('#export-width')).toHaveValue(String(canvas.width));
  await previewOf(canvas.width, canvas.height, 96);
  await expect(page.getByRole('button', {name: 'Pane'})).toHaveAttribute('aria-pressed', 'true');
  await notify({type: 'plot', view: 'preview', id: 7, png: new Uint8Array([1]), stale: false});
  await expect(page.locator('#plot-preview')).toHaveAttribute('src', /^blob:/);
  const shown = await page.locator('#plot-preview').getAttribute('src');
  await notify({type: 'plot', view: 'preview', id: 7, keep: true, stale: true});
  await expect(page.locator('#plot-preview')).toHaveClass(/stale/);
  await expect(page.locator('#plot-preview'), 'keep reuses the shown image').toHaveAttribute('src', shown!);
  await expect(page.locator('#image'), 'the pane keeps its own image').toHaveAttribute('src', /^blob:/);
  // The lock keeps the proportions. Unlocked, each side is typed on its own.
  await page.locator('#export-width').fill('1200');
  const linked = Math.round((1200 * canvas.height) / canvas.width);
  await expect(page.locator('#export-height')).toHaveValue(String(linked));
  await page.getByRole('button', {name: 'Keep aspect ratio'}).click();
  await page.locator('#export-height').fill('800');
  await expect(page.locator('#export-width')).toHaveValue('1200');
  await expect(page.locator('#export-size')).toHaveText('1200 × 800 px');
  await previewOf(1200, 800, 96);
  // A huge size only changes the layout R draws. The preview raster stays the size of its box.
  await page.locator('#export-width').fill('40000');
  await previewOf(40000, 800, 96);
  await page.getByRole('button', {name: 'Slide 3:2'}).click();
  await expect(page.getByRole('button', {name: 'Slide 3:2'})).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#export-dpi')).toHaveValue('150');
  await expect(page.locator('#export-inches')).toHaveText('dpi · 8 × 5.33 in');
  await previewOf(1200, 800, 150);
  // In inches the typed size is physical: a Danish decimal comma, then a new dpi keeps the inches.
  await page.getByRole('button', {name: 'Keep aspect ratio'}).click();
  await expect(page.getByRole('button', {name: 'Keep aspect ratio'})).toHaveAttribute('aria-pressed', 'true');
  await page.locator('#export-unit').selectOption('in');
  await expect(page.locator('#export-width')).toHaveValue('8');
  await page.locator('#export-width').fill('6,5');
  await expect(page.locator('#export-size')).toHaveText('975 × 650 px');
  await page.locator('#export-dpi').fill('300');
  await expect(page.locator('#export-size')).toHaveText('1950 × 1300 px');
  await expect(page.locator('#export-width')).toHaveValue('6.5');
  await page.locator('#export-width').fill('0');
  await expect(page.locator('#export-width')).toHaveAttribute('aria-invalid', 'true');
  await expect(page.locator('#export-status')).toHaveText('Enter a positive size.');
  await page.getByRole('button', {name: 'Report 6×4 in'}).click();
  await expect(page.locator('#export-width')).not.toHaveAttribute('aria-invalid', 'true');
  await expect(page.locator('#export-width')).toHaveValue('6');
  // 100 % draws every pixel of the file.
  await page.getByRole('button', {name: '100 %'}).click();
  await expect.poll(size('preview')).toMatchObject({width: 1800, height: 1200, scale: 300 / 96});
  await page.getByRole('button', {name: /^Fit/}).click();
  await page.getByRole('radio', {name: 'SVG'}).check();
  await expect(page.locator('#export-file')).toHaveValue('Rplot.svg');
  await page.getByRole('button', {name: 'Save', exact: true}).click();
  expect(await page.evaluate(() => window.plot)).toEqual({
    type: 'plot',
    action: 'export',
    id: 7,
    session: 'fixture',
    format: 'svg',
    width: 1800,
    height: 1200,
    dpi: 300,
    name: 'Rplot.svg',
    open: true
  });
  await expect(page.locator('#export-status')).toHaveText('Saving…');
  await expect(page.getByRole('button', {name: 'Save', exact: true})).toHaveAttribute('aria-disabled', 'true');
  await expect(page.getByRole('button', {name: 'Save', exact: true})).toBeFocused();
  // A refusal keeps the dialog and its settings.
  await notify({type: 'exported', error: 'Plot changed. Nothing was exported.'});
  await expect(page.locator('#export-status')).toHaveText('Plot changed. Nothing was exported.');
  await expect(dialog).toBeVisible();
  await expect(page.getByRole('button', {name: 'Save', exact: true})).toHaveAttribute('aria-disabled', 'false');
  // Copy holds the clipboard write open until the host sends R's image.
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await page.getByRole('button', {name: 'Copy to clipboard'}).click();
  expect(await page.evaluate(() => window.copyPlot)).toEqual({
    type: 'copyPlot',
    id: 7,
    session: 'fixture',
    width: 1800,
    height: 1200,
    scale: 300 / 96
  });
  const png = await page.evaluate(async () => {
    const canvas = Object.assign(document.createElement('canvas'), {width: 2, height: 2});
    const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'));
    return [...new Uint8Array(await blob!.arrayBuffer())];
  });
  await notify({type: 'clipboard', png: new Uint8Array(png)});
  await expect(page.locator('#export-status')).toHaveText('Copied to the clipboard');
  await expect(page.getByRole('button', {name: 'Copy to clipboard'})).toBeFocused();
  await notify({type: 'exported'});
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('button', {name: 'Save plot as image'})).toBeFocused();
  await expect.poll(size('preview')).toMatchObject({view: 'preview', closed: true});
  // The next opening keeps the settings. Escape closes it, and so does losing the last plot.
  await page.getByRole('button', {name: 'Save plot as image'}).click();
  await expect(page.locator('#export-width')).toHaveValue('6');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await page.getByRole('button', {name: 'Save plot as image'}).click();
  await notify({type: 'plot', page: 0, total: 0, shared: false});
  await expect(dialog).toBeHidden();
});

test('Mapped Help navigation and a custom focus switch keep the Console draft', async ({page}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const input = page.locator('#input');
  await input.fill('sum(x,');
  await notify({type: 'shortcuts', bindings: [['switchFocusSourceConsole', 'F8']]});
  await input.press('F8');
  const script = page.locator('#script');
  await expect(script).toBeFocused();
  await script.press('F8');
  await expect(input).toBeFocused();
  await input.press('Control+Alt+F1');
  await expect(page.locator('#topic')).toBeFocused();
  await notify({type: 'help', topic: 'mean'});
  await notify({type: 'help', topic: 'sum'});
  await page.keyboard.press('Alt+Shift+F2');
  expect(await page.evaluate(() => window.help.topic)).toBe('mean');
  await notify({type: 'help', topic: 'mean'});
  await page.keyboard.press('Alt+Shift+F3');
  expect(await page.evaluate(() => window.help.topic)).toBe('sum');
  await expect(input).toHaveValue('sum(x,');
});

test('RStudio operator keys type spaced assignment, pipe and ggplot + in Console and Source', async ({page}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const input = page.locator('#input');
  await input.fill('x');
  await input.press('Alt+-');
  await input.pressSequentially('1:3 ');
  await input.press('ControlOrMeta+Shift+M');
  await expect(input).toHaveValue('x <- 1:3 |> ');
  await notify({type: 'preferences', keys: true, sharing: false, nativePipe: false});
  await input.press('ControlOrMeta+Shift+M');
  await expect(input).toHaveValue('x <- 1:3 |> %>% ');
  // AltGr arrives as Ctrl+Alt on Windows. The pipe takes Cmd on macOS and Ctrl elsewhere.
  await input.press('Control+Alt+-');
  await input.press(process.platform === 'darwin' ? 'Control+Shift+M' : 'Meta+Shift+M');
  await expect(input).toHaveValue('x <- 1:3 |> %>% ');
  await notify({type: 'preferences', keys: false, sharing: false, nativePipe: true});
  await input.press('Alt+-');
  await input.press('ControlOrMeta+Shift+M');
  await expect(input).toHaveValue('x <- 1:3 |> %>% ');
  await notify({type: 'preferences', keys: true, sharing: false, nativePipe: true});
  const script = page.locator('#script');
  await script.fill('p <- ggplot(df, aes(x, y))');
  await script.press('End');
  await script.press('ControlOrMeta+Shift+M');
  await expect(script).toHaveValue('p <- ggplot(df, aes(x, y)) + ');
  await expect.poll(() => page.evaluate(() => window.edit?.text)).toBe(' + ');
  await script.fill('ø');
  await script.press('ControlOrMeta+A');
  await script.press('Alt+-');
  await expect(script).toHaveValue(' <- ');
  await expect(script).toBeFocused();
  await page.evaluate(() => (window.holdEdit = true));
  const prefix = '# 🧪\nø <- ggplot(df)';
  for (const direction of ['forward', 'backward'] as const) {
    await script.fill(prefix + ' |> print()');
    await script.evaluate(
      (el: HTMLTextAreaElement, {start, direction}) => el.setSelectionRange(start, el.value.length, direction),
      {start: prefix.length, direction}
    );
    await script.press('ControlOrMeta+Shift+M');
    await expect(script).toHaveValue(prefix + ' + ');
  }
});

test('Comment/Uncomment Lines toggles Source lines and selects them like RStudio', async ({page}) => {
  const script = page.locator('#script');
  const selection = () =>
    script.evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.selectionEnd, e.selectionDirection]);
  await script.fill('ø <- 1\n  f()\nz');
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(1, 11, 'backward'));
  await script.press('ControlOrMeta+Shift+C');
  await expect(script).toHaveValue('# ø <- 1\n#   f()\nz');
  expect(await selection()).toEqual([0, 16, 'forward']);
  await expect.poll(() => page.evaluate(() => window.edit?.text)).toContain('# ø <- 1\n#');
  await script.press('ControlOrMeta+Shift+C');
  await expect(script).toHaveValue('ø <- 1\n  f()\nz');
  expect(await selection()).toEqual([0, 12, 'forward']);
  // A selection ending at a line start leaves that line alone.
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(0, 7));
  await script.press('ControlOrMeta+Shift+C');
  await expect(script).toHaveValue('# ø <- 1\n  f()\nz');
  expect(await selection()).toEqual([0, 9, 'forward']);
  // One line keeps its selection and direction, shifted by the marker.
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(12, 13, 'backward'));
  await script.press('ControlOrMeta+Shift+C');
  await expect(script).toHaveValue('# ø <- 1\n  # f()\nz');
  expect(await selection()).toEqual([14, 15, 'backward']);
  // Console swallows the key so VS Code does not open an external terminal.
  const input = page.locator('#input');
  await input.fill('x');
  await input.press('ControlOrMeta+Shift+C');
  await expect(input).toHaveValue('x');
  await expect(script).toHaveValue('# ø <- 1\n  # f()\nz');
});

test('only plain Console Escape targets the current Shiny launch and preserves the draft', async ({page}) => {
  const input = page.locator('#input');
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  await input.fill('sum(1,');
  await input.press('Escape');
  await notify({type: 'shiny', id: 42});
  await page.locator('#script').press('Escape');
  await input.press('Shift+Escape');
  await notify({type: 'preferences', keys: false, sharing: false, nativePipe: true});
  await input.press('Escape');
  expect(await page.evaluate(() => window.stopshiny)).toBeUndefined();
  await notify({type: 'preferences', keys: true, sharing: false, nativePipe: true});
  await input.press('Escape');
  expect(await page.evaluate(() => window.stopshiny)).toEqual({type: 'stopshiny', session: 'fixture', id: 42});
  await expect(input).toHaveValue('sum(1,');
  await expect(input).toBeFocused();
});

test('a refused Console continuation keeps the editable draft and its original prompt', async ({page}) => {
  const input = page.locator('#input');
  const state = (phase: string, continuation?: number) =>
    page.evaluate(data => window.postMessage(data, location.origin), {
      type: 'state',
      phase,
      continuation,
      session: 'fixture',
      label: 'R'
    });
  await page.evaluate(() => window.postMessage({type: 'shiny', id: 23}, location.origin));
  await input.fill('sum(');
  await input.press('Enter');
  await input.press('Escape');
  await state('checking');
  await input.press('Escape');
  await state('continuation', 7);
  await expect(input).toHaveValue('sum(\n');
  await input.fill('sum(1,');
  await input.press('Enter');
  await state('checking');
  await expect(page.locator('#state')).toHaveText('Checking input…');
  await state('continuation', 7);
  await page.evaluate(() => window.postMessage({type: 'rejected', session: 'fixture'}, location.origin));
  await expect(input).toHaveValue('sum(1,');
  await input.press('Escape');
  await expect.poll(() => page.evaluate(() => window.execute?.cancel)).toBe(true);
  expect(await page.evaluate(() => window.stopshiny)).toBeUndefined();
  expect(await page.evaluate(() => window.execute.continuation)).toBe(7);
  await state('cancelling');
  await state('ready');
  await expect(input).toHaveValue('');
});

test('Environment follows the selected paused frame and restores the global inventory', async ({page}) => {
  const post = (data: object) => page.evaluate(data => window.postMessage(data, location.origin), data);
  await post({type: 'document', text: 'x <- 40\ng(x)', version: 9, crlf: false});
  const state = (phase: string, request?: object) =>
    post({
      type: 'state',
      phase,
      session: 'fixture',
      label: 'R',
      execution: phase === 'waiting' ? 7 : undefined,
      request
    });
  const frames = [
    {name: 'g', line: 2},
    {name: 'f <b>', line: null}
  ];
  const pause = (prompt: number, frame: number, value: string) =>
    state('waiting', {
      prompt,
      kind: 'debug',
      question: 'Browse[1]>',
      segment: prompt === 1 ? 'At g(x)' : undefined,
      scope: {
        sourceVersion: 9,
        frames,
        frame,
        objects: [
          {name: 'x', kind: 'double', sample: value},
          {name: 'cfg', kind: 'list', length: 2}
        ]
      }
    });
  const objects = page.locator('#objects');
  const picker = page.locator('#debug-frame');
  const global = [
    {name: 'x', kind: 'double', length: 1, sample: '99'},
    {name: 'cfg', kind: 'list', length: 2, preview: 'alpha, beta'}
  ];
  await post({type: 'snapshot', count: 2, objects: global});
  await expect(objects).toContainText('99');
  await expect(objects).toContainText('cfgList of 2');
  await expect(objects).not.toContainText('alpha');
  await pause(1, 1, '41');
  await expect(page.locator('#warning')).toContainText('different environment');
  await expect(objects).toContainText('41');
  await expect(objects.locator('button')).toHaveCount(0);
  await expect(picker.locator('option')).toHaveText(['#1 g · call line 2 (v9)', '#2 f <b>']);
  await expect(page.locator('#frame-status')).toHaveText('Call stack');
  await page.locator('#answer').fill('x + 1');
  await picker.selectOption('2');
  expect(await page.evaluate(() => window.respond)).toMatchObject({
    execution: 7,
    prompt: 1,
    frame: 2,
    interrupt: false
  });
  await state('switching');
  await expect(picker).toBeDisabled();
  await expect(objects).toContainText('41');
  await pause(2, 2, '40');
  await expect(page.locator('#debug-frame')).toBeFocused();
  await expect(page.locator('#debug-output')).toHaveText('At g(x)');
  await expect(objects).toContainText('40');
  await expect(page.locator('#answer')).toBeDisabled();
  await expect(page.locator('#debug-next')).toBeHidden();
  await expect(page.locator('#interrupt')).toBeEnabled();
  await page.evaluate(() => (window.holdEdit = true));
  await page.locator('#script').fill('# changed\nx <- 40\ng(x)');
  await expect(page.locator('#frame-status')).toHaveText('Source changed');
  await post({type: 'ack', version: 10});
  await pause(3, 1, '41');
  await expect(page.locator('#frame-status')).toHaveText('Source changed');
  await expect(picker.locator('option').first()).toHaveText('#1 g · call line 2 (v9)');
  await expect(page.locator('#answer')).toHaveValue('x + 1');
  await state('ready');
  await expect(picker).toBeHidden();
  await expect(objects).toContainText('99');
  await expect(page.getByRole('button', {name: 'Inspect cfg'})).toBeVisible();
});

test('Console keeps callback answers separate from commands and the next prompt', async ({page}) => {
  const state = (phase: string, execution?: number, request?: object, interruptPrompt?: number) =>
    page.evaluate(data => window.postMessage(data, location.origin), {
      type: 'state',
      phase,
      session: 'fixture',
      label: 'R',
      execution,
      interruptPrompt,
      request
    });
  const draft = page.locator('#input');
  const answer = page.locator('#answer');
  const interrupt = page.locator('#interrupt');
  await draft.fill('sum(x,');
  await state('waiting');
  await expect(answer).toBeHidden();
  await expect(interrupt).toBeHidden();
  await expect(page.locator('#state')).toContainText('another tab');
  const first = {prompt: 1, kind: 'input', question: '<b>Navn?</b>'};
  await state('waiting', 42, first);
  await expect(answer).toHaveAttribute('type', 'password');
  await expect(page.locator('#question')).toHaveText(first.question);
  await expect(draft).toBeHidden();
  expect(
    await answer.evaluate(element => {
      const clipboardData = new DataTransfer();
      clipboardData.setData('text/plain', '1\r\n+2');
      return element.dispatchEvent(new ClipboardEvent('paste', {cancelable: true, clipboardData}));
    })
  ).toBe(false);
  await expect(page.locator('#state')).toContainText('Paste refused');
  await expect(answer).toHaveValue('');
  await answer.fill('Åse');
  await answer.press('Enter');
  expect(await page.evaluate(() => window.respond)).toEqual({
    type: 'respond',
    session: 'fixture',
    execution: 42,
    prompt: 1,
    answer: 'Åse',
    interrupt: false
  });
  await expect(answer).toBeDisabled();
  await expect(answer).toHaveValue('');
  await state('responding');
  await state('waiting', 42, first);
  await expect(answer).toBeFocused();
  await page.locator('#send-answer').click();
  expect(await page.evaluate(() => window.respond.answer)).toBe('');
  await state('waiting', 42, {prompt: 2, kind: 'debug', question: 'Browse[1]>', segment: '<b>værdi</b> 41'});
  await expect(page.locator('#debug-output')).toHaveText('<b>værdi</b> 41');
  await expect(answer).toHaveAttribute('type', 'text');
  await answer.fill('værdi');
  await page.locator('#debug-next').click();
  await expect(answer).toHaveValue('værdi');
  await state('responding');
  await state('waiting', 42, {prompt: 3, kind: 'input', question: 'Private'});
  await expect(answer).toHaveValue('');
  await state('waiting', 42, {prompt: 4, kind: 'debug', question: 'Browse[1]>', segment: '42'});
  await expect(answer).toHaveValue('værdi');
  await answer.clear();
  await page.locator('#debug-next').click();
  expect(await page.evaluate(() => window.respond)).toMatchObject({execution: 42, prompt: 4, answer: 'n'});
  await state('waiting', 42, {prompt: 2, kind: 'code', question: 'Browse[1]>'});
  await expect(page.locator('#debug-actions')).toBeHidden();
  await expect(page.locator('#debug-output')).toBeEmpty();
  await expect(answer).toHaveAttribute('type', 'password');
  await expect(page.locator('#warning')).toContainText('code');
  await answer.fill('c');
  await answer.press('Escape');
  expect(await page.evaluate(() => window.respond)).toEqual({
    type: 'respond',
    session: 'fixture',
    execution: 42,
    prompt: 2,
    answer: undefined,
    interrupt: true
  });
  await state('interrupting');
  await expect(page.locator('#state')).toContainText('waiting for R');
  await expect(page.locator('#question')).toBeEmpty();
  await state('detached', 42, undefined, 3);
  await expect(page.locator('#state')).toContainText('Original tab unavailable');
  await expect(answer).toBeHidden();
  await expect(draft).toHaveValue('sum(x,');
  await interrupt.click();
  expect(await page.evaluate(() => window.respond)).toMatchObject({execution: 42, prompt: 3, interrupt: true});
  await state('ready');
  await expect(draft).toBeFocused();
  await expect(draft).toHaveValue('sum(x,');
  await draft.fill('x <- 10');
  await state('waiting', 42, {...first, prompt: 3});
  await answer.focus();
  await page.keyboard.down('Enter');
  await state('ready');
  await expect(draft).toBeFocused();
  await page.keyboard.down('Enter');
  await page.keyboard.up('Enter');
  await expect(draft).toHaveValue('x <- 10');
  expect(await page.evaluate(() => window.execute?.code)).toBeUndefined();
  await state('busy', 43);
  // The state arrives as a message, so wait until it shows before pressing Escape.
  await expect(interrupt).toBeVisible();
  await draft.press('Escape');
  expect(await page.evaluate(() => window.respond)).toMatchObject({execution: 43, interrupt: true, prompt: undefined});
});

test('Terminal stays in the Console pane and rejects output from the previous shell', async ({page}) => {
  const draft = page.locator('#input');
  await draft.fill('sum(x,');
  await draft.press('Shift+Alt+m');
  const screen = page.locator('#terminal-screen');
  await expect(screen.locator('textarea')).toBeFocused();
  const first = await page.evaluate(() => window.shell.id);
  const post = (data: object) =>
    page.evaluate(data => window.postMessage({type: 'terminal', ...data}, location.origin), data);
  await page.addStyleTag({content: ':root { --vscode-terminal-ansiRed: #c62d2a; }'});
  await page.evaluate(() => document.body.classList.add('retheme'));
  await post({id: first, bytes: 'shell \u001b[31mready\u001b[0m'});
  await expect(screen.getByText('ready', {exact: true})).toHaveCSS('color', 'rgb(198, 45, 42)');
  await expect(screen).toContainText('shell ready');
  await page.getByRole('tab', {name: 'R Console', exact: true}).click();
  await expect(draft).toHaveValue('sum(x,');
  await page.getByRole('tab', {name: 'Terminal'}).click();
  await expect(screen).toContainText('shell ready');
  // The shell keeps its keys, but pane keys leave it instead of reaching VS Code.
  const shell = screen.locator('textarea');
  await expect(shell).toBeFocused();
  await shell.press('Control+l');
  expect(await page.evaluate(() => window.shell)).toMatchObject({action: 'write', data: '\u000c'});
  await expect(shell).toBeFocused();
  await shell.press('Control+2');
  await expect(draft).toBeFocused();
  await draft.press('Shift+Alt+m');
  await expect(shell).toBeFocused();
  await post({id: first, reason: 'Terminal closed.'});
  await page.getByRole('button', {name: 'New terminal'}).click();
  await expect.poll(() => page.evaluate(() => window.shell.id)).not.toBe(first);
  await post({id: first, bytes: 'late'});
  await post({id: await page.evaluate(() => window.shell.id), bytes: 'new shell'});
  await expect(screen).toContainText('new shell');
  await expect(screen).not.toContainText('late');
});

test('Source transfers native edits without rereading the textarea and resyncs undo', async ({page}) => {
  const script = page.locator('#script');
  await script.fill('# ø🌊\nmean(x)');
  await script.evaluate(el => {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
    window.fullReads = 0;
    Object.defineProperty(el, 'value', {
      ...descriptor,
      get() {
        window.fullReads++;
        return descriptor!.get!.call(this);
      }
    });
  });
  await script.press('End');
  await script.press('Backspace');
  await script.press(']');
  await expect(page.locator('.wave')).toHaveText(']');
  await expect.poll(() => page.evaluate(() => window.edit.text)).toBe(']');
  expect(await page.evaluate(() => window.fullReads)).toBe(0);
  await script.press('ControlOrMeta+z');
  await expect(page.locator('.wave')).toHaveCount(0);
  await expect(script).toHaveValue('# ø🌊\nmean(x');
  await page.evaluate(() => {
    window.fullReads = 0;
  });
  await script.press('ControlOrMeta+Shift+C');
  await expect.poll(() => page.evaluate(() => window.edit)).toMatchObject({from: 6, to: 6, text: '# '});
  await script.press('ControlOrMeta+Shift+C');
  await expect.poll(() => page.evaluate(() => window.edit)).toMatchObject({from: 6, to: 8, text: ''});
  expect(await page.evaluate(() => window.fullReads)).toBe(0);
  await script.press('ControlOrMeta+z');
  await expect(script).toHaveValue('# ø🌊\n# mean(x');
});

test('Source drains a queued save only after the right host acknowledgement', async ({page}) => {
  const script = page.locator('#script');
  await page.evaluate(() => {
    window.holdEdit = true;
  });
  await script.fill('x');
  await script.press('y');
  await script.press('Backspace');
  await script.press('ControlOrMeta+s');
  const ack = (step: number) =>
    page.evaluate(step => {
      window.dispatchEvent(new MessageEvent('message', {data: {type: 'ack', version: window.edit.version + step}}));
      return window.savedVersion;
    }, step);
  expect(await ack(2)).toBeUndefined();
  expect(await ack(1)).toBe(0);
  await expect(script).toHaveValue('x');
});

test('A report has RStudio sections, chunk insertion and a run of the chunks above', async ({page}) => {
  const script = page.locator('#script');
  const send = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text =
    '---\ntitle: "Æ"\n---\n# En\n**fed** og *k*\n```{r}\na <- 1\n```\n```{r, eval=FALSE}\nno\n```\n## To\n```{r}\nb <- 2\n```\n```{r}\nc\n```\n';
  await send({type: 'document', text, crlf: false, kind: 'markdown', version: 3});
  await expect(script).toHaveValue(text);
  // The colored text must cover the typed text exactly.
  expect(await page.locator('#paint').evaluate(p => p.textContent)).toBe(text);
  await expect(page.locator('#paint .mark')).toHaveText(['title', '# En\n', '**fed**', '## To\n']);
  await page.locator('#outline-toggle').click();
  await expect(page.locator('#outline button')).toHaveText(['En', 'To']);
  await page.locator('#outline').getByText('To').click();
  const at = () => script.evaluate((s: HTMLTextAreaElement) => s.selectionStart);
  expect(await at()).toBe(text.indexOf('## To'));
  await script.press('Control+PageUp');
  expect(await at()).toBe(text.indexOf('```{r, eval'));
  await page.locator('#section-next').click();
  await page.locator('#section-next').click();
  expect(await at()).toBe(text.indexOf('```{r}\nb'));
  // Each chunk keeps its own submission. The next waits until R has finished and is ready.
  const code = () => page.evaluate(() => window.execute?.code);
  const command = (id: number, status: string) => ({
    type: 'command',
    id,
    origin: 'user',
    text: 'x',
    started: '12:00',
    status
  });
  const state = (phase: string) => send({type: 'state', phase, session: 'fixture', label: 'R'});
  const run = async (id: number) => {
    await send({...command(id, 'running'), submitted: true, fromSource: true});
    await state('busy');
  };
  await page.getByRole('button', {name: 'Run chunks above line 16'}).click();
  await expect.poll(code).toBe('a <- 1\n');
  await run(1);
  await state('ready');
  expect(await code()).toBe('a <- 1\n');
  await state('busy');
  await send({type: 'finished', id: 1, status: 'completed'});
  expect(await code()).toBe('a <- 1\n');
  await state('ready');
  await expect.poll(code).toBe('b <- 2\n');
  await run(2);
  await send({type: 'finished', id: 2, status: 'completed'});
  await state('ready');
  await expect(page.locator('#desk')).toHaveAttribute('data-phase', 'ready');
  expect(await code()).toBe('b <- 2\n');
  // An error ends the run.
  await page.getByRole('button', {name: 'Run chunks above line 16'}).click();
  await expect.poll(code).toBe('a <- 1\n');
  await run(3);
  await send({type: 'finished', id: 3, status: 'error'});
  await state('ready');
  await expect(page.locator('#desk')).toHaveAttribute('data-phase', 'ready');
  expect(await code()).toBe('a <- 1\n');
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  // Like RStudio, a chunk chosen while R runs waits. A second click takes it out again.
  const queued = () => page.evaluate(() => window.queued?.lines);
  await page.getByRole('button', {name: 'Run chunk at line 6'}).click();
  await expect.poll(code).toBe('a <- 1\n');
  await run(4);
  await page.getByRole('button', {name: 'Run chunk at line 16'}).click();
  await page.getByRole('button', {name: 'Run chunk at line 13'}).click();
  expect(await queued()).toEqual([16, 13]);
  await page.getByRole('button', {name: 'Remove chunk at line 16 from the queue'}).click();
  expect(await queued()).toEqual([13]);
  // The chunk runs as it reads when its turn comes, also when an edit has moved it.
  const moved = text.replace('---\n# En', '---\n\n# En');
  await send({type: 'document', text: moved, crlf: false, kind: 'markdown', version: 4});
  const longer = moved.replace('b <- 2', 'b <- 3');
  await send({type: 'document', text: longer, crlf: false, kind: 'markdown', version: 5});
  await expect.poll(queued).toEqual([14]);
  expect(await code()).toBe('a <- 1\n');
  await send({type: 'finished', id: 4, status: 'completed'});
  await state('ready');
  await expect.poll(code).toBe('b <- 3\n');
  expect(await queued()).toEqual([]);
  await run(5);
  await page.getByRole('button', {name: 'Run chunk at line 17'}).click();
  // The chunk goes away before its turn, so nothing runs in its place.
  const shorter = longer.slice(0, longer.lastIndexOf('```{r}'));
  await send({type: 'document', text: shorter, crlf: false, kind: 'markdown', version: 6});
  await expect.poll(queued).toEqual([]);
  await send({type: 'finished', id: 5, status: 'completed'});
  await state('ready');
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  expect(await code()).toBe('b <- 3\n');
  // Two chunks change places in one edit. Neither may run in the other's place, and the one
  // left still runs. The notice is there when it ends.
  const three = '```{r en}\na\n```\n```{r to}\nb\n```\n```{r}\nlast\n```\n';
  const swapped = '```{r to}\nb\n```\n```{r en}\na\n```\n```{r}\nlast\n```\n';
  const chunk = (line: number) => page.getByRole('button', {name: `Run chunk at line ${line}`, exact: true}).click();
  await send({type: 'document', text: three, crlf: false, kind: 'markdown', version: 7});
  await expect(script).toHaveValue(three);
  await chunk(7);
  await expect.poll(code).toBe('last\n');
  await run(6);
  for (const line of [1, 4, 7]) await chunk(line);
  await send({type: 'document', text: swapped, crlf: false, kind: 'markdown', version: 8});
  await expect.poll(queued).toEqual([7]);
  await page.evaluate(() => (window.execute = undefined));
  await send({type: 'finished', id: 6, status: 'completed'});
  await state('ready');
  await expect.poll(code).toBe('last\n');
  await run(7);
  // Stop ends the queue, also when the code catches the interrupt and completes.
  await chunk(1);
  await state('interrupting');
  await expect.poll(queued).toEqual([]);
  await send({type: 'finished', id: 7, status: 'completed'});
  await state('ready');
  await expect(page.locator('#state')).toHaveText('3 waiting chunks did not run');
  expect(await code()).toBe('last\n');
  // A chunk chosen while R reads an unfinished Console expression must not wait forever.
  await page.locator('#input').fill('x <- (');
  await page.locator('#input').press('Enter');
  await expect.poll(code).toBe('x <- (');
  await chunk(4);
  await expect.poll(queued).toEqual([4]);
  await send({type: 'state', phase: 'continuation', session: 'fixture', label: 'R', continuation: 9});
  await expect.poll(queued).toEqual([]);
  await expect(page.getByRole('button', {name: 'Run chunk at line 4', exact: true})).toBeDisabled();
  await state('ready');
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  await chunk(4);
  await expect.poll(code).toBe('a\n');
  // A refused run drops those behind it.
  await chunk(7);
  await send({type: 'rejected', session: 'fixture'});
  await expect.poll(queued).toEqual([]);
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  // One edit removes the waiting chunk and changes the next. Both start alike, so the edit
  // begins inside the first. The next must not run in its place.
  const pair = '```{r}\na\n```\n```{r}\nb\n```\n';
  await send({type: 'document', text: pair, crlf: false, kind: 'markdown', version: 9});
  await expect(script).toHaveValue(pair);
  await chunk(4);
  await expect.poll(code).toBe('b\n');
  await run(8);
  await chunk(1);
  await expect.poll(queued).toEqual([1]);
  await send({type: 'document', text: '```{r}\nb2\n```\n', crlf: false, kind: 'markdown', version: 10});
  await expect.poll(queued).toEqual([]);
  await send({type: 'finished', id: 8, status: 'completed'});
  await state('ready');
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  expect(await code()).toBe('b\n');
  // A waiting chunk that is empty when its turn comes is counted too.
  await chunk(1);
  await expect.poll(code).toBe('b2\n');
  await run(9);
  await chunk(1);
  await send({type: 'document', text: '```{r}\n```\n', crlf: false, kind: 'markdown', version: 11});
  await expect(script).toHaveValue('```{r}\n```\n');
  await send({type: 'finished', id: 9, status: 'completed'});
  await state('ready');
  await expect(page.locator('#state')).toHaveText('1 waiting chunk did not run');
  expect(await code()).toBe('b2\n');
  await send({type: 'document', text, crlf: false, kind: 'markdown', version: 12});
  await expect(script).toHaveValue(text);
  await script.focus();
  await script.evaluate((s: HTMLTextAreaElement, i) => s.setSelectionRange(i, i), text.length);
  await script.press('Control+Alt+i');
  await expect(script).toHaveValue(text + '```{r}\n\n```');
  expect(await at()).toBe(text.length + 7);
  // The lines arrive as one edit, so one undo in VS Code removes the chunk.
  await expect
    .poll(() => page.evaluate(() => window.edit))
    .toMatchObject({from: text.length, to: text.length, text: '```{r}\n\n```'});
  const again = await page.evaluate(() => {
    const {version} = window.edit;
    window.edit = undefined;
    window.dispatchEvent(new MessageEvent('message', {data: {type: 'ack', version: version + 1}}));
    return window.edit;
  });
  expect(again).toBeUndefined();
  await script.press('Control+z');
  await expect(script).toHaveValue(text);
});

test('Source suggests live values and navigates and renames local calls in one undo', async ({page}) => {
  const script = page.locator('#script');
  const hints = page.locator('#hints');
  await page.evaluate(() =>
    window.postMessage({type: 'snapshot', count: 1, objects: [{name: 'vægt', kind: 'double'}]}, location.origin)
  );
  await script.fill('væg');
  await expect(hints).toContainText('vægt');
  await expect.poll(() => page.evaluate(() => window.feedback.environment)).toBe(true);
  await page.evaluate(() => window.postMessage({type: 'snapshot', count: 2}, location.origin));
  await expect(hints).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.feedback.environment)).toBe(false);
  await page.evaluate(() => window.postMessage({type: 'snapshot', count: 1}, location.origin));
  await expect.poll(() => page.evaluate(() => window.feedback.environment)).toBe(true);
  // The caret is announced asynchronously and closes an open suggestion.
  for (const [key, caret] of [
    ['ArrowLeft', 2],
    ['ArrowRight', 3]
  ] as const) {
    await script.press(key);
    await expect.poll(() => page.evaluate(() => window.feedback.caret)).toBe(caret);
  }
  await script.press('ArrowDown');
  await script.press('Tab');
  await expect(script).toHaveValue('vægt');
  await script.fill('f <- function(x) x\nf(');
  await script.press('ArrowDown');
  await hints.getByText('Find calls').click();
  await expect(script).not.toHaveAttribute('aria-activedescendant');
  await script.press('ArrowDown');
  await expect(script).toHaveValue('f <- function(x) x\nf(');
  const code = "#' 💰\n#' @param x Pris før moms\npris <- function(x) x * 1.25\n'pris(0)'\npris(10)\npris(20)";
  await script.fill(code);
  await script.press('ArrowLeft');
  await expect(hints).toContainText('Pris før moms');
  await hints.getByText('Definition · 3').click();
  expect(await script.evaluate((s: HTMLTextAreaElement) => s.selectionStart)).toBe(code.indexOf('pris <-'));
  await script.press('Control+End');
  await script.press('ArrowLeft');
  await hints.getByText('Find calls').click();
  await expect(hints).toContainText('2 direct calls');
  const name = page.getByLabel('New function name');
  await name.fill('x');
  await page.locator('#rename-calls').click();
  await expect(hints).toContainText('already in this script');
  await name.fill('beløb');
  await page.locator('#rename-calls').click();
  await expect(script).toHaveValue(code.replaceAll(/^pris/gm, 'beløb'));
  await script.press('Control+z');
  await expect(script).toHaveValue(code);
});

test('Source checks and fixes calls locally, even before the host acknowledges an edit', async ({page}) => {
  const script = page.locator('#script');
  const hints = page.locator('#hints');
  const wave = page.locator('#paint .wave');
  const prefix = '# før 🌊\n';
  await script.fill(prefix + 'data("iris"]');
  await expect(wave).toHaveText(']');
  await expect.poll(() => page.evaluate(() => window.feedback.errors?.[0]?.[0])).toBe(prefix.length + 11);
  await hints.getByText('Replace ] with )').click();
  await expect(script).toHaveValue(prefix + 'data("iris")');
  await expect(script).toBeFocused();
  await expect(wave).toHaveCount(0);
  await script.fill('sum(1 værdi');
  await expect(wave).toHaveText('værdi');
  await expect(hints).toContainText('Missing separator');
  await expect.poll(() => page.evaluate(() => window.feedback.errors[0]?.[3])).toBe(5);
  expect(await page.evaluate(() => window.feedback.fix == null)).toBe(true);
  await script.fill('sum(1 22]');
  await expect(wave).toHaveCount(2);
  await expect.poll(() => page.evaluate(() => window.feedback.fix)).toBe(8);
  await script.press('ArrowLeft');
  await script.press('ArrowLeft');
  await expect(hints).toContainText('Missing separator');
  await expect.poll(() => page.evaluate(() => window.feedback.fix == null)).toBe(true);
  await script.fill('sum(1, værdi)');
  await expect(wave).toHaveCount(0);
  await script.fill('data("iris", pac');
  await expect(hints.locator('mark')).toHaveText('package = NULL');
  await expect(hints.locator('.example')).toContainText('data(');
  await hints.locator('summary').click();
  await expect(hints.locator('.signature')).toContainText('overwrite = TRUE');
  await expect(script).toBeFocused();
  await script.press('ArrowDown');
  await script.press('Tab');
  await expect(script).toHaveValue('data("iris", package = ');
  await script.press('Escape');
  await expect(hints).toBeHidden();
  await script.fill('data("iris", pakcage = "datasets")');
  await expect(page.locator('.suspect')).toHaveText('pakcage');
  const rect = await page.locator('.suspect').boundingBox();
  await page.mouse.move(rect!.x + 2, rect!.y + 3);
  const choice = await hints.getByText('Did you mean package?').boundingBox();
  await page.mouse.move(choice!.x + 2, choice!.y + 2, {steps: 12});
  await hints.getByText('Did you mean package?').click();
  await expect(script).toHaveValue('data("iris", package = "datasets")');
  await expect(hints.locator('mark')).toHaveText('package = NULL');
  await expect(hints).toContainText('utils::data');
  await script.fill('maen(');
  await hints.getByText('Did you mean mean?').click();
  await expect(script).toHaveValue('mean(');
  await expect(wave).toHaveCount(0);
  await script.fill('x + '.repeat(400) + 'data(');
  await script.press('End');
  await expect.poll(() => page.locator('#source-sheet').evaluate(el => el.scrollLeft)).toBeGreaterThan(38);
  await expect(hints).toContainText('utils::data');
  await expect
    .poll(() =>
      page.locator('#paint').evaluate(paint => {
        const gutter = document.getElementById('gutter')!.getBoundingClientRect();
        paint.style.pointerEvents = 'auto';
        const hit = document.elementFromPoint(gutter.right - 5, gutter.top + 10);
        paint.style.removeProperty('pointer-events');
        return paint.contains(hit);
      })
    )
    .toBe(false);
  await page.evaluate(() =>
    window.addEventListener(
      'message',
      e => {
        if (e.data.type === 'ack') e.stopImmediatePropagation();
      },
      true
    )
  );
  await script.evaluate((el: HTMLTextAreaElement) => {
    el.value = '# large\n'.repeat(5000) + 'sum(';
    el.dispatchEvent(new InputEvent('input'));
  });
  await script.press('Control+End');
  await script.press(']');
  await expect(wave).toHaveText(']');
  await script.press('Backspace');
  await expect(wave).toHaveCount(0);
  await expect(hints).toContainText('base::sum');
});

test('Source uses the current package hint and never revives a dismissed card', async ({page}) => {
  const script = page.locator('#script');
  const hints = page.locator('#hints');
  const reply = (data: object) =>
    page.evaluate(reference => window.postMessage({...window.reference, reference}, location.origin), data);
  await script.fill('jsonlite::fro');
  await expect(hints).toContainText('Reading jsonlite');
  await expect.poll(() => page.evaluate(() => window.reference?.package)).toBe('jsonlite');
  await reply({version: '1.8.9', exports: ['fromJSON', 'fromJSONExtra', 'toJSON']});
  await expect(hints.locator('.choices button')).toHaveCount(2);
  await script.press('ArrowDown');
  await script.press('Enter');
  await expect(script).toHaveValue('jsonlite::fromJSON(');
  await expect.poll(() => page.evaluate(() => window.reference.topic)).toBe('fromJSON');
  await script.press('Escape');
  await reply({
    version: '1.8.9',
    title: 'Read JSON',
    usage: 'fromJSON(txt, flatten = FALSE)',
    docs: [['flatten', 'Flatten nested data frames.']]
  });
  await script.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
  await expect(hints).toBeHidden();
  await script.pressSequentially('x, fl');
  await expect(hints).toContainText('Flatten nested data frames.');
  await expect(hints).toContainText('jsonlite 1.8.9');
  await script.press('ArrowDown');
  await script.press('Tab');
  await expect(script).toHaveValue('jsonlite::fromJSON(x, flatten = ');
  await script.fill('other::');
  await expect.poll(() => page.evaluate(() => window.reference.package)).toBe('other');
  await page.evaluate(() => {
    window.postMessage({...window.reference, error: 'Library unavailable'}, location.origin);
    window.reference = undefined;
  });
  await hints.getByText('Retry').click();
  await expect.poll(() => page.evaluate(() => window.reference?.package)).toBe('other');
  await reply({version: '1', exports: Array.from({length: 50}, (_, i) => 'foo' + i)});
  await hints.getByText(/More suggestions/).click();
  await expect(hints.getByText('Previous suggestions')).toBeVisible();
  await script.press('ArrowUp');
  await script.press('Tab');
  await expect(script).toHaveValue('other::foo9(');
});

test('History distinguishes process CPU from elapsed time for the same Source run', async ({page}) => {
  const post = (data: object) => page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const command = {
    type: 'command',
    id: 1,
    origin: 'agent',
    fromSource: true,
    text: 'plot(42)',
    started: '2026-12-18T10:12:34Z',
    status: 'running'
  };
  await page.locator('#tab-history').click();
  await post(command);
  const row = page.locator('#commands button');
  await expect(row).toContainText('Agent · Source');
  await expect(row).toContainText('running');
  await post({type: 'finished', id: 1, status: 'completed', durationMs: 231, cpuMs: 0, plotPages: 1});
  await expect(row).toContainText('completed · 231 ms elapsed · 0 ms CPU · 1 plot');
  await post({...command, id: 2, status: 'error', durationMs: 12, plotPages: 2});
  await expect(row.first()).toContainText('error · 12 ms elapsed · 2 plots');
  await expect(row.first()).not.toContainText('CPU');
  await post({
    type: 'history',
    commands: Array.from({length: 105}, (_, id) => ({...command, id, text: String(id), status: 'completed'}))
  });
  await post({...command, id: 105});
  await expect(row).toHaveCount(100);
  await expect(row.last().locator('code')).toHaveText('6');
});

test('Source publishes only the UTF-16 range used by Run Selection', async ({page}) => {
  const prefix = '# før 🌊\n';
  const code = 'x <- "Æø🧪"\nprint(x)';
  const text = (prefix + code + '\nstop()').replaceAll('\n', '\r\n');
  await page.evaluate(
    text => window.postMessage({type: 'document', text, crlf: true, version: 9}, location.origin),
    text
  );
  const script = page.locator('#script');
  await expect(script).toHaveValue(text.replaceAll('\r\n', '\n'));
  await script.focus();
  const start = prefix.length,
    end = start + code.length;
  await script.evaluate((el: HTMLTextAreaElement, [start, end]) => el.setSelectionRange(start!, end!), [start, end]);
  await expect.poll(() => page.evaluate(() => window.selection)).toEqual({type: 'selection', version: 9, start, end});
  await page.locator('#conflict').evaluate((el: HTMLElement) => (el.hidden = false));
  await script.press('Control+Enter');
  await expect(page.locator('#state')).toHaveText('Resolve the Source conflict first.');
  expect(await page.evaluate(() => window.execute?.code)).toBeUndefined();
  await page.locator('#conflict').evaluate((el: HTMLElement) => (el.hidden = true));
  await script.press('Control+Enter');
  await expect.poll(() => page.evaluate(() => window.execute)).toMatchObject({code, version: 9, sourceLine: 2});
  await expect(script).toBeFocused();
  await script.press('ArrowLeft');
  await expect
    .poll(() => page.evaluate(() => window.selection))
    .toEqual({type: 'selection', version: 9, start, end: start});
});

test('Packages keeps the last list during a failed read and recovers in the same session', async ({page}) => {
  const packages = page.getByRole('tab', {name: 'Packages'});
  const status = page.locator('#package-status');
  const reply = (result: object) =>
    page.evaluate(
      result => window.postMessage({type: 'packages', session: 'fixture', ...result}, location.origin),
      result
    );
  await packages.click();
  await expect(status).toHaveText('Loading packages…');
  await reply({packages: [{name: 'stats', version: '4.4.2'}]});
  const library = page.locator('#library');
  await expect(library).toContainText('stats');
  await page.getByRole('tab', {name: 'Plots'}).click();
  await packages.click();
  await reply({session: 'old', packages: []});
  await expect(status).toHaveText('Loading packages…');
  await reply({error: 'R is busy'});
  await expect(status).toContainText('Showing previous packages. R is busy');
  await expect(library).toContainText('stats');
  await page.getByRole('button', {name: 'Retry'}).click();
  await expect(status).toHaveText('Loading packages…');
  await reply({packages: [{name: 'utils', version: '4.4.2'}]});
  await expect(status).toBeHidden();
  await expect(library).toContainText('utils');
  await expect(library).not.toContainText('stats');
});

test('Inspect keeps focus by name and shows a bounded preview without executing R', async ({page}) => {
  const send = (data: object) => page.evaluate(data => window.postMessage(data, location.origin), data);
  await send({type: 'command', id: 3, origin: 'user', text: 'df <- mtcars', started: '12:00', status: 'completed'});
  const df = {name: 'df', kind: 'data.frame', preview: 'mpg, cyl', rows: 32, cols: 2};
  await send({
    type: 'snapshot',
    count: 2,
    objects: [df, {name: 'x', kind: 'integer', length: 4, sample: '1 2 3 4'}]
  });
  // RStudio's one-line form: type, length and values, and str() rows for a data frame.
  await expect(page.locator('#objects')).toContainText('int [1:4]1 2 3 4');
  await expect(page.locator('#objects')).toContainText('32 obs. of 2 variables');
  await expect(page.getByRole('button', {name: 'Inspect x'})).toHaveCount(0);
  // Copilot may read a vector through the same detail operation, but the row stays a one-line value.
  await send({type: 'detail', name: 'x', detail: {total: 4, fields: [{name: '[1]', kind: 'integer', preview: '1'}]}});
  await expect(page.locator('#objects .members')).toHaveCount(0);
  const arrow = page.getByRole('button', {name: 'Inspect df'});
  await arrow.click();
  expect(await page.evaluate(() => window.detail)).toEqual({
    type: 'detail',
    name: 'df',
    command: 3,
    session: 'fixture'
  });
  await send({type: 'detail', name: 'df'});
  await expect(page.getByText('Loading preview…')).toBeVisible();
  await send({
    type: 'detail',
    name: 'df',
    detail: {total: 2, fields: [{name: 'mpg', kind: 'double', preview: '21 22.8 …'}]}
  });
  await expect(page.locator('#objects .member')).toHaveText('$ mpgnum21 22.8 …');
  await expect(page.locator('#objects .member small')).toHaveAttribute('title', 'double');
  await send({type: 'snapshot', count: 2, objects: [{...df, name: 'aa'}, df]});
  await expect(arrow).toBeFocused();
  expect(await page.evaluate(() => window.execute?.code)).toBeUndefined();
});

test('The Console bar shows the working directory and sets it through a visible setwd', async ({page}) => {
  const send = (data: object) => page.evaluate(data => window.postMessage(data, location.origin), data);
  const button = page.locator('#wd');
  await send({type: 'state', phase: 'ready', session: 'fixture', label: 'R 4.4.2  ·  PID 42'});
  await expect(button).toBeHidden();
  const wd = 'C:/Users/Ana/Documents/motor trends æøå';
  await send({type: 'directory', wd, home: 'C:/Users/Ana/Documents'});
  await expect(page.locator('#wd-label')).toHaveText('~/motor trends æøå');
  await expect(button).toHaveAttribute('title', `Working directory · ${wd}`);
  await expect(button).toHaveAccessibleName('Working directory ~/motor trends æøå');
  await button.click();
  const menu = page.getByRole('menu', {name: 'Set Working Directory'});
  await expect(menu).toBeVisible();
  await expect(menu.locator('#wd-path')).toHaveText(wd);
  await expect(button).toHaveAttribute('aria-expanded', 'true');
  const item = (name: string) => page.getByRole('menuitem', {name});
  await expect(item('To Project Directory')).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(item('Choose Directory…')).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(item('To Project Directory')).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await expect(button).toBeFocused();
  // Tab leaves the menu like a click elsewhere.
  await button.click();
  await page.keyboard.press('Tab');
  await expect(menu).toBeHidden();
  // RStudio's Set Working Directory shortcut opens the folder dialog. R waits only for a chosen folder.
  await page.locator('#input').press('Control+Shift+H');
  expect(await page.evaluate(() => window.setDirectory)).toEqual({
    type: 'setDirectory',
    session: 'fixture',
    target: 'choose'
  });
  await expect(page.locator('#state')).not.toHaveText('Waiting for R…');
  await button.click();
  await item('To Source File Location').click();
  await expect(menu).toBeHidden();
  expect(await page.evaluate(() => window.setDirectory)).toEqual({
    type: 'setDirectory',
    session: 'fixture',
    target: 'source'
  });
  await expect(page.locator('#state')).toHaveText('Waiting for R…');
  // A busy R keeps its folder and says so on the bar.
  await page.evaluate(() => delete window.setDirectory);
  await send({type: 'state', phase: 'busy', session: 'fixture', label: 'R 4.4.2  ·  PID 42'});
  await button.click();
  await item('Choose Directory…').click();
  await expect(page.locator('#state')).toHaveText('Working directory unchanged · R is busy');
  expect(await page.evaluate(() => window.setDirectory)).toBeUndefined();
  await send({
    type: 'state',
    phase: 'waiting',
    session: 'fixture',
    label: 'R 4.4.2  ·  PID 42',
    execution: 7,
    request: {
      prompt: 1,
      kind: 'debug',
      question: 'Browse[1]>',
      scope: {frames: [{name: 'g', line: 2}], frame: 1, objects: []}
    }
  });
  await button.click();
  await item('To Project Directory').click();
  await expect(page.locator('#state')).toHaveText('Working directory unchanged · R is paused in the debugger');
  expect(await page.evaluate(() => window.setDirectory)).toBeUndefined();
  // A folder R can no longer read stays on the bar, marked as such.
  await send({type: 'directory', wd, home: 'C:/Users/Ana/Documents', stale: true});
  await expect(button).toHaveClass(/stale/);
  await expect(button).toHaveAttribute('title', /R cannot read this folder/);
  // A long path truncates inside the bar without moving its other controls.
  const erase = await page.locator('#erase').boundingBox();
  await send({type: 'directory', wd: '/srv/' + 'a long project folder/'.repeat(30), home: '/home/ana'});
  expect((await page.locator('#erase').boundingBox())!.x).toBeCloseTo(erase!.x, 0);
  // A new session shows no folder until R reports its own.
  await send({type: 'directory'});
  await expect(button).toBeHidden();
});

test('Clear Environment confirms the exact count for the selected session and follows changes', async ({page}) => {
  const send = (data: object) => page.evaluate(data => window.postMessage(data, location.origin), data);
  const clear = page.getByRole('button', {name: 'Clear Environment'});
  await expect(clear).toBeDisabled();
  await send({type: 'state', phase: 'ready', session: 'fixture', label: 'R 4.4.2  ·  PID 42'});
  await send({type: 'command', id: 7, origin: 'user', text: 'x <- 1', started: '12:00', status: 'completed'});
  const objects = [
    {name: '.seed', kind: 'integer', length: 1, sample: '1'},
    {name: 'x', kind: 'double', length: 1, sample: '1'},
    {name: 'y', kind: 'double', length: 1, sample: '2'}
  ];
  await send({type: 'snapshot', count: 3, objects});
  await clear.click();
  const dialog = page.getByRole('dialog', {name: 'Clear Global Environment?'});
  await expect(dialog).toContainText('Removes 2 objects from the selected R session (R 4.4.2 · PID 42).');
  await expect(page.getByRole('button', {name: 'Cancel'})).toBeFocused();
  // A change while the confirmation is open updates the count instead of removing a stale set.
  await send({type: 'snapshot', count: 4, objects: [...objects, {name: 'z', kind: 'double', length: 1, sample: '3'}]});
  await page.getByLabel('Include hidden objects (1)').check();
  await page.getByRole('button', {name: 'Remove 4 objects'}).click();
  expect(await page.evaluate(() => window.clearEnvironment)).toEqual({
    type: 'clearEnvironment',
    session: 'fixture',
    command: 7,
    count: 4,
    hidden: true
  });
  await expect(dialog).toBeHidden();
  await expect(clear).toBeFocused();
  // A click elsewhere or Escape closes it without sending, and a busy session cannot be cleared.
  await page.evaluate(() => delete window.clearEnvironment);
  await clear.click();
  await page.locator('#objects').click({position: {x: 8, y: 8}});
  await expect(dialog).toBeHidden();
  await clear.click();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await send({type: 'state', phase: 'busy', session: 'fixture', label: 'R 4.4.2  ·  PID 42'});
  await expect(clear).toBeDisabled();
  expect(await page.evaluate(() => window.clearEnvironment)).toBeUndefined();
  // Once R reports an empty Environment, keyboard focus moves from the disabled button to the list.
  await send({type: 'state', phase: 'ready', session: 'fixture', label: 'R 4.4.2  ·  PID 42'});
  await clear.focus();
  await send({type: 'snapshot', count: 0, objects: []});
  await expect(clear).toBeDisabled();
  await expect(page.locator('#objects')).toBeFocused();
  // A count above the listed objects cannot be confirmed, so Clear waits for the complete list.
  await send({type: 'snapshot', count: 5, objects});
  await expect(clear).toBeDisabled();
  await expect(clear).toHaveAttribute('title', 'Clear Environment · R has not listed its current objects');
  await send({type: 'snapshot', count: 3, objects});
  await expect(clear).toBeEnabled();
  // A reply that changes only the count disables Clear until R lists the objects again.
  await send({type: 'snapshot', count: 4});
  await expect(clear).toBeDisabled();
  await expect(page.locator('#count')).toHaveText('3 / 4');
  // So does a lower count, for example after an interrupted rm().
  await send({type: 'snapshot', count: 3, objects});
  await expect(clear).toBeEnabled();
  await send({type: 'snapshot', count: 2});
  await expect(clear).toBeDisabled();
  await expect(page.locator('#count')).toHaveText('2');
});

test('Restart R and the R version dropdown confirm the session, count and listed R', async ({page}) => {
  const send = (data: object) => page.evaluate(data => window.postMessage(data, location.origin), data);
  const label = 'R 4.4.2  ·  PID 42';
  await send({type: 'state', phase: 'ready', session: 'fixture', label});
  await send({
    type: 'snapshot',
    count: 2,
    objects: [
      {name: 'x', kind: 'double', length: 1, sample: '1'},
      {name: 'y', kind: 'double', length: 1, sample: '2'}
    ]
  });
  // The dropdown carries the version and status dot. The status text stays empty when ready.
  const version = page.locator('#r-version');
  await expect(version).toHaveAccessibleName('R 4.4.2');
  await expect(page.locator('#state')).toHaveText('');
  await version.click();
  expect(await page.evaluate(() => window.versions)).toEqual({type: 'versions'});
  const menu = page.getByRole('menu', {name: 'R version'});
  await expect(menu).toContainText('Finding R installations…');
  const old = 'C:/Program Files/R/R-4.4.2/bin/x64/Rterm.exe';
  const next = 'C:/Users/Ana/AppData/Local/Programs/R/R-4.6.2/bin/x64/Rterm.exe';
  await send({
    type: 'versions',
    versions: [
      {version: '4.4.2', path: old, default: true, current: true},
      {version: '4.6.2', path: next, default: false, current: false}
    ]
  });
  await expect(menu).not.toContainText('Finding R installations…');
  const current = page.getByRole('menuitemradio', {name: /R 4\.4\.2/});
  await expect(current).toHaveAttribute('aria-checked', 'true');
  await expect(current).toContainText('Current');
  await expect(current).toBeFocused();
  await page.keyboard.press('ArrowDown');
  const other = page.getByRole('menuitemradio', {name: /R 4\.6\.2/});
  await expect(other).toBeFocused();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', {name: 'Switch to R 4.6.2?'});
  await expect(dialog).toContainText('(R 4.4.2 · PID 42)');
  await expect(dialog).toContainText('Removes 2 objects from Global Environment');
  await expect(page.getByRole('button', {name: 'Cancel'})).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(version).toBeFocused();
  expect(await page.evaluate(() => window.restartRequest)).toBeUndefined();
  // Choosing the running R only closes the menu.
  await version.click();
  await current.click();
  await expect(menu).toBeHidden();
  await version.click();
  await other.click();
  // Objects created while the dialog is open do not change the count it confirms. The host refuses it.
  await send({type: 'snapshot', count: 3});
  await page.getByRole('button', {name: 'Restart in R 4.6.2'}).click();
  expect(await page.evaluate(() => window.restartRequest)).toEqual({
    type: 'restart',
    session: 'fixture',
    count: 2,
    path: next
  });
  await expect(dialog).toBeHidden();
  // RStudio's shortcut opens the plain restart, which keeps the current R.
  await page.locator('#input').focus();
  await page.keyboard.press('Control+Shift+F10');
  const plain = page.getByRole('dialog', {name: 'Restart R?'});
  await expect(plain).toContainText('Running code, a Shiny app and a package build stop.');
  await page.getByRole('button', {name: 'Restart R', exact: true}).last().click();
  expect(await page.evaluate(() => window.restartRequest)).toEqual({type: 'restart', session: 'fixture', count: 3});
  // While restarting, Console lines, History and the draft stay, and Environment empties.
  await send({type: 'command', id: 3, origin: 'user', text: 'x <- 1', started: '12:00', status: 'completed'});
  await send({type: 'output', text: 'kept line'});
  await page.locator('#input').fill('draft()');
  await send({type: 'state', phase: 'restarting', session: '', label: ''});
  await expect(page.locator('#state')).toHaveText('Restarting R…');
  await expect(page.locator('#log')).toContainText('kept line');
  await expect(page.locator('#count')).toHaveText('0');
  await expect(version).toBeHidden();
  await expect(page.getByRole('button', {name: 'Restart R', exact: true})).toBeHidden();
  await send({type: 'state', phase: 'ready', session: 'next', label: 'R 4.6.2  ·  PID 43'});
  await expect(version).toHaveAccessibleName('R 4.6.2');
  await expect(page.locator('#input')).toHaveValue('draft()');
  // If the new R fails to start, R stays stopped and the Console keeps its lines, History and draft.
  await send({type: 'state', phase: 'off', session: '', label: '', keepConsole: true});
  await expect(page.locator('#log')).toContainText('kept line');
  await expect(page.locator('#input')).toHaveValue('draft()');
  await expect(version).toBeHidden();
  await send({type: 'state', phase: 'ready', session: 'next', label: 'R 4.6.2  ·  PID 43'});
  // A failed search is reported in the menu, and an empty list says so.
  await version.click();
  await send({type: 'versions', error: 'R4VS could not read the list of R installations.'});
  await expect(menu).toContainText('R4VS could not read the list of R installations.');
  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
});

test('A saved file shows in the Source pane like a script and keeps its last image on failure', async ({page}) => {
  const notify = (data: object) =>
    page.evaluate(data => window.dispatchEvent(new MessageEvent('message', {data})), data);
  const file = {type: 'file', name: 'Rplot.pdf', folder: 'motor-trends/figures', detail: 'PDF · 27.0 KB'};
  await notify({...file, loading: true});
  await expect(page.locator('#file-title')).toHaveText('Rplot.pdf');
  await expect(page.locator('#file-state')).toHaveText('Opening Rplot.pdf…');
  await expect(page.locator('#file-stage')).toHaveAttribute('aria-busy', 'true');
  // The file takes the Source pane only. Console and the other panes stay.
  await expect(page.locator('#editor')).toBeHidden();
  await expect(page.locator('#input')).toBeVisible();
  const scale = await page.evaluate(() => devicePixelRatio);
  expect(await page.evaluate(() => window.openFile)).toEqual({type: 'openFile', scale});
  const png = await page.evaluate(async () => {
    const canvas = Object.assign(document.createElement('canvas'), {width: 80, height: 40});
    const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve));
    return new Uint8Array(await blob!.arrayBuffer());
  });
  await page.evaluate(
    ({file, png}) =>
      window.dispatchEvent(
        new MessageEvent('message', {
          data: {...file, loading: false, image: new Uint8Array(png), mime: 'image/png', width: 40}
        })
      ),
    {file, png: [...png]}
  );
  const image = page.getByRole('img', {name: 'Rplot.pdf'});
  await expect(image).toBeVisible();
  // A file drawn at the pixel ratio keeps its CSS size.
  expect((await image.boundingBox())!.width).toBeCloseTo(40, 0);
  await expect(page.locator('#file-state')).toBeEmpty();
  await expect(page.locator('#file-stage')).toHaveAttribute('aria-busy', 'false');
  // A re-saved file loads again. A failed draw keeps the last image, dimmed, under the reason.
  await notify({...file, loading: true});
  await expect(image).toBeVisible();
  await notify({...file, loading: false, error: 'This is not a readable PDF file.'});
  await expect(page.locator('#file-state')).toHaveText('This is not a readable PDF file.');
  await expect(page.locator('#file-stage')).toHaveClass(/stale/);
  await expect(image).toBeVisible();
});

test('A small table fills the pane and a dismissed summary cannot reopen it', async ({page}) => {
  await page.setViewportSize({width: 500, height: 560});
  const table = {
    title: 'd',
    open: true,
    rows: 5,
    total: 5,
    cols: 1,
    row: 0,
    col: 0,
    automatic: true,
    names: ['1', '2', '3', '4', '5'],
    columns: [{name: 'd', kind: 'integer', shape: 'number', cells: ['1', '2', '3', '4', '5']}]
  };
  const reply = (table: object) =>
    page.evaluate(table => window.postMessage({type: 'table', table}, location.origin), table);
  await reply(table);
  const grid = page.locator('#grid');
  const cell = page.locator('#cells td').first();
  await expect(cell).toBeInViewport();
  expect((await cell.boundingBox())!.width).toBeGreaterThan((await grid.boundingBox())!.width * 0.75);
  await page.getByRole('button', {name: 'Filter d', exact: true}).click();
  await expect(cell).toBeInViewport();
  await page.getByRole('button', {name: 'Close column tools'}).click();
  await reply({...table, open: false, facet: {col: 0, missing: 0, distinct: 5, values: [], bins: []}});
  await expect.poll(() => page.evaluate(() => window.table.facet ?? null)).toBeNull();
  await expect(page.locator('#distribution')).toBeHidden();
  await reply({...table, open: false});
  await expect(grid).not.toHaveAttribute('aria-busy', 'true');
});

test('Grid reaches both distant edges and skips a delayed window after a second jump', async ({page}) => {
  const rows = 2147483647;
  const cols = 1000000;
  const reply = async (row: number, col: number, generation: number) => {
    const names = Array.from({length: 100}, (_, i) => String(row + i + 1));
    const columns = Array.from({length: 30}, (_, i) => ({
      name: 'v' + (col + i + 1),
      kind: 'integer',
      shape: 'number',
      cells: names.map(row => row + '/' + (col + i + 1))
    }));
    const table = {
      title: 'big',
      open: generation === 1,
      rows,
      total: rows,
      cols,
      row,
      col,
      automatic: true,
      names,
      columns
    };
    await page.evaluate(message => window.postMessage(message, location.origin), {type: 'table', table, generation});
  };
  const grid = page.locator('#grid');
  const displayed = () => page.evaluate(() => window.displayed?.generation);
  const request = () => page.evaluate(() => [window.table?.row, window.table?.col]);
  await reply(0, 0, 1);
  await expect.poll(displayed).toBe(1);
  const retained = grid.locator('tbody tr:nth-child(11) th');
  await expect(retained).toHaveText('11');
  const label = await retained.elementHandle();
  const stripe = (el: HTMLElement) => getComputedStyle(el.nextElementSibling!).backgroundColor;
  const before = await label!.evaluate(stripe);
  expect(await grid.locator('tbody tr:nth-child(10) th').evaluate(stripe)).not.toBe(before);
  // Only the vertical margin expires. Keep the overlapping rows and their stripes.
  await grid.evaluate(g => g.scrollTo(88, 8 * 22));
  await expect(page.locator('#range')).toHaveText(/^Rows 9–/);
  expect(await label!.evaluate((el: HTMLElement) => el.isConnected && el.innerText === '11')).toBe(true);
  expect(await label!.evaluate(stripe)).toBe(before);
  const cell = await grid.getByRole('cell', {name: '11/6', exact: true}).elementHandle();
  const sort = grid.getByRole('button', {name: 'Sort by v6', exact: true});
  await sort.focus();
  await grid.evaluate(g => g.scrollTo(5 * 88, 8 * 22));
  await expect(grid.getByRole('button', {name: 'Sort by v10', exact: true})).toBeInViewport();
  await expect(sort).toBeFocused();
  expect(await cell!.evaluate((el: HTMLElement) => el.isConnected && el.innerText === '11/6')).toBe(true);
  await expect(grid.getByRole('cell', {name: '11/10', exact: true})).toBeInViewport();
  await grid.evaluate(g => g.scrollTo(0, 8 * 22));
  await expect(grid.getByRole('cell', {name: '11/1', exact: true})).toBeInViewport();
  await grid.evaluate(g => g.scrollTo(0, 40 * 22));
  await expect(page.locator('#range')).toHaveText(/^Rows 41–/);
  await expect(grid.getByRole('cell', {name: '42/1', exact: true})).toBeInViewport();
  await grid.evaluate(g => g.scrollTo(0, 70 * 22));
  await expect(grid).toHaveAttribute('aria-busy', 'true');
  const [ahead] = await request();
  await grid.evaluate((g, row) => g.scrollTo(0, (row - 3) * 22), ahead);
  await expect(page.locator('#range')).toContainText('Rows ' + (ahead - 2) + '–');
  await reply(ahead, 0, 2);
  await expect.poll(request).toEqual([0, 0]);
  expect(await displayed()).toBe(1);
  await expect(grid.getByRole('rowheader', {name: String(ahead - 1), exact: true})).toBeInViewport();
  await reply(0, 0, 3);
  await expect.poll(displayed).toBe(3);
  await grid.evaluate(g => g.scrollTo(0, g.scrollHeight / 2));
  await expect(grid).toHaveAttribute('aria-busy', 'true');
  const [middle] = await request();
  expect(middle).toBeGreaterThan(1000000000);
  await grid.evaluate(g => g.scrollTo(g.scrollWidth, g.scrollHeight));
  await expect(page.locator('#range')).toHaveText(/–2147483647 of 2147483647$/);
  await reply(middle, 0, 4);
  await expect.poll(request).toEqual([rows - 100, cols - 30]);
  expect(await displayed()).toBe(3);
  await reply(rows - 100, cols - 30, 5);
  await expect.poll(displayed).toBe(5);
  await expect(grid).not.toHaveAttribute('aria-busy', 'true');
  await expect(grid.getByRole('button', {name: 'Sort by v1000000'})).toBeInViewport();
  const last = grid.locator('tbody tr:last-child td:last-child');
  await expect(last).toHaveText(rows + '/' + cols);
  await expect(last).toBeInViewport();
  await expect(page.locator('#later')).toBeDisabled();
  await grid.evaluate(g => g.scrollTo(0, 0));
  await expect.poll(request).toEqual([0, 0]);
  await reply(0, 0, 6);
  await expect.poll(displayed).toBe(6);
  await expect(grid.locator('tbody tr:first-child th')).toHaveText('1');
  await expect(grid.locator('tbody tr:first-child th')).toBeInViewport();

  // The R binding shrinks while a horizontal read is pending.
  await grid.evaluate(g => g.scrollTo(g.scrollWidth, 0));
  await expect.poll(request).toEqual([0, cols - 30]);
  const small = {title: 'big', open: false, rows: 1, total: 1, cols: 1, row: 0, automatic: true, names: ['1']};
  const post = (generation: number, col: number, columns: object[]) =>
    page.evaluate(message => window.postMessage(message, location.origin), {
      type: 'table',
      generation,
      table: {...small, col, columns}
    });
  await post(7, cols - 30, []);
  await expect.poll(request).toEqual([0, 0]);
  expect(await displayed()).toBe(6);
  await post(8, 0, [{name: 'new', kind: 'integer', shape: 'number', cells: ['42']}]);
  await expect.poll(displayed).toBe(8);
  await expect(grid.locator('td')).toHaveText('42');
  await expect(grid.getByRole('button', {name: 'Sort by new'})).toBeInViewport();
});

test('Grid can reach a final partial window even on a zoomed-out oversized display', async ({page}) => {
  await page.setViewportSize({width: 3500, height: 3000});
  const grid = page.locator('#grid');
  await grid.evaluate(g => (g.style.zoom = '0.9'));
  const show = (row: number, col: number) => {
    const names = Array.from({length: 100}, (_, i) => String(row + i + 1));
    const columns = Array.from({length: 30}, (_, i) => ({
      name: 'v' + (col + i + 1),
      kind: 'integer',
      shape: 'number',
      cells: names
    }));
    const table = {title: 'd', open: !row, rows: 101, total: 101, cols: 31, row, col, automatic: true, names, columns};
    return page.evaluate(table => window.postMessage({type: 'table', table}, location.origin), table);
  };
  await show(0, 0);
  await page.getByRole('button', {name: 'Maximize table'}).click();
  await grid.evaluate(g => g.scrollTo(g.scrollWidth, g.scrollHeight));
  await expect.poll(() => page.evaluate(() => [window.table?.row, window.table?.col])).toEqual([1, 1]);
  await show(1, 1);
  await expect(grid.getByRole('button', {name: 'Sort by v31'})).toBeInViewport();
  const last = grid.locator('tbody tr:last-child td:last-child');
  await expect(last).toHaveText('101');
  await expect(last).toBeInViewport();
});

test('Grid geometry follows the actual visible rows when expanding and restoring', async ({page}) => {
  const names = Array.from({length: 100}, (_, i) => String(i + 1));
  const table = {
    title: 'd',
    open: true,
    rows: 100,
    total: 100,
    cols: 2,
    row: 0,
    col: 0,
    automatic: true,
    names,
    columns: ['d', 'l'].map(name => ({name, kind: 'integer', shape: 'number', cells: names}))
  };
  await page.evaluate(table => window.postMessage({type: 'table', table}, location.origin), table);
  const range = page.locator('#range');
  await expect(range).toContainText('of 100');
  const before = await range.textContent();
  const visible = () =>
    page.locator('#grid').evaluate(grid => {
      const bottom = grid.getBoundingClientRect().top + grid.clientHeight;
      return [...grid.querySelectorAll('tbody tr')].filter(row => row.getBoundingClientRect().bottom <= bottom).length;
    });
  expect(await visible()).toBeGreaterThanOrEqual(12);
  await page.getByRole('button', {name: 'Maximize table'}).click();
  await expect(range).not.toHaveText(before!);
  await expect(range).toHaveText('Rows 1–' + (await visible()) + ' of 100');
  await page.keyboard.press('Escape');
  await expect(range).toHaveText(before!);
});

test('Source and Console follow the editor size independently of toolbars and tabs', async ({page}) => {
  await page.addStyleTag({content: ':root { --vscode-editor-font-size: 16px; --vscode-font-size: 12px; }'});
  for (const id of ['script', 'input']) await expect(page.locator('#' + id)).toHaveCSS('font-size', '16px');
  await expect(page.locator('.toolbar').first()).toHaveCSS('font-size', '12px');
  await expect(page.locator('.tabs button').first()).toHaveCSS('font-size', '11px');
  await page.evaluate(() => {
    const objects = [{name: 'x', kind: 'double', length: 1, sample: '99'}];
    window.postMessage({type: 'snapshot', count: 1, objects}, location.origin);
  });
  await expect(page.locator('#objects h3').first()).toHaveCSS('font-size', '11px');
  await expect(page.locator('#objects .values')).toHaveCSS('font-size', '16px');
});

for (const pane of ['inspect', 'output']) {
  test(`Visual check of ${pane}`, async ({page}) => {
    await expect(page.locator('#' + pane)).toHaveScreenshot(pane + '.png');
  });
}

test('Build runs, streams, stops and reports like RStudio without leaving the pane', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await page.locator('#tab-build').click();
  await expect(page.locator('#build-empty')).toBeVisible();
  await expect(page.locator('#build-test')).toBeDisabled();
  const loadAll = 'devtools::load_all("C:/pakker/æøå 🌊/addr")';
  await post({type: 'build', revision: 3, package: 'addr', loadAll, phase: 'idle', log: ''});
  await expect(page.locator('#build-empty')).toBeHidden();
  await expect(page.locator('#build-status')).toHaveText('Package addr');
  await page.locator('#build-test').click();
  await expect
    .poll(() => page.evaluate(() => window.build))
    .toEqual({type: 'build', action: 'test', session: 'fixture'});
  await post({
    type: 'build',
    revision: 4,
    package: 'addr',
    loadAll,
    phase: 'running',
    action: 'test',
    origin: 'agent',
    log: ''
  });
  await expect(page.locator('#build-status')).toHaveText('Copilot · Test running…');
  await expect(page.locator('#build-stop')).toBeVisible();
  for (const id of ['#build-test', '#build-check', '#build-document']) await expect(page.locator(id)).toBeDisabled();
  // A late chunk from an earlier build never reaches the new log.
  await post({type: 'buildOutput', revision: 3, text: 'stale\n'});
  await post({type: 'buildOutput', revision: 4, text: '==> devtools::test(stop_on_failure = TRUE)\n\næøå '});
  await post({type: 'buildOutput', revision: 4, text: '🌊 [ FAIL 1 | PASS 2 ]\n'});
  await expect(page.locator('#build-log')).toHaveText(
    '==> devtools::test(stop_on_failure = TRUE)\n\næøå 🌊 [ FAIL 1 | PASS 2 ]\n'
  );
  await page.locator('#build-stop').click();
  await expect.poll(() => page.evaluate(() => window.build.action)).toBe('stop');
  await post({
    type: 'build',
    revision: 5,
    package: 'addr',
    loadAll,
    phase: 'failed',
    action: 'test',
    origin: 'agent',
    exitCode: 1,
    durationMs: 2400
  });
  await expect(page.locator('#build-status')).toHaveText('Copilot · Test failed (exit 1) · 2.4 s');
  await expect(page.locator('#build-stop')).toBeHidden();
  await expect(page.locator('#build-log')).toContainText('FAIL 1');
  // Output that arrives after the build ended still joins its log.
  await post({type: 'buildOutput', revision: 5, text: 'Could not remove C:/tmp/r4vs-x\n'});
  await expect(page.locator('#build-log')).toContainText('FAIL 1 | PASS 2 ]\nCould not remove C:/tmp/r4vs-x');
  await expect(page.locator('#build-test')).toBeEnabled();
  // Load All runs the exact call in the R Console, so it enters History.
  await page.locator('#build-load').click();
  await expect.poll(() => page.evaluate(() => window.execute?.code)).toBe(loadAll);
  await expect(page.locator('#tab-build')).toHaveAttribute('aria-selected', 'true');
});

test('Build waits for unacknowledged Source edits like Save, so it builds what Source shows', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await page.evaluate(() => {
    window.holdEdit = true;
  });
  await page.locator('#script').fill('x');
  await page.locator('#script').press('y');
  await page.locator('#tab-build').click();
  await post({
    type: 'build',
    revision: 1,
    package: 'addr',
    loadAll: 'devtools::load_all("/p")',
    phase: 'idle',
    log: ''
  });
  await page.locator('#build-test').click();
  await expect(page.locator('#build-status')).toHaveText('Waiting for Source…');
  expect(await page.evaluate(() => window.build.type)).toBeUndefined();
  // The first acknowledgement releases the second edit, the next one the build.
  const ack = () =>
    page.evaluate(() =>
      window.dispatchEvent(new MessageEvent('message', {data: {type: 'ack', version: window.edit.version + 1}}))
    );
  await ack();
  expect(await page.evaluate(() => window.build.type)).toBeUndefined();
  await ack();
  await expect
    .poll(() => page.evaluate(() => window.build))
    .toEqual({type: 'build', action: 'test', session: 'fixture'});
  // A Source conflict cannot be built until the user resolves it.
  await page.evaluate(() => {
    window.build = undefined;
    document.getElementById('conflict')!.hidden = false;
  });
  await page.locator('#build-check').click();
  await expect(page.locator('#build-status')).toHaveText('Resolve the Source conflict first.');
  expect(await page.evaluate(() => window.build)).toBeUndefined();
});

test('Chunk results show under the chunk without changing the text or its undo history', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const fence = '```';
  const text = `Før\n\n${fence}{r}\nplot(1)\nprint(2)\n${fence}\n\nEfter æøå\nSidste linje\n`;
  const script = page.locator('#script');
  const result = page.locator('#chunk-outputs section');
  const selection = () => script.evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.selectionEnd]);
  const run = async (id: number, reply: Json) => {
    await page.locator('[data-chunk]').first().click();
    await post({type: 'command', id, origin: 'user', text: 'x', started: '', status: 'running', submitted: true});
    await post({type: 'chunkRun', id, version: 1, start: text.indexOf('plot'), submitted: true});
    await post({type: 'state', phase: 'busy', session: 'fixture', label: 'R'});
    await expect(page.locator('#chunk-bands .running')).toHaveCount(1);
    await post({type: 'finished', id, status: reply.error ? 'error' : 'completed', durationMs: 1});
    await post({type: 'chunkResult', id, output: '', plots: [], ...reply});
    await post({type: 'state', phase: 'ready', session: 'fixture', label: 'R'});
    await expect(page.locator('#chunk-bands .running')).toHaveCount(0);
  };
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await expect(script).toHaveValue(text);

  // Every line arrives, in a box that scrolls.
  const long = Array.from({length: 5000}, (_, i) => `linje ${i} æ`).join('\n');
  await run(1, {output: long + '\n'});
  expect(await page.evaluate(() => window.execute.chunk)).toBe(text.indexOf('plot'));
  await expect(result.locator('pre')).toHaveText(long);
  const painted = (line: string) =>
    page.locator('#paint').evaluate((e, line) => {
      const range = document.createRange();
      const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
      while (walk.nextNode()) {
        const at = (walk.currentNode as Text).data.indexOf(line);
        if (at < 0) continue;
        range.setStart(walk.currentNode, at);
        range.setEnd(walk.currentNode, at + line.length);
        return range.getBoundingClientRect().toJSON();
      }
    }, line);
  await run(2, {output: 'kort\n', error: 'det gik galt'});
  await expect(result.locator('.error')).toHaveText('det gik galt');
  const box = await result.boundingBox();
  const after = await painted('Efter');
  expect(after.top).toBeGreaterThanOrEqual(box!.y + box!.height);

  // The native field still receives the mouse where the text is painted, on both sides.
  const middle = (rect: Json): [number, number] => [rect.left + 1, (rect.top + rect.bottom) / 2];
  await page.mouse.click(...middle(after));
  expect(await selection()).toEqual([text.indexOf('Efter'), text.indexOf('Efter')]);
  await page.mouse.click(...middle(await painted('Før')));
  expect(await selection()).toEqual([0, 0]);
  await page.mouse.down();
  await page.mouse.move(...middle(after), {steps: 5});
  await page.mouse.up();
  expect(await selection()).toEqual([0, text.indexOf('Efter')]);
  await expect(page.locator('#selection mark').first()).toHaveText(text.slice(0, text.indexOf('\nEfter')));
  await page.keyboard.press('Control+a');
  expect(await selection()).toEqual([0, text.length]);

  // The keyboard passes the results line by line and the painted caret follows.
  await script.evaluate((e: HTMLTextAreaElement, at) => e.setSelectionRange(at, at), text.indexOf(`${fence}\n\nEfter`));
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  expect(await selection()).toEqual([text.indexOf('Efter'), text.indexOf('Efter')]);
  await expect
    .poll(async () => Math.abs(((await page.locator('#selection .caret').boundingBox())?.y ?? 0) - after.top))
    .toBeLessThan(6);

  // Typing above moves the results. A changed chunk says so. Undo never sees the results.
  await page.keyboard.press('Control+Home');
  await page.keyboard.press('Enter');
  await expect(result.locator('[role=status]')).toHaveText('');
  await expect.poll(async () => (await result.boundingBox())!.y).toBeGreaterThan(box!.y);
  await script.evaluate((e: HTMLTextAreaElement, at) => e.setSelectionRange(at, at), text.indexOf('print') + 1);
  await page.keyboard.type('Q');
  await expect(result.locator('[role=status]')).toHaveText('Chunk changed since this run');
  await page.keyboard.press('Control+z');
  await expect(result.locator('[role=status]')).toHaveText('');
  await page.keyboard.press('Control+z');
  await expect(script).toHaveValue(text);

  await page.getByRole('button', {name: 'Output', exact: true}).click();
  await expect(result.locator('pre')).toHaveCount(0);
  await expect.poll(async () => (await result.boundingBox())!.height).toBe(26);
  await page.getByRole('button', {name: 'Clear output'}).click();
  await expect(result).toHaveCount(0);
  await expect(page.locator('#editor')).not.toHaveClass(/spaced/);
});

test('Knit with Parameters lists the declared values and sends only the changed ones', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: '# A\n', crlf: false, kind: 'markdown', version: 3});
  const preview = {type: 'preview', version: 3, name: 'r.Rmd', saved: true, auto: true, reuse: false};
  await post({...preview, running: false, data: false, stale: false});
  await page.locator('#render-more').click();
  await page.getByRole('menuitem', {name: 'Knit with Parameters…'}).click();
  await expect.poll(() => page.evaluate(() => window.preview)).toEqual({type: 'preview', action: 'parameters'});
  const field = (name: string, input: string, rest: object = {}) => ({
    name,
    label: name,
    input,
    value: null,
    code: null,
    multiple: false,
    choices: [],
    min: null,
    max: null,
    ...rest
  });
  const choices = ['a', 'b', 'c'].map(value => ({label: value.toUpperCase(), value}));
  const fields = [
    field('n', 'numeric', {value: 5, min: 1, max: 10}),
    field('navn', 'text', {value: '<b>Åse</b>'}),
    field('dato', 'text', {code: 'Sys.Date()'}),
    field('til', 'checkbox', {value: true}),
    field('by', 'select', {value: 'a', choices}),
    field('flere', 'select', {value: ['a', 'b'], multiple: true, choices}),
    field('kode', 'password', {value: ''}),
    field('tal', 'none', {value: [1, 2]})
  ];
  const form = page.getByRole('dialog', {name: 'Knit with Parameters'});
  const open = (values: Json[] = []) => post({type: 'parameters', version: 3, fields, values});
  const knit = async () => {
    await form.getByRole('button', {name: 'Knit'}).click();
    await expect(form).toBeHidden();
    return page.evaluate(() => window.knit);
  };
  await open();
  await expect(form.getByLabel('n', {exact: true})).toBeFocused();
  await expect(form.getByLabel('navn')).toHaveValue('<b>Åse</b>');
  await expect(form.getByLabel('dato')).toHaveAttribute('placeholder', 'Sys.Date()');
  expect(await knit()).toEqual({type: 'knit', action: 'html', version: 3, values: []});
  await expect(page.locator('#parameter-fields')).toBeEmpty();

  // A number outside the limits stays in the form. Enter knits.
  await open();
  await form.getByLabel('n', {exact: true}).fill('11');
  await page.keyboard.press('Enter');
  await expect(form.getByRole('alert')).toHaveText('Give a number within the limits for n.');
  await expect(form.getByLabel('n', {exact: true})).toBeFocused();
  await form.getByLabel('n', {exact: true}).fill('7.5');
  await form.getByLabel('navn').fill('Bo');
  await form.getByLabel('dato').fill('2025-12-31');
  await form.getByLabel('til').uncheck();
  await form.getByLabel('by').selectOption({label: 'B'});
  await form.getByLabel('flere').selectOption([{label: 'C'}]);
  await form.getByLabel('kode').fill('hemmelig');
  await form.getByLabel('Output').selectOption('word');
  const values = [
    ['n', 7.5],
    ['navn', 'Bo'],
    ['dato', '2025-12-31'],
    ['til', false],
    ['by', 'b'],
    ['flere', ['c']],
    ['kode', 'hemmelig']
  ];
  expect(await knit()).toEqual({type: 'knit', action: 'word', version: 3, values});

  // Earlier choices return. Escape sends nothing and gives Source the focus.
  await open([['n', 7.5]]);
  await expect(form.getByLabel('n', {exact: true})).toHaveValue('7.5');
  await page.evaluate(() => (window.knit = undefined));
  await page.keyboard.press('Escape');
  await expect(form).toBeHidden();
  await expect(page.locator('#script')).toBeFocused();
  expect(await page.evaluate(() => window.knit)).toBeUndefined();

  // A control that cannot hold the report's value says nothing until the user changes it.
  const odd = [
    field('tal', 'none'),
    field('linjer', 'text', {value: 'a\nb'}),
    field('by', 'select', {value: 'z', choices}),
    field('na', 'checkbox'),
    field('uden', 'numeric'),
    field('dag', 'date', {code: 'Sys.Date()'}),
    field('trin', 'slider', {value: 5, min: 1, max: 9, step: 2}),
    field('fil', 'file', {value: 'a.csv'})
  ];
  await post({type: 'parameters', version: 3, fields: odd, values: [['na', true]]});
  await expect(form.getByLabel('linjer')).toBeFocused();
  await expect(form.getByLabel('linjer')).toHaveValue('a\nb');
  await expect(form.getByLabel('by')).toHaveValue('');
  expect((await knit()).values).toEqual([['na', true]]);
  await post({type: 'parameters', version: 3, fields: odd, values: []});
  await expect(form.getByRole('status')).toHaveText('5');
  await form.getByRole('slider').press('ArrowRight');
  await expect(form.getByRole('status')).toHaveText('7');
  await form.getByLabel('dag').fill('2026-01-02');
  await form.getByLabel('dag').press('Delete');
  await form.getByRole('button', {name: 'Knit'}).click();
  await expect(form.getByRole('alert')).toHaveText('Give a whole date for dag, or clear it.');
  await form.getByLabel('dag').fill('2026-01-02');
  await form.getByRole('button', {name: 'Browse for fil'}).click();
  await expect.poll(() => page.evaluate(() => window.browse)).toEqual({type: 'browse', version: 3, index: 7});
  await post({type: 'picked', version: 2, index: 7, path: 'gammel.csv'});
  await post({type: 'picked', version: 3, index: 7, path: 'data/ø.csv'});
  await expect(form.getByRole('textbox', {name: 'fil', exact: true})).toHaveValue('data/ø.csv');

  // An edit in Source keeps what the user typed.
  await post({type: 'document', text: '# B\n', crlf: false, kind: 'markdown', version: 4});
  await form.getByRole('button', {name: 'Knit'}).click();
  await expect(form.getByRole('alert')).toContainText('The document changed after this form opened');
  await expect(form.getByLabel('dag')).toHaveValue('2026-01-02');
  await post({type: 'document', text: '# A\n', crlf: false, kind: 'markdown', version: 3});
  expect((await knit()).values).toEqual([
    ['dag', '2026-01-02'],
    ['trin', 7],
    ['fil', 'data/ø.csv']
  ]);

  await post({type: 'parameters', version: 3, fields: [], values: []});
  await expect(form).toContainText('This report declares no parameters');
  await expect(form.getByRole('button', {name: 'Knit'})).toBeHidden();
});

test('The Chunk menu expands, collapses and clears output like RStudio', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const fence = '```';
  const text = `${fence}{r}\na\n${fence}\n\n${fence}{r}\nb\n${fence}\n\n${fence}{r}\nc\n${fence}\n`;
  const script = page.locator('#script');
  const results = page.locator('#chunk-outputs section:visible');
  const caret = (find: string) =>
    script.evaluate((e: HTMLTextAreaElement, at) => {
      e.focus();
      e.setSelectionRange(at, at);
    }, text.indexOf(find));
  const start = (id: number, code: string) =>
    post({type: 'chunkRun', id, version: 1, start: text.indexOf(code), submitted: false});
  const run = async (id: number, code: string) => {
    await start(id, code);
    await post({type: 'chunkResult', id, output: `[${code.trim()}]\n`, plots: []});
  };
  const item = (name: string) => page.getByRole('menuitem', {name, exact: true});
  const choose = async (name: string) => {
    await page.locator('#chunk-more').click();
    await item(name).click();
    await expect(page.locator('#chunk-menu')).toBeHidden();
    await expect(script).toBeFocused();
  };
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await expect(script).toHaveValue(text);

  // Without results there is nothing to change.
  await page.locator('#chunk-more').click();
  for (const name of ['Expand All Output', 'Collapse All Output', 'Clear Output', 'Clear All Output'])
    await expect(item(name)).toBeDisabled();
  // A low pane scrolls the menu instead of cutting it.
  const bottom = (selector: string) => page.locator(selector).evaluate(e => e.getBoundingClientRect().bottom);
  await page.setViewportSize({width: 1000, height: 420});
  expect(await bottom('#chunk-menu')).toBeLessThanOrEqual(await bottom('#source'));
  expect(await page.locator('#chunk-menu').evaluate(e => e.scrollHeight > e.clientHeight)).toBe(true);
  await page.keyboard.press('End');
  await expect(item('All Chunks')).toBeFocused();
  expect(await bottom('#chunks-all')).toBeLessThanOrEqual(await bottom('#chunk-menu'));
  await page.setViewportSize({width: 1280, height: 900});
  await page.keyboard.press('Escape');

  // A run that printed nothing has nothing to clear either.
  await start(9, 'a\n');
  await post({type: 'chunkResult', id: 9, output: '', plots: []});
  await caret('a\n');
  await page.locator('#chunk-more').click();
  for (const name of ['Clear Output', 'Clear All Output']) await expect(item(name)).toBeDisabled();
  await page.keyboard.press('Escape');

  await run(1, 'a\n');
  await run(2, 'b\n');
  await run(3, 'c\n');
  await expect(results.locator('pre')).toHaveText(['[a]', '[b]', '[c]']);
  await choose('Collapse All Output');
  await expect(results).toHaveCount(3);
  await expect(results.locator('pre')).toHaveCount(0);
  await choose('Expand All Output');
  await expect(results.locator('pre')).toHaveText(['[a]', '[b]', '[c]']);

  // Clear Output takes the chunk at the caret only.
  await caret('b\n');
  await choose('Clear Output');
  await expect(results.locator('pre')).toHaveText(['[a]', '[c]']);

  // A chunk that still runs keeps its place, so its result can arrive.
  await start(4, 'a\n');
  await choose('Clear All Output');
  await expect(results.locator('pre')).toHaveText(['[a]']);
  await post({type: 'chunkResult', id: 4, output: 'ny\n', plots: []});
  await expect(results.locator('pre')).toHaveText(['ny']);
  await choose('Clear All Output');
  await expect(results).toHaveCount(0);
  await expect(page.locator('#editor')).not.toHaveClass(/spaced/);
  await expect(script).toHaveValue(text);
});

test('Scripts fold sections, functions and braces and have an outline like RStudio', async ({page}) => {
  const text =
    '# Data ----\nx <- 1\nif (x) {\n  2\n}\n## Under ----\nf <- function(a) {\n  a\n}\n# Model ----\nlapply(1, {\n  3\n})\n';
  await page.evaluate(
    text => window.postMessage({type: 'document', text, crlf: false, kind: 'script', version: 1}, location.origin),
    text
  );
  const script = page.locator('#script');
  const caret = (find: string) =>
    script.evaluate((e: HTMLTextAreaElement, find) => {
      e.focus();
      e.setSelectionRange(e.value.indexOf(find), e.value.indexOf(find));
    }, find);
  const folds = page.locator('#folds span');
  const closed = page.locator('#folds [aria-expanded=false]');
  await expect(folds).toHaveCount(6);
  await expect(page.locator('#chunk-tools')).toBeHidden();
  await expect(page.locator('#execute')).toBeVisible();

  // An else folds after its if, as on one line.
  await page.evaluate(
    text => window.postMessage({type: 'document', text, crlf: false, kind: 'script', version: 2}, location.origin),
    'if (a) {\n  1\n} else {\n  2\n}\nslut\n'
  );
  await page.getByRole('button', {name: 'Collapse line 3'}).click();
  await page.getByRole('button', {name: 'Collapse line 1'}).click();
  await expect(page.locator('#folds code')).toHaveText('if (a) {⋯} else {⋯}');
  await expect(page.locator('#folds span')).toHaveCount(1);
  await page.locator('#folds code button').first().click();
  await expect(page.locator('#folds code')).toHaveText('} else {⋯}');
  await page.keyboard.press('Alt+Shift+o');
  await page.evaluate(
    text => window.postMessage({type: 'document', text, crlf: false, kind: 'script', version: 3}, location.origin),
    text
  );
  await expect(folds).toHaveCount(6);

  // The function around the caret folds. Other braces fold with their arrow only.
  await caret('  a\n');
  await page.keyboard.press('Alt+l');
  await expect(page.locator('#folds code')).toHaveText('f <- function(a) {⋯}');
  await page.keyboard.press('Alt+Shift+l');
  await expect(closed).toHaveCount(0);
  // Copilot's status gets the lines around the caret, not the names.
  const place = () => page.evaluate(() => window.place);
  await expect.poll(place).toEqual({type: 'place', version: 3, line: 7, part: [7, 9]});
  await caret('  2\n');
  await expect.poll(place).toEqual({type: 'place', version: 3, line: 4, part: [1, 9]});
  await page.keyboard.press('Alt+l');
  await expect(page.locator('#folds code')).toHaveText('# Data ----⋯');
  await page.keyboard.press('Alt+Shift+o');
  await expect(closed).toHaveCount(0);
  await page.keyboard.press('Alt+o');
  await expect(closed).toHaveCount(2);
  await page.keyboard.press('Alt+Shift+o');

  await page.locator('#outline-toggle').click();
  await expect(page.locator('#outline button')).toHaveText(['Data', 'Under', 'f', 'Model']);
  await caret('  3\n');
  await expect(page.locator('#caret-title')).toHaveText('Model');
  await page.locator('#outline button', {hasText: 'f'}).click();
  await expect(page.locator('#caret-title')).toHaveText('f(a)');
  await page.locator('#caret-section').click();
  await expect(page.locator('#section-menu button')).toHaveText(['Data', 'Under', 'f(a)', 'Model']);
  await page.keyboard.press('Escape');
  await expect(script).toHaveValue(text);
});

test('Sections and chunks fold like RStudio and never lose text', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text =
    '---\ntitle: "R"\n---\n\n# Et afsnit\n\nTekst med æ.\n\n```{r a}\nx <- 1\n```\n\n## Under\n\nMere\n\n# To\n\nSlut.\n';
  const script = page.locator('#script');
  const at = (part: string) => text.indexOf(part);
  const caret = (offset: number) =>
    script.evaluate((e: HTMLTextAreaElement, at) => (e.focus(), e.setSelectionRange(at, at)), offset);
  const selection = () => script.evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.selectionEnd]);
  const numbers = async () => (await page.locator('#gutter').innerText()).split(/\s+/).filter(Boolean).join(' ');
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await expect(page.locator('#folds span')).toHaveCount(5);

  // The chunk leaves one line. The caret returns to it and nothing is typed or sent.
  await caret(at('x <- 1') + 2);
  await page.keyboard.press('Alt+l');
  await expect.poll(numbers).toBe('1 2 3 4 5 6 7 8 9 12 13 14 15 16 17 18 19 20');
  await expect(page.locator('#folds code')).toHaveText('```{r a}⋯```');
  expect(await selection()).toEqual([at('\nx <- 1'), at('\nx <- 1')]);
  await expect(script).toHaveValue(text);

  // Arrow keys pass it in both directions and a selection across it holds the hidden code.
  await page.keyboard.press('ArrowRight');
  await expect.poll(selection).toEqual([at('\n## Under'), at('\n## Under')]);
  await page.keyboard.press('ArrowLeft');
  await expect.poll(selection).toEqual([at('\nx <- 1'), at('\nx <- 1')]);
  await page.keyboard.press('Home');
  await page.keyboard.press('Shift+ArrowDown');
  await expect.poll(selection).toEqual([at('```{r a}'), at('\n## Under')]);
  // Up over the blank line that ends a fold keeps the column.
  await caret(at('Mere'));
  await page.keyboard.press('Alt+l');
  await caret(at('# To'));
  await page.keyboard.press('ArrowUp');
  await expect.poll(selection).toEqual([at('## Under'), at('## Under')]);
  await page.keyboard.press('Shift+Alt+L');

  // The mouse meets the text where it is painted, below the fold as well.
  const line = async (part: string) => {
    const box = await page.locator('#paint').evaluate((e, part) => {
      const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
      while (walk.nextNode()) {
        const i = (walk.currentNode as Text).data.indexOf(part);
        if (i < 0) continue;
        const range = document.createRange();
        range.setStart(walk.currentNode, i);
        range.setEnd(walk.currentNode, i + 1);
        return range.getBoundingClientRect().toJSON();
      }
    }, part);
    return [box.left + 1, (box.top + box.bottom) / 2] as const;
  };
  for (const part of ['Mere', 'Tekst', 'Slut']) {
    await page.mouse.click(...(await line(part)));
    await expect.poll(selection).toEqual([at(part), at(part)]);
  }

  // Collapse All closes the outer parts. Select All still means the whole report.
  await page.keyboard.press('Alt+o');
  await expect.poll(numbers).toBe('1 4 5 17');
  await page.keyboard.press('Control+a');
  await expect.poll(selection).toEqual([0, text.length]);
  await page.keyboard.press('Shift+Alt+O');
  await expect(page.locator('#folds code')).toHaveCount(0);
  await expect.poll(numbers).toBe('1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20');

  // The arrow closes one section. An edit above moves it, and breaking its first line opens it.
  await page.getByRole('button', {name: 'Collapse line 13'}).click();
  await expect.poll(numbers).toBe('1 2 3 4 5 6 7 8 9 10 11 12 13 17 18 19 20');
  await caret(0);
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('button', {name: 'Expand line 14'})).toHaveCount(1);
  await page.keyboard.press('Control+z');
  await expect(page.getByRole('button', {name: 'Expand line 13'})).toHaveCount(1);
  await caret(at('## Under') + 2);
  await page.keyboard.press('Backspace');
  await page.keyboard.press('Backspace');
  await expect(page.locator('#folds code')).toHaveCount(0);
});

test('Long lines wrap where the field breaks them and every layer follows', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const [script, sheet] = [page.locator('#script'), page.locator('#source-sheet')];
  const settings = {
    type: 'typography',
    lineHeight: 0,
    letterSpacing: 0,
    tabSize: 4,
    lineNumbers: 'on',
    wordWrap: 'on',
    wordWrapColumn: 40,
    cursorStyle: 'line',
    cursorBlinking: 'blink',
    cursorWidth: 0,
    terminal: {}
  };
  const words = (name: string, n: number) => Array.from({length: n}, (_, i) => name + i).join(' ');
  const text = [
    '# En',
    words('ærø', 60),
    'kort',
    '\t' + words('🌊漢字', 30) + ' ' + 'x'.repeat(200) + ' slut',
    '```{r}',
    'x <- c(' + words('1, ', 60) + ')',
    '```',
    '## To',
    words('sidste', 40),
    'ende'
  ].join('\n');
  const at = (part: string) => text.indexOf(part);
  const selection = () => script.evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.selectionEnd]);
  // The middle of a painted character.
  const place = (part: string) =>
    page.locator('#paint').evaluate((e, part) => {
      let all = '';
      const nodes: [Text, number][] = [];
      const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
      while (walk.nextNode()) {
        nodes.push([walk.currentNode as Text, all.length]);
        all += (walk.currentNode as Text).data;
      }
      const i = all.indexOf(part);
      if (i < 0) throw new Error(part + ' is not painted');
      const [node, start] = nodes.findLast(([, start]) => start <= i)!;
      const range = document.createRange();
      range.setStart(node, i - start);
      range.setEnd(node, i - start + 1);
      const box = range.getBoundingClientRect();
      return [box.left + 1, (box.top + box.bottom) / 2] as const;
    }, part);
  const clicks = async (...parts: string[]) => {
    for (const part of parts) {
      await page.mouse.click(...(await place(part)));
      await expect.poll(selection, part).toEqual([at(part), at(part)]);
    }
  };
  // Each number stands beside the first line of its row.
  const beside = async (number: string, part: string) => {
    const lines = (await page.locator('#gutter').evaluate(e => (e as HTMLElement).textContent!)).split('\n');
    const box = (await page.locator('#gutter').boundingBox())!;
    const line = await script.evaluate(e => parseFloat(getComputedStyle(e).lineHeight));
    const y = box.y + 6 + (lines.indexOf(number) + 0.5) * line;
    expect(Math.abs(y - (await place(part))[1])).toBeLessThan(4);
  };
  await page.setViewportSize({width: 1024, height: 1400});
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await post(settings);
  await expect(page.locator('#editor')).toHaveClass(/wrapped/);
  await expect(page.locator('#paint')).toContainText('ende');
  await expect.poll(async () => (await place('kort'))[1] - (await place('ærø0'))[1]).toBeGreaterThan(30);
  await clicks('ærø59', 'kort', '漢字29', 'slut', '1, 59', 'sidste39', 'ende');
  await beside('3', 'kort');
  await beside('10', 'ende');
  expect(await sheet.evaluate(e => e.scrollWidth - e.clientWidth)).toBe(0);
  // The gear and the band belong to a chunk with a wrapped line.
  const band = (await page.locator('#chunk-bands div').boundingBox())!;
  expect(band.height).toBeGreaterThan(4 * 19);

  // With a fold the layers draw the caret. It must not change where a line breaks.
  await page.getByRole('button', {name: 'Collapse line 5'}).click();
  await clicks('ærø59', '漢字29', 'slut', 'sidste39', 'ende');
  await expect(page.locator('#selection .caret')).toHaveCount(1);
  const caret = page.locator('#selection .caret');
  const [x, y] = await place('ende');
  await expect.poll(() => caret.evaluate((e, x) => Math.abs(e.getBoundingClientRect().x - x), x)).toBeLessThan(4);
  const drawn = await caret.evaluate(e => e.getBoundingClientRect().toJSON());
  expect([drawn.top < y, drawn.bottom > y]).toEqual([true, true]);
  await page.getByRole('button', {name: 'Expand line 5'}).click();

  // Typing makes a line wrap, undo takes the row back.
  const kort = (await place('sidste0'))[1];
  await script.evaluate((e: HTMLTextAreaElement, n) => (e.focus(), e.setSelectionRange(n, n)), at('kort') + 4);
  await page.keyboard.insertText(' ' + words('ny', 40));
  await expect.poll(async () => (await place('sidste0'))[1]).toBeGreaterThan(kort + 19);
  await beside('4', '🌊漢字0');
  await page.keyboard.press('Control+z');
  await expect.poll(async () => (await place('sidste0'))[1]).toBe(kort);

  // The caret keys follow the visible lines and the view follows the caret in a tall row.
  await page.setViewportSize({width: 700, height: 420});
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, 0)));
  for (const key of ['PageDown', 'PageDown', 'PageDown', 'PageDown', 'PageDown', 'PageDown', 'PageDown', 'PageDown']) {
    const before = (await selection())[0]!;
    await page.keyboard.press(key);
    if (before < at('ende')) await expect.poll(async () => (await selection())[0]).toBeGreaterThan(before);
  }
  await expect.poll(async () => (await selection())[0]).toBeGreaterThanOrEqual(at('ende'));
  await clicks('ende', 'sidste39');

  await post({...settings, wordWrap: 'bounded', wordWrapColumn: 20, lineNumbers: 'relative'});
  await page.setViewportSize({width: 1024, height: 1400});
  await expect(async () => {
    await sheet.evaluate(e => (e.scrollTop = 0));
    expect((await place('ærø59'))[1] - (await place('ærø0'))[1]).toBeGreaterThan(15 * 19);
  }).toPass();
  await clicks('ærø59', 'kort');
  // Letters taller than a tight line still tell which line the caret is on.
  await page.setViewportSize({width: 1024, height: 420});
  await post({...settings, lineHeight: 15});
  await script.evaluate((e: HTMLTextAreaElement, n) => (e.focus(), e.setSelectionRange(n, n)), at('slut'));
  await page.keyboard.press('ArrowRight');
  await expect(async () => {
    const box = (await sheet.boundingBox())!;
    const y = (await place('lut'))[1];
    expect([y - 7 >= box.y, y + 7 <= box.y + box.height]).toEqual([true, true]);
  }).toPass();
  // A fixed column can be wider than the pane, which then scrolls sideways.
  await post({...settings, wordWrap: 'wordWrapColumn', wordWrapColumn: 200, lineNumbers: 'relative'});
  await expect.poll(() => sheet.evaluate(e => e.scrollWidth > e.clientWidth)).toBe(true);
  // The rows are painted in the frame after the scroll.
  await sheet.evaluate(e => {
    e.scrollTop = 0;
    return new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  });
  await clicks('kort');
  const numbers = async () => (await page.locator('#gutter').innerText()).split(/\s+/).filter(Boolean);
  await expect.poll(async () => (await numbers()).slice(0, 4)).toEqual(['2', '1', '3', '1']);
  await post({...settings, wordWrap: 'off'});
  await expect(async () => {
    expect((await place('kort'))[1] - (await place('ærø0'))[1]).toBeCloseTo(19, 0);
  }).toPass();
  await clicks('kort', 'ende');
});

test('A drag wraps the shown text at once and the field follows a key, a click or a rest', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: ('ord '.repeat(80) + '\n').repeat(30), crlf: false, version: 1});
  await post({
    ...{type: 'typography', lineHeight: 0, letterSpacing: 0, tabSize: 4, lineNumbers: 'on', wordWrapColumn: 80},
    ...{wordWrap: 'on', cursorStyle: 'line', cursorBlinking: 'blink', cursorWidth: 0, terminal: {}}
  });
  const script = page.locator('#script');
  await expect(page.locator('#paint')).toContainText('ord');
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(4, 7)));
  for (const act of ['key', 'pointer', 'rest']) {
    const seen = await page.evaluate(async act => {
      const el = (id: string) => document.getElementById(id)!;
      const frame = () => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve)));
      const widths = () => [el('script').clientWidth, Math.round(el('paint').getBoundingClientRect().width)];
      const before = widths();
      const margin = parseFloat(el('editor').style.marginRight || '0') + 60;
      el('editor').style.marginRight = margin + 'px';
      await frame();
      const during = widths();
      const marked = el('selection').querySelector('mark')?.textContent;
      if (act === 'key') el('script').dispatchEvent(new KeyboardEvent('keydown', {key: 'Shift', bubbles: true}));
      if (act === 'pointer') el('script').dispatchEvent(new PointerEvent('pointerdown', {bubbles: true}));
      if (act === 'rest') await new Promise(resolve => setTimeout(resolve, 400));
      return {before, during, marked, after: widths(), lagging: el('editor').classList.contains('lagging')};
    }, act);
    expect(seen.during, act).toEqual([seen.before[0], seen.before[1]! - 60]);
    expect(seen.after, act).toEqual([seen.before[0]! - 60, seen.during[1]]);
    expect([seen.marked, seen.lagging], act).toEqual(['ord', false]);
  }
});

test('A click right after a resize lands where the text is shown', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const words = Array.from({length: 400}, (_, i) => 'ord' + i).join(' ');
  await post({type: 'document', text: words, crlf: false, kind: 'markdown', version: 1});
  await post({
    ...{type: 'typography', lineHeight: 0, letterSpacing: 0, tabSize: 4, lineNumbers: 'on', wordWrapColumn: 80},
    ...{wordWrap: 'on', cursorStyle: 'line', cursorBlinking: 'blink', cursorWidth: 0, terminal: {}}
  });
  await expect(page.locator('#paint')).toContainText('ord9');
  const lagging = () => page.locator('#editor').evaluate(e => e.classList.contains('lagging'));
  for (const [i, word] of ['ord75', 'ord85', 'ord95'].entries()) {
    // Hold the timer, so only the pointer can settle the field.
    const place = await page.evaluate(
      async ([margin, word]) => {
        window.setTimeout = ((real: typeof setTimeout) => (f: () => void, ms?: number) =>
          ms === 150 ? 0 : real(f, ms))(window.setTimeout) as typeof setTimeout;
        document.getElementById('editor')!.style.marginRight = margin;
        await new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve)));
        const paint = document.getElementById('paint')!;
        const walk = document.createTreeWalker(paint, NodeFilter.SHOW_TEXT);
        for (let node = walk.nextNode(); node; node = walk.nextNode()) {
          const at = (node.textContent + ' ').indexOf(word + ' ');
          if (at < 0) continue;
          const range = document.createRange();
          range.setStart(node, at + 2);
          range.setEnd(node, at + 3);
          const box = range.getBoundingClientRect();
          return {x: box.left + 1, y: box.top + box.height / 2};
        }
        throw new Error('Word not shown');
      },
      [(i + 1) * 70 + 'px', word] as const
    );
    expect(await lagging(), word).toBe(true);
    await page.mouse.move(place.x, place.y);
    expect(await lagging(), word).toBe(false);
    await page.mouse.click(place.x, place.y);
    const caret = await page.locator('#script').evaluate((e: HTMLTextAreaElement) => e.selectionStart);
    expect(caret, word).toBe(words.indexOf(word + ' ') + 2);
  }
});

test('The field waits for a splitter that is held still', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: 'ord '.repeat(400), crlf: false, kind: 'markdown', version: 1});
  await post({
    ...{type: 'typography', lineHeight: 0, letterSpacing: 0, tabSize: 4, lineNumbers: 'on', wordWrapColumn: 80},
    ...{wordWrap: 'on', cursorStyle: 'line', cursorBlinking: 'blink', cursorWidth: 0, terminal: {}}
  });
  await expect(page.locator('#paint')).toContainText('ord');
  const lagging = () => page.locator('#editor').evaluate(e => e.classList.contains('lagging'));
  const handle = (await page.locator('#split-x').boundingBox())!;
  await page.mouse.move(handle.x + handle.width / 2, handle.y + 60);
  await page.mouse.down();
  await page.mouse.move(handle.x - 80, handle.y + 60, {steps: 4});
  await page.waitForTimeout(400);
  expect(await lagging(), 'held').toBe(true);
  await page.mouse.up();
  expect(await lagging(), 'released').toBe(false);
});

test('Rust wraps plain text exactly where the browser does', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await page.addStyleTag({content: ':root { --vscode-editor-font-family: Consolas, "Courier New", monospace; }'});
  const parts = [
    'og',
    'ærø,',
    'mean(x)',
    '"citat"',
    'enogtyvebogstaverlang',
    'a_b.c',
    '`kode`',
    'x'.repeat(130),
    'É:',
    '50%',
    'e-mail',
    '2020-12-22',
    '<-',
    'x[1](y)',
    '|>',
    '–'
  ];
  const lines = Array.from({length: 300}, (_, i) =>
    Array.from({length: 5 + (i % 23)}, (_, k) => parts[(i * 7 + k * k * 3) % parts.length]).join(i % 5 ? ' ' : '  ')
  );
  await post({type: 'document', text: lines.join('\n'), crlf: false, version: 1});
  for (const width of [1024, 900, 777]) {
    await page.setViewportSize({width, height: 640});
    await post({
      ...{type: 'typography', lineHeight: 0, letterSpacing: 0, tabSize: 4, lineNumbers: 'on', wordWrapColumn: 80},
      ...{wordWrap: 'on', cursorStyle: 'line', cursorBlinking: 'blink', cursorWidth: 0, terminal: {}}
    });
    await expect(async () => {
      const [rust, browser] = await page.evaluate(lines => {
        const ruler = document.getElementById('ruler')!;
        ruler.innerHTML = '<div></div>';
        const line = parseFloat(getComputedStyle(ruler).lineHeight);
        const div = ruler.firstElementChild as HTMLElement;
        const rows = lines.map(text => ((div.textContent = text), div.offsetHeight / line));
        ruler.innerHTML = '';
        return [document.getElementById('source-page')!.offsetHeight, rows.reduce((a, b) => a + b, 0) * line + 18];
      }, lines);
      expect(rust).toBe(browser);
    }).toPass();
  }
});

test('Source follows its pane, page keys keep the column and long lines scroll', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  // Without field-sizing the field gets its width from Rust.
  await page.addStyleTag({content: '#script{field-sizing:fixed!important}'});
  await page.evaluate(() => (CSS.supports = () => false));
  const text = Array.from({length: 300}, (_, i) => (i % 2 ? '🌊'.repeat(300) : 'abcde')).join('\n');
  await post({type: 'document', text, crlf: false, version: 1});
  const [script, sheet] = [page.locator('#script'), page.locator('#source-sheet')];
  const numbers = async () => (await page.locator('#gutter').innerText()).trim().split('\n').length;
  await expect.poll(numbers).toBeGreaterThan(5);
  const before = await numbers();
  // Only the height changes, with no scrolling and nothing typed.
  await page.setViewportSize({width: 1024, height: 1000});
  await expect.poll(numbers).toBeGreaterThan(before + 5);
  const wide = await sheet.evaluate(e => [e.scrollWidth, e.clientWidth]);
  expect(wide[0]).toBeGreaterThan(wide[1]! * 2);
  expect(await script.evaluate(e => [e.scrollLeft, e.scrollWidth - e.clientWidth])).toEqual([0, 0]);
  // Typing far to the right stays there.
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(500, 500)));
  await sheet.evaluate(e => (e.scrollLeft = 2000));
  await page.keyboard.type('x');
  await expect(script).toHaveValue(/x/);
  expect(await sheet.evaluate(e => e.scrollLeft)).toBeGreaterThan(1000);
  await page.keyboard.press('Backspace');
  await sheet.evaluate(e => (e.scrollLeft = 0));

  // Column 3 lies inside an emoji on every other line and is kept past it.
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(3, 3)));
  const place = () =>
    script.evaluate((e: HTMLTextAreaElement) => {
      const lines = e.value.slice(0, e.selectionStart).split('\n');
      return [lines.length, lines.at(-1)!.length] as const;
    });
  let row = 1;
  for (let i = 0; i < 4; i++) {
    await page.keyboard.press('PageDown');
    await expect.poll(async () => (await place())[0]).toBeGreaterThan(row);
    const [next, column] = await place();
    expect(next % 2 ? column === 3 : column % 2 === 0).toBe(true);
    row = next;
  }

  // An edit from elsewhere leaves the view where the user scrolled it.
  await sheet.evaluate(e => (e.scrollTop = 0));
  await post({type: 'document', text: text + '\nny', crlf: false, version: 2});
  await expect(script).toHaveValue(/ny$/);
  await page.waitForFunction(() => new Promise(done => requestAnimationFrame(() => setTimeout(() => done(true)))));
  expect(await sheet.evaluate(e => e.scrollTop)).toBe(0);
});

test('Find shows, counts and steps through matches, and replace is one undo step', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text = '# 🌊 Ærø\n\nærø og ÆRØ, færøsk\n\n```{r}\nærø <- 1\n```\n\n# B\n\n' + 'Tekst\n'.repeat(120) + 'ærø';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  const script = page.locator('#script');
  const find = page.locator('#find-text');
  const count = page.locator('#find-count');
  const selected = () =>
    script.evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.value.slice(e.selectionStart, e.selectionEnd)]);
  const start = async () => {
    await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, 0)));
  };
  await start();
  await page.keyboard.press('Control+f');
  await expect(find).toBeFocused();
  await page.keyboard.type('ærø');
  await expect(count).toHaveText('1 of 6');
  await expect(find).toBeFocused();
  expect(await selected()).toEqual([5, 'Ærø']);
  await expect(page.locator('#matches mark')).toHaveText(['Ærø', 'ærø', 'ÆRØ', 'ærø', 'ærø']);
  await expect(page.locator('#matches .current')).toHaveText('Ærø');
  // The painted match lies behind the painted text.
  const offsets = await page.evaluate(() => {
    const walk = document.createTreeWalker(document.getElementById('paint')!, NodeFilter.SHOW_TEXT);
    const mark = document.querySelectorAll('#matches mark')[2]!.getBoundingClientRect();
    for (let node = walk.nextNode(); node; node = walk.nextNode()) {
      const at = node.textContent!.indexOf('ÆRØ');
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + 3);
      const box = range.getBoundingClientRect();
      return [mark.left - box.left, mark.top - box.top];
    }
    return null;
  });
  expect(offsets!.map(n => Math.abs(n) < 1)).toEqual([true, true]);
  await page.keyboard.press('Shift+Enter');
  await expect(count).toHaveText('6 of 6');
  expect((await selected())[0]).toBe(text.length - 3);
  await expect(page.locator('#matches .current')).toBeInViewport();
  await page.keyboard.press('F3');
  await expect(count).toHaveText('1 of 6');
  await page.locator('#find-word').click();
  await expect(count).toHaveText('1 of 5');
  await page.locator('#find-case').click();
  await expect(count).toHaveText('3 results');
  await page.locator('#find-next').click();
  await expect(count).toHaveText('1 of 3');
  // A folded chunk opens for its match.
  await script.evaluate((e: HTMLTextAreaElement) => {
    e.focus();
    const at = e.value.indexOf('```{r}');
    e.setSelectionRange(at, at);
  });
  await page.keyboard.press('Alt+l');
  await expect(page.locator('#paint')).not.toContainText('<- 1');
  await page.keyboard.press('F3');
  await expect(page.locator('#paint')).toContainText('<- 1');
  await expect(count).toHaveText('2 of 3');
  // Replace changes the selected match and goes on. The field stays unfocused.
  const value = () => script.evaluate((e: HTMLTextAreaElement) => e.value);
  await page.keyboard.press('Control+Shift+J');
  expect(await value()).toBe(text);
  await expect(page.locator('#replace-toggle')).toHaveAttribute('aria-expanded', 'true');
  await page.locator('#replace-text').fill('ø$1');
  await page.locator('#replace-text').press('Enter');
  await expect(page.locator('#replace-text')).toBeFocused();
  expect(await value()).toBe(text.replace('ærø <- 1', 'ø$1 <- 1'));
  await expect(count).toHaveText('2 of 2');
  // Typing goes on where it was.
  await page.keyboard.type('Q');
  await expect(page.locator('#replace-text')).toHaveValue('ø$1Q');
  await page.keyboard.press('Backspace');
  await page.locator('#replace-all').click();
  await expect(count).toHaveText('2 occurrences replaced');
  expect(await value()).toBe(text.replace('ærø og', 'ø$1 og').replace('ærø <- 1', 'ø$1 <- 1').replace(/ærø$/, 'ø$1'));
  await page.keyboard.press('Escape');
  await expect(page.locator('#find-bar')).toBeHidden();
  await expect(script).toBeFocused();
  await expect(page.locator('#matches mark')).toHaveCount(0);
  await page.keyboard.press('Control+z');
  expect(await value()).toBe(text.replace('ærø <- 1', 'ø$1 <- 1'));
  await page.keyboard.press('Control+z');
  expect(await value()).toBe(text);
  // Nothing in place of a match deletes it, and an edit elsewhere finds again.
  await start();
  await page.keyboard.press('Control+f');
  await page.locator('#replace-text').fill('');
  await page.locator('#replace-all').click();
  expect(await value()).toBe(text.replace('ærø og', ' og').replace('ærø <- 1', ' <- 1').replace(/ærø$/, ''));
  await script.focus();
  await page.keyboard.type('ærø');
  await expect(count).toHaveText('1 result');
});

test('Replace keeps chunk results, folds, the pattern and the undo history of the document', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text = 'mål 1\n\n```{r}\n1\n```\n\n# A\nmål 22\n\n# B\nmål 3\n';
  const script = page.locator('#script');
  const count = page.locator('#find-count');
  const find = page.locator('#find-text');
  const result = page.locator('#chunk-outputs section:not([hidden])');
  const value = () => script.evaluate((e: HTMLTextAreaElement) => e.value);
  const caret = (at: number) =>
    script.evaluate((e: HTMLTextAreaElement, at) => (e.focus(), e.setSelectionRange(at, at)), at);
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await page.locator('[data-chunk]').first().click();
  await post({type: 'command', id: 1, origin: 'user', text: '1', started: '', status: 'running', submitted: true});
  await post({type: 'chunkRun', id: 1, version: 1, start: text.indexOf('1\n`'), submitted: true});
  await post({type: 'finished', id: 1, status: 'completed', durationMs: 1});
  await post({type: 'chunkResult', id: 1, output: '[1] 1\n', plots: []});
  await expect(result).toHaveCount(1);
  // The empty line at the end belongs to one part of the text only.
  await caret(text.length);
  await expect(page.locator('#selection .caret')).toHaveCount(1);
  await caret(text.indexOf('# A'));
  await page.keyboard.press('Alt+l');
  await expect(page.locator('#folds [aria-expanded=false]')).toHaveCount(1);

  await caret(0);
  await page.keyboard.press('Control+f');
  await page.locator('#find-regex').click();
  await find.fill('\\d+$');
  await expect(count).toHaveText('1 of 4');
  // A match in the selection is not a new pattern.
  await page.keyboard.press('Control+Shift+J');
  await expect(find).toHaveValue('\\d+$');
  await expect(page.locator('#replace-text')).toBeFocused();
  await page.keyboard.type('æ');
  await page.locator('#replace-all').click();
  const replaced = text.replace(/(mål) \d+/g, '$1 æ');
  // The chunk's own line is a match too, so the result is now for older code.
  expect(await value()).toBe(replaced.replace('\n1\n', '\næ\n'));
  await expect(result).toHaveCount(1);
  await expect(page.locator('#folds [aria-expanded=false]')).toHaveCount(1);
  // What was typed in the bar is not in the way of undo in Source.
  await page.locator('#replace-text').click();
  await page.keyboard.type('xy');
  await page.keyboard.press('Escape');
  await expect(script).toBeFocused();
  await page.keyboard.press('Control+z');
  expect(await value()).toBe(text);
  await expect(result).toHaveCount(1);
  await expect(page.locator('#folds [aria-expanded=false]')).toHaveCount(1);
  await expect(page.locator('#replace-text')).toHaveValue('æxy');
  // Several selected lines are where to search, also after the search has moved the selection.
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, e.value.indexOf('# B'))));
  await page.keyboard.press('Control+f');
  await page.locator('#find-text').click();
  await page.keyboard.press('Control+a');
  await page.keyboard.type('^');
  await expect(count).toHaveText('Matches no text');
  await page.keyboard.type('mål');
  await expect(count).toHaveText('1 of 2');
  await expect(page.locator('#find-selection')).toHaveAttribute('aria-pressed', 'true');
  await page.locator('#replace-text').fill('');
  await page.locator('#replace-all').click();
  await expect(count).toHaveText('2 occurrences replaced');
  await script.focus();
  await page.keyboard.press('Control+z');
  await expect(count).toHaveText(/2/);
  await expect(page.locator('#matches mark')).toHaveText(['mål', 'mål']);
  await caret(0);
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(0, 3));
  await page.keyboard.press('Control+Shift+F');
  expect(await page.evaluate(() => window.findInFiles.query)).toBe('mål');
});

test('Chunk results follow their code when chunks change places', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const chunk = (code: string) => '```{r}\n' + code + '\n```\n';
  const text = chunk('1') + '\n' + chunk('2') + '\nEn linje\n';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  for (const id of [1, 2]) {
    await page
      .locator('[data-chunk]')
      .nth(id - 1)
      .click();
    await post({type: 'command', id, origin: 'user', text: '1', started: '', status: 'running', submitted: true});
    await post({type: 'chunkRun', id, version: 1, start: text.indexOf(`${id}\n`), submitted: true});
    await post({type: 'finished', id, status: 'completed', durationMs: 1});
    await post({type: 'chunkResult', id, output: `svar ${id}\n`, plots: []});
  }
  const shown = async () => {
    const boxes = page.locator('#chunk-outputs section:not([hidden])');
    const all = await boxes.evaluateAll(list =>
      list.map(e => [e.getBoundingClientRect().top, e.querySelector('pre')!.textContent, e.className] as const)
    );
    return all.sort((a, b) => a[0] - b[0]).map(([, output, style]) => [output!.trim(), style.includes('stale')]);
  };
  expect(await shown()).toEqual([
    ['svar 1', false],
    ['svar 2', false]
  ]);
  const swapped = chunk('2') + '\n' + chunk('1') + '\nEn linje\n';
  await post({type: 'document', text: swapped, crlf: false, kind: 'markdown', version: 2});
  await expect.poll(shown).toEqual([
    ['svar 2', false],
    ['svar 1', false]
  ]);
  await expect(page.locator('#chunk-outputs pre')).toHaveText(['svar 2\n', 'svar 1\n']);

  // Typing below a broken fence hides the result until the fence is whole again.
  const script = page.locator('#script');
  const caret = (at: number) =>
    script.evaluate((e: HTMLTextAreaElement, at) => (e.focus(), e.setSelectionRange(at, at)), at);
  const fence = chunk('2').length - 1;
  await caret(fence);
  await page.keyboard.press('Backspace');
  await expect.poll(async () => (await shown()).length).toBeLessThan(2);
  await caret(swapped.indexOf('1\n') - 1);
  await page.keyboard.type('x');
  await page.keyboard.press('Backspace');
  await caret(fence - 1);
  await page.keyboard.type('`');
  await expect(script).toHaveValue(swapped);
  await expect.poll(shown).toEqual([
    ['svar 2', false],
    ['svar 1', false]
  ]);
});

test('Find uses RStudio regular expressions and can stay in the selection', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text = '🌊 øl=1, ål = 22\nbål=3\n\nx=4\n';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  const script = page.locator('#script');
  const count = page.locator('#find-count');
  const value = () => script.evaluate((e: HTMLTextAreaElement) => e.value);
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, 0)));
  await page.keyboard.press('Control+f');
  await page.locator('#find-regex').click();
  await page.locator('#find-text').fill('(\\p{L}+)\\s*=\\s*(\\d+)');
  await expect(count).toHaveText('1 of 4');
  await expect(page.locator('#matches mark')).toHaveText(['øl=1', 'ål = 22', 'bål=3', 'x=4']);
  await page.locator('#find-text').fill('(');
  await expect(count).toHaveText('Invalid regex');
  await expect(page.locator('#find-text')).toHaveAttribute('aria-invalid', 'true');
  // Outside Unicode mode a dot can match half an emoji. That is no match.
  await page.locator('#find-text').fill('.\\-?1');
  await expect(page.locator('#matches mark')).toHaveText(['=1']);
  await page.locator('#find-text').fill('.\\-?øl');
  await expect(page.locator('#matches mark')).toHaveText([' øl']);
  // Whole words know Danish letters, and a line break is only crossed when it is named.
  await page.locator('#find-word').click();
  await page.locator('#find-text').fill('ål');
  await expect(count).toHaveText('1 of 1');
  await page.locator('#find-word').click();
  await page.locator('#find-text').fill('[^=]+=');
  await expect(page.locator('#matches mark')).toHaveText(['🌊 øl=', '1, ål =', 'bål=', 'x=']);
  await page.locator('#find-text').fill('3\\n\\nx');
  await expect(count).toHaveText('1 of 1');
  // A match over several lines is not a place to search, and closing keeps the pattern.
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+f');
  await expect(page.locator('#find-text')).toHaveValue('3\\n\\nx');
  await expect(page.locator('#find-selection')).toHaveAttribute('aria-pressed', 'false');
  await expect(count).toHaveText('1 of 1');
  // The match itself is not a place to search.
  await page.locator('#find-selection').click();
  await expect(count).toHaveText('Select text first');
  await script.evaluate((e: HTMLTextAreaElement) => e.setSelectionRange(3, e.value.indexOf('\n\n')));
  await page.locator('#find-selection').click();
  await page.locator('#find-text').fill('(\\p{L}+)\\s*=\\s*(\\d+)');
  await expect(count).toHaveText('1 of 3');
  await page.locator('#replace-toggle').click();
  await page.locator('#replace-text').fill('$2 <- $1');
  await page.locator('#replace').click();
  expect(await value()).toBe('🌊 1 <- øl, ål = 22\nbål=3\n\nx=4\n');
  await expect(count).toHaveText('1 of 2');
  await page.locator('#replace-all').click();
  expect(await value()).toBe('🌊 1 <- øl, 22 <- ål\n3 <- bål\n\nx=4\n');
  await expect(count).toHaveText('2 occurrences replaced');
  await expect(page.locator('#replace-text')).toBeFocused();
});

test('A folded report scrolls to both ends and results keep their place', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const chunk = '```{r}\n' + 'x\n'.repeat(200) + '```\n\n';
  const text = '# A\n\n' + chunk + '# B\n\n```{r}\n2\n```\n' + 'Tekst\n'.repeat(80) + 'Slut';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await post({type: 'chunkRun', id: 1, version: 1, start: text.indexOf('2\n')});
  await post({type: 'chunkResult', id: 1, output: 'to\n', plots: []});
  const script = page.locator('#script');
  await script.evaluate((e: HTMLTextAreaElement) => (e.focus(), e.setSelectionRange(0, 0)));
  await page.keyboard.press('Alt+l');
  const result = page.locator('#chunk-outputs section');
  await expect(result).toBeInViewport();
  const sheet = page.locator('#source-sheet');
  const box = (await sheet.boundingBox())!;
  const heading = async () => page.locator('#gutter').innerText();
  await page.mouse.click(box.x + 40, (await result.boundingBox())!.y + 60);
  await page.mouse.move(box.x + 40, box.y + 40);
  await page.mouse.wheel(0, 20000);
  await expect.poll(async () => (await heading()).trim().endsWith(String(text.split('\n').length))).toBe(true);
  const last = await page.locator('#paint').evaluate(e => e.getBoundingClientRect().bottom);
  expect(last).toBeLessThanOrEqual(box.y + box.height);
  expect(last).toBeGreaterThan(box.y + box.height - 40);
  await page.mouse.wheel(0, -20000);
  await expect.poll(async () => (await heading()).trim().startsWith('1\n')).toBe(true);
  // Page keys move the caret by what is shown, past the fold.
  const row = () => script.evaluate((e: HTMLTextAreaElement) => e.value.slice(0, e.selectionStart).split('\n').length);
  await page.keyboard.press('Control+Home');
  await page.keyboard.press('PageDown');
  await expect.poll(row).toBeGreaterThan(215);
  await expect(page.locator('#selection .caret')).toBeInViewport();
  await page.keyboard.press('PageUp');
  await expect.poll(row).toBe(1);
  // Results taller than the pane leave the end of the report within reach.
  const long = Array.from({length: 60}, (_, i) => `linje ${i}`).join('\n');
  for (const id of [2, 3]) {
    await post({type: 'chunkRun', id, version: 1, start: id === 2 ? 14 : text.indexOf('2\n')});
    await post({type: 'chunkResult', id, output: long, plots: []});
  }
  // A result that arrives after the keys below pushes the caret out of view.
  await expect(result.filter({hasText: 'linje 59'})).toHaveCount(2);
  await page.keyboard.press('Shift+Alt+O');
  await page.keyboard.press('Control+End');
  await expect(page.locator('#selection .caret')).toBeInViewport();
  const end = (await page.locator('#selection .caret').boundingBox())!;
  expect(end.y).toBeGreaterThan(box.y);
  expect(end.y + end.height).toBeLessThanOrEqual(box.y + box.height);
  // Running a chunk leaves the report where it is, although the caret is elsewhere.
  await page.keyboard.press('Control+Home');
  const below = await result.last().evaluate((e: HTMLElement) => e.offsetTop - 200);
  await sheet.evaluate((e, top) => (e.scrollTop = top), below);
  await expect(page.locator('[data-chunk]')).toHaveCount(1);
  const kept = await sheet.evaluate(e => e.scrollTop);
  await page.locator('#insert-chunk').focus();
  await page.locator('[data-chunk]').last().click();
  await expect(script).toBeFocused();
  expect(await sheet.evaluate(e => e.scrollTop)).toBe(kept);
  await page.keyboard.press('Alt+l');
  // Going to a hidden line opens its fold.
  await page.keyboard.press('Control+Home');
  await page.keyboard.press('Control+PageDown');
  await expect(page.locator('#folds code')).toHaveCount(0);
});

test('Messages and warnings have their own color under a chunk and in the Console', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: '```{r}\n1\n```\n', crlf: false, kind: 'markdown', version: 1});
  await post({type: 'chunkRun', id: 7, version: 1, start: 7});
  const output = 'ø😀 <b>\nadv\ntekst\n10%\r20%\n';
  const marks = [
    [1, 8, 0],
    [8, 12, 1]
  ];
  await post({type: 'chunkResult', id: 7, output, marks, plots: []});
  await post({type: 'output', text: output, marks});
  for (const place of ['.output-text', '#log .output']) {
    const shown = page.locator(place).last();
    await expect(shown.locator('.said')).toHaveText('😀 <b>');
    await expect(shown.locator('.warned')).toHaveText('adv');
    expect((await shown.textContent())?.trim()).toBe(output.trim());
  }
});

test('Chunk results return when the report opens again, only to the same code', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const held = () => page.evaluate(() => window.chunks?.chunks);
  const a = '```{r}\na\n```\n';
  const text = `${a}\n\`\`\`{r}\nb\n\`\`\`\n\n${a}`;
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await post({type: 'chunkRun', id: 1, version: 1, start: text.indexOf('b\n')});
  await expect.poll(held).toMatchObject([{pending: 1}]);
  await post({type: 'chunkResult', id: 1, output: 'svar b\n', plots: ['p1']});
  await expect.poll(held).toMatchObject([{at: text.indexOf('```{r}\nb'), shows: 1, same: true, folded: false}]);
  // The code went once, with the run. An edit above moves the chunk and sends no code.
  await post({type: 'document', text: 'Ny\n' + text, crlf: false, kind: 'markdown', version: 2});
  await expect.poll(held).toMatchObject([{at: text.indexOf('```{r}\nb') + 3, shows: 1, same: true}]);
  expect((await held())[0].text).toBeUndefined();
  expect(await page.evaluate(() => window.chunks.codes)).toEqual([]);
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 3});
  await page.getByRole('button', {name: 'Clear output', exact: true}).click();
  await expect.poll(held).toEqual([]);

  const block = (code: string) => '```{r}\n' + code + '\n```';
  const kept = (id: number, code: string, at: number, more = {}) => ({
    at,
    text: block(code),
    folded: false,
    shows: [id, block(code)],
    pending: null,
    result: {id, output: `svar ${id}\r\n`, marks: [[0, 4, 1]], plots: [], ended: false},
    ...more
  });
  await post({
    type: 'chunks',
    chunks: [
      // Moved, but the only one with this text.
      kept(2, 'b', 900, {folded: true}),
      // Two chunks read the same. Only the place tells them apart.
      kept(3, 'a', text.lastIndexOf('```{r}\na')),
      kept(4, 'a', 900),
      // Edited while the report was closed.
      kept(5, 'c', 0)
    ]
  });
  await expect.poll(held).toMatchObject([
    {shows: 2, folded: true},
    {shows: 3, folded: false}
  ]);
  await expect(page.locator('#chunk-outputs section')).toHaveCount(2);
  await expect(page.locator('.output-text .warned')).toHaveText('svar');

  // A changed chunk still says so, a run goes on, and a plot from an ended session explains itself.
  await post({type: 'document', text: a + block('ny'), crlf: false, kind: 'markdown', version: 4});
  await expect(page.locator('#chunk-outputs section')).toHaveCount(0);
  const ended = {id: 6, output: '', plots: ['p9'], ended: true};
  await post({
    type: 'chunks',
    chunks: [
      kept(7, 'a', 0, {shows: null, pending: [7, block('a')], result: undefined}),
      kept(6, 'ny', a.length, {shows: [6, block('gammel')], result: ended})
    ]
  });
  await expect(page.locator('.output-plot')).toContainText('R has ended since');
  await expect(page.locator('.output-head [role=status]')).toHaveText('Chunk changed since this run');
  // A line break after the last fence is not a change of the chunk.
  await expect.poll(held).toMatchObject([{pending: 7}, {shows: 6, same: false, text: block('ny')}]);
  await post({type: 'document', text: a + block('ny') + '\nEfter', crlf: false, kind: 'markdown', version: 5});
  await expect(page.locator('#chunk-outputs section')).toHaveCount(2);
  await post({type: 'chunkResult', id: 7, output: 'færdig\n', plots: []});
  await expect(page.locator('.output-text')).toHaveText('færdig');
});

test('Show in New Window gives a chunk result its own page', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  await post({type: 'document', text: '```{r}\n1\n```\n', crlf: false, kind: 'markdown', version: 1});
  await post({type: 'chunkRun', id: 7, version: 1, start: 7});
  await post({type: 'chunkResult', id: 7, output: 'tekst\n', plots: []});
  const buttons = page.locator('.output-head button');
  await expect(buttons).toHaveCount(3);
  await page.getByRole('button', {name: 'Show in new window', exact: true}).click();
  await expect.poll(() => page.evaluate(() => window.popout?.id)).toBe(7);

  await page.goto('https://r4vs.test/?view=output');
  await expect(page.locator('#chunk-outputs')).toBeVisible();
  const section = page.locator('#chunk-outputs section');
  const result = {id: 7, output: 'ø adv\n', marks: [[2, 5, 1]], plots: ['p1', 'p2']};
  await post({type: 'popout', session: 's', result});
  await expect.poll(() => page.evaluate(() => window.chunkPlot)).toMatchObject({id: 7, plot: 'p2', session: 's'});
  // The plot fits the window, not the width of a report.
  const {height, scale} = await page.evaluate(() => window.chunkPlot);
  expect(height / scale).toBeLessThanOrEqual(page.viewportSize()!.height);
  expect(height / scale).toBeGreaterThan(480);
  await post({type: 'chunkPlot', id: 7, plot: 'p2', error: 'R is busy.', busy: true});
  await expect(page.locator('.output-plot')).toHaveText('Drawing plot…');
  await page.evaluate(() => (window.chunkPlot = undefined));
  await post({type: 'redraw'});
  await expect.poll(() => page.evaluate(() => window.chunkPlot?.plot)).toBe('p2');
  await expect(buttons.first()).toBeHidden();
  await page.getByRole('button', {name: 'R Console', exact: true}).click();
  await expect(page.locator('.warned')).toHaveText('adv');
  // Only what is not drawn is drawn when R is ready again.
  const image = await page.evaluate(async () => {
    const canvas = document.createElement('canvas');
    const png = await new Promise<Blob>(done => canvas.toBlob(blob => done(blob!)));
    return [...new Uint8Array(await png.arrayBuffer())];
  });
  const drawn = (plot: string) =>
    page.evaluate(
      ({plot, image}) => {
        const {colors} = window.chunkPlot;
        window.chunkPlot = undefined;
        window.postMessage({type: 'chunkPlot', id: 7, plot, colors, png: new Uint8Array(image)}, location.origin);
      },
      {plot, image}
    );
  const asked = () => page.evaluate(() => window.chunkPlot?.plot);
  await drawn('p2');
  await expect.poll(asked).toBe('p1');
  await drawn('p1');
  await expect(page.locator('.output-views img')).toHaveCount(2);
  await post({type: 'redraw'});
  await page.waitForTimeout(100);
  expect(await asked()).toBeUndefined();
  // A plot that failed at one size is tried again at the next.
  await page.getByRole('button', {name: 'Plot 2', exact: true}).click();
  await expect.poll(asked).toBe('p2');
  await page.evaluate(() => (window.chunkPlot = undefined));
  await post({type: 'chunkPlot', id: 7, plot: 'p2', error: 'figure margins too large'});
  await page.setViewportSize({width: 900, height: 500});
  await expect.poll(asked).toBe('p2');
  await drawn('p2');
  // R ended. The image stays and nothing is asked of the next session.
  await post({type: 'plotsLost'});
  await page.setViewportSize({width: 1024, height: 640});
  await page.waitForTimeout(400);
  expect(await asked()).toBeUndefined();
  await expect(page.locator('img.output-plot')).toBeVisible();
  // A new run of the chunk replaces it and keeps the focus on the page.
  await page.getByRole('button', {name: 'Plot 2', exact: true}).focus();
  await post({type: 'popout', session: 's', result: {id: 8, output: '', error: 'fejl', plots: []}});
  await expect(section).toHaveCount(1);
  await expect(page.locator('.output-text')).toHaveText('fejl');
  await expect(page.locator('#chunk-outputs')).toBeFocused();
  await expect(page.getByRole('status')).toHaveText('Result of command 8');
  await post({type: 'popout', session: 's', result: {id: 9, output: '', plots: []}});
  await expect(page.locator('#chunk-outputs')).toContainText('No output');
});

test('Chunk plots draw one at a time and wait for a busy R', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
    'base64'
  );
  const image = (id: number, plot: string) =>
    page.evaluate(
      ({id, plot, bytes}) =>
        window.postMessage({type: 'chunkPlot', id, plot, png: new Uint8Array(bytes), colors: window.chunkPlot.colors}),
      {id, plot, bytes: [...png]}
    );
  const request = () => page.evaluate(() => window.chunkPlot?.plot);
  const text = '```{r}\nplot(1)\n```\n\n```{r}\n2\n```\n';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  // Copilot or another view started this run.
  await post({type: 'chunkRun', id: 7, version: 1, start: text.indexOf('plot')});
  await post({type: 'chunkResult', id: 7, output: 'tekst\n', plots: ['p1', 'p2']});
  await expect.poll(request).toBe('p2');
  await expect(page.locator('.output-plot')).toHaveText('Drawing plot…');
  await post({type: 'chunkPlot', id: 7, plot: 'p2', error: 'R is busy.', busy: true});
  await page.evaluate(() => (window.chunkPlot = undefined));
  await post({type: 'state', phase: 'ready', session: 'fixture', label: 'R'});
  await expect.poll(request).toBe('p2');
  await image(7, 'p2');
  await expect(page.locator('img.output-plot')).toHaveAttribute('alt', 'Plot 2 of 2');
  await expect.poll(request).toBe('p1');
  await post({type: 'chunkPlot', id: 7, plot: 'p1', error: 'This plot is no longer available.'});
  await page.getByRole('button', {name: 'Plot 1', exact: true}).click();
  await expect(page.locator('.output-plot')).toHaveText('This plot is no longer available.');
  await page.getByRole('button', {name: 'R Console', exact: true}).click();
  await expect(page.locator('.output-text')).toHaveText('tekst');
  await expect(page.getByRole('button', {name: 'R Console', exact: true})).toBeFocused();

  // An older document version cannot place results, and a stopped run keeps the last ones.
  await post({type: 'chunkRun', id: 8, version: 0, start: text.indexOf('2\n')});
  await post({type: 'chunkResult', id: 8, output: 'forkert\n', plots: []});
  await expect(page.locator('#chunk-outputs section:not([hidden])')).toHaveCount(1);
  // Results follow the report, not the order of the runs.
  await post({type: 'document', text: 'Ny\n```{r}\n0\n```\n' + text, crlf: false, kind: 'markdown', version: 2});
  await post({type: 'chunkRun', id: 10, version: 2, start: 10});
  await post({type: 'chunkResult', id: 10, output: 'øverst\n', plots: []});
  await expect(page.locator('.output-text')).toHaveText(['øverst', 'tekst']);
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  await expect(page.locator('.output-text')).toHaveText(['tekst']);
  await post({type: 'chunkRun', id: 9, version: 1, start: text.indexOf('plot')});
  await expect(page.locator('.output-head [role=status]')).toHaveText('Running…');
  await post({type: 'finished', id: 9, status: 'stopped', durationMs: 1});
  await expect(page.locator('.output-text')).toHaveText('tekst');
  await expect(page.locator('#chunk-bands .running')).toHaveCount(0);
  // The caret's chunk names the run whose results it shows, not the one that was lost.
  const script = page.locator('#script');
  const caret = (at: number) =>
    script.evaluate((e: HTMLTextAreaElement, at) => (e.focus(), e.setSelectionRange(at, at)), at);
  const shown = () => page.evaluate(() => [window.selection.output, window.selection.stale]);
  await caret(text.indexOf('plot'));
  await expect.poll(shown).toEqual([7, false]);
  // Edited, run again and refused: the earlier results stay marked after more typing.
  await page.keyboard.type('Q');
  await expect.poll(shown).toEqual([7, true]);
  await page.locator('[data-chunk]').first().click();
  await expect(page.locator('.output-head [role=status]')).toHaveText('Running…');
  await post({type: 'rejected', session: 'fixture'});
  await caret(0);
  await page.keyboard.type('x');
  await expect(page.locator('.output-head [role=status]')).toHaveText('Chunk changed since this run');
});

test('Chunk output keeps its place while plots arrive and R restarts', async ({page}) => {
  const post = (message: object) => page.evaluate(m => window.postMessage(m, location.origin), message);
  const text = '```{r}\nplot(1)\n```\n\n```{r}\n2\n```\n';
  await post({type: 'document', text, crlf: false, kind: 'markdown', version: 1});
  const long = Array.from({length: 200}, (_, i) => `linje ${i} ${'æ'.repeat(200)}`).join('\n');
  await post({type: 'chunkRun', id: 7, version: 1, start: 7});
  await post({type: 'chunkResult', id: 7, output: long, error: 'fejl', plots: ['p1', 'p2']});
  const box = page.locator('.output-text');
  await box.evaluate(e => (e.focus(), (e.scrollTop = 300)));
  await box.hover();
  await page.mouse.wheel(150, 0);
  await expect.poll(() => box.evaluate(e => e.scrollLeft)).toBeGreaterThan(0);
  await expect.poll(() => page.evaluate(() => window.chunkPlot?.plot)).toBe('p1');
  await post({type: 'chunkPlot', id: 7, plot: 'p1', error: 'Plottet mangler.'});
  await expect.poll(() => page.evaluate(() => window.chunkPlot?.plot)).toBe('p2');
  await expect(box).toBeFocused();
  expect(await box.evaluate(e => e.scrollTop)).toBe(300);
  // A run waiting for its turn is lost with R. It cannot take the ID of the next one.
  await page.locator('[data-chunk]').first().click();
  await expect(page.locator('.output-head [role=status]')).toHaveText('Running…');
  await post({type: 'state', phase: 'restarting', session: 'fixture', label: 'R'});
  await expect(page.locator('.output-head [role=status]')).toHaveText('');
  await page.getByRole('button', {name: 'Plot 2', exact: true}).click();
  await expect(page.locator('.output-plot')).toHaveText('R ended before this plot was drawn.');
  // Cutting the first of two chunks that open alike leaves the results of the second.
  await post({type: 'chunkRun', id: 8, version: 1, start: text.indexOf('2\n')});
  await post({type: 'chunkResult', id: 8, output: 'to\n', plots: []});
  await expect(box.last()).toHaveText('to');
  await page.locator('#script').evaluate((e: HTMLTextAreaElement, end) => (e.focus(), e.setSelectionRange(0, end)), 20);
  await page.keyboard.press('Control+x');
  await expect(page.locator('#script')).toHaveValue(text.slice(20));
  await expect(box).toHaveText('to');
  await expect(page.locator('.output-head [role=status]')).toHaveText('');
});
