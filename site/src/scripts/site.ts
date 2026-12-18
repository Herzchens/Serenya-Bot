import type { View } from '../lib/render';

const root = document.documentElement;
const header = document.querySelector<HTMLElement>('.top')!;
let last = scrollY;
addEventListener(
  'scroll',
  () => {
    if (Math.abs(scrollY - last) < 8) return;
    header.classList.toggle('away', scrollY > last && scrollY > header.offsetHeight);
    last = scrollY;
  },
  { passive: true },
);

for (const b of document.querySelectorAll<HTMLButtonElement>('[data-copy]')) {
  const label = b.querySelector('span')!;
  const before = label.textContent;
  b.hidden = !navigator.clipboard;
  b.addEventListener('click', async () => {
    await navigator.clipboard.writeText(document.getElementById(b.dataset.copy!)!.textContent!);
    label.textContent = b.nextElementSibling!.textContent = b.dataset.done!;
    setTimeout(() => {
      label.textContent = before;
      b.nextElementSibling!.textContent = '';
    }, 2000);
  });
}

const figures = document.querySelectorAll<HTMLElement>('.figure');
if (figures.length) {
  const { draw } = await import('./chart');
  for (const figure of figures) draw(figure, JSON.parse(figure.querySelector('.views')!.textContent!) as View[]);
  root.classList.remove('wait');
  // The tables collapse into charts, so a deep link has to be followed again.
  if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView();
}
