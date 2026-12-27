import * as vscode from 'vscode';

// RStudio's three panes around the files. Each is a group in VS Code's editor grid and each name a tab in it.
// The invisible end of Build keeps VS Code from giving the tab the icon of a build file.
const layoutRows = [
  {console: 'R Console', terminal: 'Terminal', jobs: 'Jobs'},
  {environment: 'Environment', history: 'History', connections: 'Connections', build: 'Build\u2060'},
  {plots: 'Plots', packages: 'Packages', help: 'Help', viewer: 'Viewer'}
] as const;
const titles = {...layoutRows[0], ...layoutRows[1], ...layoutRows[2]};
export type Pane = keyof typeof titles;
const rows = layoutRows.map(row => Object.keys(row) as Pane[]);
export const isPane = (name: unknown): name is Pane => typeof name === 'string' && Object.hasOwn(titles, name);

const viewType = 'r4vs.pane';
export const exportEditor = 'r4vs.export';
// Save Plot as Image and Zoom show a plot and are no file.
const plotTypes = [exportEditor, 'r4vs.plotZoom'];
const tabs = vscode.window.tabGroups;
const run = vscode.commands.executeCommand;
// The tab shows the last part of the address, so the address is the title.
const address = (pane: Pane) => vscode.Uri.from({scheme: 'r4vs-pane', path: '/' + titles[pane]});
const paneRows = new Map<string, {pane: Pane; row: number}>();
for (const [row, entries] of rows.entries())
  for (const pane of entries) paneRows.set(address(pane).toString(), {pane, row});
function paneInfo(tab?: vscode.Tab) {
  const input = tab?.input;
  return input instanceof vscode.TabInputCustom && input.viewType === viewType
    ? paneRows.get(input.uri.toString())
    : undefined;
}
const isPaneTab = (tab?: vscode.Tab) => paneInfo(tab) !== undefined;
const holdsPane = (group: vscode.TabGroup) => group.tabs.some(isPaneTab);
// VS Code puts a word of its own before the type of a webview.
const isPlotTab = ({input}: vscode.Tab) =>
  (input instanceof vscode.TabInputCustom || input instanceof vscode.TabInputWebview) &&
  plotTypes.some(type => input.viewType.endsWith(type));
// A group has no active tab yet while its first one opens.
const showsPlot = (group: vscode.TabGroup) => group.tabs.every(isPlotTab);
const holdsFile = (group: vscode.TabGroup) => !holdsPane(group) && !showsPlot(group);
function paneTabOf(pane: Pane) {
  for (const group of tabs.all) {
    const tab = group.tabs.find(tab => paneInfo(tab)?.pane === pane);
    if (tab) return tab;
  }
}

// Take one snapshot per layout decision. Never retain it across a command:
// VS Code can renumber groups or replace tabs while the command is in flight.
function paneLayout() {
  const groups: {group: vscode.TabGroup; counts: Map<number, number>; paneOnly: boolean}[] = [];
  const present = rows.map(() => false);
  for (const group of tabs.all) {
    const counts = new Map<number, number>();
    let paneOnly = true;
    for (const tab of group.tabs) {
      const info = paneInfo(tab);
      if (!info) {
        paneOnly = false;
        continue;
      }
      present[info.row] = true;
      counts.set(info.row, (counts.get(info.row) ?? 0) + 1);
    }
    if (counts.size) groups.push({group, counts, paneOnly});
  }

  // Prefer a pane-only group, then the one with most tabs from this row.
  // A collapsed layout needs new groups for all rows that were merged.
  const claimed = new Set<vscode.TabGroup>();
  const homes = rows.map((_, row) => {
    let best: (typeof groups)[number] | undefined;
    for (const candidate of groups) {
      const {group, counts, paneOnly} = candidate;
      if (!counts.has(row) || claimed.has(group)) continue;
      if (groups.length < rows.length ? !paneOnly || counts.size > 1 : !paneOnly && counts.size > 1) continue;
      if (!best || (paneOnly !== best.paneOnly ? paneOnly : counts.get(row)! > best.counts.get(row)!)) best = candidate;
    }
    if (best) claimed.add(best.group);
    return best?.group;
  });
  const misplaced = groups.some(({group, counts}) => counts.size > 1 || !claimed.has(group));
  return {present, homes, misplaced};
}

