# Argo CD examples

| File | What it is |
|---|---|
| `application-git.yaml` | an `Application` that renders `charts/aperio` from Git (values inline) |
| `application-oci.yaml` | an `Application` that installs the packaged chart from `ghcr.io/<owner>/charts` |
| `application-registry.yaml` | an `Application` that installs the packaged chart from a private OCI registry project (tested with Harbor) |
| `registry-pull-secret.yaml` | the image pull Secret for a private registry project (fill in, do not commit) |
| `applicationset.yaml` | an `ApplicationSet` that deploys one Aperio per target Kubernetes cluster |

Everything in angle brackets is a placeholder. The private OCI registry route (`application-registry.yaml`, `registry-pull-secret.yaml`, and the section below) was run in a local kind cluster with Argo CD v3.6.4 and Harbor 2.15.4 behind a private CA; see "What was verified" at the end for the exact versions.

## Secrets

Argo CD renders the chart offline, so the chart cannot use Helm `lookup` to keep a generated session key: with Argo CD always point `secret.existingSecret` at a Secret you manage, otherwise the key changes on every sync and all users are signed out (checked in kind: two `helm template` runs give two different keys, and a hard refresh in Argo CD replaced the generated Secret).

The Secret needs one key (default name `session-key`, see `secret.sessionKeyKey`) holding `openssl rand -base64 32`. Do not commit it in clear text. Two common ways to deliver it (neither was tested here; the kind runs created the Secret with `kubectl create secret generic`):

- **sealed-secrets**: `kubectl create secret generic aperio-session -n aperio --from-literal=session-key="$(openssl rand -base64 32)" --dry-run=client -o yaml | kubeseal -o yaml > aperio-session-sealed.yaml` and commit the sealed file to the Git repository that Argo CD syncs (a separate path or Application, not the chart).
- **external-secrets**: an `ExternalSecret` that creates `aperio-session` in the `aperio` namespace from your secret store (Vault, a cloud secret manager); Argo CD syncs the `ExternalSecret`.

Private CA certificates (public material, no secret) can live in a Secret named in `extraCA.secretName` (tested: mounted read-only at `/etc/aperio/ca`, referenced by `ca_file`) or a ConfigMap named in `extraCA.configMapName` (renders correctly). LDAP login binds as the typed user, so Aperio has no LDAP password to store, and clusters use the signed-in user's own Elasticsearch account.

