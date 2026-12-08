/**
 * Wording of the connection doctor (ARCHITECTURE 5.42): what each cause code of the catalog
 * (`crates/ap-es/src/diagnosis.rs`) says in plain words, the fix that is most probable, and how
 * sure the diagnosis is. The server decides WHAT was found (a code, its certainty, a few facts);
 * this file only words it, like the allocation advice. `diagnosis.test.ts` and the Rust test
 * `every_code_has_wording` keep the two lists in step. Pure and DOM free.
 */
import type { DiagnosisCause } from '../api-types/DiagnosisCause';
import type { Uncertainty } from '../api-types/Uncertainty';
import { EM_DASH } from './format';

type Text = string | ((c: DiagnosisCause) => string);

interface Entry {
  /** What is wrong, in plain words. */
  cause: Text;
  /** The most probable fix. */
  fix: Text;
}

/** The value of a named fact of the cause, or the dash. */
function p(c: DiagnosisCause, name: string): string {
  return c.params.find((x) => x.name === name)?.value ?? EM_DASH;
}

/** Whether the server lets the user skip certificate verification (a fact the connection test adds). */
const insecureForbidden = (c: DiagnosisCause): boolean => c.params.some((x) => x.name === 'insecure_allowed' && x.value === 'false');

const bodyName = (c: DiagnosisCause): string => {
  const b = p(c, 'body');
  return b === 'html' ? 'an HTML page' : b === 'empty' ? 'an empty body' : b === 'text' ? 'plain text' : 'a body that is not Elasticsearch JSON';
};

