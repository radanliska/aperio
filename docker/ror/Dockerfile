# Elasticsearch with the ReadonlyREST plugin (a test stack, see docker/ror/compose.yaml).
# The plugin archive is NOT part of the repository: download the one matching the Elasticsearch
# version into docker/ror/zips/ (it is git-ignored). Build, for example:
#   docker build -f docker/ror/Dockerfile docker/ror \
#     --build-arg ES_VERSION=8.15.1 --build-arg ROR_ZIP=readonlyrest-1.59.0_es8.15.1.zip -t ap-ror8
ARG ES_VERSION=8.15.1
FROM docker.elastic.co/elasticsearch/elasticsearch:${ES_VERSION}
ARG ROR_ZIP
USER root
COPY zips/${ROR_ZIP} /tmp/ror.zip
# Install the plugin (the extra permissions are accepted by --batch), then apply the patch the
# plugin needs in the Elasticsearch libraries, and verify it. Older plugin versions take the
# confirmation on stdin, newer ones as an option (the option first, then stdin; the exit codes are
# unreliable, so the output of verify decides). ReadonlyREST replaces X-Pack security.
RUN test -n "${ROR_ZIP}" \
 && bin/elasticsearch-plugin install --batch file:///tmp/ror.zip \
 && ROR_TOOLS="jdk/bin/java -jar plugins/readonlyrest/ror-tools.jar" \
 && ( $ROR_TOOLS patch --I_UNDERSTAND_AND_ACCEPT_ES_PATCHING=yes || true ) \
 && ( $ROR_TOOLS verify | grep -q "is patched!" || ( echo yes | $ROR_TOOLS patch ) ) \
 && $ROR_TOOLS verify | grep -q "is patched!" \
 && rm -f /tmp/ror.zip
# A self-signed certificate for the HTTP port (test data only; ReadonlyREST reads a Java keystore).
RUN jdk/bin/keytool -genkeypair -alias ror -keyalg RSA -keysize 2048 -validity 3650 \
      -dname "CN=localhost" -ext "SAN=dns:localhost,ip:127.0.0.1" \
      -storetype JKS -keystore config/ror-keystore.jks -storepass readonlyrest -keypass readonlyrest
# ReadonlyREST reads these from the file (an environment setting is not enough): X-Pack security off,
# HTTPS on the HTTP port with the keystore above (the SSL settings must be in elasticsearch.yml).
RUN printf '%s\n' 'xpack.security.enabled: false' 'http.type: ssl_netty4' \
      'readonlyrest.ssl.keystore_file: "ror-keystore.jks"' \
      'readonlyrest.ssl.keystore_pass: "readonlyrest"' 'readonlyrest.ssl.key_pass: "readonlyrest"' \
      >> config/elasticsearch.yml
COPY readonlyrest.yml config/readonlyrest.yml
RUN chown -R elasticsearch:root config/readonlyrest.yml config/ror-keystore.jks \
 && chown -R elasticsearch:root plugins lib
USER elasticsearch
