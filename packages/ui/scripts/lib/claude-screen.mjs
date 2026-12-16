// Reading a real Claude Code pane in e2e scripts.

/**
 * Claude Code's footer once its prompt is up: "⏵⏵ auto mode on (shift+tab to cycle)",
 * "⏸ manual mode on", "⏵⏵ bypass permissions on", ... Match the mode label, not the
 * "? for shortcuts" hint: Claude Code drops that hint when a statusLine is configured, and Sambl
 * gives its Claude panes the usage statusLine (docs/daemon-ops.md, "Claude usage"), so default
 * mode shows only "⏸ manual mode on".
 */
export const CLAUDE_READY = /for shortcuts|shift\+tab|mode on|bypass permissions/i;
