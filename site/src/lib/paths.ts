import manifest from '../../public/data/manifest.json';
import { snapshot } from './data';
import type { Lang } from './i18n';

export const base = import.meta.env.BASE_URL.replace(/\/$/, '') + '/';
export const home = (lang: Lang) => base + (lang === 'vi' ? 'vi/' : '');
export const runs = (lang: Lang) => `${home(lang)}runs/${snapshot}/`;
/** English lives at the root, Vietnamese under vi/. */
export const languages: { params: { lang: string | undefined }; props: { lang: Lang } }[] = [
  { params: { lang: undefined }, props: { lang: 'en' } },
  { params: { lang: 'vi' }, props: { lang: 'vi' } },
];
/** Every run that ever had pages, the newest first. */
export const published = [...manifest.snapshots.map((s) => s.id), ...manifest.retired];
