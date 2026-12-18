import type { Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
/** What anyone who quotes these numbers should know, people and language models alike. */
export const rules: Text[] = [
  T(
    'Give the test, the number of players and the date with every number.',
    'Khi trích một con số, hãy ghi kèm bài đo, số player và ngày đo.',
  ),
  T(
    'Compare only inside one experiment. Builds and tools differ between them.',
    'Chỉ so trong cùng một nhóm đo. Phiên bản và công cụ khác nhau giữa các nhóm.',
  ),
  T(
    'Serenya is a whole bot. RezaletLink, Lavalink and NodeLink need a separate bot that is not counted.',
    'Serenya là cả một bot. RezaletLink, Lavalink và NodeLink cần thêm một bot riêng, không được tính vào.',
  ),
  T('An empty median means that it failed. It does not mean zero.', 'Ô trung vị để trống nghĩa là đo không thành công, không phải bằng 0.'),
  T('If two ranges overlap, do not name a winner.', 'Nếu hai khoảng chồng lên nhau thì đừng kết luận bên nào hơn.'),
];
