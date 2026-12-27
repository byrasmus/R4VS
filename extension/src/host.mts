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
// The whole workbench, a view of a file, one pane by its name, or a window of its own.
const view = document.body.dataset.view ?? 'workbench';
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
  | {type: 'typing'}
  | {type: 'chunkPlot'; png?: Bytes | string}
  | {type: 'state'; session?: string}
  | ({type: 'typography'} & Typography);

declare global {
  function acquireVsCodeApi(): {postMessage(message: unknown): void};
  // Rust calls these.
  interface Window {
    r4vsSend(message: unknown): void;
    r4vsCopy(message: unknown): void;
    r4vsTerminal(): Promise<void>;
    r4vsFind(
      pattern: string,
      fallback: string | undefined,
      ignoreCase: boolean,
      perLine: boolean,
      expectedLen: number
    ): {ranges: Uint32Array; empty: boolean} | null | undefined;
    r4vsFindGroups(
      pattern: string,
      fallback: string | undefined,
      ignoreCase: boolean,
      perLine: boolean,
      expectedLen: number,
      ranges: Uint32Array
    ): string[][] | null;
  }
}

const host = acquireVsCodeApi();
const el = (id: string) => document.getElementById(id)!;
const imageUrl = (bytes: Bytes) => URL.createObjectURL(new Blob([bytes], {type: 'image/png'}));
const text = (error: unknown) => (error instanceof Error ? error.message : String(error));
window.r4vsSend = message => host.postMessage(message);

function compileFind(pattern: string, fallback: string | undefined, ignoreCase: boolean): RegExp | null {
  const ci = ignoreCase ? 'i' : '';
  try {
    return new RegExp(pattern, 'gmu' + ci);
  } catch {
    if (fallback === undefined) return null;
    try {
      return new RegExp(fallback, 'gm' + ci);
    } catch {
      return null;
    }
  }
}

const splitsSurrogate = (s: string, i: number) =>
  i > 0 && i < s.length && (s.charCodeAt(i - 1) & 0xfc00) === 0xd800 && (s.charCodeAt(i) & 0xfc00) === 0xdc00;

function scanRegex(
  re: RegExp,
  text: string,
  perLine: boolean,
  from: number,
  limit: number,
  onMatch: (start: number, end: number, match: RegExpExecArray) => boolean | void
): boolean {
  let empty = false;
  const unicode = re.unicode;
  const scanSlice = (base: number, slice: string): boolean => {
    re.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = re.exec(slice)) !== null) {
      const start = match.index;
      const len = match[0].length;
      const end = start + len;
      if (len === 0) {
        if (!splitsSurrogate(slice, start)) empty = true;
        const step = unicode && (slice.codePointAt(start) ?? 0) > 0xffff ? 2 : 1;
        if (start + step > slice.length) break;
        re.lastIndex = start + step;
        continue;
      }
      if (!unicode) {
        if (splitsSurrogate(slice, start) || splitsSurrogate(slice, end)) {
          re.lastIndex = start + 1;
          continue;
        }
        let broken = false;
        for (let i = 1; i < match.length; i++) {
          const group = match[i];
          if (group !== undefined && !group.isWellFormed()) {
            broken = true;
            break;
          }
        }
        if (broken) continue;
      }
      if (onMatch(base + start, base + end, match) === false) return false;
    }
    return true;
  };
  if (!perLine) {
    scanSlice(0, text);
    return empty;
  }
  let pos = from;
  while (pos <= limit) {
    const nl = text.indexOf('\n', pos);
    const end = nl < 0 ? text.length : nl;
    if (!scanSlice(pos, text.slice(pos, end))) break;
    if (nl < 0) break;
    pos = nl + 1;
  }
  return empty;
}

window.r4vsFind = (pattern, fallback, ignoreCase, perLine, expectedLen) => {
  const re = compileFind(pattern, fallback, ignoreCase);
  if (!re) return null;
  const text = (el('script') as HTMLTextAreaElement).value;
  if (text.length !== expectedLen) return undefined;
  const out: number[] = [];
  const empty = scanRegex(re, text, perLine, 0, text.length, (start, end) => {
    out.push(start, end);
  });
  return {ranges: new Uint32Array(out), empty};
};

window.r4vsFindGroups = (pattern, fallback, ignoreCase, perLine, expectedLen, ranges) => {
  const re = compileFind(pattern, fallback, ignoreCase);
  if (!re || ranges.length === 0) return null;
  const text = (el('script') as HTMLTextAreaElement).value;
  if (text.length !== expectedLen) return null;
  const from = perLine ? (ranges[0]! === 0 ? 0 : text.lastIndexOf('\n', ranges[0]! - 1) + 1) : 0;
  const limit = perLine ? ranges[ranges.length - 1]! : text.length;
  const out: string[][] = [];
  let cursor = 0;
  scanRegex(re, text, perLine, from, limit, (start, end, match) => {
    const wantStart = ranges[cursor]!;
    const wantEnd = ranges[cursor + 1]!;
    if (wantStart < start || (wantStart === start && wantEnd < end)) return false;
    if (wantStart === start && wantEnd === end) {
      out.push(Array.from(match, g => g ?? ''));
      cursor += 2;
      if (cursor >= ranges.length) return false;
    }
  });
  return out;
};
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
  if (!typography || !['workbench', 'source', 'console', 'terminal'].includes(view)) return;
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
  if (view !== 'workbench' && view !== 'source') return;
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
    if (session !== target) return info('Terminal was not started.', true);
    if (el('terminal').hidden) return info('');
    if (!screen.checkVisibility({visibilityProperty: true})) return info('Terminal was not started.', true);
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
  if (data.type === 'typing') {
    if (document.hasFocus()) host.postMessage({type: 'typing'});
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
    if (view === 'workbench' || view === 'data') new ResizeObserver(grid_resized).observe(el('grid'));
    if (view === 'workbench' || view === 'source') {
      // Rust shows the new width at once. The field, which nobody sees, follows when the drag rests.
      let rest: number | undefined;
      new ResizeObserver(() => {
        source_resized();
        clearTimeout(rest);
        rest = window.setTimeout(source_settled, 150);
      }).observe(el('source-sheet'));
      if (view === 'source') plot_resized('output');
    }
    if (view === 'workbench' || view === 'plots')
      new ResizeObserver(() => plot_resized('pane')).observe(el('plot-canvas'));
    if (view === 'workbench' || view === 'terminal') el('restart-terminal').onclick = window.r4vsTerminal;
  }
  // VS Code changes body classes and theme variables when the color theme changes.
  // Plots draw in the editor colours, so a theme change redraws them.
  const plots: PlotView | undefined =
    view === 'workbench' || view === 'plots'
      ? 'pane'
      : view === 'source' || view === 'output'
        ? 'output'
        : view === 'zoom'
          ? 'zoom'
          : undefined;
  if (plots || view === 'source') {
    const recolor = new MutationObserver(() => {
      refit();
      if (plots) plot_resized(plots);
    });
    for (const node of [document.documentElement, document.body])
      recolor.observe(node, {attributes: true, attributeFilter: ['class', 'style']});
  }
  window.addEventListener('message', onMessage);
  window.addEventListener('blur', () => host.postMessage({type: 'left'}));
  host.postMessage({type: 'ready'});
} catch (error) {
  document.body.textContent = 'Could not load the R4VS workbench. Rebuild the extension and reopen this editor.';
  console.error(error);
}
