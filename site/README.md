# Benchmark site

Static site built with Astro. English is at `/`, Vietnamese at `/vi/`.

```sh
npm ci
npm run dev      # work on it
npm run format   # Prettier
npm run lint     # Prettier, ESLint and Stylelint
npm run build    # type check and build into dist/
npm run lint:html
python tools/check.py .
ruff check tools && ruff format --check tools
```

Where things are:

- `src/styles/site.css`: all colours are variables at the top, once per theme. `--s-<name>` is the colour of a project in the charts.
- `src/components/`: pages and parts. `Figure.astro` is one chart with its controls and tables, `Layout.astro` the header and footer.
- `src/lib/figures.ts`: what each chart shows. `captions.ts`: its title and notes, and the list of pages. `tables.ts`: plain tables.
- `src/lib/i18n.ts`: interface words in both languages.
- `src/scripts/chart.ts`: controls and rankings. `plot.ts`: the plots, loaded when one comes near. `save.ts`: SVG, PNG, CSV and JSON files.
- `src/data/` and `public/data/`: results, written by `tools/export.py` from the raw runs. Do not edit them by hand.
