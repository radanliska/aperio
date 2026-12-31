/**
 * Field names of the index in the console path, for the body completion: one lazy request to
 * `GET mapping-fields?index=` per target, kept 30 seconds (the server caches 30 seconds as well),
 * shared while in flight, and at most 20 targets held. A refusal or a failure is remembered for
 * the same time, so a target the account may not read costs one request, not one per keystroke.
 */
import type { MappingFields } from '../api-types/MappingFields';
import { api, ApiError } from './api';

export interface FieldEntry {
  name: string;
  kind: string;
}

export interface FieldsResult {
  target: string;
  fields: FieldEntry[];
  /** Why there are no names, or a note about the list; empty when it is complete. */
  note: string;
  /** The account is not allowed to read the mapping (403). */
  forbidden: boolean;
}

export type FieldProvider = (target: string) => Promise<FieldsResult>;

const TTL_MS = 30_000;
const MAX_TARGETS = 20;

export function describe(r: MappingFields): string {
  if (r.refused === 'too_many_indices') {
    return `Field names are not offered: ${r.target} matches ${r.indices_total} indices (the limit is ${r.max_indices}). Use a narrower index or pattern.`;
  }
  if (r.refused === 'width_unknown') {
    return `Field names are not offered: the number of indices that ${r.target} matches could not be checked. Name one index.`;
  }
  if (r.truncated) return `Showing the first ${r.max_fields} field names of ${r.target}.`;
  return '';
}

/** A provider bound to one cluster. `onchange` is told when a result arrives (for the status line). */
export function createFieldProvider(apiBase: string, onchange?: (r: FieldsResult) => void): FieldProvider {
  const done = new Map<string, { at: number; result: FieldsResult }>();
  const pending = new Map<string, Promise<FieldsResult>>();

  async function load(target: string): Promise<FieldsResult> {
    let result: FieldsResult;
    try {
      const r = await api.get<MappingFields>(`${apiBase}/mapping-fields`, { index: target });
      result = { target, fields: r.fields, note: describe(r), forbidden: false };
    } catch (e: unknown) {
      const forbidden = e instanceof ApiError && e.status === 403;
      result = {
        target,
        fields: [],
        forbidden,
        note: forbidden
          ? `Field names are not offered: the account may not read the mapping of ${target} (index privilege view_index_metadata).`
          : `Field names of ${target} could not be loaded.`,
      };
    }
    done.set(target, { at: Date.now(), result });
    while (done.size > MAX_TARGETS) {
      const oldest = done.keys().next().value;
      if (oldest === undefined) break;
      done.delete(oldest);
    }
    pending.delete(target);
    onchange?.(result);
    return result;
  }

  return (target) => {
    const hit = done.get(target);
    if (hit && Date.now() - hit.at < TTL_MS) return Promise.resolve(hit.result);
    let running = pending.get(target);
    if (!running) {
      running = load(target);
      pending.set(target, running);
    }
    return running;
  };
}
