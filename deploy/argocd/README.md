# Argo CD examples

| File | What it is |
|---|---|
| `application-git.yaml` | an `Application` that renders `charts/aperio` from Git (values inline) |
| `application-oci.yaml` | an `Application` that installs the packaged chart from `ghcr.io/<owner>/charts` |
| `applicationset.yaml` | an `ApplicationSet` that deploys one Aperio per target Kubernetes cluster |

Everything in angle brackets is a placeholder. These files were written by hand and have not been applied to a live Argo CD yet.

## Secrets

Argo CD renders the chart offline, so the chart cannot use Helm `lookup` to keep a generated session key: with Argo CD always point `secret.existingSecret` at a Secret you manage, otherwise the key changes on every sync and all users are signed out.

The Secret needs one key (default name `session-key`, see `secret.sessionKeyKey`) holding `openssl rand -base64 32`. Do not commit it in clear text. Two common ways to deliver it:

- **sealed-secrets**: `kubectl create secret generic aperio-session -n aperio --from-literal=session-key="$(openssl rand -base64 32)" --dry-run=client -o yaml | kubeseal -o yaml > aperio-session-sealed.yaml` and commit the sealed file to the Git repository that Argo CD syncs (a separate path or Application, not the chart).
- **external-secrets**: an `ExternalSecret` that creates `aperio-session` in the `aperio` namespace from your secret store (Vault, a cloud secret manager); Argo CD syncs the `ExternalSecret`.

Private CA certificates (public material, no secret) can live in a ConfigMap or Secret named in `extraCA`. LDAP login binds as the typed user, so Aperio has no LDAP password to store, and clusters use the signed-in user's own Elasticsearch account.

Install the secret before the first sync (or use a sync wave) so the pod does not wait for it.
