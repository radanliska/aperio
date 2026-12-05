/**
 * Permission verdicts of the Data explorer's buttons (ARCHITECTURE 5.25, 5.38). A control is off only
 * for a known "no"; the actions `docs.*` are part of the catalog in `access.ts`, and an id the
 * catalog does not know yet counts as unknown, so the control stays on and Elasticsearch decides.
 */
import { access } from './access.svelte';
import { isActionId } from './access';
import { DOC_ACTIONS } from './docs';

export type DocAction = keyof typeof DOC_ACTIONS;

export interface DocGate {
  disabled: boolean;
  reason: string | undefined;
  describedby: string | undefined;
}

export function docGate(kind: DocAction, scope?: string): DocGate {
  const id = DOC_ACTIONS[kind];
  if (!isActionId(id)) return { disabled: false, reason: undefined, describedby: undefined };
  return access.gate(id, scope, 'docs');
}

/** True when the catalog knows the action (so `AccessReason` can name it). */
export const docActionKnown = (kind: DocAction): boolean => isActionId(DOC_ACTIONS[kind]);
