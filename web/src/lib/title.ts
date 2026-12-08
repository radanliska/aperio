export const PRODUCT = 'Aperio';

/**
 * The window title. A cluster name appears only on cluster routes and only when the visitor may
 * see cluster names: signed in, or the server shows the cluster list before sign-in
 * (`public_cluster_list`). The login, Connect, and every other page carry the plain product name.
 */
export function windowTitle(opts: {
  route: string;
  clusterName: string | undefined;
  namesVisible: boolean;
}): string {
  const name = opts.clusterName?.trim();
  if (opts.route === 'cluster' && opts.namesVisible && name) return `${PRODUCT} · ${name}`;
  return PRODUCT;
}
