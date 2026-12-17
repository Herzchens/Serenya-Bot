FROM mcr.microsoft.com/dotnet/sdk:10.0 AS build
WORKDIR /src
COPY adapter.csproj Program.cs ./
RUN dotnet publish -c Release -o /out
FROM mcr.microsoft.com/dotnet/runtime:10.0
COPY --from=build /out /app
CMD ["dotnet", "/app/adapter.dll"]
