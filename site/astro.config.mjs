import { defineConfig } from 'astro/config';

export default defineConfig({
  site: 'https://herzchens.github.io',
  base: '/Serenya-Bot',
  trailingSlash: 'always',
  vite: { build: { rolldownOptions: { output: { codeSplitting: { groups: [{ name: 'zrender', test: /node_modules[\\/]zrender/ }] } } } } },
  i18n: { defaultLocale: 'en', locales: ['en', 'vi'] },
});
