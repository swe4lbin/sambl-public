import type { ComponentType } from 'react';
import type { CheckHost } from './wire/snapshot';

/*
 * Parts only the private build has. The public export leaves their files out
 * (scripts/public-export/private-paths.txt), so these lookups find nothing
 * there and each part is null: the public UI has no remote check host
 * settings and no cloud worker settings. The rest of the UI asks here
 * instead of importing those files.
 */

/** CheckHostSettings.tsx: the remote check host's settings (ADR-007). */
export interface CheckHostPart {
  CheckHostSettings: ComponentType<{ live: boolean }>;
  WorkspaceCheckHostSettings: ComponentType<{ workspaceId: string; live: boolean }>;
  /** Whether the host's key is pinned: until it is, nothing runs there. */
  isPinned: (host: CheckHost) => boolean;
}

/** CloudWorkersSettings.tsx: the cloud worker settings (ADR-009). */
export interface CloudSettingsPart {
  CloudWorkersSettings: ComponentType<{ live: boolean; demo: boolean }>;
  WorkspaceCloudSettings: ComponentType<{ workspaceId: string; live: boolean }>;
}

function present<T>(modules: Record<string, T>): T | null {
  return Object.values(modules)[0] ?? null;
}

export const checkHostPart: CheckHostPart | null = present(import.meta.glob<CheckHostPart>('./CheckHostSettings.tsx', { eager: true }));
export const cloudSettingsPart: CloudSettingsPart | null = present(import.meta.glob<CloudSettingsPart>('./CloudWorkersSettings.tsx', { eager: true }));
