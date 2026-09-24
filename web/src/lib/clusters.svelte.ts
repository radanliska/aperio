import type { ClusterAuthMode } from '../api-types/ClusterAuthMode';
import type { ClusterInfo } from '../api-types/ClusterInfo';
import type { ClustersResponse } from '../api-types/ClustersResponse';
import { api } from './api';

class Clusters {
  data = $state.raw<ClustersResponse | null>(null);
  error = $state.raw<unknown>(null);
  loading = $state(false);
  private controller: AbortController | undefined;
  private pending: Promise<void> | undefined;

  /** Loads the list unless it is there; waits for a load in flight. Throws the load error. */
  async ensureLoaded(): Promise<void> {
    // A load that a newer one aborted leaves no data and no error: wait for the newer one.
    for (let i = 0; i < 3 && !this.data; i++) {
      await (this.pending ?? this.load());
      if (this.error) break;
    }
    if (!this.data) throw this.error ?? new Error('The cluster list could not be loaded.');
  }

  load(): Promise<void> {
    const p = this.doLoad().finally(() => {
      if (this.pending === p) this.pending = undefined;
    });
    this.pending = p;
    return p;
  }

  private async doLoad(): Promise<void> {
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    this.loading = true;
    this.error = null;
    try {
      this.data = await api.get<ClustersResponse>('api/clusters', undefined, controller.signal);
    } catch (e) {
      if (controller.signal.aborted) return;
      this.error = e;
    } finally {
      if (this.controller === controller) this.loading = false;
    }
  }

  nameOf(id: string): string | undefined {
    return this.info(id)?.name;
  }

  /** The predefined cluster with this id (typed URLs, `m.<token>`, are not in the list). */
  info(id: string): ClusterInfo | undefined {
    return this.data?.clusters.find((c) => c.id === id);
  }

  /** Credentials mode of a predefined cluster; undefined for anything else. */
  authOf(id: string): ClusterAuthMode | undefined {
    return this.info(id)?.auth;
  }

  /** False when the server has no application login. Undefined until the list was loaded. */
  get loginRequired(): boolean | undefined {
    return this.data?.login_required;
  }
}

export const clusters = new Clusters();
