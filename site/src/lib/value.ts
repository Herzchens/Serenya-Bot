import { find, metrics } from './data';
import { number, type Lang } from './i18n';

type Key = Parameters<typeof find>;
/** Numbers for prose, at the published precision. A missing one stops the build, so no sentence can outlive its data. */
export function values(lang: Lang) {
  const row = (...key: Key) => {
    const r = find(...key);
    if (!r || r.median === null) throw new Error(`no data: ${key.join(' ')}`);
    return r;
  };
  return {
    row,
    v: (...key: Key) => {
      const r = row(...key);
      return number(lang, r.median!, metrics[r.metric].digits);
    },
    seconds: (...key: Key) => number(lang, row(...key).median! / 1000, 1),
  };
}
