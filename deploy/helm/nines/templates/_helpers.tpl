{{/* Chart name. */}}
{{- define "nines.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Fully qualified name, used as the prefix of every resource. */}}
{{- define "nines.fullname" -}}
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

{{/* <fullname>-<suffix>, kept under 63 characters. Call with (list . "suffix"). */}}
{{- define "nines.componentName" -}}
{{- $ctx := index . 0 -}}
{{- printf "%s-%s" (include "nines.fullname" $ctx | trunc (int (sub 62 (len (index . 1))))) (index . 1) | trimSuffix "-" -}}
{{- end -}}

{{- define "nines.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Common labels. Call with (list . "component"). */}}
{{- define "nines.labels" -}}
{{- $ctx := index . 0 -}}
helm.sh/chart: {{ include "nines.chart" $ctx }}
{{ include "nines.selectorLabels" . }}
app.kubernetes.io/version: {{ $ctx.Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ $ctx.Release.Service }}
app.kubernetes.io/part-of: nines
{{- with $ctx.Values.commonLabels }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{/* Selector labels. Call with (list . "component"). */}}
{{- define "nines.selectorLabels" -}}
{{- $ctx := index . 0 -}}
app.kubernetes.io/name: {{ include "nines.name" $ctx }}
app.kubernetes.io/instance: {{ $ctx.Release.Name }}
app.kubernetes.io/component: {{ index . 1 }}
{{- end -}}

{{- define "nines.image" -}}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) -}}
{{- end -}}

{{- define "nines.mariadb.fullname" -}}
{{- include "nines.componentName" (list . "mariadb") -}}
{{- end -}}

{{- define "nines.mariadb.secretName" -}}
{{- default (include "nines.mariadb.fullname" .) .Values.mariadb.auth.existingSecret -}}
{{- end -}}

{{- define "nines.mariadb.secretKey" -}}
{{- ternary .Values.mariadb.auth.existingSecretKey "mariadb-password" (not (empty .Values.mariadb.auth.existingSecret)) -}}
{{- end -}}

{{/* In-cluster URL of the server Service, used by the agent and probes. */}}
{{- define "nines.server.internalUrl" -}}
{{- printf "http://%s:%v" (include "nines.fullname" .) .Values.server.service.port -}}
{{- end -}}

{{/* PUBLIC_URL: explicit, else derived from the first Ingress host. */}}
{{- define "nines.server.publicUrl" -}}
{{- if .Values.server.publicUrl -}}
{{- .Values.server.publicUrl | trimSuffix "/" -}}
{{- else if and .Values.server.ingress.enabled .Values.server.ingress.hosts -}}
{{- $host := (first .Values.server.ingress.hosts).host -}}
{{- $tls := false -}}
{{- range .Values.server.ingress.tls -}}
{{- if has $host (.hosts | default (list)) -}}{{- $tls = true -}}{{- end -}}
{{- end -}}
{{- printf "%s://%s" (ternary "https" "http" $tls) $host -}}
{{- end -}}
{{- end -}}

{{/*
Value of a key in an existing Secret (base64), or "" when the Secret or key does
not exist. lookup returns nothing under `helm template` and --dry-run.
Call with (list . "secret-name" "KEY").
*/}}
{{- define "nines.lookupSecretKey" -}}
{{- $ctx := index . 0 -}}
{{- $secret := lookup "v1" "Secret" $ctx.Release.Namespace (index . 1) -}}
{{- if and $secret $secret.data -}}
{{- index $secret.data (index . 2) | default "" -}}
{{- end -}}
{{- end -}}

{{/* Value checks, rendered by validate.yaml. */}}
{{- define "nines.validate" -}}
{{- if .Values.server.enabled -}}
{{- if and (not .Values.mariadb.enabled) (not .Values.externalDatabase.url) (not .Values.externalDatabase.existingSecret) -}}
{{- fail "nines: no database. Keep mariadb.enabled=true, or set externalDatabase.url or externalDatabase.existingSecret." -}}
{{- end -}}
{{- if and .Values.mariadb.enabled (or .Values.externalDatabase.url .Values.externalDatabase.existingSecret) -}}
{{- fail "nines: set mariadb.enabled=false when using externalDatabase." -}}
{{- end -}}
{{- if and .Values.server.secretKey (lt (len .Values.server.secretKey) 32) -}}
{{- fail "nines: server.secretKey must be at least 32 characters." -}}
{{- end -}}
{{- if and .Values.server.metricsToken (lt (len .Values.server.metricsToken) 16) -}}
{{- fail "nines: server.metricsToken must be at least 16 characters." -}}
{{- end -}}
{{- end -}}
{{- if and .Values.agent.enabled (not .Values.agent.token) (not .Values.agent.existingSecret) -}}
{{- fail "nines: agent.enabled needs agent.token or agent.existingSecret (an API token created in nines)." -}}
{{- end -}}
{{- if and .Values.agent.enabled (not .Values.server.enabled) (not .Values.agent.url) -}}
{{- fail "nines: agent.url is required when server.enabled=false." -}}
{{- end -}}
{{- $names := list -}}
{{- range .Values.probes -}}
{{- if not .name -}}{{- fail "nines: every probes[] entry needs a name." -}}{{- end -}}
{{- if has .name $names -}}{{- fail (printf "nines: duplicate probe name %q." .name) -}}{{- end -}}
{{- $names = append $names .name -}}
{{- if and (not .token) (not .existingSecret) -}}
{{- fail (printf "nines: probe %q needs token or existingSecret." .name) -}}
{{- end -}}
{{- if and (not $.Values.server.enabled) (not .url) (not $.Values.probe.url) -}}
{{- fail (printf "nines: probe %q needs a url (probe.url or probes[].url) when server.enabled=false." .name) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "nines.agent.fullname" -}}
{{- include "nines.componentName" (list . "agent") -}}
{{- end -}}

{{- define "nines.agent.serviceAccountName" -}}
{{- default (include "nines.agent.fullname" .) .Values.agent.serviceAccount.name -}}
{{- end -}}

{{/* Name of the cluster-scoped RBAC objects: includes the namespace, since two
releases with the same name in different namespaces would otherwise collide. */}}
{{- define "nines.agent.clusterRoleName" -}}
{{- printf "%s-%s" .Release.Namespace (include "nines.agent.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
