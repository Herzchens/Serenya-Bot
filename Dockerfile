# The image around a program that is already built: .github/workflows/image.yml
# puts one for each system into the build context, as amd64/serenya and
# arm64/serenya. It has no shell and does not run as root.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS base

# Makes /data without a shell; it is given to the user of the image below.
FROM base AS data
WORKDIR /data

FROM base
ARG TARGETARCH
COPY --chmod=0755 ${TARGETARCH}/serenya /usr/local/bin/serenya
COPY --from=data --chown=nonroot:nonroot /data /data
# `serenya update` refuses to change a file of an image.
ENV SERENYA_CONTAINER=1
# config.yml and the database are looked for here.
WORKDIR /data
VOLUME /data
ENTRYPOINT ["/usr/local/bin/serenya"]
CMD ["run"]
