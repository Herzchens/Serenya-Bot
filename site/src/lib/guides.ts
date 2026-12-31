import type { Section } from './captions';
import type { Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
/** What a page is about and how to read its charts. The results themselves stay in the charts. */
export const guides: Record<Section, { lead: Text; tips: Text[] }> = {
  'music-bots': {
    lead: T(
      'Four bots you can install yourself, measured from the command in Discord to the sound in the room.',
      'Bốn bot nhạc bạn có thể tự cài, được đo từ lúc gõ lệnh trong Discord tới khi nhạc vang lên trong phòng.',
    ),
    tips: [
      T(
        'Find the number of voice channels you expect on the bottom axis, then compare the lines above it.',
        'Tìm trên trục ngang số kênh thoại bạn định phục vụ, rồi so các đường ở vị trí đó.',
      ),
      T(
        'Check "Music heard" before CPU. A bot that skips music also needs less CPU.',
        'Xem "Nhạc nghe được" trước rồi hãy xem CPU, vì bot phát thiếu nhạc thì đương nhiên cũng tốn ít CPU hơn.',
      ),
      T(
        'Red starts its own Lavalink server to play. The numbers for Red include that server.',
        'Red tự bật thêm một server Lavalink để phát nhạc, nên số đo của Red tính cả Lavalink.',
      ),
    ],
  },
  'audio-engines': {
    lead: T(
      'Serenya is a whole bot. The other three only play, and the bot they need in front of them is not counted.',
      'Serenya là một bot hoàn chỉnh. Ba chương trình còn lại chỉ lo việc phát nhạc và cần thêm một bot riêng để nhận lệnh. Số đo ở đây không tính bot đó.',
    ),
    tips: [
      T(
        'Choose the test that fits your music. "Opus sent as is" covers tracks that are already Opus, "MP3 re-encoded" covers those that have to be converted.',
        'Chọn bài đo giống với loại nhạc bạn hay phát: "Phát thẳng Opus" là nhạc vốn đã ở dạng Opus, "Mã hóa lại MP3" là nhạc phải chuyển đổi trước khi phát.',
      ),
      T(
        'Find your number of players on the bottom axis. The order can change as players are added.',
        'Tìm trên trục ngang số player bạn cần. Thứ hạng có thể đổi khi số player tăng lên.',
      ),
      T(
        'To compare the encoders themselves, use the chart "Re-encoding at the same bitrate".',
        'Nếu chỉ muốn so khả năng mã hóa, xem biểu đồ "Mã hóa lại ở cùng bitrate".',
      ),
    ],
  },
  resolvers: {
    lead: T(
      'Before a track can play, a link or a search has to become an audio address. This page times that step.',
      'Từ một link hoặc từ khóa, chương trình phải tìm ra đường dẫn tới file âm thanh thật thì mới phát được. Trang này đo xem bước đó mất bao lâu.',
    ),
    tips: [
      T(
        'Look at how many tries worked first. A fast answer that fails half the time is not much use.',
        'Xem số lần thành công trước. Tra nhanh mà cứ hai lần lại hỏng một thì cũng không giúp được gì nhiều.',
      ),
      T(
        '"First time" asks the service. "Same track again" shows how well the answer is kept.',
        '"Lần đầu" là phải hỏi dịch vụ. "Tra lại cùng bài" cho thấy chương trình tận dụng kết quả đã có tốt tới đâu.',
      ),
      T(
        'The direct links use a server on the same machine, so that chart shows the software without the internet.',
        'Bài đo link trực tiếp dùng server đặt ngay trên máy đo, nên biểu đồ đó chỉ phản ánh phần mềm, không phụ thuộc Internet.',
      ),
    ],
  },
  'audio-quality': {
    lead: T(
      'Music that is not Opus has to be converted for Discord, and every conversion loses a little. This page measures how much.',
      'Discord chỉ nhận Opus, nên nhạc ở định dạng khác phải được chuyển đổi, và lần nào chuyển đổi cũng mất một ít chất lượng. Trang này đo xem mất bao nhiêu.',
    ),
    tips: [
      T(
        '"Default settings" is what you hear after installing. The two 99 kbps tests compare the encoders on equal terms.',
        '"Cấu hình mặc định" là chất lượng bạn nghe được ngay sau khi cài. Hai bài đo 99 kbps đặt các chương trình vào cùng một điều kiện.',
      ),
      T(
        'Look at the bitrate as well. More data usually means closer to the original.',
        'Nhớ xem cả bitrate, vì gửi nhiều dữ liệu hơn thì thường cũng sát bản gốc hơn.',
      ),
    ],
  },
  'dave-validation': {
    lead: T(
      "DAVE is Discord's end-to-end encryption for voice. This page shows what it costs.",
      'DAVE là lớp mã hóa đầu cuối mà Discord dùng cho kênh thoại. Trang này đo xem bật nó lên thì tốn thêm bao nhiêu CPU và RAM.',
    ),
    tips: [
      T(
        'Compare "Without DAVE" and "With DAVE" for the same program. The difference is the cost.',
        'So "Tắt DAVE" với "Bật DAVE" của cùng một chương trình. Phần chênh lệch chính là chi phí của mã hóa.',
      ),
      T(
        'The last table runs both test tools on the same programs, so you can see where they agree.',
        'Bảng cuối dùng cả hai công cụ để đo cùng những chương trình đó, để bạn thấy hai bên khớp nhau tới đâu.',
      ),
    ],
  },
  reliability: {
    lead: T(
      'In these tests the music source was broken on purpose, and the servers were given very little CPU and memory.',
      'Ở đây nguồn nhạc bị cố ý làm hỏng, hoặc server chỉ được cấp rất ít CPU và RAM.',
    ),
    tips: [
      T(
        'Each row of the table is one fault. The time is how long listeners waited, or how long until the error was reported.',
        'Mỗi dòng trong bảng là một sự cố. Con số cho biết người nghe phải chờ bao lâu, hoặc sau bao lâu thì chương trình báo lỗi.',
      ),
      T('"Failed" means the music never came.', '"Hỏng" nghĩa là nhạc không phát được.'),
      T(
        'On a small VPS, start with "On a small server" and pick the size closest to yours.',
        'Nếu bạn dùng VPS nhỏ, hãy xem phần "Trên máy cấu hình thấp" trước và chọn cấu hình gần với máy của bạn nhất.',
      ),
    ],
  },
  'optimization-history': {
    lead: T(
      'Serenya against its own older builds. Other projects are not part of this page.',
      'Trang này so Serenya với chính các phiên bản cũ của nó, không so với dự án khác.',
    ),
    tips: [
      T(
        'Compare the two colours inside one chart: version 2.0.0 and a later one. That is 2.1.0 for the load and the commands, and a build from shortly before it for the source formats.',
        'So hai màu trong cùng một biểu đồ: một màu là bản 2.0.0, màu kia là bản mới hơn. Với mức tải và tốc độ lệnh, đó là 2.1.0. Với định dạng nguồn, đó là một bản thử ngay trước 2.1.0.',
      ),
      T(
        'Most tests ran the playback part alone. For the whole bot, see Music bots.',
        'Phần lớn bài đo ở đây chỉ chạy phần phát nhạc. Muốn xem số đo của cả bot, bạn sang trang Bot nhạc.',
      ),
    ],
  },
};
