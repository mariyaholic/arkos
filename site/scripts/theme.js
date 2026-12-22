// Apply preferences before the first paint.
(() => {
  const root = document.documentElement;
  root.classList.add('js');
  let saved;
  try {
    saved = localStorage.getItem('arkos-face');
    root.toggleAttribute('data-paused', localStorage.getItem('arkos-pause') === 'true');
  } catch { /* Use system preference. */ }
  if (saved) root.dataset.manual = '';
  root.dataset.face = saved || (matchMedia('(prefers-color-scheme: light)').matches ? 'sumimi' : 'dark');
})();
