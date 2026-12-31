# Elasticsearch with the ReadonlyREST plugin (a test stack, see docker/ror/compose.yaml).
# The base is the vendor's prebuilt image (ReadonlyREST installed and the Elasticsearch libraries
# patched, amd64 and arm64), so no plugin archive is needed. Build, for example:
#   docker build -f docker/ror/Dockerfile docker/ror \
#     --build-arg BASE_IMAGE=beshultd/elasticsearch-readonlyrest:8.19.26-ror-1.73.1 -t aperio-ror8:dev
ARG BASE_IMAGE=beshultd/elasticsearch-readonlyrest:8.19.26-ror-1.73.1
FROM ${BASE_IMAGE}
# The vendor image runs as root in its own examples and drops privileges in its entrypoint; the
# patching confirmation is harmless when the image is already patched. The user is left as the
# base image defines it.
ENV I_UNDERSTAND_AND_ACCEPT_ES_PATCHING=yes
USER root
# A self-signed certificate for the HTTP port (test data only; ReadonlyREST reads a Java keystore).
RUN jdk/bin/keytool -genkeypair -alias ror -keyalg RSA -keysize 2048 -validity 3650 \
      -dname "CN=localhost" -ext "SAN=dns:localhost,ip:127.0.0.1" \
      -storetype JKS -keystore config/ror-keystore.jks -storepass readonlyrest -keypass readonlyrest
# ReadonlyREST reads these from the file (an environment setting is not enough): X-Pack security off,
# HTTPS on the HTTP port with the keystore above. Existing lines of the base image are removed first,
# so no key appears twice.
RUN sed -i -E '/^(xpack\.security\.enabled|http\.type|readonlyrest\.ssl\.(keystore_file|keystore_pass|key_pass))[[:space:]]*:/d' config/elasticsearch.yml \
 && printf '%s\n' 'xpack.security.enabled: false' 'http.type: ssl_netty4' \
      'readonlyrest.ssl.keystore_file: "ror-keystore.jks"' \
      'readonlyrest.ssl.keystore_pass: "readonlyrest"' 'readonlyrest.ssl.key_pass: "readonlyrest"' \
      >> config/elasticsearch.yml
COPY readonlyrest.yml config/readonlyrest.yml
RUN if id elasticsearch >/dev/null 2>&1; then \
      chown -R elasticsearch:root config/readonlyrest.yml config/ror-keystore.jks config/elasticsearch.yml; fi
