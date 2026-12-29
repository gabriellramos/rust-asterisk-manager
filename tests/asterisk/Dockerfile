# syntax=docker/dockerfile:1
#
# Images for the integration tests, built from the repository root:
#   asterisk  only the Asterisk binary, the modules in modules.conf and their
#             libraries, on an empty base
#   sipp      only the SIPp binary and the scenarios, on an empty base
#   tests     only the compiled test binary, on distroless
#
# In each stage, what changes least comes first, so that editing the code only
# rebuilds the last layers.

ARG ASTERISK_VERSION=22

# ------------------------------------------------------------ certificates ---
# Created here, so that there is no private key in the repository. The tests read
# the authority from the TEST_CA variable of the dialplan, with | as line breaks.
FROM alpine/openssl AS certificates
WORKDIR /tls
RUN set -eu; \
    key="-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -noenc -days 3650"; \
    openssl req -x509 $key -keyout ca.key -out ca.crt -subj "/CN=Test CA"; \
    openssl req -x509 $key -keyout server.key -out server.crt -subj "/CN=asterisk.test" \
        -CA ca.crt -CAkey ca.key \
        -addext "basicConstraints=critical,CA:FALSE" \
        -addext "subjectAltName=DNS:asterisk.test"; \
    rm ca.key; \
    printf '[globals]\nTEST_CA=%s\n' "$(tr '\n' '|' < ca.crt)" > ca.conf; \
    chown -R 1000:1000 .

# ---------------------------------------------------------------- asterisk ---
FROM andrius/asterisk:${ASTERISK_VERSION}-alpine AS asterisk-files
COPY tests/asterisk/modules.conf /tmp/modules.conf
RUN set -eu; \
    modules=/usr/lib/asterisk/modules; \
    files=/usr/sbin/asterisk; \
    for module in $(sed -n 's/^require *= *//p' /tmp/modules.conf); do \
        files="$files $modules/$module"; \
    done; \
    # ldd reads one file at a time, and complains that the modules use symbols \
    # of the Asterisk binary. \
    libraries=$(for file in $files; do ldd "$file" 2>/dev/null || true; done \
        | sed -n 's/.*=> \(\/[^ ]*\).*/\1/p' | sort -u); \
    mkdir /rootfs; \
    tar -chf - $files $libraries /lib/ld-musl-*.so.1 | tar -xf - -C /rootfs; \
    cd /rootfs; \
    mkdir -p var/lib/asterisk var/log/asterisk var/run/asterisk; \
    chown -R 1000:1000 var; \
    # The Command action writes its output to a temporary file. \
    mkdir -m 1777 tmp

FROM scratch AS asterisk
COPY --from=asterisk-files /rootfs/ /
COPY --from=certificates /tls /etc/asterisk/tls
COPY tests/asterisk/*.conf /etc/asterisk/
# Silence, instead of the prompt of the attended transfers, which needs a file.
COPY tests/asterisk/sounds /var/lib/asterisk/sounds/en
USER 1000:1000
ENTRYPOINT ["/usr/sbin/asterisk", "-f"]

# -------------------------------------------------------------------- sipp ---
FROM scratch AS sipp
# Official static binary.
ADD --chmod=755 --checksum=sha256:8e8ecdbe923bf608c844038adfa35c8595400c4629d629f00d51539ac24cdfef \
    https://github.com/SIPp/sipp/releases/download/v3.7.7/sipp /sipp
COPY tests/asterisk/sipp /scenarios
USER 1000:1000
ENTRYPOINT ["/sipp", "-nostdin"]

# ------------------------------------------------------------------- tests ---
FROM rust:1-alpine AS tests-build
WORKDIR /app
ENV CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_STRIP=symbols

# Dependencies: rebuilt only when Cargo.toml changes. The empty sources give
# Cargo something to compile.
COPY Cargo.toml ./
RUN mkdir src tests benches \
    && touch src/lib.rs tests/integration.rs benches/throughput.rs \
    && cargo test --features tls --test integration --no-run

# Code: `touch` makes Cargo see these files as newer than the empty ones. The
# runner makes Cargo copy the test binary instead of running it, which does not
# depend on where Cargo puts it.
COPY src src
COPY tests/integration.rs tests/
RUN touch src/lib.rs tests/integration.rs \
    && cargo test --features tls --test integration \
        --config 'target."cfg(all())".runner = ["sh", "-c", "cp $0 /integration"]'

FROM gcr.io/distroless/static-debian12:nonroot AS tests
COPY --from=tests-build /integration /integration
ENTRYPOINT ["/integration"]
# The test with many calls runs alone: see CONTRIBUTING.md.
CMD ["--ignored", "--skip", "volume::"]
