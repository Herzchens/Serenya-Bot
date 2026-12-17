import readline from 'node:readline';
import { Innertube, Platform } from 'youtubei.js';
// The evaluator their guide gives for Node.
Platform.shim.eval = async (data) => new Function(data.output)();
const yt = await Innertube.create();
// The library's default client first; whichever gave an address goes first from then on.
const clients = [undefined, 'ANDROID_VR', 'TV', 'IOS', 'MWEB'];
const id = (u) => new URL(u).searchParams.get('v');
async function ask(op, arg) {
  if (op === 'video') return { title: (await yt.getBasicInfo(id(arg))).basic_info.title };
  if (op === 'audio') {
    const errors = [];
    for (const client of clients.slice()) {
      try {
        const info = await yt.getBasicInfo(id(arg), client && { client });
        const format = info.chooseFormat({ type: 'audio', quality: 'best' });
        const url = await format.decipher(yt.session.player);
        if (url) clients.unshift(...clients.splice(clients.indexOf(client), 1));
        if (url) return { title: info.basic_info.title, url, client: client ?? 'default', headers: {} };
      } catch (e) { errors.push(`${client}: ${e.message}`); }
    }
    throw new Error(errors.join('; '));
  }
  if (op === 'search') return { n: (await yt.search(arg[1], { type: 'video' })).videos.length };
  let p = await yt.getPlaylist(new URL(arg).searchParams.get('list')), n = p.videos.length;
  while (p.has_continuation) { p = await p.getContinuation(); n += p.videos.length; }
  return { n };
}
console.log(JSON.stringify({ ready: '18.3.0' }));
for await (const line of readline.createInterface({ input: process.stdin })) {
  const q = JSON.parse(line);
  console.log(JSON.stringify(await ask(q.op, q.arg).catch((e) => ({ error: String(e.message).slice(0, 300) }))));
}
