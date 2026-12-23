import type {ITerminalOptions, Terminal} from '@xterm/xterm';
import init, {
  receive,
  grid_resized,
  source_resized,
  source_settled,
  mount,
  mount_zoom,
  mount_output,
  plot_resized,
  restyle
} from './r4vs_ui.js';

type Bytes = Uint8Array<ArrayBuffer>;
type Send = (action: string, options?: object) => void;
type PlotView = 'pane' | 'zoom' | 'output';
// Zoom and a chunk's own window have no workbench around them.
const view = (document.body.dataset.view ?? 'workbench') as 'workbench' | 'zoom' | 'output';
// VS Code's settings under editor and terminal.integrated, with their own names.
type Typography = {
  lineHeight: number;
  letterSpacing: number;
  tabSize: number;
  lineNumbers: string;
  wordWrap: string;
  wordWrapColumn: number;
  cursorStyle: string;
  cursorBlinking: string;
  cursorWidth: number;
  terminal: {
    fontFamily?: string;
    fontSize?: number;
    lineHeight?: number;
    cursorStyle?: string;
    cursorStyleInactive?: string;
    cursorBlinking?: boolean;
    cursorWidth?: number;
  } & Pick<
    ITerminalOptions,
    | 'fontWeight'
    | 'fontWeightBold'
    | 'letterSpacing'
    | 'scrollback'
    | 'minimumContrastRatio'
    | 'drawBoldTextInBrightColors'
  >;
};
// Only the messages that need the page. Rust validates and handles every other one.
type Message =
  | {type: 'terminal'; id: string; warning?: string; reason?: string; bytes?: Bytes}
  | {type: 'clipboard'; png?: Bytes; error?: string}
  | {type: 'plot'; view?: string; keep?: boolean; png?: Bytes | string}
  | {type: 'chunkPlot'; png?: Bytes | string}
  | {type: 'file'; image?: Bytes | string; mime?: string}
  | {type: 'state'; session?: string}
  | ({type: 'typography'} & Typography);

declare global {
  function acquireVsCodeApi(): {postMessage(message: unknown): void};
  // Rust calls these.
  interface Window {
    r4vsSend(message: unknown): void;
    r4vsCopy(message: unknown): void;
    r4vsTerminal(): Promise<void>;
  }
}

const host = acquireVsCodeApi();
const el = (id: string) => document.getElementById(id)!;
const imageUrl = (bytes: Bytes, type = 'image/png') => URL.createObjectURL(new Blob([bytes], {type}));
const text = (error: unknown) => (error instanceof Error ? error.message : String(error));
window.r4vsSend = message => host.postMessage(message);
// The browser allows a clipboard write only during the click, so it starts now with an image
// the host delivers later. Rust shows the outcome.
let copying: {resolve(png: Blob): void; reject(error: Error): void} | undefined;
window.r4vsCopy = message => {
  copying?.reject(new Error('Replaced by a newer copy.'));
  const png = new Promise<Blob>((resolve, reject) => (copying = {resolve, reject}));
  navigator.clipboard.write([new ClipboardItem({'image/png': png})]).then(
    () => receive({type: 'copied'}),
    error => receive({type: 'copied', error: text(error)})
  );
  host.postMessage(message);
};
let session: string | undefined;
let terminal: {term: Terminal; id: string; send: Send; theme(): void; close(): void} | undefined;
let opening = false;
// One object URL per plot view. The pane, Zoom and the export preview show different sizes.
const plotUrls = new Map<string, string>();
let fileUrl: string | undefined;
const info = (message: string, restart = false) => {
  const bar = el('terminal-info');
  bar.hidden = !message;
  bar.firstElementChild!.textContent = message;
  (bar.lastElementChild as HTMLElement).hidden = !restart;
};

const mac = /Mac/.test(navigator.platform);
let typography: Typography | undefined;
// VS Code's own rule: 0 follows the font size, below 8 is a factor and the rest is pixels.
function typeset() {
  if (!typography || view !== 'workbench') return;
  const {lineHeight, letterSpacing, tabSize, lineNumbers, cursorStyle, cursorBlinking, cursorWidth} = typography;
  const {wordWrap, wordWrapColumn} = typography;
  const style = document.documentElement.style;
  const set = (name: string, value: string) => {
    if (style.getPropertyValue(name) !== value) style.setProperty(name, value);
  };
  if (lineHeight >= 8) set('--line-height', Math.round(lineHeight) + 'px');
  else style.removeProperty('--line-height');
  set('--line-ratio', String(lineHeight > 0 && lineHeight < 8 ? lineHeight : mac ? 1.5 : 1.35));
  set('--letter-spacing', letterSpacing + 'px');
  set('--tab-size', String(tabSize));
  set('--caret-width', (cursorWidth || (cursorStyle === 'line-thin' ? 1 : 2)) + 'px');
  const editor = el('editor');
  editor.dataset.numbers = lineNumbers;
  editor.dataset.wrap = wordWrap;
  editor.classList.toggle('wrapped', wordWrap !== 'off');
  set('--wrap-column', String(wordWrapColumn));
  editor.dataset.caret = cursorStyle;
  editor.dataset.blink = cursorBlinking;
  const native = cursorStyle.startsWith('line') && cursorBlinking !== 'solid' && !cursorWidth;
  editor.classList.toggle('drawn', !native);
}
// The font also follows a VS Code zoom or theme change, which only shows in the computed style.
let fonts = '';
function refit(force = false) {
  if (view !== 'workbench') return;
  const {font} = getComputedStyle(el('script'));
  if (!force && font === fonts) return;
  fonts = font;
  restyle();
}

