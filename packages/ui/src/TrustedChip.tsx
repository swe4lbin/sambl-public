import { trustAcceptedDetail } from './sessions-model';

/** Sambl answered Claude Code's folder trust prompt in this pane: when, and for which folder. */
export function TrustedChip({ trust }: { trust: { folder: string; at: string } }) {
  const detail = trustAcceptedDetail(trust);
  return <span className="pane-role pane-trust" title={detail} aria-label={detail}>Folder trusted</span>;
}
