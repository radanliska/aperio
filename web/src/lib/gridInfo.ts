import type { TileInfo } from './grid';

/** What the side panel shows: an index (slice mode) or a bucket of indices (aggregate mode). */
export type PanelInfo =
  | {
      kind: 'index';
      name: string;
      health: string | null;
      status: string;
      /** Name of the selected node column; null = the unassigned column; undefined = unknown yet. */
      node: string | null | undefined;
    }
  | {
      kind: 'bucket';
      first: string;
      last: string;
      count: number;
      red: number;
      yellow: number;
      closed: number;
      /** First unit row of the bucket (for "zoom to this range"). */
      row: number;
      nodeBucket: number;
      node: string | null | undefined;
      tile: TileInfo | null;
    };
