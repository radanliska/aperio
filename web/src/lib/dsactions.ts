/**
 * Pure helpers of the rollover and delete dialogs of a data stream: the optional rollover
 * conditions (checked like the server checks them), the request body, and the sentence that
 * reports the answer. The components own the rest of the texts.
 */
import type { DataStreamRolloverRequest } from '../api-types/DataStreamRolloverRequest';
import type { DataStreamRolloverResponse } from '../api-types/DataStreamRolloverResponse';

export interface RolloverForm {
  maxAge: string;
  maxDocs: string;
  maxShardSize: string;
}

export function emptyRolloverForm(): RolloverForm {
  return { maxAge: '', maxDocs: '', maxShardSize: '' };
}

const TIME = /^\d{1,12}(d|h|m|s|ms|micros|nanos)$/;
const SIZE = /^(\d{1,12}|\d{1,12}\.\d{1,12})(b|kb|mb|gb|tb|pb)$/;

/** The first problem of the conditions, or null when they can be sent (all empty is fine). */
export function rolloverProblem(f: RolloverForm): string | null {
  const age = f.maxAge.trim();
  if (age !== '' && !TIME.test(age)) return 'Max age must be a time value such as 7d or 12h.';
  const docs = f.maxDocs.trim();
  if (docs !== '' && !(/^\d{1,15}$/.test(docs) && Number(docs) >= 1)) return 'Max documents must be a whole number of at least 1.';
  const size = f.maxShardSize.trim();
  if (size !== '' && !SIZE.test(size)) return 'Max primary shard size must be a size such as 50gb or 500mb.';
  return null;
}

/** True when at least one condition is filled in. */
export function hasConditions(f: RolloverForm): boolean {
  return f.maxAge.trim() !== '' || f.maxDocs.trim() !== '' || f.maxShardSize.trim() !== '';
}

export function rolloverBody(dryRun: boolean, f: RolloverForm): DataStreamRolloverRequest {
  if (!hasConditions(f)) return { dry_run: dryRun, conditions: null };
  return {
    dry_run: dryRun,
    conditions: {
      max_age: f.maxAge.trim() || null,
      max_docs: f.maxDocs.trim() === '' ? null : Number(f.maxDocs.trim()),
      max_primary_shard_size: f.maxShardSize.trim() || null,
    },
  };
}

/** One sentence for the answer of a rollover. */
export function rolloverHeadline(r: DataStreamRolloverResponse): string {
  if (r.dry_run) {
    const met = r.conditions.length === 0 || r.conditions.some((c) => c.met);
    return met
      ? `Dry run: ${r.stream} would roll over to ${r.new_index ?? 'a new index'}. Nothing was changed.`
      : `Dry run: no condition is met, so ${r.stream} would not roll over now. Nothing was changed.`;
  }
  if (!r.rolled_over) return `${r.stream} did not roll over: no condition is met.`;
  return `${r.stream} rolled over: ${r.old_index ?? 'the old write index'} is now read-only for new documents, ${r.new_index ?? 'the new index'} takes the writes.`;
}

/** The write index and generation shown in the confirmation (`null` fields while unknown). */
export function writeIndexOf(backing: readonly { name: string; write_index: boolean }[]): string | null {
  return backing.find((b) => b.write_index)?.name ?? null;
}
