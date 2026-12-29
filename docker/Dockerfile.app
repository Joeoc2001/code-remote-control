FROM node:22-alpine AS font
ARG NERD_FONT_VERSION

RUN apk add --no-cache woff2 \
  && wget -O /tmp/nerdfont.zip "https://github.com/ryanoasis/nerd-fonts/releases/download/v${NERD_FONT_VERSION:?}/JetBrainsMono.zip" \
  && unzip -o -j /tmp/nerdfont.zip JetBrainsMonoNerdFontMono-Regular.ttf -d /fonts \
  && woff2_compress /fonts/JetBrainsMonoNerdFontMono-Regular.ttf \
  && rm /tmp/nerdfont.zip /fonts/JetBrainsMonoNerdFontMono-Regular.ttf

FROM node:22-alpine AS build
ARG BUILD_ID=unknown

WORKDIR /app

COPY package.json package-lock.json* ./
COPY packages/shared/package.json ./packages/shared/
COPY packages/container-metadata-types/package.json ./packages/container-metadata-types/
COPY packages/client/package.json ./packages/client/
COPY packages/server/package.json ./packages/server/

RUN npm ci \
  --workspace packages/shared \
  --workspace packages/container-metadata-types \
  --workspace packages/client \
  --workspace packages/server

COPY tsconfig.base.json ./
COPY packages/shared/ ./packages/shared/
COPY packages/container-metadata-types/ ./packages/container-metadata-types/
COPY packages/client/ ./packages/client/
COPY packages/server/ ./packages/server/
COPY --from=font /fonts/ ./packages/client/public/fonts/

RUN echo "{\"buildId\":\"${BUILD_ID}\"}" > packages/server/build-info.json

RUN npm run build

FROM node:22-alpine

WORKDIR /app

COPY package.json package-lock.json* ./
COPY packages/shared/package.json ./packages/shared/
COPY packages/container-metadata-types/package.json ./packages/container-metadata-types/
COPY packages/server/package.json ./packages/server/
COPY packages/client/package.json ./packages/client/

RUN npm ci --omit=dev \
  --workspace packages/shared \
  --workspace packages/container-metadata-types \
  --workspace packages/server \
  --workspace packages/client

COPY packages/shared/ ./packages/shared/
COPY packages/container-metadata-types/ ./packages/container-metadata-types/
COPY --from=build /app/packages/server/dist/ ./packages/server/dist/
COPY --from=build /app/packages/server/build-info.json ./packages/server/build-info.json
COPY --from=build /app/packages/client/dist/ ./packages/client/dist/

EXPOSE 3000

CMD ["node", "packages/server/dist/index.js"]
