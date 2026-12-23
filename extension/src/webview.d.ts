// Modules the webview loads beside or above its compiled script in out/.
declare module '*/r4vs_ui.js' {
  export default function init(): Promise<unknown>;
  export function receive(message: unknown): void;
  export function mount(): void;
  export function mount_zoom(): void;
  export function mount_output(): void;
  export function grid_resized(): void;
  export function source_resized(): void;
  export function source_settled(): void;
  export function restyle(): void;
  export function plot_resized(view: 'pane' | 'zoom' | 'output'): void;
}
declare module '*/xterm.mjs' {
  export {Terminal} from '@xterm/xterm';
}
declare module '*/addon-fit.mjs' {
  export {FitAddon} from '@xterm/addon-fit';
}
