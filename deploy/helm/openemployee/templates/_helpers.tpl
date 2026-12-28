{{- define "openemployee.name" -}}
{{- .Release.Name | trunc 45 | trimSuffix "-" -}}
{{- end -}}
{{- define "openemployee.container" -}}
image: {{ printf "%s:%s" .Values.image.repository .Values.image.tag | quote }}
imagePullPolicy: {{ .Values.image.pullPolicy }}
securityContext:
  allowPrivilegeEscalation: false
  capabilities:
    drop: ["ALL"]
env:
  - name: DATABASE_URL
    valueFrom:
      secretKeyRef:
        name: {{ required "set databaseSecret" .Values.databaseSecret | quote }}
        key: {{ .Values.databaseKey | quote }}
  - name: OPENEMPLOYEE_CREDENTIAL_KEY_FILE
    value: /secrets/credential-key
  {{- with .Values.passkeyOrigin }}
  - name: OPENEMPLOYEE_PASSKEY_ORIGIN
    value: {{ . | quote }}
  {{- end }}
volumeMounts:
  - name: staged-credential
    mountPath: /secrets
    readOnly: true
{{- end -}}
{{- define "openemployee.credentials" -}}
- name: staged-credential
  emptyDir:
    medium: Memory
- name: credentials
  secret:
    secretName: {{ required "set credentialSecret" .Values.credentialSecret | quote }}
    defaultMode: 0440
    items:
      - key: {{ .Values.credentialKey | quote }}
        path: credential-key
{{- end -}}
{{- define "openemployee.keyInit" -}}
- name: install-credential
  image: {{ printf "%s:%s" .Values.image.repository .Values.image.tag | quote }}
  imagePullPolicy: {{ .Values.image.pullPolicy }}
  command: ["/bin/sh", "-ec"]
  args: ["umask 077; cp /credential-source/credential-key /credential-target/credential-key"]
  securityContext:
    allowPrivilegeEscalation: false
    capabilities:
      drop: ["ALL"]
  volumeMounts:
    - name: credentials
      mountPath: /credential-source
      readOnly: true
    - name: staged-credential
      mountPath: /credential-target
{{- end -}}
{{- define "openemployee.podSecurity" -}}
runAsNonRoot: true
runAsUser: {{ .Values.runAsUser }}
runAsGroup: {{ .Values.runAsGroup }}
fsGroup: {{ .Values.runAsGroup }}
seccompProfile:
  type: RuntimeDefault
{{- end -}}
