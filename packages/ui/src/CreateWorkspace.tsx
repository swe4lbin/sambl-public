import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { usePool } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { BranchPicker } from './BranchPicker';
import { suggestedBranch, useRepoBranches, type BranchInfo, type RepoBranchList } from './branch-model';
import { WORKSPACE_NAME_MAX, workspaceKey, type PlanSettings } from './runs-model';
import type { RepoBase } from './wire/snapshot';
import { PlanSliderFields, newPlanSettings, useSliderContext } from './CreatePlanDialog';

/**
 * Create-workspace overlay: folder + optional name. Desktop may offer a
 * native picker; browser/dev types the path. Submit posts `run-create`;
 * runId lands from the next snapshot, never an optimistic row. The name
 * titles the first plan and, like `sambl up --name`, becomes the display
 * name (`workspace_name`) of a new workspace; an existing one keeps its own.
 * The plan sliders set the first plan's settings; a folder that is already
 * a workspace starts them at its defaults.
 */
export function CreateWorkspace() {
  const open = usePool((s) => s.workspaceOpen);
  // Mounted only while open: every hook runs on every render, and fields start empty.
  return open ? <CreateWorkspaceDialog /> : null;
}

function CreateWorkspaceDialog() {
  const err = usePool((s) => s.workspaceError);
  const conn = usePool((s) => s.conn);
  const [root, setRoot] = useState('');
  const [name, setName] = useState('');
  const [settings, setSettings] = useState<PlanSettings>(() => newPlanSettings());
  const [slidersTouched, setSlidersTouched] = useState(false);
  const rootRef = useRef<HTMLInputElement>(null);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const close = useCallback(() => usePool.getState().setWorkspace(false), []);
  const dialogRef = useDialogFocus<HTMLDivElement>(true, close);

  const trimmed = root.trim().replace(/[\\/]+$/, '');
  const cut = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  const base = cut >= 0 ? trimmed.slice(cut + 1) : trimmed;
  const title = name.trim() || base;
  // An existing workspace at this folder: its slider defaults and testing layer.
  const typedKey = trimmed ? workspaceKey(trimmed, '') : null;
  const existingId = usePool((s) => (typedKey && s.runs.some((run) => workspaceKey(run.root, run.id) === typedKey) ? typedKey : null));
  const existingDefaults = usePool((s) => (existingId ? s.workspaceSliderDefaults[existingId] : undefined));
  const sliderContext = useSliderContext(existingId);
  useEffect(() => {
    if (!slidersTouched) setSettings(newPlanSettings(existingDefaults));
  }, [existingDefaults, slidersTouched]);
  const can = conn === 'live' && trimmed.length > 0;
  const branches = useRepoBranches(trimmed ? { root: trimmed } : null, { delayMs: 350, enabled: conn === 'live' || conn === 'demo' });
  // Picks per repo; a repo without one uses its suggested branch.
  const [picks, setPicks] = useState<Record<string, { root: string; branch: BranchInfo }>>({});
  const repos = branches.status === 'ready' ? branches.listing.repos : [];
  const chosen = (repo: RepoBranchList): BranchInfo | undefined => {
    const pick = picks[repo.repo];
    if (pick && pick.root === trimmed) return pick.branch;
    const suggested = suggestedBranch(repo);
    return repo.branches.find((branch) => branch.name === suggested);
  };
  const baseBranches = (): RepoBase[] => repos.flatMap((repo) => {
    const branch = repo.error ? undefined : chosen(repo);
    return branch ? [{ repo: repo.repo, base_branch: branch.name, ...(branch.remote_only ? { create_local: true } : {}) }] : [];
  });

  const submit = () => {
    if (!can) return;
    const bases = baseBranches();
    const workspaceName = name.trim();
    void usePool.getState().createRun(title, trimmed, bases.length ? bases : undefined, undefined, workspaceName || undefined, settings.testing, settings);
  };
  // Enter is consumed: if submitting ever closes the dialog synchronously, the
  // same keypress must not activate the button focus is restored to.
  const onFieldKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') { e.preventDefault(); submit(); }
  };
  const browse = async () => {
    setPickerError(null);
    if ((globalThis as typeof globalThis & { isTauri?: boolean }).isTauri !== true) {
      setPickerError('Folder picker is available in the desktop app; enter a path manually.');
      return;
    }

    try {
      // Loaded on demand, like the Sidebar's confirm(), so the plugin stays in its own chunk.
      const { open: openDialog } = await import('@tauri-apps/plugin-dialog');
      const picked = await openDialog({
        directory: true,
        multiple: false,
        title: 'Choose workspace folder',
      });
      if (typeof picked === 'string') {
        setRoot(picked);
        queueMicrotask(() => rootRef.current?.focus());
      }
    } catch {
      setPickerError('Folder picker could not be opened. Enter a path manually.');
    }
  };

  return (
    <div className="scrim" onClick={close}>
      <div ref={dialogRef} className="pal wsform pd-wsform" onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-labelledby="workspace-title">
        <div id="workspace-title" className="wsform-h">New workspace</div>
        <label className="wsform-f">
          Folder
          <span className="wsform-row">
            <input
              ref={rootRef}
              value={root}
              placeholder="C:\\src\\project"
              onChange={(e) => setRoot(e.target.value)}
              onKeyDown={onFieldKey}
            />
            <button
              type="button"
              className="btn sm ghost"
              title="Choose a workspace folder"
              onClick={() => { void browse(); }}
            >
              Browse
            </button>
          </span>
        </label>
        <label className="wsform-f">
          Name
          <input
            value={name}
            maxLength={WORKSPACE_NAME_MAX}
            placeholder={base || 'folder name'}
            aria-describedby="workspace-name-hint"
            onChange={(e) => setName(e.target.value)}
            onKeyDown={onFieldKey}
          />
          <small id="workspace-name-hint" className="wsform-hint">
            Names the workspace and its first plan; empty uses the folder name. A folder that is already a workspace keeps its name.
          </small>
        </label>
        {trimmed && branches.status !== 'idle' && (
          <div className="wsform-bases" aria-busy={branches.status === 'loading' || undefined}>
            {branches.status === 'loading' && <p className="wsform-hint" role="status">Looking for Git repositories…</p>}
            {branches.status === 'error' && (
              <p className="wsform-hint" role="status">
                Branches could not be loaded: {branches.error}. The default base branch is optional; you can create the workspace now and choose it later in Settings.
              </p>
            )}
            {branches.status === 'ready' && !repos.length && (
              <p className="wsform-hint" role="status">No Git repository was found in this folder, so plans here have no base branch.</p>
            )}
            {repos.map((repo) => {
              const fieldId = `ws-base-${repo.repo || 'root'}`;
              const current = chosen(repo);
              return (
                <div key={repo.repo} className="wsform-f wsform-base" data-repo={repo.repo}>
                  <span id={`${fieldId}-label`}>Default base branch{repo.repo ? ` · ${repo.repo}` : ''}</span>
                  {repo.error
                    ? <p className="wsform-hint">Branches of {repo.repo || 'this repo'} could not be read: {repo.error}. It stays optional.</p>
                    : <BranchPicker id={fieldId} labelledBy={`${fieldId}-label`} branches={repo.branches} value={current?.name ?? null}
                        placeholder="Choose later"
                        onChange={(choice) => { if (choice.kind === 'branch') setPicks((all) => ({ ...all, [repo.repo]: { root: trimmed, branch: choice.branch } })); }} />}
                </div>
              );
            })}
            {repos.length > 0 && <p className="wsform-hint">Plans fork from this branch and land into it unless a plan chooses its own.</p>}
          </div>
        )}
        <div className="wsform-sliders" role="group" aria-label="First plan">
          <PlanSliderFields settings={settings} context={sliderContext} idPrefix="ws-plan" onChange={(next) => { setSlidersTouched(true); setSettings(next); }} />
        </div>
        {err && <div className="wsform-err">{err}</div>}
        {pickerError && <div className="wsform-err">{pickerError}</div>}
        {conn !== 'live' && <div className="wsform-err">Needs a live daemon — run sambl up.</div>}
        <div className="wsform-a">
          <button className="btn sm ghost" onClick={close}>Cancel</button>
          <button className="btn p sm" disabled={!can} onClick={submit}>Create</button>
        </div>
      </div>
    </div>
  );
}