const lastPane = () => {
  const columns = tabs.all.filter(holdsPane).map(group => group.viewColumn);
  return columns.length ? Math.max(...columns) : Infinity;
};
/** The groups for files. They stand before the last pane, and groups in other windows come after it. */
function fileGroups() {
  const last = lastPane();
  return tabs.all.filter(group => !holdsPane(group) && group.viewColumn < last);
}

let recent: vscode.TabGroup | undefined;
/** The group with the file the user works in, also while a pane has the focus. */
export function fileGroup(): vscode.TabGroup | undefined {
  // While a file moves, the group it moves to is active and still empty.
  if (holdsFile(tabs.activeTabGroup)) return tabs.activeTabGroup;
  return recent && tabs.all.includes(recent) && holdsFile(recent) ? recent : fileGroups()[0];
}
export const fileTab = () => fileGroup()?.activeTab;

/** Whether the user sees this pane, or works in this file. */
export const isCurrent = (panel: vscode.WebviewPanel) =>
  panel.visible && (panel.viewType === viewType || panel.active || panel.viewColumn === fileGroup()?.viewColumn);

type Grid = {size?: number; groups?: Grid[]};
type Layout = {orientation: 0 | 1; groups: Grid[]};
const leaves = (grid: Grid[]): number => grid.reduce((sum, {groups}) => sum + (groups ? leaves(groups) : 1), 0);
// VS Code reports pixels. The layout command takes shares of the whole.
const shares = (grid: Grid[], total: number) => {
  const sum = grid.reduce((all, {size = 1}) => all + size, 0);
  return grid.map(({size = 1, groups}) => ({size: (sum ? size / sum : 1 / grid.length) * total, groups}));
};
const getLayout = () => run<Layout>('vscode.getEditorLayout');

const ordinals = ['First', 'Second', 'Third', 'Fourth', 'Fifth', 'Sixth', 'Seventh', 'Eighth'];
/** Tells whether the group got the focus. The user can click elsewhere meanwhile. */
async function focusGroup(column: number) {
  await run(`workbench.action.focus${ordinals[Math.min(column, ordinals.length) - 1]}EditorGroup`);
  for (let i = ordinals.length; i < column; i++) await run('workbench.action.focusNextGroup');
  return tabs.activeTabGroup.viewColumn === column;
}

// Untitled buffers have no stable file to reopen. Move the original tab,
// including any dirty notebook or custom editor, with moveActiveEditor.
function fileInput({input}: vscode.Tab) {
  if (
    input instanceof vscode.TabInputText ||
    input instanceof vscode.TabInputCustom ||
    input instanceof vscode.TabInputNotebook
  ) {
    if (input.uri.scheme === 'untitled') return;
    const type =
      input instanceof vscode.TabInputText
        ? 'default'
        : input instanceof vscode.TabInputCustom
          ? input.viewType
          : input.notebookType;
    return {uri: input.uri, type};
  }
}

async function reopen(
  tab: vscode.Tab,
  to: vscode.TabGroup,
  preserveFocus: boolean,
  {uri, type}: NonNullable<ReturnType<typeof fileInput>>
) {
  const shown = vscode.window.visibleTextEditors.find(
    ({document, viewColumn}) => viewColumn === tab.group.viewColumn && document.uri.toString() === uri.toString()
  );
  await run('vscode.openWith', uri, type, {
    viewColumn: to.viewColumn,
    preserveFocus,
    preview: tab.isPreview,
    selection: shown?.selection
  });
}

// VS Code commands address the active tab. Recheck it after each focus change
// so a click during layout recovery cannot move the user's file instead.
async function activateTab(tab: vscode.Tab) {
  if (!tab.group.tabs.includes(tab)) return false;
  if (!tab.group.isActive && !(await focusGroup(tab.group.viewColumn))) return false;
  const index = tab.group.tabs.indexOf(tab);
  if (index < 0) return false;
  if (!tab.isActive) await run('workbench.action.openEditorAtIndex', index);
  return tabs.activeTabGroup.activeTab === tab;
}

