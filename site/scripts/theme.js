// Apply preferences before the first paint.
(() => {
  const root = document.documentElement;
  root.classList.add('js');
  let saved;
  try {
    saved = localStorage.getItem('arkos-face');
    root.toggleAttribute('data-paused', localStorage.getItem('arkos-pause') === 'true');
  } catch { /* Storage is optional. */ }
  root.dataset.face = saved === 'sumimi' ? saved : 'dark';
})();
