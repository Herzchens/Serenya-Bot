FROM golang:1-bookworm AS build
WORKDIR /src
COPY main.go .
RUN go mod init adapter && go get github.com/kkdai/youtube/v2@v2.10.8 && CGO_ENABLED=0 go build -ldflags="-s -w" -o /adapter .
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /adapter /adapter
CMD ["/adapter"]