/** Moves a live tab without recreating its editor or webview. */
async function moveActiveTab(tab: vscode.Tab, to: vscode.TabGroup) {
  if (!(await activateTab(tab)) || tabs.activeTabGroup.activeTab !== tab || !tabs.all.includes(to) || tab.group === to)
    return false;
  await run('moveActiveEditor', {to: 'position', by: 'group', value: to.viewColumn});
  return tabs.activeTabGroup === to;
}

async function moveTab(tab: vscode.Tab, to: vscode.TabGroup) {
  const source = tab.group;
  if (!source.tabs.includes(tab) || !fileGroups().includes(to) || source === to) return;
  const file = fileInput(tab);
  if (!file) return moveActiveTab(tab, to);
  await reopen(tab, to, tabs.activeTabGroup.activeTab !== tab, file);
  // A successful open command alone does not establish where the editor landed.
  // The next tab event will re-evaluate a move that has not settled yet.
  if (!source.tabs.includes(tab) || tab.group !== source || !fileGroups().includes(to)) return;
  const opened = to.tabs.some(other => {
    const candidate = fileInput(other);
    return candidate?.type === file.type && candidate.uri.toString() === file.uri.toString();
  });
  if (opened) await tabs.close(tab, true);
}

/** Moves the focus from a pane to the files, where VS Code then opens the next editor. */
async function focusFiles() {
  const group = fileGroup();
  if (group && group !== tabs.activeTabGroup) await focusGroup(group.viewColumn);
}

/**
 * Keeps the panes around the files, whatever type a file has. VS Code owns the grid, the tabs and
 * their return after a restart. A pane's page loads the first time its tab shows.
 */
export class Panes implements vscode.CustomReadonlyEditorProvider {
  private panels = new Map<Pane, vscode.WebviewPanel>();
  private work: Promise<void> = Promise.resolve();
  private waiting = false;
  private hint = '';
  private hinted = new vscode.EventEmitter<vscode.Uri>();
  // Where the user is, which a file that opens among the panes does not change.
  private focus?: vscode.TabGroup;
  // Where the user was when such a file opened.
  private origin = new WeakMap<vscode.Tab, vscode.TabGroup>();

  constructor(
    private readonly connect: (pane: Pane, panel: vscode.WebviewPanel) => void,
    /** A pane became the active editor, but the user may still type in another page. */
    private readonly activated: () => void
  ) {}

  register() {
    this.changed();
    return vscode.Disposable.from(
      vscode.window.registerCustomEditorProvider(viewType, this, {webviewOptions: {retainContextWhenHidden: true}}),
      this.hinted,
      // A tab's own hover names only its title. A decoration adds a line to it and draws nothing.
      vscode.window.registerFileDecorationProvider({
        onDidChangeFileDecorations: this.hinted.event,
        provideFileDecoration: uri =>
          this.hint && uri.toString() === address('console').toString()
            ? new vscode.FileDecoration(undefined, this.hint)
            : undefined
      }),
      tabs.onDidChangeTabs(({opened}) => this.changed(opened)),
      tabs.onDidChangeTabGroups(() => this.changed())
    );
  }

  // VS Code restores pinned tabs even after automatic layout was turned off.
  closeRestored() {
    const restored = tabs.all.flatMap(group => group.tabs.filter(isPaneTab));
    if (!restored.length) return Promise.resolve();
    return this.enqueue(async () => {
      const current = restored.filter(tab => tab.group.tabs.includes(tab));
      if (current.length && !(await tabs.close(current, true)))
        throw new Error('VS Code could not close the restored R4VS panes.');
    });
  }

  /** What the hover of the Console's tab says about its session. */
  describeConsole(hint: string) {
    if (hint === this.hint) return;
    this.hint = hint;
    this.hinted.fire(address('console'));
  }

  openCustomDocument(uri: vscode.Uri) {
    return {uri, dispose() {}};
  }

