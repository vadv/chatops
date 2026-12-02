// The tab icon says whether anything is running: mint when quiet, a blinking amber
// diamond while at least one turn is in progress — visible from any other tab. It wears
// the page's colors, whichever scheme is in force.

import { onSchemeChange } from './theme';

let link: HTMLLinkElement | null = null;
let blink: ReturnType<typeof setInterval> | undefined;
let running = 0;

const icon = (fill: string, opacity = 1) => {
  const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">` +
    `<rect width="64" height="64" rx="14" fill="${css('--bg-1') || '#0b0c10'}"/>` +
    `<rect x=".5" y=".5" width="63" height="63" rx="13.5" fill="none" stroke="${css('--line-3') || 'rgba(255,255,255,.12)'}"/>` +
    `<path d="M32 13 51 32 32 51 13 32Z" fill="${fill}" opacity="${opacity}"/></svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
};

const mint = () => getComputedStyle(document.documentElement).getPropertyValue('--mint').trim() || '#4fe3c1';
const amber = () => getComputedStyle(document.documentElement).getPropertyValue('--amber').trim() || '#f6b84e';

/** Draw the current state; the blink, if any, starts over. */
function draw() {
  if (!link) return;
  clearInterval(blink);
  if (running === 0) {
    link.href = icon(mint());
    return;
  }
  let bright = true;
  link.href = icon(amber());
  blink = setInterval(() => {
    bright = !bright;
    if (link) link.href = icon(amber(), bright ? 1 : 0.35);
  }, 650);
}

export function faviconActivity(count: number) {
  if (!link) {
    link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
    if (!link) {
      link = document.createElement('link');
      link.rel = 'icon';
      document.head.append(link);
    }
  }
  if (count === running) return;
  running = count;
  draw();
}

// The scheme in force changed: the same state, in the other colors.
onSchemeChange(draw);
