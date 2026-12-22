const $ = selector => document.querySelector(selector);
const root = document.documentElement;
const theme = $('#theme');
const system = matchMedia('(prefers-color-scheme: light)');

function save(key, value) {
  try { localStorage.setItem(key, value); } catch { /* Private storage is optional. */ }
}
function setTheme(light) {
  root.dataset.face = light ? 'sumimi' : 'dark';
  theme.querySelector('span').textContent = light ? 'Dark mode' : 'Light mode';
}
setTheme(root.dataset.face === 'sumimi');
theme.onclick = () => {
  setTheme(root.dataset.face !== 'sumimi');
  root.dataset.manual = '';
  save('arkos-face', root.dataset.face);
};
system.onchange = event => {
  if (!root.hasAttribute('data-manual')) setTheme(event.matches);
};


if ($('#panel')) {
  const switches = $('.switches');
  function showCapture() {
    const {theme} = switches.querySelector('[data-theme][aria-pressed=true]').dataset;
    const {size} = switches.querySelector('[data-size][aria-pressed=true]').dataset;
    for (const shot of document.querySelectorAll('.captures figure')) {
      shot.hidden = shot.dataset.theme !== theme || shot.dataset.size !== size;
    }
  }
  for (const button of switches.querySelectorAll('button')) {
    button.onclick = () => {
      for (const peer of button.parentElement.children) peer.setAttribute('aria-pressed', peer === button);
      showCapture();
    };
  }
  showCapture();
}