  resolveCustomEditor({uri}: vscode.CustomDocument, panel: vscode.WebviewPanel) {
    const pane = paneRows.get(uri.toString())?.pane;
    if (!pane) throw new Error('Unknown R4VS pane.');
    this.panels.set(pane, panel);
    panel.onDidDispose(() => {
      if (this.panels.get(pane) === panel) this.panels.delete(pane);
    });
    this.connect(pane, panel);
  }

  /** Brings a tab to the front of its pane. */
  async show(pane: Pane, focus = false) {
    if (!paneTabOf(pane)) await this.arrange();
    // A column is only a number, so the groups must not change between reading and using it.
    return this.enqueue(async () => {
      const panel = this.panels.get(pane);
      if (panel?.visible && !focus) return;
      const group = paneTabOf(pane)?.group;
      // Reveal leaves the active group alone, which opening does not.
      if (panel) panel.reveal(group?.viewColumn, !focus);
      else {
        await this.open(pane, group?.viewColumn, {preserveFocus: !focus});
        if (!focus) this.activated();
      }
    });
  }

  /**
   * The keyboard left a pane. If it went to Chat, Explorer or Quick Open, the pane is still the active
   * editor and VS Code would open the next file in it. This makes the file active and leaves the keyboard.
   */
  leave(panel: vscode.WebviewPanel) {
    return this.enqueue(async () => {
      const tab = fileTab();
      if (!panel.active || !tab) return;
      const file = fileInput(tab);
      if (file) await reopen(tab, tab.group, true, file);
    });
  }

  /** Opens Save Plot as Image in VS Code's modal, over the whole window. */
  openExport() {
    const uri = vscode.Uri.from({scheme: exportEditor, path: 'Plots/Save Plot as Image'});
    return this.enqueue(async () => {
      // No public API opens a modal editor. -4 is VS Code's own name for the group, and this private
      // command is explicitly allowed here. A window of its own takes over where it does not work.
      const modal = run('_workbench.openWith', uri, exportEditor, [-4, {}]);
      await modal.then(undefined, () => run('vscode.openWith', uri, exportEditor));
      const inWindow = leaves((await getLayout()).groups) >= tabs.activeTabGroup.viewColumn;
      if (inWindow && showsPlot(tabs.activeTabGroup)) await run('workbench.action.moveEditorToNewWindow');
    });
  }

  async focusFiles() {
    await this.work;
    await focusFiles();
  }

  /**
   * Adds the panes that are missing, separates any rows that were merged or dragged across groups,
   * and leaves the user's own split of the files as it is. Tells whether the window had none of them.
   */
  arrange() {
    return this.enqueue(async () => {
      const {present, homes} = paneLayout();
      const targets = await this.separate(
        rows.map(() => true),
        homes
      );
      for (const [i, row] of rows.entries()) {
        const target = targets[i];
        if (!target || !tabs.all.includes(target)) continue;
        for (const [j, pane] of row.entries())
          if (!paneTabOf(pane))
            await this.open(pane, target.viewColumn, {preserveFocus: true, background: j > 0 || !!homes[i]});
      }
      // A pinned tab stays when the user closes a tab or all of them.
      for (const {pane} of paneRows.values()) await run('workbench.action.pinEditor', address(pane));
      return !present.some(Boolean);
    });
  }

