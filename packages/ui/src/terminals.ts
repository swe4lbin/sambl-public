/*
 * Entry of the on-demand terminals chunk: xterm and its addons, PaneView (the
 * one pane-terminal registry) and the Board. Import it only through
 * terminals-lazy, so every caller shares this single module instance.
 */
export { Board } from './Board';
export { PaneView } from './PaneView';
export { PeekTerm } from './PeekTerm';