const camel = (color: string) => color[0]!.toLowerCase() + color.slice(1);
const ansi = ['Black', 'Red', 'Green', 'Yellow', 'Blue', 'Magenta', 'Cyan', 'White'].flatMap(c => [c, 'Bright' + c]);
const caretStyle = (style: string) => (style === 'line' ? 'bar' : style);
function terminalOptions(screen: HTMLElement): ITerminalOptions {
  const css = getComputedStyle(screen);
  const color = (name: string) => css.getPropertyValue('--vscode-' + name).trim() || undefined;
  const {fontFamily, fontSize, lineHeight, cursorStyle, cursorStyleInactive, cursorBlinking, cursorWidth, ...rest} =
    typography?.terminal ?? {};
  return {
    ...rest,
    cursorStyle: caretStyle(cursorStyle ?? 'block') as ITerminalOptions['cursorStyle'],
    cursorInactiveStyle: caretStyle(cursorStyleInactive ?? 'outline') as ITerminalOptions['cursorInactiveStyle'],
    cursorBlink: cursorBlinking ?? false,
    cursorWidth: Math.max(1, cursorWidth ?? 1),
    fontFamily: fontFamily || css.fontFamily,
    fontSize: fontSize ?? parseFloat(css.fontSize),
    lineHeight: Math.max(1, lineHeight ?? 1),
    theme: {
      background: css.backgroundColor,
      foreground: css.color,
      cursor: color('terminalCursor-foreground') ?? css.color,
      cursorAccent: color('terminalCursor-background') ?? css.backgroundColor,
      selectionBackground: color('terminal-selectionBackground'),
      selectionForeground: color('terminal-selectionForeground'),
      ...Object.fromEntries(ansi.map(name => [camel(name), color('terminal-ansi' + name)]))
    }
  };
}

window.r4vsTerminal = async () => {
  if (terminal) return terminal.term.focus();
  if (opening) return;
  if (!session) return info('Start R in this project first.', true);
  const target = session;
  const origin = document.activeElement;
  const screen = el('terminal-screen');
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
    const send: Send = (action, options) =>
      host.postMessage({type: 'terminal', id, session: target, action, ...options});
    const term = new Terminal({
      ...terminalOptions(screen),
      linkHandler: {activate() {}},
      screenReaderMode: document.body.classList.contains('vscode-using-screen-reader')
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    const theme = () => {
      Object.assign(term.options, terminalOptions(screen));
      if (screen.clientWidth && screen.clientHeight) fit.fit();
    };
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
      theme,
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
    info('Cannot load terminal. ' + text(error), true);
  } finally {
    opening = false;
  }
};

function onMessage({data}: MessageEvent<Message>) {
  if (data.type === 'typography') {
    typography = data;
    typeset();
    refit(true);
    terminal?.theme();
    return;
  }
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
      current.term.write(data.bytes ?? '', () => current.send('read'));
    }
    return;
  }
  if (data.type === 'plot') {
    const pane = data.view ?? 'pane';
    // keep marks the image already shown as stale without sending its bytes again.
    if (data.keep) data.png = plotUrls.get(pane);
    else {
      const old = plotUrls.get(pane);
      if (old) URL.revokeObjectURL(old);
      plotUrls.delete(pane);
    }
    if (typeof data.png === 'object') {
      data.png = imageUrl(data.png);
      plotUrls.set(pane, data.png);
    }
  }
  if (data.type === 'chunkPlot' && typeof data.png === 'object') data.png = imageUrl(data.png);
  // A file tab keeps its last image while it loads or fails.
  if (data.type === 'file' && typeof data.image === 'object') {
    if (fileUrl) URL.revokeObjectURL(fileUrl);
    fileUrl = imageUrl(data.image, data.mime);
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
  if (view === 'output') {
    mount_output();
    let rest: number | undefined;
    new ResizeObserver(() => {
      clearTimeout(rest);
      rest = window.setTimeout(() => plot_resized('output'), 150);
    }).observe(el('chunk-outputs'));
    plot_resized('output');
  } else if (view === 'zoom') {
    mount_zoom();
    new ResizeObserver(() => plot_resized('zoom')).observe(el('zoom-view'));
  } else {
    mount();
    new ResizeObserver(grid_resized).observe(el('grid'));
    // Rust shows the new width at once. The field, which nobody sees, follows when the drag rests.
    let rest: number | undefined;
    new ResizeObserver(() => {
      source_resized();
      clearTimeout(rest);
      rest = window.setTimeout(source_settled, 150);
    }).observe(el('source-sheet'));
    new ResizeObserver(() => plot_resized('pane')).observe(el('plot-canvas'));
    el('restart-terminal').onclick = window.r4vsTerminal;
  }
  // VS Code changes body classes and theme variables when the color theme changes.
  // Plots draw in the editor colours, so a theme change redraws them.
  const plots: PlotView = view === 'workbench' ? 'pane' : view;
  const recolor = new MutationObserver(() => {
    refit();
    plot_resized(plots);
  });
  for (const node of [document.documentElement, document.body])
    recolor.observe(node, {attributes: true, attributeFilter: ['class', 'style']});
  window.addEventListener('message', onMessage);
  host.postMessage({type: 'ready'});
} catch (error) {
  document.body.textContent = 'Could not load the R4VS workbench. Rebuild the extension and reopen this editor.';
  console.error(error);
}
