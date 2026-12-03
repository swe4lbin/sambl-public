/**
 * TitleBar slot: window chrome behind one component so the
 * Electron/Tauri/web choice never forks the UI.
 *
 * - Drag region uses `data-tauri-drag-region` (Tauri) — NOT
 *   `-webkit-app-region` (Electron-only). No-JS fallback: the shell can
 *   also treat `.titlebar-drag` as the drag selector.
 * - macOS builds use decorations-with-overlay: native traffic lights
 *   float over `padLeft`, so no custom buttons render there.
 * - Buttons render only when the shell injects handlers (Tauri/Electron).
 *   On web they are absent — never dead chrome.
 */
type WindowIconName = 'minimize' | 'maximize' | 'close';

const WINDOW_ICON_PATHS: Record<WindowIconName, string> = {
  minimize: 'M7 12h10',
  maximize: 'M7.5 7.5h9v9h-9z',
  close: 'm8 8 8 8M16 8l-8 8',
};

function WindowIcon({ name }: { name: WindowIconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={WINDOW_ICON_PATHS[name]} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}
export interface TitleBarControls {
  onMinimize?: () => void;
  onMaximize?: () => void;
  onClose?: () => void;
}

export function TitleBar({ controls, overlayPad = false }: {
  controls?: TitleBarControls;
  overlayPad?: boolean;
}) {
  return (
    <div className="titlebar" data-tauri-drag-region>
      {overlayPad && <span className="trafficpad" />}
      <span className="titlebar-drag titlebar-grow" data-tauri-drag-region />
      {controls && (
        <span className="tbtns">
          {controls.onMinimize && <button className="ib" onClick={controls.onMinimize} title="Minimize"><WindowIcon name="minimize" /></button>}
          {controls.onMaximize && <button className="ib" onClick={controls.onMaximize} title="Maximize"><WindowIcon name="maximize" /></button>}
          {controls.onClose && <button className="ib danger" onClick={controls.onClose} title="Close"><WindowIcon name="close" /></button>}
        </span>
      )}
    </div>
  );
}