const ENTRIES: Record<string, Entry> = {
  refused: {
    cause: 'Nothing accepts connections at that address and port: the connection was refused.',
    fix: 'Check that Elasticsearch is running and that the host and port are right (9200 is the default HTTP port). Behind Docker, check the published port.',
  },
  refused_bind: {
    cause: 'Elasticsearch may listen on another network interface only, for example on 127.0.0.1 inside its own host or container.',
    fix: 'Check network.host (or http.host) of the node and the port mapping of Docker or the firewall.',
  },
  dns_not_found: {
    cause: 'The host name does not resolve to an address.',
    fix: 'Check the spelling of the host name. A name that exists only inside a company network must resolve on the machine that runs Aperio, not on your own computer.',
  },
  dns_vpn: {
    cause: 'The name may resolve only inside a private network (VPN or internal DNS).',
    fix: 'Connect the machine that runs Aperio to that network, or type the IP address.',
  },
  dns_temporary: {
    cause: 'The name server did not answer in time.',
    fix: 'Check the DNS settings of the machine that runs Aperio and try again.',
  },
  tcp_timeout: {
    cause: 'Nothing answered the connection attempt: a firewall probably drops the packets, or the host is down, or the address is wrong.',
    fix: 'Check the address and port, the firewall rules between the Aperio server and the cluster, and that the host is up.',
  },
  timeout: {
    cause: 'The cluster did not answer in time.',
    fix: 'Try again. If it keeps happening, check firewalls between the Aperio server and the cluster, and whether the cluster is overloaded.',
  },
  timeout_overloaded: {
    cause: 'The cluster may be reachable but too busy to answer in time (a long garbage collection, full queues).',
    fix: 'Look at the master queue and the thread pools on the Tasks and thread pools page, and reduce the load.',
  },
  unreachable: {
    cause: 'The network or the host cannot be reached from the Aperio server.',
    fix: 'Check the address, the routing, and the VPN of the machine that runs Aperio.',
  },
  tls_untrusted: {
    cause: 'The server certificate is not signed by an authority that the Aperio server trusts (typically a self-signed certificate or a private CA).',
    fix: (c) =>
      insecureForbidden(c)
        ? 'The administrator does not allow skipping the check. Ask for the CA of the cluster to be added as a CA bundle ([[ca_bundles]] in the configuration), then pick it on the Connect form.'
        : 'Pick a CA bundle that contains the cluster\'s CA (declared by the administrator as [[ca_bundles]]), or, for a trusted development cluster only, tick "Do not verify the TLS certificate".',
  },
  tls_hostname: {
    cause: 'The certificate was issued for another host name than the one in the address.',
    fix: 'Use the host name that the certificate names, or have the cluster\'s certificate reissued with this name. Skipping verification would only hide the mismatch.',
  },
  tls_expired: {
    cause: 'The certificate has expired, or is not valid yet.',
    fix: 'Renew the certificate on the cluster. If it is brand new, check the clock of the Aperio server.',
  },
  https_to_http: {
    cause: 'The address starts with https://, but the port answers plain http (or something else that does not speak TLS).',
    fix: 'Use http:// for this port, or switch TLS on for the cluster\'s HTTP layer (xpack.security.http.ssl.enabled).',
  },
  empty_reply: {
    cause: 'The server closed the connection without answering. Typical for http:// sent to a port that expects TLS.',
    fix: 'Try https:// for the same port. If the address is https:// already, a server or proxy dropped the connection: check its log.',
  },
  connection_reset: {
    cause: 'The other side reset the connection. A restarting Elasticsearch does this for about ten seconds; so can a firewall or proxy that drops connections.',
    fix: 'Wait a little and try again. If Elasticsearch is not restarting, check proxies and firewalls (idle limits) and the log of the node.',
  },
  body_broke: {
    cause: 'The connection broke while the answer was being sent.',
    fix: 'Try again. Check the timeouts of any proxy in between, and whether the node left the cluster.',
  },
  gateway_bad: {
    cause: (c) => `A proxy or load balancer in front of Elasticsearch answered 502 (${bodyName(c)}): it could not get an answer from Elasticsearch.`,
    fix: 'Check that the nodes behind the proxy are up and that the proxy points at them.',
  },
  gateway_unavailable: {
    cause: (c) => `A proxy or load balancer in front of Elasticsearch answered 503 (${bodyName(c)}), not Elasticsearch itself: it has no healthy backend, or it is in maintenance.`,
    fix: 'Check the health checks and the backends of the proxy, then whether Elasticsearch is up.',
  },
  gateway_timeout: {
    cause: (c) => `A proxy in front of Elasticsearch answered 504 (${bodyName(c)}): it waited too long for Elasticsearch.`,
    fix: 'Raise the timeout of the proxy, or find out why Elasticsearch is slow.',
  },
  master_not_discovered: {
    cause: 'The cluster has no elected master, so it cannot serve most requests (master_not_discovered_exception).',
    fix: 'Check that enough master-eligible nodes are running and can see each other (discovery.seed_hosts, a quorum). Read the master nodes\' logs.',
  },
  cluster_block_no_master: {
    cause: 'The cluster has no master and blocks requests ("SERVICE_UNAVAILABLE/2/no master").',
    fix: 'Check that enough master-eligible nodes are running and can see each other. Read the master nodes\' logs.',
  },
  cluster_block_not_recovered: {
    cause: 'The cluster state has not been recovered yet: Elasticsearch is starting, or waits for enough nodes ("state not recovered / initialized").',
    fix: 'Wait for the nodes to join. If it lasts, check gateway.recover_after_data_nodes and the logs.',
  },
  disk_flood_block: {
    cause: 'A disk reached the flood-stage watermark, so Elasticsearch made indices read-only.',
    fix: 'Free disk space or add nodes. Recent versions lift the block by themselves once there is room.',
  },
  no_shard_available: {
    cause: 'No copy of a shard of the index is available: a primary shard is unassigned.',
    fix: 'Open the Allocation screen of the cluster to see why the shard is not allocated.',
  },
  search_all_failed: {
    cause: 'Every shard failed the search, usually because shards are unassigned or the nodes are overloaded.',
    fix: 'Look at the cluster health and the Allocation screen; if the shards are fine, look at the thread pools.',
  },
  cluster_event_timeout: {
    cause: 'The master did not process a cluster change within the time limit: it is overloaded or its queue is long.',
    fix: 'Look at the master queue on the Tasks and thread pools page, and reduce changes to the cluster state (mappings, templates, many small indices).',
  },
  rejected_execution: {
    cause: 'A queue of Elasticsearch is full and it rejects work (es_rejected_execution_exception).',
    fix: 'Slow the client down and retry with a back-off; look at the thread pools for the queue that is full.',
  },
  circuit_breaking: {
    cause: 'The request would use more memory than a circuit breaker allows (circuit_breaking_exception).',
    fix: 'Make the request smaller (fewer buckets, a smaller size), or give the nodes more heap.',
  },
  rate_limited: {
    cause: (c) => `Something answered 429 Too Many Requests (status ${p(c, 'status')}).`,
    fix: 'Wait and try again. If a proxy sits in front of the cluster, it may limit the rate of requests.',
  },
  redirect: {
    cause: (c) => `The address answers with a redirect (HTTP ${p(c, 'status')}), and Aperio never follows redirects.`,
    fix: 'Use the address the redirect points to: often https:// instead of http://, or the login page of a proxy.',
  },
  auth_missing: {
    cause: 'Elasticsearch received no credentials.',
    fix: 'Sign in with an account of the cluster. If you did, check that no proxy strips the Authorization header.',
  },
  auth_rejected: {
    cause: 'Elasticsearch did not accept the user name and password: a wrong password, an unknown user, or a disabled account.',
    fix: 'Check the user name and password. If they are right, ask an administrator whether the account is enabled.',
  },
  auth_after_restart: {
    cause: 'Right after an Elasticsearch restart the security index is not ready, and even a correct password gets one 401.',
    fix: 'Wait a few seconds and try again.',
  },
  security_other: {
    cause: 'The security layer refused the request with a text the catalog does not know (see the message above).',
    fix: 'Read the message. A license or a realm that is not configured are possibilities.',
  },
  forbidden_privilege: {
    cause: 'The account is valid but does not hold the privilege this call needs.',
    fix: (c) => {
      const need = p(c, 'privilege');
      const action = p(c, 'action');
      return need === EM_DASH
        ? 'Ask an administrator to grant the privilege that Elasticsearch names in its message.'
        : `Ask an administrator for one of the privileges ${need}${action === EM_DASH ? '' : ` (action ${action})`}.`;
    },
  },
  forbidden_ror: {
    cause: 'ReadonlyREST (or a similar access layer) refused the request.',
    fix: 'Check the access rule for this user and this action. Some versions answer unknown credentials the same way, so check the password as well.',
  },
  forbidden_front: {
    cause: (c) => `A proxy or firewall in front of the cluster refused the request (HTTP 403, ${bodyName(c)}), not Elasticsearch.`,
    fix: 'Check the proxy or firewall rules for this path and method, and for the address of the Aperio server.',
  },
  unauthorized_front: {
    cause: (c) => `A proxy in front of the cluster asks for its own credentials (HTTP 401, ${bodyName(c)}), not Elasticsearch.`,
    fix: 'Authenticate to the proxy, or ask for the address of the Aperio server to be let through.',
  },
  not_elasticsearch: {
    cause: 'The address answers, but not the way Elasticsearch does (a web page, or JSON of something else).',
    fix: 'Check the host, the port, and any path prefix. The HTTP port of Elasticsearch is 9200 by default; Kibana is on 5601.',
  },
  unknown: {
    cause: 'Aperio does not know this failure: it is not in the catalog.',
    fix: 'No advice is given. Read the text above as it came, and the log of the node.',
  },
};