Install the secret before the first sync (or use a sync wave) so the pod does not wait for it. The namespace must exist first: `kubectl create namespace aperio` (the Application's `CreateNamespace=true` only creates it at the first sync). If the Secret is missing, the pod does not crash-loop: it sits in `CreateContainerConfigError` (`secret "aperio-session" not found`), Argo CD shows the Application as Synced and Progressing, and the pod started on its own within 25 seconds after the Secret was created (kind run).

## Git, `ghcr.io`, and `ApplicationSet` examples

1. Create the namespace and the session Secret as described above (`kubectl create namespace aperio`, then the Secret named in `secret.existingSecret`).
2. Copy the example you need, replace every placeholder in angle brackets, and apply it to the `argocd` namespace: `kubectl apply -f application-git.yaml`.
   - `application-git.yaml` renders `charts/aperio` straight from the Git repository (`repoURL`, `targetRevision`, `path`) with the values inline.
   - `application-oci.yaml` installs the packaged chart from `ghcr.io/<owner>/charts`, which the `chart` workflow (`.github/workflows/chart.yml`) pushes on every version tag; the chart version equals the application version. Write `repoURL` without `oci://`. The package must be readable by Argo CD: public, or add a repository of type `helm` with `enableOCI` to Argo CD.
   - `applicationset.yaml` creates one Application per entry of its list generator (`name`, `server`, `host`, `esUrl`); every target Kubernetes cluster needs its own session Secret in its `aperio` namespace.
3. The live Events screen uses a server-sent event stream. The examples set the ingress-nginx annotations `nginx.ingress.kubernetes.io/proxy-buffering: "off"` and `nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"` on the Ingress; with another ingress controller set the equivalent (no response buffering, a long read timeout).
4. Running more than one replica: set `replicaCount` in the values. Each replica keeps its own snapshot cache of every cluster, and all replicas share the session key from the Secret, so no sticky sessions are needed (see `charts/aperio/README.md`).

## Private OCI registry (tested with Harbor)

Use this route when the Git repository and GitHub are not reachable and you have a private OCI registry (a registry that stores Helm charts as OCI artifacts and container images, such as Harbor, with a project or namespace for Aperio). Everything needed is the packaged chart (`aperio-<version>.tgz`) and the image (`aperio-image-<version>.tar`), both in the delivery zip. The procedure was run only against Harbor 2.15.4 (see "What was verified"); the Harbor-specific details (robot account name format, the Harbor chart settings for TLS) are marked as such, and the registry host and project are placeholders: `<registry-host>` and `<project>`.

If Harbor's certificate comes from a private CA, keep the CA certificate as `registry-ca.pem` (PEM). Four different clients must trust it: `helm` (flag `--ca-file`), the Docker daemon that pushes the image, the Kubernetes nodes (container runtime), and Argo CD. Each is shown in its step. On Harbor, robot accounts of a project are named `robot$<project>+<name>`: put the whole name in single quotes in a shell, or the `$` is expanded.

Test caution: a host name that resolves to a loopback address (such as `harbor.localtest.me`, which resolves to 127.0.0.1 and `::1`) is a poor test of certificate trust. With such a name `docker login` succeeded without the CA in the daemon's trust; the x509 failure appeared only after the name resolved to a non-loopback address (an `/etc/hosts` entry inside the Docker VM). Real host names do not have this problem.

### Where to get `registry-ca.pem`

- **The company has a CA (usual case):** ask whoever runs Harbor or the PKI for the public CA certificate in PEM form (no private key). You do not generate anything. If the file contains a chain (intermediate plus root), keep all of it in one file (a file with an intermediate and a root in it worked as `--ca-file` for `helm`).
- **Harbor already runs and you only have its address:** read what the server sends. `openssl s_client -connect <registry-host>:443 -servername <registry-host> -showcerts </dev/null` prints the chain the server sends, each certificate as a PEM block under "Certificate chain". What it sends depends on how Harbor was configured: only its own (leaf) certificate, or the leaf followed by the issuing certificates. Cut out the **last** certificate with this (it stops before the "Server certificate" section so that a repeated copy of the leaf in that section cannot be picked):
  ```bash
  openssl s_client -connect <registry-host>:443 -servername <registry-host> -showcerts </dev/null 2>/dev/null \
    | awk '/^Server certificate/{exit} /-----BEGIN CERTIFICATE-----/{b=""} {b=b $0 "\n"} /-----END CERTIFICATE-----/{last=b} END{printf "%s", last}' > registry-ca.pem
  openssl x509 -in registry-ca.pem -noout -subject -issuer     # check what you got
  ```
  What the last certificate is, as observed (OpenSSL 4.1.0 and LibreSSL 3.3.6 gave identical output):
  - Harbor sends only the leaf (the certificate was signed by a CA, the CA is not sent): the last certificate is the leaf itself. It is not a CA. `helm registry login` and `helm push` accepted it as the trust anchor, and so did `curl --cacert`. `openssl verify` rejected it unless `-partial_chain` was added. This pins that one certificate: it stops working when the certificate is renewed, so ask for the real CA when you can.
  - Harbor sends the leaf and the CA (two certificates): the last one is the CA. `helm login` and `helm push` worked with it, and `openssl verify -CAfile registry-ca.pem -verify_hostname <registry-host> <leaf>` said OK.
  - Harbor sends leaf plus intermediate (root not sent): the last one is the intermediate. `helm login` and `helm push` accepted it; `openssl verify` rejected it (`unable to get issuer certificate`) until `-partial_chain` was added. If you can get the root, use the root.
  - `openssl s_client -connect ... </dev/null 2>/dev/null | openssl x509 > file` always gives the **first** certificate, which is the leaf: that is not the CA unless the leaf is all that is sent.
- **There is no CA at all (a new Harbor, a lab):** make one. The commands below create a CA and a server certificate for the Harbor host name; they were run literally (with `harbor.localtest.me`) and checked with `openssl verify -verify_hostname`. Replace `<registry-host>` with the exact host name that users type. It must be in the certificate as a SAN: a certificate whose SAN lists another name was rejected by `helm` (`x509: certificate is valid for wrong.example, not <registry-host>`) and by `curl`, and a certificate with only a CN and no SAN was rejected by `helm` and Docker (`x509: certificate relies on legacy Common Name field, use SANs instead`; `curl` on macOS accepted it, so a working `curl` proves nothing). An IP address needs `IP:<address>` instead of `DNS:` (checked with `helm` against a plain TLS server: an `IP:` certificate was accepted for the address, a `DNS:`-only certificate was rejected with `x509: cannot validate certificate for <address> because it doesn't contain any IP SANs`; a Harbor addressed by IP was not set up). Keep `ca.key` secret and out of Git.
  ```bash
  openssl req -x509 -newkey rsa:4096 -nodes -keyout ca.key -out registry-ca.pem -days 3650 \
    -subj "/CN=Harbor local CA" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
  openssl req -newkey rsa:4096 -nodes -keyout harbor.key -out harbor.csr -subj "/CN=<registry-host>"
  printf 'subjectAltName=DNS:<registry-host>\nextendedKeyUsage=serverAuth\n' > san.ext
  openssl x509 -req -in harbor.csr -CA registry-ca.pem -CAkey ca.key -CAcreateserial -out harbor.crt -days 825 -extfile san.ext
  openssl verify -CAfile registry-ca.pem -verify_hostname <registry-host> harbor.crt     # expect: harbor.crt: OK
  ```
  Give `harbor.crt` and `harbor.key` to Harbor. With the Harbor Helm chart (chart 1.19.4 was run, behind ingress-nginx) that is a `kubernetes.io/tls` Secret in Harbor's namespace and these values:
  ```bash
  kubectl -n harbor create secret tls harbor-tls --cert=harbor.crt --key=harbor.key
  ```
  ```yaml
  expose:
    type: ingress
    tls:
      enabled: true
      certSource: secret
      secret:
        secretName: harbor-tls
    ingress:
      hosts:
        core: <registry-host>
      className: nginx
  externalURL: https://<registry-host>
  ```
  With this, `helm`, the Docker daemon, a node, and Argo CD all verified the connection using `registry-ca.pem`, and clients without the CA failed with the x509 errors quoted in the steps. If the certificate in the Secret does not match the ingress host name, ingress-nginx silently serves its own default certificate instead, and clients then report `x509: certificate is valid for ingress.local, not <registry-host>`. How to give the Harbor installer (`harbor.yml`, docker compose) a certificate is not described here: see the Harbor documentation.

1. **Push the chart** to a Harbor project (Harbor 2.15.4 accepted it as an OCI artifact and lists it with type CHART). Use a repository path of its own (`<project>/charts`): the image in step 2 is `<project>/aperio`, and a chart and an image with the same repository name and tag overwrite each other (Argo CD then fails with `manifest does not contain minimum number of descriptors (2), descriptors found: 1`).
   ```bash
   helm registry login <registry-host> -u '<user-or-robot>' [--ca-file registry-ca.pem]
   helm push aperio-0.8.0.tgz oci://<registry-host>/<project>/charts [--ca-file registry-ca.pem]   # creates <registry-host>/<project>/charts/aperio:0.8.0
   ```
   `--ca-file` is only needed for a private CA. Without it, Helm 4.3.2 prints `tls: failed to verify certificate: x509: certificate signed by unknown authority` on Linux and `x509: "<registry-host>" certificate is not trusted` on macOS. The account needs push rights on the project: a user with the project role Developer or Maintainer, or a robot with the repository permissions push and pull, could push; a Guest could not (`unauthorized to access repository: <project>/charts/aperio, action: push`).
2. **Image.** The chart defaults to `radan16/aperio` on Docker Hub; with a local Harbor set `image.repository` to the Harbor path (done in `application-registry.yaml`). Load the image into Harbor from the tar (no Docker Hub access needed; the tar holds the linux/amd64 image):
   ```bash
   docker load -i aperio-image-0.8.0.tar                       # gives radan16/aperio:0.8.0
   docker tag radan16/aperio:0.8.0 <registry-host>/<project>/aperio:0.8.0
   docker login <registry-host> -u '<user-or-robot>'
   docker push <registry-host>/<project>/aperio:0.8.0
   ```
   (With Docker Hub access: `docker pull --platform linux/amd64 radan16/aperio:0.8.0` instead of `docker load`; the Hub image has one platform, linux/amd64.) With a private CA both `docker login` (`Error response from daemon: Get "https://<registry-host>/v2/": tls: failed to verify certificate: x509: certificate signed by unknown authority`) and `docker push` (`failed to do request: Head "https://<registry-host>/v2/...": tls: failed to verify certificate: x509: certificate signed by unknown authority`) fail until the Docker daemon (not the CLI) trusts the CA: copy it to `/etc/docker/certs.d/<registry-host>/ca.crt` on the machine where the daemon runs. No daemon restart was needed (Docker 29.5.2 in colima; there the file goes into the VM, for example `colima ssh -- sudo mkdir -p /etc/docker/certs.d/<registry-host>` and `colima ssh -- sudo tee /etc/docker/certs.d/<registry-host>/ca.crt < registry-ca.pem`).
3. **Pull secret and node trust.** A private Harbor project needs a pull secret in the target namespace: create the namespace (`kubectl create namespace aperio`), edit `registry-pull-secret.yaml` (host, user or robot, password) and apply it with `kubectl apply -f`, or `kubectl -n aperio create secret docker-registry registry-pull --docker-server=<registry-host> --docker-username='<robot>' --docker-password=<secret>` (both forms produced a Secret the kubelet could pull with). For a public project drop `imagePullSecrets` (a pod without a pull secret pulled from a public project). Symptoms (pod events, kind): 
   - no pull secret: `ImagePullBackOff`, `failed to resolve reference "<registry-host>/<project>/aperio:0.8.0": pull access denied, repository does not exist or may require authorization: authorization failed: no basic auth credentials`;
   - `imagePullSecrets` names a Secret that does not exist: the same error plus the event `FailedToRetrieveImagePullSecret` (`Unable to retrieve some image pull secrets (<name>); attempting to pull the image may not succeed.`);
   - wrong robot password: `ImagePullBackOff`, `failed to resolve reference "<registry-host>/<project>/aperio:0.8.0": unexpected status from HEAD request to https://<registry-host>/v2/<project>/aperio/manifests/0.8.0: 401 Unauthorized`.

   If Harbor's certificate comes from a private CA, the Kubernetes **nodes** (the container runtime) must trust it too, otherwise the pod stays in `ImagePullBackOff` with `failed to do request: Head "https://<registry-host>/v2/...": tls: failed to verify certificate: x509: certificate signed by unknown authority`. That is node configuration, not Aperio. On containerd 2.3.4 (kind v0.33) `crictl pull` on the node succeeded with only `/etc/containerd/certs.d/<registry-host>/ca.crt` in place (and failed with the x509 error when that directory was empty or absent); changes were read on the next pull, no restart. A `hosts.toml` next to it (below) also worked, and the pod pulls in this run used both files:
   ```toml
   # /etc/containerd/certs.d/<registry-host>/hosts.toml
   server = "https://<registry-host>"
   [host."https://<registry-host>"]
     capabilities = ["pull", "resolve"]
     ca = "/etc/containerd/certs.d/<registry-host>/ca.crt"
   ```
   On a kind node: `docker exec <node> mkdir -p /etc/containerd/certs.d/<registry-host>` and `docker cp registry-ca.pem <node>:/etc/containerd/certs.d/<registry-host>/ca.crt`. Other runtimes and managed clusters have their own ways to distribute a registry CA. The host name must also resolve on the nodes, which is normally DNS.
4. **Let Argo CD read the chart.** For a private project, register the repository once, type `helm`, with OCI enabled and the URL **without** `oci://` and including the `/charts` path of step 1 (with `oci://` the CLI answered `OCI Helm repository URL should include hostname and port only`; without `--enable-oci` it tried to download an `index.yaml`). The declarative form (a Secret in the `argocd` namespace; apply it, do not commit it):
   ```yaml
   apiVersion: v1
   kind: Secret
   metadata:
     name: registry-repo
     namespace: argocd
     labels:
       argocd.argoproj.io/secret-type: repository
   stringData:
     type: helm
     name: registry
     enableOCI: "true"
     url: <registry-host>/<project>/charts
     username: '<user-or-robot>'
     password: <secret>
   ```
   The CLI equivalent (Argo CD CLI v3.6.4, after `argocd login`) is `argocd repo add <registry-host>/<project>/charts --type helm --name registry --enable-oci --username '<user-or-robot>' --password <secret>`; it printed `Repository '<registry-host>/<project>/charts' added`. `argocd repo list` caches the connection state: after you fix a problem it can keep showing the old failure until you run `argocd repo get <registry-host>/<project>/charts --refresh hard`. If Harbor uses a certificate from a private CA, add that CA to the `argocd-tls-certs-cm` ConfigMap: key = the Harbor host name, value = the PEM (CLI: `argocd cert add-tls <registry-host> --from registry-ca.pem`, which printed `Created/updated TLS certificate entry for repository server <registry-host> with 1 unique PEM certificates`). A `kubectl apply` of this works and keeps the labels of the existing ConfigMap (kubectl prints a harmless warning about a missing annotation):
   ```yaml
   apiVersion: v1
   kind: ConfigMap
   metadata:
     name: argocd-tls-certs-cm
     namespace: argocd
   data:
     <registry-host>: |
       -----BEGIN CERTIFICATE-----
       ...
       -----END CERTIFICATE-----
   ```
   The repo server mounts the ConfigMap as a volume, so the change reaches it with a delay (35 s and 68 s were measured; allow two minutes); then refresh the Application (`kubectl -n argocd annotate app aperio argocd.argoproj.io/refresh=hard --overwrite`). With a public Harbor project and a private CA, only the CA entry was needed (the chart was read with no repository registered). What Argo CD reports in the Application (`ComparisonError`, shortened; each message starts with `Failed to load target state: failed to generate manifest for source 1 of 1: rpc error: code = Unknown desc = `) while this step is incomplete:
   - CA missing, no repository registered: `error pulling OCI chart: failed to pull OCI chart: failed running helm: `helm pull oci://<registry-host>/<project>/charts/aperio --version 0.8.0 ...` failed exit status 1: Error: failed to perform "FetchReference" on source: Get "https://<registry-host>/v2/<project>/charts/aperio/manifests/0.8.0": tls: failed to verify certificate: x509: certificate signed by unknown authority`
   - CA missing, repository registered with credentials: `error logging into OCI registry: failed to login to registry: failed running helm: `helm registry login <registry-host> --username ****** --password-stdin` failed exit status 1: Error: authenticating to "<registry-host>": Get "https://<registry-host>/v2/": tls: failed to verify certificate: x509: certificate signed by unknown authority`
   - CA present, credentials missing (private project): `error pulling OCI chart: ... Error: failed to perform "FetchReference" on source: GET "https://<registry-host>/v2/<project>/charts/aperio/manifests/0.8.0": response status code 401: unauthorized: unauthorized to access repository: <project>/charts/aperio, action: pull`
   - CA present, wrong password: `error logging into OCI registry: ... Error: authenticating to "<registry-host>": GET "https://<registry-host>/v2/": GET "https://<registry-host>/service/token?service=harbor-registry": response status code 401: Unauthorized`
   - chart and image share one repository name: `error pulling OCI chart: ... Error: manifest does not contain minimum number of descriptors (2), descriptors found: 1`
   - `repoURL` written with `oci://` in the Application: `failed to resolve revision "0.8.0": cannot get digest for revision 0.8.0: HEAD "https://<registry-host>/v2/<project>/charts/manifests/0.8.0": response status code 401: Unauthorized` (the chart name is not appended to the path; use the form without `oci://`).
5. **Create the session Secret** in the target namespace before the first sync (section Secrets above).
6. **Fill in and apply `application-registry.yaml`** (`kubectl apply -n argocd -f application-registry.yaml`): `<registry-host>` and `<project>` in `repoURL` (ending in `/charts`) and `image.repository`, the Elasticsearch URL (and CA), the Ingress class and host name, the TLS Secret.

Requirements on the cluster: an HTTPS Ingress (the session cookie is `Secure`), response buffering off and a long read timeout on the proxy (the annotations in the file are for ingress-nginx and appeared as `proxy_buffering off` and 3600 s timeouts in the generated nginx configuration), and network access from the Aperio pod to Elasticsearch. The Elasticsearch version must be 8.x or 9.x.

Check: `kubectl -n aperio get pods` shows the pod ready, `kubectl -n argocd get app aperio` shows Synced and Healthy, `https://<aperio.example.com>/healthz` answers `{"status":"ok","version":"0.8.0"}` (also with an unreachable Elasticsearch host in the configuration), and `https://<aperio.example.com>/api/clusters` lists the configured cluster.

Upgrade: push the new `aperio-<version>.tgz` (`helm push ... oci://<registry-host>/<project>/charts`), load and push the matching image if the version changed, and change `targetRevision`; after a refresh Argo CD showed the new revision as Synced and Healthy and the Deployment carried the new chart label. Run with a repackaged chart (`helm package --version 0.7.1 --app-version 0.7.1`) whose pod template was identical, so the pod was not restarted; a changed ConfigMap (the `aperio.toml` values) did replace the pod.

## What was verified

Run in a kind v0.33.0 cluster (Kubernetes v1.37.0, containerd 2.3.4, ingress-nginx 1.13.3) on macOS arm64 with Docker 29.5.2 (colima 0.10.3), Argo CD v3.6.4 and its CLI v3.6.4 (the repo server contains Helm 4.3.2), and the Harbor Helm chart 1.19.4 (Harbor 2.15.4) over HTTPS with a certificate made by the openssl commands above. Client tools: Helm 4.3.2 (macOS, and the Linux binary for the error texts), kubectl v1.37.3, OpenSSL 4.1.0 and LibreSSL 3.3.6, kubeconform v0.6.7. Harbor ran with a private project, a robot account (push and pull), and a Developer, a Maintainer and a Guest user; because Harbor's registry image exists only for amd64 and crashed under emulation on this arm64 machine, the Harbor registry container was replaced by `registry:2.8.3`, and Harbor's core restarted now and then under emulation (some commands failed with 502 or 503 during restarts and were repeated). Verified: every command and manifest in this README from the walk through the delivery zip in the order written (namespace, pull Secret, node CA, repository Secret and CA ConfigMap, session Secret, Application), the Application reaching Synced and Healthy, `GET /healthz` and `GET /api/clusters` (also through the Ingress), the Argo CD CLI commands, an upgrade by `targetRevision`, the three ways to obtain `registry-ca.pem` (made with openssl; extracted from a leaf-only, a leaf plus CA, and a leaf plus intermediate chain), the SAN and IP SAN checks, and every error text quoted above.

Re-run after the files were renamed to the registry-neutral names (`application-registry.yaml`, `registry-pull-secret.yaml`, Secret `registry-pull`, `registry-repo`): a second kind v0.33.0 cluster with ingress-nginx 1.13.3, Argo CD v3.6.4, and the Harbor Helm chart 1.19.4 (Harbor 2.15.4, this time with Harbor's own registry image) behind a private CA, Helm 4.3.2, Docker 29.5.2 (colima). The steps in the order written (project and robot, `helm push` to `<project>/charts`, `docker push` of the image, node CA, `registry-pull-secret.yaml`, session Secret, repository Secret and CA ConfigMap, `application-registry.yaml`) took the Application to Synced and Healthy; the pod pulled `<registry-host>/<project>/aperio:0.6.0` with the `registry-pull` Secret, and `GET /healthz` and `GET /api/clusters` answered through the Ingress. In kind the Ingress shows no address and Argo CD keeps the Application Progressing until ingress-nginx is started with `--publish-status-address=<node IP>` (a kind detail, not part of the examples). The Argo CD CLI forms, the upgrade, the failure symptoms, and the three ways to obtain the CA are those of the earlier run.