if ($('#map')) {
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const wide = matchMedia('(min-width: 1024px)');
  const motion = $('#motion');
  const map = $('#map');
  const slider = $('#wipe');
  const divider = $('#divider');
  const bracket = $('#bracket');
  const explain = $('#explain');
  const rows = [...document.querySelectorAll('#folders tr[data-folder]')];
  const tiles = [...map.querySelectorAll('.tile')];
  let selected = map.querySelector('.selected').dataset.folder;
  let paused = false;
  try { paused = localStorage.getItem('arkos-pause') === 'true'; } catch { /* Session only. */ }

  function placeInspector() {
    if (wide.matches) $('.preferences').before($('#inspector'));
    else $('#inspector-slot').append($('#inspector'));
  }
  wide.onchange = placeInspector;
  placeInspector();
  function updateMotion() {
    motion.hidden = reduced.matches;
    root.toggleAttribute('data-paused', paused || reduced.matches);
    motion.querySelector('span').textContent = paused ? 'Resume motion' : 'Pause motion';
    if (paused || reduced.matches) finishWipe();
  }
  motion.onclick = () => {
    paused = !paused;
    save('arkos-pause', String(paused));
    updateMotion();
  };
  reduced.onchange = updateMotion;
  const observer = new IntersectionObserver(([entry]) => {
    root.toggleAttribute('data-visible', entry.isIntersecting);
  });
  observer.observe(map);

  // Pick the portion of the selected tile with the most visible width.
  let split = 600;
  function drawBracket(animate) {
    const pair = tiles.filter(tile => tile.dataset.folder === selected);
    const parts = pair.map((tile, i) => {
      const x = Math.max(tile.x.baseVal.value, i ? split : 0);
      const right = Math.min(tile.x.baseVal.value + tile.width.baseVal.value, i ? 1200 : split);
      return { x, width: right - x, y: tile.y.baseVal.value + tile.height.baseVal.value / 2 };
    });
    const {x, y, width} = parts[0].width >= parts[1].width ? parts[0] : parts[1];
    bracket.setAttribute('d', width <= 0 ? '' : `M-8 ${y-12}v24M-8 ${y}H${x+5}m0-12v24`);
    if (animate && width > 0 && !reduced.matches && !paused) {
      const length = bracket.getTotalLength();
      bracket.animate([{strokeDasharray: length, strokeDashoffset: length},
        {strokeDasharray: length, strokeDashoffset: 0}], { duration: 180, easing: 'ease-out' });
    }
  }
  function readSize(row) {
    const current = split === 0 ? '#10' : '#11';
    $('#byte-label').textContent = 'Logical bytes (' + current + ')';
    $('#share-label').textContent = 'Parent share (' + current + ')';
    $('#bytes').textContent = split === 0 ? row.dataset.before : row.dataset.bytes;
    $('#share').textContent = split === 0 ? row.dataset.share : row.cells[4].textContent;
  }
  function select(id, animate = true) {
    selected = id;
    const row = rows.find(item => item.dataset.folder === id);
    for (const item of rows) item.querySelector('button').setAttribute('aria-pressed', item === row);
    for (const tile of tiles) tile.classList.toggle('selected', tile.dataset.folder === id);
    const path = $('#path');
    path.textContent = '';
    row.dataset.path.split('\\').forEach((piece, i) => {
      if (i) path.append('\\', document.createElement('wbr'));
      path.append(piece);
    });
    $('#delta').textContent = row.cells[3].textContent;
    readSize(row);
    drawBracket(animate);
  }
  for (const row of rows) {
    const label = row.querySelector('span');
    const button = document.createElement('button');
    button.textContent = label.textContent;
    button.setAttribute('aria-label', 'Inspect ' + row.dataset.path);
    label.replaceWith(button);
    row.onclick = () => select(row.dataset.folder);
  }
  for (const tile of tiles) tile.onclick = () => select(tile.dataset.folder);
  select(selected, false);
  map.classList.add('interactive');
  explain.onclick = () => {
    const active = root.classList.toggle('explaining');
    explain.setAttribute('aria-pressed', active);
    $('#meaning').textContent = active ? 'Growth alert' : 'Selected folder';
    for (const item of document.querySelectorAll('#reason, .threshold, #outline-key')) item.hidden = !active;
  };

  let frame, target;
  function wipe(percent) {
    const previous = split;
    split = 12 * percent;
    if ((previous === 0) !== (split === 0)) readSize(rows.find(row => row.dataset.folder === selected));
    slider.value = percent;
    slider.setAttribute('aria-valuetext', Math.round(percent) + '% after, ' + Math.round(100-percent) + '% before');
    $('#new rect').setAttribute('width', split);
    $('#old rect').setAttribute('x', split);
    $('#old rect').setAttribute('width', 1200-split);
    divider.setAttribute('transform', 'translate(' + split + ' 0)');
    divider.style.display = split === 0 || split === 1200 ? 'none' : '';
    $('.scale span:first-child').style.visibility = split ? '' : 'hidden';
    $('.scale span:last-child').style.visibility = split < 1200 ? '' : 'hidden';
    drawBracket(false);
  }
  function finishWipe() {
    if (frame) {
      cancelAnimationFrame(frame);
      frame = null;
      wipe(target);
    }
  }
  function drag(value) {
    cancelAnimationFrame(frame);
    frame = null;
    wipe(value);
  }

  // Sample the browser's cubic Bezier timing without animating SVG attributes in CSS.
  const curve = new KeyframeEffect(null, [], { duration: 360, easing: 'cubic-bezier(0.22, 0.61, 0.36, 1)', fill: 'both' });
  const clock = new Animation(curve);
  function slide(to) {
    if (reduced.matches || paused) return drag(to);
    cancelAnimationFrame(frame);
    target = to;
    const from = split / 12;
    const start = performance.now();
    function tick(time) {
      if (time - start >= 360) return finishWipe();
      clock.currentTime = time - start;
      wipe(from + (to - from) * curve.getComputedTiming().progress);
      frame = requestAnimationFrame(tick);
    }
    frame = requestAnimationFrame(tick);
  }
  slider.oninput = () => drag(slider.valueAsNumber);
  $('#before').onclick = () => slide(0);
  $('#after').onclick = () => slide(100);
  divider.onpointerdown = event => {
    divider.setPointerCapture(event.pointerId);
    event.preventDefault();
  };
  divider.onpointermove = event => {
    if (!divider.hasPointerCapture(event.pointerId)) return;
    const {left, width} = map.getBoundingClientRect();
    drag(Math.max(0, Math.min(100, Math.round((event.clientX - left) * 100 / width))));
  };
  updateMotion();
  wipe(50);

  for (const button of document.querySelectorAll('.copy')) {
    if (!navigator.clipboard?.writeText) continue;
    button.hidden = false;
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(button.previousElementSibling.textContent);
        button.textContent = 'Copied';
      } catch {
        button.textContent = 'Select and copy the command above';
      }
      setTimeout(() => { button.textContent = 'Copy command'; }, 2400);
    };
  }
}
