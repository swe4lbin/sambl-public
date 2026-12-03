// Which controls each brief kind gets, the answers they send, device permissions and refusals.
import * as f from './fixtures';
import {
  actionAnswer,
  bodyPreview,
  alwaysWithheld,
  answerLabel,
  checklistAnswer,
  choiceAnswer,
  confirmQuestion,
  controlOf,
  diffStat,
  landPreview,
  landSummary,
  optionsOf,
  permit,
  refusal,
  releasePreview,
  textAnswer,
} from './model';

describe('controls by brief kind', () => {
  it.each([
    ['choice', f.choiceBrief(), 'choice'],
    ['free text', f.textBrief(), 'text'],
    ['checklist', f.checklistBrief(), 'checklist'],
    ['deploy approval', f.approvalBrief('deploy'), 'approval'],
    ['merge approval', f.approvalBrief('merge'), 'approval'],
    ['plain approval', f.approvalBrief('approval'), 'approval'],
    ['migration approval', f.approvalBrief('migration'), 'approval'],
    ['permission', f.permissionBrief(), 'permission'],
    ['land', f.landBrief(), 'land'],
    ['release', f.releaseBrief(), 'release'],
    ['credentials', f.credentialsBrief(), 'desk'],
    ['html block', f.htmlBrief(), 'desk'],
    ['ack', f.ackBrief(), 'ack'],
    ['typed actions', f.actionsBrief(), 'actions'],
  ])('%s → %s', (_name, brief, control) => {
    expect(controlOf(brief)).toBe(control);
  });

  it('treats an action brief without actions as one for the computer', () => {
    expect(controlOf({ ...f.actionsBrief(), actions: [] })).toBe('desk');
  });
});

describe('answers', () => {
  it('sends a choice with its note as text, trimmed', () => {
    expect(choiceAnswer('drop')).toEqual({ choice: 'drop' });
    expect(choiceAnswer('drop', '  only for admin jobs ')).toEqual({ choice: 'drop', text: 'only for admin jobs' });
    expect(textAnswer(' Billing first ')).toEqual({ text: 'Billing first' });
    expect(checklistAnswer(['web'])).toEqual({ checked: ['web'] });
    expect(actionAnswer('land')).toEqual({ action: 'land' });
    expect(actionAnswer('ask', 'why two repos?')).toEqual({ action: 'ask', text: 'why two repos?' });
  });

  it('labels answers for the toast', () => {
    expect(answerLabel(f.choiceBrief(), { choice: 'drop' })).toBe('Drop the cap');
    expect(answerLabel(f.landBrief(), { action: 'not-yet' })).toBe('Not yet');
    expect(answerLabel(null, { checked: ['a', 'b'] })).toBe('2 checked');
    expect(answerLabel(null, {})).toBe('OK');
  });

  it('puts the recommended option first', () => {
    expect(optionsOf(f.choiceBrief(), false).map((o) => o.id)).toEqual(['drop', 'keep']);
  });

  it('asks "Approve deploy?" on the second tap', () => {
    expect(confirmQuestion(f.approvalBrief('deploy'), 'Approve')).toBe('Approve deploy?');
    expect(confirmQuestion(f.approvalBrief('approval'), 'Approve')).toBe('Approve?');
  });
});

describe('device permissions', () => {
  it('withholds "Always allow" without terminal input, offers it with', () => {
    const brief = f.permissionBrief();
    expect(optionsOf(brief, false).map((o) => o.id)).toEqual(['allow', 'deny']);
    expect(alwaysWithheld(brief, false)).toBe(true);
    expect(optionsOf(brief, true).map((o) => o.id)).toEqual(['allow', 'always', 'deny']);
    expect(alwaysWithheld(brief, true)).toBe(false);
  });

  it('answers only while live, and never credentials on the phone', () => {
    expect(permit(f.choiceBrief(), { live: true, homeName: 'Desk' })).toEqual({ ok: true });
    expect(permit(f.choiceBrief(), { live: false, homeName: 'Desk' })).toEqual({ ok: false, reason: 'Reconnect to answer' });
    expect(permit(f.credentialsBrief(), { live: true, homeName: 'Desk' })).toEqual({ ok: false, reason: 'Needs your computer: answer it on Desk.' });
  });
});

describe('land and release previews', () => {
  it('reads the land brief table with the SHAs its Land action carries', () => {
    const repos = landPreview(f.landBrief());
    expect(repos).toEqual([
      { repo: '.', base: 'main', branches: 'main ← sambl/plan/run-1', commits: '9', files: '12', status: 'ready', baseSha: '3f2a1c0', planSha: '9b7e4d2' },
      { repo: 'acme-api', base: 'main', branches: 'main ← sambl/plan/run-1', commits: '5', files: '3', status: 'ready', baseSha: '77ac010', planSha: '01de55f' },
    ]);
    expect(landSummary(repos)).toBe('2 repos · 14 commits · ready');
    expect(landSummary([{ ...repos[0]!, status: 'base has uncommitted changes' }])).toBe('1 repo · 9 commits · 1 not ready');
  });

  it('reads what a release push sends, by branch or by SHA', () => {
    expect(releasePreview(f.releaseBrief())).toEqual([{ repo: '.', branch: 'main', from: '1111111', to: '2222222' }]);
    expect(releasePreview(f.releaseShaBrief())).toEqual([{ repo: 'acme-api', branch: 'release', from: 'abcdef0', to: 'fedcba9' }]);
  });

  it('counts a diff', () => {
    expect(diffStat('--- a\n+++ b\n-x\n+y\n+z\n ctx')).toEqual({ add: 2, del: 1 });
  });
});

describe('refusals', () => {
  it.each([
    ['rejected: brief b1 was already answered by device (device-3); the first answer stands', 'Already answered on another device', true],
    ['rejected: brief b1 was already answered by user; the first answer stands', 'Already answered on the computer', true],
    ['rejected: brief b1 was already withdrawn; the first answer stands', 'Withdrawn: the agent no longer needs an answer', true],
    ['rejected: brief b1 was already expired by timeout; the first answer stands', 'Expired before your answer arrived', true],
    ['rejected: unknown brief b1, or it was resolved', 'This brief is gone', true],
    ['not allowed from this device: "Always allow" needs "Allow terminal input" for this device; answer Allow once or Deny', 'Needs the terminal', false],
    ['not allowed from this device: turn on "Allow terminal input" for this device', 'Needs the terminal', false],
    ['not allowed from this device: only the computer running Sambl can do this', 'Only the computer can do this', false],
    ['rejected: main is at X and sambl/plan/run-1 at Y, but the confirmed preview showed A and B; preview again and confirm what you see. Nothing was changed', 'The branches moved since this preview', false],
    ['rejected: not pushed: the tips moved since the brief: x . The release brief was withdrawn; propose the release again', 'The branches moved since this preview', true],
    ['rejected: something odd', "Couldn't answer", false],
  ])('%s', (error, title, closed) => {
    const r = refusal(error);
    expect(r.title).toBe(title);
    expect(r.closed).toBe(closed);
  });

  it('keeps the daemon words for an unknown refusal', () => {
    expect(refusal('rejected: something odd').detail).toBe('something odd');
  });
});

describe('folded body', () => {
  it('keeps the first line readable: no markers, underscores kept', () => {
    expect(bodyPreview(f.approvalBrief())).toBe('Runs the staging workflow.');
    expect(bodyPreview({ ...f.ackBrief(), blocks: [{ type: 'markdown', text: '## Adds `invoice_total`\n\nmore' }] })).toBe('Adds invoice_total');
    expect(bodyPreview(f.permissionBrief())).toBe('npm test');
  });
});