  /**
   * Ensures each needed row has its own group and moves any misplaced pane tabs back to their row
   * without recreating their webviews or terminal processes.
   */
  private async separate(needed: boolean[], homes: (vscode.TabGroup | undefined)[]) {
    const targets: (vscode.TabGroup | undefined)[] = [...homes];
    const [lower, upper, output] = targets;
    const byColumn = (column: number) => tabs.all.find(group => group.viewColumn === column);
    const add = async (row: number, beside: vscode.TabGroup | undefined, command: string) => {
      const anchor = beside ?? byColumn(1);
      if (
        !anchor ||
        !tabs.all.includes(anchor) ||
        !(await focusGroup(anchor.viewColumn)) ||
        tabs.activeTabGroup !== anchor
      )
        return;
      await run(command);
      targets[row] = tabs.activeTabGroup;
    };
    const addRow = async (row: number) => {
      if (row === 0) await add(0, fileGroup(), 'workbench.action.newGroupBelow');
      else if (row === 1)
        await add(
          1,
          targets[2] ?? fileGroup(),
          targets[2] ? 'workbench.action.newGroupAbove' : 'workbench.action.newGroupRight'
        );
      else
        await add(
          2,
          targets[1] ?? fileGroup(),
          targets[1] ? 'workbench.action.newGroupBelow' : 'workbench.action.newGroupRight'
        );
    };
    const normalizeRow = new Set<number>();
    if (!upper && !output && needed[1] && needed[2]) {
      const {orientation, groups: now} = await getLayout();
      // Preserve every existing leaf when wrapping into the left column, including a single
      // horizontal wrapper that already holds a vertical stack.
      let left =
        orientation === 1
          ? now
          : now.length === 1 && now[0]?.groups
            ? now[0].groups
            : now.length > 1
              ? [{groups: now}]
              : [{}];
      const count = leaves(left);
      const addLower = needed[0] && !lower;
      const paneGroups = tabs.all.filter(holdsPane);
      const reuseCollapsedLower =
        addLower &&
        count >= 2 &&
        paneGroups.length === 1 &&
        paneGroups[0]!.viewColumn === count &&
        paneGroups[0]!.tabs.every(isPaneTab);
      if (reuseCollapsedLower) {
        // Place existing file groups on top-left and reuse the single collapsed pane-only group directly
        // as the bottom-left R Console group so no temporary 5th group or horizontal pane split is created.
        const topFiles = count === 2 ? {} : {groups: Array.from({length: count - 1}, () => ({}))};
        left = [{size: 0.65, ...topFiles}, {size: 0.35}];
      } else if (addLower) left = [...shares(left, 0.65), {size: 0.35}];
      else left = shares(left, 1);
      await run('vscode.setEditorLayout', {
        orientation: 0,
        groups: [
          {size: 0.66, groups: left},
          {size: 0.34, groups: [{size: 0.5}, {size: 0.5}]}
        ]
      });
      if (reuseCollapsedLower) {
        targets[0] = byColumn(count);
        targets[1] = byColumn(count + 1);
        targets[2] = byColumn(count + 2);
        normalizeRow.add(0);
      } else {
        const first = count + 1;
        if (addLower) {
          targets[0] = byColumn(first);
          targets[1] = byColumn(first + 1);
          targets[2] = byColumn(first + 2);
        } else {
          targets[1] = byColumn(first);
          targets[2] = byColumn(first + 1);
        }
      }
    } else {
      if (needed[0] && !targets[0]) await addRow(0);
      if (needed[1] && !targets[1]) await addRow(1);
      if (needed[2] && !targets[2]) await addRow(2);
    }
    const activeBefore = tabs.activeTabGroup.activeTab;
    let moved = false;
    for (const [i, row] of rows.entries()) {
      if (!needed[i]) continue;
      if (!targets[i] || !tabs.all.includes(targets[i]!)) await addRow(i);
      const target = targets[i];
      if (!target || !tabs.all.includes(target)) continue;
      let rowMoved = normalizeRow.has(i);
      for (const pane of row) {
        const tab = paneTabOf(pane);
        if (!tab || tab.group === target || !(await moveActiveTab(tab, target))) continue;
        if (paneInfo(target.activeTab)?.pane !== pane) continue;
        await run('workbench.action.pinEditor', address(pane));
        rowMoved = true;
        moved = true;
      }
      if (!rowMoved) continue;
      // Only reorder a recovered row. Leave intact groups and their active tabs alone.
      if (!tabs.all.includes(target)) continue;
      const actual = target.tabs.map(tab => paneInfo(tab)?.pane);
      const present = row.filter(pane => actual.includes(pane));
      if (present.some((pane, index) => actual[index] !== pane)) {
        for (const pane of present) {
          const tab = paneTabOf(pane);
          if (!tab || tab.group !== target || !(await activateTab(tab))) break;
          if (tabs.activeTabGroup.activeTab !== tab) break;
          await run('moveActiveEditor', {to: 'last', by: 'tab'});
        }
      }
      const primary = paneTabOf(row[0]!);
      if (primary && primary.group === target && !primary.isActive && target.tabs.every(isPaneTab))
        await activateTab(primary);
    }
    if (moved && activeBefore && !isPaneTab(activeBefore) && activeBefore.group.tabs.includes(activeBefore))
      await focusGroup(activeBefore.group.viewColumn);
    return targets;
  }

