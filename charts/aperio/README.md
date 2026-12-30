# Aperio Helm chart

Runs [Aperio](../../README.md), the web admin UI for Elasticsearch 8 and 9, in Kubernetes. Aperio is source-available under the PolyForm Noncommercial License 1.0.0; see `COMMERCIAL.md` in the repository for commercial use.

The chart is linted and rendered by the `chart` workflow (`helm lint charts/aperio`, `helm template`) and was installed and run in a local kind cluster before 0.6.0; the Argo CD route with a private registry was run in kind too (`deploy/argocd/README.md`).

A version tag `vX.Y.Z` makes the `chart` workflow package the chart and push it as an OCI artifact to `ghcr.io/<owner>/charts` (chart version and app version both `X.Y.Z`). The Argo CD examples (Git source, `ghcr.io` chart source, `ApplicationSet`, private registry) are in `deploy/argocd/`. For the live Events stream through an Ingress, set `ingress.annotations` as in the `ingress` example of `values.yaml` (no response buffering, a long read timeout).

## Install

```bash
# a Secret with the session key (the chart cannot keep one stable under Argo CD, see below)
kubectl create namespace aperio
kubectl -n aperio create secret generic aperio-session --from-literal=session-key="$(openssl rand -base64 32)"

helm install aperio charts/aperio -n aperio -f my-values.yaml \
  --set secret.existingSecret=aperio-session
# or from the registry: helm install aperio oci://ghcr.io/<owner>/charts/aperio --version <X.Y.Z> ...
```

A minimal `my-values.yaml`. There is no application login by default and no LDAP is needed: each cluster asks for an Elasticsearch account (`auth: basic`).

```yaml
config:
  clusters:
    - id: prod
      name: Production
      url: https://es-prod.example.com:9200
      ca_file: /etc/aperio/ca/es-ca.pem
      auth: basic
extraCA:
  secretName: aperio-ca        # key es-ca.pem
ingress:
  enabled: true
  className: nginx
  hosts: [aperio.example.com]
  tls:
    - secretName: aperio-tls
      hosts: [aperio.example.com]
  annotations:
    nginx.ingress.kubernetes.io/proxy-buffering: "off"
    nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"
```

## How it maps to the app

- `config.*` is written to `aperio.toml` (ConfigMap, mounted read-only at `/etc/aperio/config/aperio.toml`, `APERIO_CONFIG` points to it). The keys are exactly those of `docs/CONFIGURATION.md`; the schema rejects unknown keys in the typed sections. A change of the ConfigMap rolls the pods (checksum annotation).
- `server.listen` is set from `containerPort`; `server.session_key_file` is not used.
- The session key comes from the Secret (`APERIO_SESSION_KEY`). There is no default key. See `secret.*` in `values.yaml`. With Argo CD always set `secret.existingSecret`: `lookup` does not work when Argo CD renders the chart, so a generated key would change on every sync and log all users out.
- The LDAP login is optional and advanced. Add `config.auth.provider: ldap` and a `config.auth.ldap` block (`url`, `user_dn_template`, `ca_file`) in front of the clusters; the clusters then default to `auth: login` (the LDAP credentials are forwarded to Elasticsearch, so the account must exist there too), or set `auth: basic` on them to type an Elasticsearch account per cluster. Without a provider and without an `ldap` block no `[auth]` section is rendered.
- Single sign-on (`config.auth.provider: oidc`): put the keys of `[auth.oidc]` (`issuer`, `client_id`, `client_auth`, `scopes`, `username_claim`, `groups_claim`, `allowed_groups`, `external_url`, `redirect_url`, `display_name`, `ca_file`, `clock_skew_secs`, `logout_redirect`) under `config.auth.oidc`; only the keys you set are rendered. The client secret is never part of the ConfigMap: give `secret.oidc.clientSecret` (the chart stores it in the Secret `<release>-oidc`) or, better, `secret.oidc.existingSecret` with `secret.oidc.existingSecretKey` (default `client-secret`); the pod gets it as `APERIO_OIDC_CLIENT_SECRET`. A private CA of the identity provider goes through `extraCA` and `config.auth.oidc.ca_file`. Register `<external_url>/api/auth/oidc/callback` at the provider. The render stops when the issuer, the client id, or the secret is missing (`secret.oidc.publicClient: true` accepts a public client without a secret), when `client_secret` or `client_secret_file` is set in the block, and when a cluster has `auth: login` (single sign-on has no Elasticsearch password to forward: use `basic` or `none`). Example: `ci/oidc-values.yaml`.
- LDAP login is a direct bind as the typed user, so there is no bind password and no LDAP secret in the chart.
- Private CAs: put the PEM files in a Secret or ConfigMap (`extraCA.secretName` or `extraCA.configMapName`) and reference them as `<mountPath>/<key>` from `ca_file` and `ca_bundles`.
- Probes: `GET <base_path>healthz` on the container port (200, no Elasticsearch or LDAP involved). The pod runs as uid/gid 10001 (the user of the image), with a read-only root filesystem, all capabilities dropped, `RuntimeDefault` seccomp, and no service account token.
- No ServiceMonitor: Aperio has no Prometheus metrics endpoint.

