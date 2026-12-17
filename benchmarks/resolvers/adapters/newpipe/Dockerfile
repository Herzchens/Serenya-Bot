FROM gradle:jdk21 AS build
WORKDIR /src
COPY build.gradle settings.gradle ./
COPY src ./src/main/java
RUN gradle --no-daemon -q installDist
FROM eclipse-temurin:21-jre
COPY --from=build /src/build/install/adapter /app
CMD ["/app/bin/adapter"]
