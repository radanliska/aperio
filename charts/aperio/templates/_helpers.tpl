{{/* Chart name, truncated to the 63 characters Kubernetes allows. */}}
{{- define "aperio.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Fully qualified release name. */}}
{{- define "aperio.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "aperio.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "aperio.selectorLabels" -}}
app.kubernetes.io/name: {{ include "aperio.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "aperio.labels" -}}
helm.sh/chart: {{ include "aperio.chart" . }}
{{ include "aperio.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "aperio.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "aperio.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{/* Image reference: the tag defaults to the chart appVersion (never a floating tag by accident). */}}
{{- define "aperio.image" -}}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) -}}
{{- end -}}

{{/* URL prefix of the app (config.server.base_path, "/" by default); the probes need it. */}}
{{- define "aperio.basePath" -}}
{{- default "/" .Values.config.server.base_path -}}
{{- end -}}

{{/* Secret that holds the session key: the existing one, or the one this chart creates. */}}
{{- define "aperio.secretName" -}}
{{- default (include "aperio.fullname" .) .Values.secret.existingSecret -}}
{{- end -}}

{{/* One TOML value: string, bool, list of values, or number. */}}
{{- define "aperio.tomlValue" -}}
{{- if kindIs "string" . -}}
{{- . | quote -}}
{{- else if kindIs "bool" . -}}
{{- . -}}
{{- else if kindIs "slice" . -}}
[{{ range $i, $e := . }}{{ if $i }}, {{ end }}{{ include "aperio.tomlValue" $e }}{{ end }}]
{{- else -}}
{{- int64 . -}}
{{- end -}}
{{- end -}}

{{/* Key/value lines of a flat map, one per line, keys sorted. */}}
{{- define "aperio.tomlPairs" -}}
{{- range $k, $v := . }}
{{ $k }} = {{ include "aperio.tomlValue" $v }}
{{- end }}
{{- end -}}

{{/* Secret that holds the OIDC client secret: the existing one, or the one this chart creates. */}}
{{- define "aperio.oidcSecretName" -}}
{{- default (printf "%s-oidc" (include "aperio.fullname" .)) .Values.secret.oidc.existingSecret -}}
{{- end -}}

{{/* True when the pod gets APERIO_OIDC_CLIENT_SECRET (provider oidc and a secret given). */}}
{{- define "aperio.oidcHasSecret" -}}
{{- if and (eq (toString .Values.config.auth.provider) "oidc") (or .Values.secret.oidc.existingSecret .Values.secret.oidc.clientSecret) -}}true{{- end -}}
{{- end -}}

{{/* Refuses an OIDC setup the app would reject or that would start without a secret by accident. */}}
{{- define "aperio.oidcValidate" -}}
{{- $o := default dict .Values.config.auth.oidc -}}
{{- if not $o.issuer }}
{{- fail "config.auth.oidc.issuer is required for the OpenID Connect login" }}
{{- end }}
{{- if not $o.client_id }}
{{- fail "config.auth.oidc.client_id is required for the OpenID Connect login" }}
{{- end }}
{{- if hasKey $o "client_secret" }}
{{- fail "config.auth.oidc.client_secret must not be set (it would end up in the ConfigMap): use secret.oidc.clientSecret or secret.oidc.existingSecret" }}
{{- end }}
{{- if hasKey $o "client_secret_file" }}
{{- fail "config.auth.oidc.client_secret_file is set by the chart from secret.oidc.*: remove it" }}
{{- end }}
{{- if and .Values.secret.oidc.existingSecret .Values.secret.oidc.clientSecret }}
{{- fail "set only one of secret.oidc.clientSecret and secret.oidc.existingSecret" }}
{{- end }}
{{- if and (not .Values.secret.oidc.existingSecret) (not .Values.secret.oidc.clientSecret) (not .Values.secret.oidc.publicClient) }}
{{- fail "the OpenID Connect login needs a client secret: set secret.oidc.clientSecret or secret.oidc.existingSecret (secret.oidc.publicClient: true for a public client without a secret)" }}
{{- end }}
{{- range .Values.config.clusters }}
{{- if eq (toString .auth) "login" }}
{{- fail (printf "cluster %q sets auth = \"login\" but auth.provider is \"oidc\", which has no Elasticsearch password to send to the cluster: use auth = \"basic\" (the user types an Elasticsearch account for the cluster) or auth = \"none\" for it" .id) }}
{{- end }}
{{- end }}
{{- end -}}

{{/* The complete aperio.toml. The app rejects keys that are not in docs/CONFIGURATION.md. */}}
{{- define "aperio.config" -}}
# Rendered by the Helm chart from the `config` values. Secrets are not part of this file.
[server]
listen = "0.0.0.0:{{ .Values.containerPort }}"
{{- include "aperio.tomlPairs" (omit .Values.config.server "listen" "session_key_file") }}
{{ range $name := list "safeguards" "session" "cache" "console" "debug" "ui" }}
{{- $tbl := index $.Values.config $name }}
{{- if $tbl }}

[{{ $name }}]
{{- include "aperio.tomlPairs" $tbl }}
{{- end }}
{{- end }}

{{- $auth := .Values.config.auth }}
{{- if $auth.provider }}

[auth]
provider = {{ include "aperio.tomlValue" $auth.provider }}
{{- end }}
{{- if or (eq (toString $auth.provider) "ldap") (and (not $auth.provider) $auth.ldap) }}
{{- if not $auth.ldap.url }}
{{- fail "config.auth.ldap.url is required for the LDAP login" }}
{{- end }}
{{- if not $auth.ldap.user_dn_template }}
{{- fail "config.auth.ldap.user_dn_template is required for the LDAP login" }}
{{- end }}

[auth.ldap]
{{- include "aperio.tomlPairs" .Values.config.auth.ldap }}
{{- end }}
{{- if eq (toString $auth.provider) "proxy" }}
{{- if not (or $auth.proxy.trusted_proxies .Values.config.server.trusted_proxies) }}
{{- fail "config.auth.provider proxy needs config.auth.proxy.trusted_proxies (or config.server.trusted_proxies): the addresses of the proxy that connects to the pod" }}
{{- end }}
{{- end }}
{{- if or $auth.proxy (eq (toString $auth.provider) "proxy") }}

[auth.proxy]
{{- include "aperio.tomlPairs" $auth.proxy }}
{{- end }}
{{- if and (eq (toString $auth.provider) "local") (not $auth.local.users) }}
{{- fail "config.auth.local.users is required for the local login (name and password_hash of every account)" }}
{{- end }}
{{- range $auth.local.users }}

[[auth.local.users]]
{{- include "aperio.tomlPairs" . }}
{{- end }}
{{- if eq (toString $auth.provider) "oidc" }}
{{- include "aperio.oidcValidate" . }}

[auth.oidc]
{{- include "aperio.tomlPairs" $auth.oidc }}
{{- else if $auth.oidc }}
{{- fail "config.auth.oidc is set but config.auth.provider is not \"oidc\": set the provider, or remove the block (a login must never be switched off by accident)" }}
{{- end }}
{{ range .Values.config.clusters }}

[[clusters]]
{{- include "aperio.tomlPairs" . }}
{{- end }}
{{ range .Values.config.ca_bundles }}

[[ca_bundles]]
{{- include "aperio.tomlPairs" . }}
{{- end }}
{{- end -}}