## Values

| Key | Default | Meaning |
|---|---|---|
| `image.repository`, `image.tag`, `image.pullPolicy` | `radan16/aperio`, `""` (chart appVersion), `IfNotPresent` | the image; tags exist for `latest` and the exact version only |
| `imagePullSecrets` | `[]` | pull secrets |
| `replicaCount` | `1` | more than one replica is allowed: all replicas share the session key from the Secret, so no sticky sessions are needed; each replica keeps its own snapshot cache, so load on Elasticsearch grows with it |
| `containerPort` | `9000` | listen port in the pod |
| `service.type`, `service.port`, `service.annotations` | `ClusterIP`, `80`, `{}` | the Service |
| `ingress.enabled`, `.className`, `.annotations`, `.hosts`, `.tls` | `false`, `""`, `{}`, `[aperio.example.com]`, `[]` | optional Ingress; users need https (Secure cookie); the path follows `config.server.base_path` |
| `secret.existingSecret` | `""` | Secret with the session key; empty: the chart creates one |
| `secret.sessionKeyKey` | `session-key` | key inside that Secret |
| `secret.sessionKey` | `""` | the key in clear text (discouraged) |
| `config.server.base_path` | `"/"` | sub-path hosting; `hsts`, `hsts_max_age_secs`, and `trusted_proxies` (the ingress controller's pod addresses; without it forwarded headers are ignored and no HSTS is sent) are also accepted. Built-in TLS (`tls_cert_file`) is not offered by the chart: terminate TLS at the ingress |
| `config.safeguards`, `.session`, `.cache`, `.console`, `.debug`, `.ui` | `{}` | the sections of `docs/CONFIGURATION.md`; empty means app defaults |
| `config.auth.provider` | `""` | unset or `none`: no application login; `oidc`: single sign-on (`config.auth.oidc`, `secret.oidc.*`); `ldap`: the optional LDAP login (needs `config.auth.ldap`); `local`: accounts in the values (`config.auth.local.users`); `proxy`: login by a trusted proxy (`config.auth.proxy`, needs trusted proxies). The last two need clusters with `auth: basic` or `none` |
| `config.auth.oidc` | `{}` | the keys of `[auth.oidc]` listed above (no client secret) |
| `secret.oidc.existingSecret`, `.existingSecretKey`, `.clientSecret`, `.publicClient` | `""`, `client-secret`, `""`, `false` | the OpenID Connect client secret: a Secret you manage, or the secret in clear text (stored in `<release>-oidc`); at most one of the two |
| `config.auth.ldap` | `{}` | `url`, `user_dn_template`, `ca_file` |
| `config.auth.proxy`, `config.auth.local` | `{}` | `user_header`, `groups_header`, `groups_separator`, `email_header`, `trusted_proxies`, `logout_url`; `users` (`name`, `password_hash`, `groups`) |
| `config.clusters` | `[]` | `id`, `name`, `url`, `insecure`, `ca_file`, `client_cert_file`, `client_key_file`, `auth`, `auth_check` |
| `config.ca_bundles` | `[]` | `name`, `file` |
| `extraCA.secretName`, `.configMapName`, `.mountPath` | `""`, `""`, `/etc/aperio/ca` | extra CA files |
| `resources` | 100m / 128Mi requests, 512Mi memory limit | container resources |
| `livenessProbe`, `readinessProbe` | see `values.yaml` | timing of the probes |
| `podDisruptionBudget.*` | disabled, `maxUnavailable: 1` | optional PDB |
| `networkPolicy.*` | disabled | `ingressFrom`, `restrictEgress`, `egressRules` |
| `serviceAccount.*`, `podAnnotations`, `podLabels`, `nodeSelector`, `tolerations`, `affinity`, `topologySpreadConstraints`, `extraEnv`, `extraVolumes`, `extraVolumeMounts`, `nameOverride`, `fullnameOverride` | empty | the usual |