  private async open(pane: Pane, viewColumn: number | undefined, options: object) {
    await run('vscode.openWith', address(pane), viewType, {viewColumn, preview: false, ...options});
  }

  private enqueue<T>(job: () => Promise<T>) {
    const done = this.work.then(job);
    this.work = done.then(
      () => {},
      () => {}
    );
    return done;
  }

  private changed(opened: readonly vscode.Tab[] = []) {
    for (const tab of opened) if (this.focus) this.origin.set(tab, this.focus);
    const group = tabs.activeTabGroup;
    if (holdsFile(group)) recent = group;
    if (!holdsPane(group) || isPaneTab(group.activeTab)) this.focus = group;
    if (this.waiting) return;
    this.waiting = true;
    void this.enqueue(async () => {
      this.waiting = false;
      await this.settle();
    }).catch(error => console.error('R4VS panes', error));
  }

  // VS Code opens a file in the group with the focus and removes the group whose last file closes.
  // When the user moves the focus meanwhile, this stops, and that change starts it again.
  private async settle() {
    const {present, homes, misplaced} = paneLayout();
    if (!present.some(Boolean)) return;
    if (misplaced) await this.separate(present, homes);
    if (!tabs.all.some(holdsPane)) return;
    if (!fileGroups().length) {
      const console = tabs.all.find(group => group.tabs.some(tab => paneInfo(tab)?.row === 0));
      const beside = console ?? tabs.all.find(holdsPane)!;
      if (!(await focusGroup(beside.viewColumn))) return;
      await run(console ? 'workbench.action.newGroupAbove' : 'workbench.action.newGroupLeft');
      const layout = await getLayout();
      const column = layout.orientation === 1 ? layout.groups : layout.groups[0]?.groups;
      if (console && column?.length === 2) {
        const total = column[0]!.size! + column[1]!.size!;
        column[0]!.size = total * 0.65;
        column[1]!.size = total * 0.35;
        await run('vscode.setEditorLayout', layout);
      }
    }
    const lost = tabs.all.filter(holdsPane).flatMap(group => group.tabs.filter(tab => !isPaneTab(tab)));
    const last = lastPane();
    const beyond = tabs.all.filter(group => group.viewColumn > last);
    if (beyond.length) {
      // The layout is that of the window in use. The groups of other windows come after this one's.
      const count = leaves((await getLayout()).groups);
      if (count >= tabs.activeTabGroup.viewColumn)
        lost.push(...beyond.filter(group => group.viewColumn <= count).flatMap(group => group.tabs));
    }
    if (!lost.length || !fileGroups().length) return;
    const back = lost.includes(tabs.activeTabGroup.activeTab!) ? undefined : this.focus;
    let side: vscode.TabGroup | undefined;
    for (const tab of lost) {
      const files = fileGroups();
      const from = this.origin.get(tab);
      // From a file VS Code uses the pane beside it for Open to the Side. The files get a side of their own.
      if (!side && from && files.includes(from)) {
        if (!(await focusGroup(from.viewColumn))) return;
        await run('workbench.action.newGroupRight');
        side = tabs.activeTabGroup;
        // The focus was elsewhere after all. The closed group starts this again.
        if (!side.tabs.length && !fileGroups().includes(side)) return void (await tabs.close(side));
      }
      const target = side ?? files.find(candidate => candidate === recent) ?? files[0];
      if (!target) return;
      await moveTab(tab, target);
    }
    if (side && !side.tabs.length) await tabs.close(side);
    if (back && tabs.all.includes(back)) await focusGroup(back.viewColumn);
  }
}
