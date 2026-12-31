/**
 * Glue between the editors and the completion logic: builds the `complete` function an editor
 * takes. The catalog is loaded on the first completion, never before.
 */
import type { CompleteFn } from './codeeditor';
import { completeBody, type BodyRequest } from './consolebody';
import { loadCatalog } from './consolecatalog';
import type { FieldProvider } from './consolefields';

export interface BodyCompleteOptions {
  /** The request the body belongs to (read at every completion, so it follows the method and path boxes). */
  request: () => BodyRequest;
  /** True for NDJSON bodies (bulk, multi-search). */
  ndjson?: () => boolean;
  /** Field names of the index in the path; null: none offered. */
  fields?: FieldProvider | null;
}

export function createBodyComplete(opts: BodyCompleteOptions): CompleteFn {
  return async (text, pos) => {
    const catalog = await loadCatalog();
    return completeBody(catalog, opts.request(), text, pos, opts.ndjson?.() ?? false, opts.fields ?? null);
  };
}

/** A completion for an editor whose request is fixed (the ILM policy, an alias action list, a template). */
export function fixedBodyComplete(method: string, path: string): CompleteFn {
  return createBodyComplete({ request: () => ({ method, path }) });
}
