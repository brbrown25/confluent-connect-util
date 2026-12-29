# Built by release.yml from the static release binaries, in a directory per architecture.
FROM scratch
ARG TARGETARCH
COPY ${TARGETARCH}/connect-util /connect-util
WORKDIR /work
USER 65532:65532
ENTRYPOINT ["/connect-util"]
