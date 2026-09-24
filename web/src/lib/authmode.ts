import type { AccountCheck } from '../api-types/AccountCheck';
import type { ClusterAuthMode } from '../api-types/ClusterAuthMode';

/** The mode the Connect form preselects: the user's pick, else `login` when the server has an application login, else `basic`. */
export function effectiveAuthChoice(pick: ClusterAuthMode | null, loginRequired: boolean): ClusterAuthMode {
  if (pick === 'login' && !loginRequired) return 'basic'; // `login` is a 400 without an application login
  return pick ?? (loginRequired ? 'login' : 'basic');
}

/** Short text (never color only) and tooltip of the auth badge of a predefined cluster. */
export function authBadge(mode: ClusterAuthMode): { text: string; title: string } {
  switch (mode) {
    case 'login':
      return { text: 'login', title: 'Uses the application login' };
    case 'basic':
      return { text: 'account', title: 'Asks for an account of this cluster' };
    case 'none':
      return { text: 'no auth', title: 'Elasticsearch without security: no credentials' };
  }
}

/** The account check applies only to an account typed for the cluster (mode `basic`). */
export function accountCheckApplies(mode: ClusterAuthMode): boolean {
  return mode === 'basic';
}

/** The `auth_check` of the connect request: sent only when it is `root` and applies (the server refuses it otherwise). */
export function accountCheckForRequest(mode: ClusterAuthMode, pick: AccountCheck): AccountCheck | undefined {
  return accountCheckApplies(mode) && pick === 'root' ? 'root' : undefined;
}
