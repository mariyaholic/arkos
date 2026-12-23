// Apply preferences before the first paint.
(() => {
  const root = document.documentElement;
  root.classList.add('js');
  let saved;
  try {
    saved = localStorage.getItem('arkos-face');
    root.toggleAttribute('data-paused', localStorage.getItem('arkos-pause') === 'true');
  } catch { /* Storage is optional. */ }
  if (saved === 'sumimi' || saved === 'dark') {
    root.dataset.face = saved;
    root.dataset.manual = '';
  } else {
    root.dataset.face = 'dark';
  }
})();
