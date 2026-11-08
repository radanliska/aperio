# Security policy

## Reporting a vulnerability

Please do **not** open a public issue for a security problem. Write to **aperio@it-bay.cz** and describe:

- what you found and where (version or commit, the affected route or component);
- how to reproduce it, ideally with a minimal request or a short script;
- what an attacker could do with it.

Do not attach a diagnostic bundle to a security report unless it was reviewed first; the bundle is redacted, but it still describes your cluster.

You will get an answer within a few working days. Please give us reasonable time to fix the problem before you disclose it.

## Supported versions

Only the latest release and the current `main` branch receive security fixes.

## Scope

Aperio runs requests against Elasticsearch under the signed-in user's own account, so permissions are enforced by Elasticsearch. Reports about the application are welcome, for example:

- leaking or logging passwords, cookies, Authorization headers, or session keys;
- bypassing the application login, the session cookie protections, or the CSRF protection;
- bypassing the connection safeguards (`allow_custom_urls`, the host allowlist, `allow_insecure`);
- injection through names, query strings, or the REST console;
- anything in the diagnostics output that should have been redacted.

Findings that need an already compromised Elasticsearch cluster, a malicious operator of the server, or missing hardening of the host are out of scope.
