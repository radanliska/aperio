/**
 * Pure helpers of the "Assign indices" dialog of a data stream: the picker query, the selection
 * (capped like the server), the request body, and the sentences that report what happened to
 * each index. The components own the rest of the texts.
 */
import type { DataStreamAssignRequest } from '../api-types/DataStreamAssignRequest';
import type { DataStreamAssignResponse } from '../api-types/DataStreamAssignResponse';

/** Most indices one request may add (the server refuses more). */
export const MAX_ASSIGN = 100;
/** Candidates shown at a time; "Show more" asks for another page. */
export const CANDIDATE_PAGE = 20;

/** Query-string parameters of `GET data-streams/{name}/candidates`; the empty filter is left out. */
export function candidateParams(q: string, limit: number): Record<string, string | number | undefined> {
  return { q: q.trim() || undefined, limit: Math.min(Math.max(limit, 1), MAX_ASSIGN) };
}

/** The selection after a click on `name`: toggled, or `null` when adding it would pass the cap. */
export function toggled(selected: readonly string[], name: string): string[] | null {
  if (selected.includes(name)) return selected.filter((n) => n !== name);
  if (selected.length >= MAX_ASSIGN) return null;
  return [...selected, name];
}

export function assignBody(indices: readonly string[], applyPolicy: boolean): DataStreamAssignRequest {
  return { indices: [...indices], apply_policy: applyPolicy };
}

export interface AssignFailure {
  index: string;
  status: number;
  reason: string;
}

export interface AssignSummary {
  /** `ok`: everything done; `partial`: some indices failed or lack the policy; `failed`: nothing was added. */
  tone: 'ok' | 'partial' | 'failed';
  headline: string;
  /** Indices that were not added. */
  failed: AssignFailure[];
  /** Indices that were added but did not get the policy. */
  policyFailed: AssignFailure[];
  /** Indices that were added. */
  added: string[];
}

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** What to tell the user about the answer: which indices were added and which were not, and why. */
export function summarizeAssign(r: DataStreamAssignResponse): AssignSummary {
  const failed: AssignFailure[] = [];
  const policyFailed: AssignFailure[] = [];
  const added: string[] = [];
  for (const res of r.results) {
    if (res.added) added.push(res.index);
    else if (res.add_error) failed.push({ index: res.index, ...res.add_error });
    else failed.push({ index: res.index, status: 0, reason: 'Not added.' });
    if (res.policy_error) policyFailed.push({ index: res.index, ...res.policy_error });
  }
  const total = r.results.length;
  const parts: string[] = [];
  if (added.length > 0) {
    parts.push(`${plural(added.length, 'index was', 'indices were')} added to ${r.stream}`);
  }
  if (failed.length > 0) parts.push(`${plural(failed.length, 'index was', 'indices were')} not added`);
  if (r.policy && added.length > 0) {
    const ok = added.length - policyFailed.length;
    parts.push(
      policyFailed.length === 0
        ? `the policy ${r.policy} was applied to ${plural(ok, 'index', 'indices')}`
        : `the policy ${r.policy} was applied to ${ok} of ${added.length}`,
    );
  }
  const tone = added.length === 0 ? 'failed' : failed.length > 0 || policyFailed.length > 0 ? 'partial' : 'ok';
  const text = parts.join('; ');
  return {
    tone,
    headline: total === 0 ? 'Nothing was requested.' : `${text.charAt(0).toUpperCase()}${text.slice(1)}.`,
    failed,
    policyFailed,
    added,
  };
}