/** Every code that has wording. */
export const DIAGNOSIS_CODES: readonly string[] = Object.keys(ENTRIES);

function run(t: Text, c: DiagnosisCause): string {
  return typeof t === 'function' ? t(c) : t;
}

/** What is wrong, in plain words; for a code without wording the catalog's own `unknown` text. */
export function causeText(c: DiagnosisCause): string {
  const e = ENTRIES[c.code] ?? ENTRIES['unknown'];
  return e ? run(e.cause, c) : '';
}

/** The most probable fix. */
export function fixText(c: DiagnosisCause): string {
  const e = ENTRIES[c.code] ?? ENTRIES['unknown'];
  return e ? run(e.fix, c) : '';
}

/** What a level means for a diagnosis of a failure to reach or use Elasticsearch. */
export const DIAGNOSIS_LEVEL_HELP: Record<Uncertainty, string> = {
  U1: 'Confirmed: what Elasticsearch or the network said names this cause.',
  U2: 'Very likely: the signature was seen on a live cluster and one cause dominates, but it is not proven.',
  U3: 'Likely: several causes fit the signature, or it comes from the documentation and was never seen on a live cluster.',
  U4: 'Possible: inferred from more than was said.',
  U5: 'Guess: not in the catalog. Only the raw text is shown and no advice is made up.',
};

/** The Hint text of the badge: all five levels on one line each. */
export const DIAGNOSIS_LEVEL_HINT =
  'How sure the diagnosis is. U1 Confirmed: the message names the cause. U2 Very likely: seen on a live cluster, one cause dominates. U3 Likely: several causes fit, or it comes from the documentation only. U4 Possible: inferred. U5 Guess: not in the catalog, shown as it came. The level rates the diagnosis, not the fix.';

/** The note for a cause that was never captured on a live cluster, or null. */
export function seenLiveNote(c: DiagnosisCause): string | null {
  return c.seen_live ? null : 'Known from the documentation; never seen on a live cluster.';
}
