/*
 * Where "Allow terminal input" is switched on, in one place: every hint in the app (terminal view,
 * Composer, the Inbox's "Needs the terminal", agent actions, new plan, Settings) says this path.
 * Only the Sambl window on the computer shows the switch; the web phone app does not.
 */

/** The switch's place, word for word as the desktop window names it. */
export const ALLOW_TERMINAL_INPUT_PATH = 'On the computer: Sambl window > Settings > Remote access > Paired devices > Allow terminal input for this iPhone';

/** A hint: what needs terminal input, then where to allow it. */
export const terminalInputHint = (what: string) => `${what} needs “Allow terminal input”. ${ALLOW_TERMINAL_INPUT_PATH}.`;
