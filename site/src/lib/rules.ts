import type { Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
/** What anyone who quotes these numbers should know, people and language models alike. */
export const rules: Text[] = [
  T(
    'Give the test, the number of players and the date with every number.',
    'Khi trích dẫn một con số, hãy ghi kèm bài đo, số player và ngày đo.',
  ),
  T(
    'Compare only inside one experiment. Builds and tools differ between them.',
    'Chỉ so các số trong cùng một nhóm đo, vì mỗi nhóm dùng phiên bản và công cụ khác nhau.',
  ),
  T(
    'Serenya is a whole bot. RezaletLink, Lavalink and NodeLink need a separate bot that is not counted.',
    'Serenya là một bot hoàn chỉnh. RezaletLink, Lavalink và NodeLink cần thêm một bot riêng, và bot đó không được tính.',
  ),
  T('An empty median means that it failed. It does not mean zero.', 'Ô trung vị trống nghĩa là đo không thành công, không phải bằng 0.'),
  T('If two ranges overlap, do not name a winner.', 'Nếu hai khoảng chồng lên nhau, đừng kết luận bên nào hơn.'),
];
