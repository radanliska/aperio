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
    cause: 'Elasticsearch may listen on another address than the one in the URL (for example only on 127.0.0.1, or only on IPv4 while the name also resolves to an IPv6 address).',
    fix: 'Check network.host (or http.host) of the node, the port mapping of Docker or the firewall, and which addresses the host name resolves to.',
  },
  dns_not_found: {
    cause: 'The host name does not resolve to an address.',
    fix: 'Check the spelling of the host name. A name that exists only inside a company network must resolve on the machine that runs Aperio, not on your own computer.',
  },
  dns_vpn: {
    cause: 'The name may resolve only inside a private network (VPN or internal DNS).',
    fix: 'Connect the machine that runs Aperio to that network, or type the IP address.',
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
  client_cert_required: {
    cause: 'The cluster requires a client certificate (mutual TLS) and none was presented.',
    fix: 'Ask the administrator of Aperio to set client_cert_file and client_key_file for this cluster in the configuration. A typed address cannot present a client certificate: use a predefined cluster.',
  },
  client_cert_rejected: {
    cause: 'The cluster refused the client certificate that Aperio presented (not signed by an authority the cluster trusts, revoked, expired, or not allowed). Elasticsearch 8.19 answers the same way for an expired client certificate, so check its dates as well.',
    fix: 'Check that the cluster trusts the CA that signed the client certificate (xpack.security.http.ssl.certificate_authorities), that the certificate has the client-authentication usage, and that the cluster maps it to a role (a PKI realm).',
  },
  client_cert_expired: {
    cause: (c) => {
      const d = p(c, 'not_after');
      return d === EM_DASH
        ? 'The client certificate that Aperio presents has expired, or is not valid yet.'
        : `The client certificate that Aperio presents expired on ${d} (its notAfter date). Aperio checked the date itself: the cluster only reports a refused certificate.`;
    },
    fix: 'Issue a new client certificate, replace client_cert_file and client_key_file, and restart Aperio. If the date looks wrong, check the clock of the Aperio server.',
  },
  client_cert_not_yet_valid: {
    cause: (c) => `The client certificate that Aperio presents is not valid before ${p(c, 'not_before')} (its notBefore date). Aperio checked the date itself: the cluster only reports a refused certificate.`,
    fix: 'Wait until that moment, or issue a certificate that is valid now. If the date looks wrong, check the clock of the Aperio server.',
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
  no_shard_available: {
    cause: 'Elasticsearch has no copy of a shard that this request needs: the index has an unassigned primary shard, so it is red.',
    fix: 'Open the Allocation screen to see why the shard is not assigned (a filter, a missing node, a full disk), fix that reason, and the index answers again.',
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
    cause: 'No specific diagnosis is available for this failure.',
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
  U2: 'Very likely: one cause dominates this signature, but it is not proven.',
  U3: 'Likely: several causes fit what was observed.',
  U4: 'Possible: inferred from more than was said.',
  U5: 'Guess: no specific diagnosis is available. Only the raw text is shown and no advice is made up.',
};

/** The Hint text of the badge: all five levels on one line each. */
export const DIAGNOSIS_LEVEL_HINT =
  'How sure the diagnosis is. U1 Confirmed: the message names the cause. U2 Very likely: one cause dominates. U3 Likely: several causes fit. U4 Possible: inferred. U5 Guess: no specific diagnosis is available, the text is shown as it came. The level rates the diagnosis, not the fix.';
