// Copy to the clipboard. The async API is only in a secure context: on plain
// http outside localhost every Copy button would throw (see docs/mobile-roadmap.md),
// so the old way is the fallback that keeps them working.

export async function copyText(text: string): Promise<void> {
  // The async API is only in a secure context: outside localhost it is simply absent.
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Not granted: the old way below.
    }
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.append(ta);
  ta.select();
  try {
    document.execCommand('copy');
  } finally {
    ta.remove();
  }
}
