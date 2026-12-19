import init, {receive, grid_resized, source_resized, mount, mount_zoom, plot_resized} from '../out/r4vs_ui.js';

const host = acquireVsCodeApi();
window.r4vsSend = message => host.postMessage(message);
// The browser allows a clipboard write only during the click, so it starts now with an image
// the host delivers later. Rust shows the outcome.
let copying;
window.r4vsCopy = message => {
  copying?.reject(new Error('Replaced by a newer copy.'));
  const png = new Promise((resolve, reject) => (copying = {resolve, reject}));
  navigator.clipboard.write([new ClipboardItem({'image/png': png})]).then(
    () => receive({type: 'copied'}),
    error => receive({type: 'copied', error: error.message})
  );
  host.postMessage(message);
};
let session, terminal, opening;
// One object URL per plot view. The pane, Zoom and the export preview show different sizes.
const plotUrls = new Map();
let fileUrl;
const info = (message, restart = false) => {
  const bar = document.getElementById('terminal-info');
  bar.hidden = !message;
  bar.firstElementChild.textContent = message;
  bar.lastElementChild.hidden = !restart;
};

window.r4vsTerminal = async () => {
  if (terminal) return terminal.term.focus();
  if (opening) return;
  if (!session) return info('Start R in this project first.', true);
  const target = session;
  const origin = document.activeElement;
  const screen = document.getElementById('terminal-screen');
  opening = true;
  info('Starting terminal…');
  try {
    const [{Terminal}, {FitAddon}] = await Promise.all([
      import('../node_modules/@xterm/xterm/lib/xterm.mjs'),
      import('../node_modules/@xterm/addon-fit/lib/addon-fit.mjs')
    ]);
    if (session !== target || !screen.checkVisibility({visibilityProperty: true}))
      return info('Terminal was not started.', true);
    const id = crypto.randomUUID();
    const send = (action, options) => host.postMessage({type: 'terminal', id, session: target, action, ...options});
    const term = new Terminal({
      cursorStyle: 'bar',
      cursorInactiveStyle: 'none',
      scrollback: 2000,
      linkHandler: {activate() {}},
      screenReaderMode: document.body.classList.contains('vscode-using-screen-reader')
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    const theme = () => {
      const css = getComputedStyle(screen);
      term.options.theme = {background: css.backgroundColor, foreground: css.color, cursor: css.color};
      term.options.fontFamily = css.fontFamily;
      term.options.fontSize = parseFloat(css.fontSize);
    };
    theme();
    screen.replaceChildren();
    term.open(screen);
    fit.fit();
    const resize = new ResizeObserver(() => {
      if (screen.clientWidth && screen.clientHeight) fit.fit();
    });
    resize.observe(screen);
    const colors = new MutationObserver(theme);
    colors.observe(document.body, {attributes: true, attributeFilter: ['class', 'style']});
    terminal = {
      term,
      id,
      send,
      close() {
        resize.disconnect();
        colors.disconnect();
        term.dispose();
        terminal = undefined;
      }
    };
    send('open', {rows: term.rows, cols: term.cols});
    term.onResize(size => send('resize', size));
    term.onData(data => send('write', {data}));
    // Focus the new shell unless the user moved on. Switching tabs can hide the origin and
    // leave focus on the body.
    if (document.activeElement === origin || document.activeElement === document.body) term.focus();
  } catch (error) {
    info('Cannot load terminal. ' + error.message, true);
  } finally {
    opening = false;
  }
};

function onMessage({data}) {
  if (data.type === 'clipboard') {
    if (data.png) copying?.resolve(new Blob([data.png], {type: 'image/png'}));
    else copying?.reject(new Error(data.error ?? 'R returned no image.'));
    copying = undefined;
    return;
  }
  if (data.type === 'terminal') {
    if (!terminal || terminal.id !== data.id) return;
    if (data.warning) return info(data.warning);
    if (data.reason) {
      terminal.close();
      info(data.reason, true);
    } else {
      const current = terminal;
      info('');
      current.term.write(data.bytes, () => current.send('read'));
    }
    return;
  }
  if (data.type === 'plot') {
    const view = data.view ?? 'pane';
    // keep marks the image already shown as stale without sending its bytes again.
    if (data.keep) data.png = plotUrls.get(view);
    else {
      if (plotUrls.has(view)) URL.revokeObjectURL(plotUrls.get(view));
      plotUrls.delete(view);
    }
    if (data.png && !data.keep) {
      plotUrls.set(view, URL.createObjectURL(new Blob([data.png], {type: 'image/png'})));
      data.png = plotUrls.get(view);
    }
  }
  // A file tab keeps its last image while it loads or fails.
  if (data.type === 'file' && data.image) {
    if (fileUrl) URL.revokeObjectURL(fileUrl);
    fileUrl = URL.createObjectURL(new Blob([data.image], {type: data.mime}));
  }
  if (data.type === 'file') data.image = fileUrl;
  if (data.type === 'state') {
    if (terminal && session !== data.session) {
      terminal.send('close');
      terminal.close();
      info('Session changed.', true);
    }
    session = data.session;
  }
  receive(data);
}

try {
  await init();
  if (document.body.dataset.view === 'zoom') {
    mount_zoom();
    new ResizeObserver(() => plot_resized('zoom')).observe(document.getElementById('zoom-view'));
  } else {
    mount();
    new ResizeObserver(grid_resized).observe(document.getElementById('grid'));
    new ResizeObserver(source_resized).observe(document.getElementById('script'));
    new ResizeObserver(() => plot_resized('pane')).observe(document.getElementById('plot-canvas'));
    document.getElementById('restart-terminal').onclick = window.r4vsTerminal;
  }
  // VS Code changes body classes and theme variables when the color theme changes.
  // Plots draw in the editor colours, so a theme change redraws them.
  const view = document.body.dataset.view === 'zoom' ? 'zoom' : 'pane';
  const recolor = new MutationObserver(() => plot_resized(view));
  for (const node of [document.documentElement, document.body])
    recolor.observe(node, {attributes: true, attributeFilter: ['class', 'style']});
  window.addEventListener('message', onMessage);
  host.postMessage({type: 'ready'});
} catch (error) {
  document.body.textContent = 'Could not load the R4VS workbench. Rebuild the extension and reopen this editor.';
  console.error(error);
}
