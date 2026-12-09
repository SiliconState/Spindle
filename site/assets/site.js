// Marks the header link of the section being read (aria-current), as the page scrolls.
// The page works the same without it.
const links = new Map();
for (const link of document.querySelectorAll('.top nav a[href^="#"]')) links.set(link.hash.slice(1), link);
const sections = [...document.querySelectorAll('main section[id]')];

let queued = false;
function mark() {
  queued = false;
  // The section whose top has passed a line a third of the way down the window.
  const line = window.innerHeight / 3;
  let current = '';
  for (const section of sections) if (section.getBoundingClientRect().top <= line) current = section.id;
  for (const [id, link] of links) {
    if (id === current) link.setAttribute('aria-current', 'true');
    else link.removeAttribute('aria-current');
  }
}

if (links.size) {
  addEventListener('scroll', () => {
    if (!queued) {
      queued = true;
      requestAnimationFrame(mark);
    }
  }, { passive: true });
  addEventListener('resize', mark);
  mark();
}

// A Copy button on each command (.cmd), where the clipboard can be written.
if (navigator.clipboard?.writeText) {
  for (const block of document.querySelectorAll('.cmd')) {
    const text = block.dataset.copy ?? block.querySelector('pre')?.textContent ?? '';
    if (!text.trim()) continue;
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = 'Copy';
    button.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(text.trim());
        button.textContent = 'Copied';
      } catch {
        button.textContent = 'Select it';
      }
      setTimeout(() => { button.textContent = 'Copy'; }, 1600);
    });
    block.append(button);
  }
}
