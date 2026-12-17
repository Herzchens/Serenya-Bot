FROM node:26-bookworm-slim
WORKDIR /app
RUN npm init -y >/dev/null && npm install --omit=dev youtubei.js@18.3.0
COPY adapter.mjs .
CMD ["node", "adapter.mjs"]
