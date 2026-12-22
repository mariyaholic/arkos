const $ = selector => document.querySelector(selector);
const $$ = selector => [...document.querySelectorAll(selector)];
const root = document.documentElement;
const theme = $('#theme');
const menu = $('#menu');
const nav = $('#nav');
const motion = $('#motion');
const system = matchMedia('(prefers-color-scheme: light)');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const mobile = matchMedia('(max-width: 860px)');

function save(key, value) {
  try { localStorage.setItem(key, value); } catch { /* Storage is optional. */ }
}

function setTheme(light) {
  root.dataset.face = light ? 'sumimi' : 'dark';
  if (theme) {
    theme.querySelector('span').textContent = light ? 'Dark' : 'Light';
    theme.setAttribute('aria-pressed', String(light));
    theme.setAttribute('aria-label', light ? 'Switch to dark mode' : 'Switch to light mode');
  }
}

setTheme(root.dataset.face === 'sumimi');
if (theme) {
  theme.onclick = () => {
    setTheme(root.dataset.face !== 'sumimi');
    root.dataset.manual = '';
    save('arkos-face', root.dataset.face);
  };
}
system.onchange = event => {
  if (!root.hasAttribute('data-manual')) setTheme(event.matches);
};

let paused = false;
try { paused = localStorage.getItem('arkos-pause') === 'true'; } catch { /* Session only. */ }

const motionListeners = [];
function onMotionChange(fn) { motionListeners.push(fn); }
function updateMotion() {
  if (motion) {
    motion.hidden = reduced.matches;
    motion.querySelector('span').textContent = paused ? 'Resume motion' : 'Pause motion';
    motion.setAttribute('aria-pressed', String(paused));
  }
  root.toggleAttribute('data-paused', paused || reduced.matches);
  for (const fn of motionListeners) fn();
}
if (motion) {
  motion.onclick = () => {
    paused = !paused;
    save('arkos-pause', String(paused));
    updateMotion();
  };
}
reduced.onchange = updateMotion;

if (menu && nav) {
  const setMenu = open => {
    menu.setAttribute('aria-expanded', String(open));
    nav.classList.toggle('open', open);
  };
  menu.onclick = () => setMenu(!nav.classList.contains('open'));
  nav.addEventListener('click', event => {
    if (event.target.closest('a')) setMenu(false);
  });
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && nav.classList.contains('open')) {
      setMenu(false);
      menu.focus();
    }
  });
  document.addEventListener('click', event => {
    if (!nav.contains(event.target) && !menu.contains(event.target)) setMenu(false);
  });
  mobile.onchange = () => setMenu(false);
}

// Header scroll-spy for local section links
const navLinks = $$('#nav a[href^="#"]');
if (navLinks.length) {
  const updateCurrent = () => {
    let active = navLinks[0];
    for (const link of navLinks) {
      const target = $(link.getAttribute('href'));
      if (target && target.getBoundingClientRect().top <= innerHeight * 0.35) active = link;
    }
    for (const link of navLinks) {
      if (link === active) link.setAttribute('aria-current', 'location');
      else link.removeAttribute('aria-current');
    }
  };
  window.addEventListener('scroll', updateCurrent, { passive: true });
  updateCurrent();
}

// Interactive treemap survey (#survey)
if ($('#map')) {
  const map = $('#map');
  const slider = $('#wipe');
  const divider = $('#divider');
  const bracket = $('#bracket');
  const explain = $('#explain');
  const rows = $$('#folders tr[data-folder]');
  const tiles = [...map.querySelectorAll('.tile')];
  let selected = map.querySelector('.selected')?.dataset.folder ?? rows[0]?.dataset.folder;
  let split = 600;
  let frame;
  let target;

  const observer = new IntersectionObserver(([entry]) => {
    root.toggleAttribute('data-visible', entry.isIntersecting);
  });
  observer.observe(map);

  function drawBracket(animate) {
    const pair = tiles.filter(tile => tile.dataset.folder === selected);
    if (!pair.length) return;
    const parts = pair.map((tile, i) => {
      const x = Math.max(tile.x.baseVal.value, i ? split : 0);
      const right = Math.min(tile.x.baseVal.value + tile.width.baseVal.value, i ? 1200 : split);
      return { x, width: right - x, y: tile.y.baseVal.value + tile.height.baseVal.value / 2 };
    });
    const best = parts[1] && parts[1].width > parts[0].width ? parts[1] : parts[0];
    bracket.setAttribute('d', best.width <= 0 ? '' : `M-8 ${best.y - 12}v24M-8 ${best.y}H${best.x + 5}m0-12v24`);
    if (animate && best.width > 0 && !reduced.matches && !paused && bracket.getTotalLength) {
      const length = bracket.getTotalLength();
      bracket.animate(
        [{ strokeDasharray: length, strokeDashoffset: length }, { strokeDasharray: length, strokeDashoffset: 0 }],
        { duration: 180, easing: 'ease-out' }
      );
    }
  }

  function readSize(row) {
    if (!row) return;
    const before = split === 0;
    $('#bytes').textContent = before ? row.dataset.before : row.dataset.bytes;
    $('#share').textContent = before ? row.dataset.share : row.cells[4].textContent;
    if ($('#snapshot')) $('#snapshot').textContent = before ? '#10' : '#11';
  }

  function select(id, animate = true) {
    selected = id;
    const row = rows.find(item => item.dataset.folder === id);
    if (!row) return;
    for (const item of rows) item.querySelector('button')?.setAttribute('aria-pressed', String(item === row));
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
    if (label) {
      const button = document.createElement('button');
      button.type = 'button';
      button.textContent = label.textContent;
      button.setAttribute('aria-label', 'Inspect ' + row.dataset.path);
      label.replaceWith(button);
    }
    row.onclick = () => select(row.dataset.folder);
  }
  for (const tile of tiles) tile.onclick = () => select(tile.dataset.folder);
  select(selected, false);
  map.classList.add('interactive');

  const setExplain = active => {
    root.classList.toggle('explaining', active);
    explain.setAttribute('aria-pressed', String(active));
    $('#meaning').textContent = active ? 'Growth alert' : 'Selected folder';
    for (const item of $$('#reason, .threshold, #outline-key')) item.hidden = !active;
  };
  setExplain(false);
  explain.onclick = () => setExplain(!root.classList.contains('explaining'));

  function wipe(percent) {
    const previous = split;
    split = 12 * percent;
    if ((previous === 0) !== (split === 0)) readSize(rows.find(row => row.dataset.folder === selected));
    slider.value = percent;
    slider.setAttribute('aria-valuetext', Math.round(percent) + '% after, ' + Math.round(100 - percent) + '% before');
    $('#new rect').setAttribute('width', split);
    $('#old rect').setAttribute('x', split);
    $('#old rect').setAttribute('width', 1200 - split);
    divider.setAttribute('transform', 'translate(' + split + ' 0)');
    divider.style.display = split === 0 || split === 1200 ? 'none' : '';
    $('#before').setAttribute('aria-pressed', String(percent === 0));
    $('#after').setAttribute('aria-pressed', String(percent === 100));
    drawBracket(false);
  }

  function finishWipe() {
    if (frame) {
      cancelAnimationFrame(frame);
      frame = null;
      wipe(target);
    }
  }
  onMotionChange(() => {
    if (paused || reduced.matches) finishWipe();
  });

  function drag(value) {
    cancelAnimationFrame(frame);
    frame = null;
    wipe(value);
  }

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
    const { left, width } = map.getBoundingClientRect();
    drag(Math.max(0, Math.min(100, Math.round((event.clientX - left) * 100 / width))));
  };
  wipe(50);
}

// Panel & static reports console + lightbox dialog (#reports)
if ($('#reports')) {
  const screen = $('#screen');
  const screenImg = screen.querySelector('img');
  const provenance = $('#provenance');
  const rackLinks = $$('#reports .rack a');
  const groups = $$('#reports .controls .pair');
  const dialog = $('#reports dialog');
  const viewport = dialog.querySelector('.viewport');
  const caption = $('#caption');
  const zoom = $('#zoom');

  const captures = [
    { href: './assets/images/panel-dark-standard.png', webp: './assets/images/panel-dark-standard.webp', view: 'Panel', theme: 'Dark', size: 'Standard', w: 860, h: 580, label: 'Dark panel · Standard · 860 × 580', alt: 'Dark Arkos panel with a treemap of the workstation snapshot' },
    { href: './assets/images/panel-light-standard.png', webp: './assets/images/panel-light-standard.webp', view: 'Panel', theme: 'Light', size: 'Standard', w: 860, h: 580, label: 'Light panel · Standard · 860 × 580', alt: 'Light Arkos panel with a treemap of the workstation snapshot' },
    { href: './assets/images/panel-dark-compact.png', webp: './assets/images/panel-dark-compact.webp', view: 'Panel', theme: 'Dark', size: 'Compact', w: 680, h: 480, label: 'Dark panel · Compact · 680 × 480', alt: 'Dark compact Arkos panel' },
    { href: './assets/images/panel-light-compact.png', webp: './assets/images/panel-light-compact.webp', view: 'Panel', theme: 'Light', size: 'Compact', w: 680, h: 480, label: 'Light panel · Compact · 680 × 480', alt: 'Light compact Arkos panel' },
    { href: './assets/images/treemap.png', webp: './assets/images/treemap.webp', view: 'Static HTML', theme: 'Dark', size: 'Standard', w: 860, h: 620, label: 'Static HTML treemap · 1360 × 980', alt: 'Exported self-contained HTML treemap report' },
    { href: './assets/images/treemap-full.png', webp: './assets/images/treemap-full.webp', view: 'Static HTML', theme: 'Light', size: 'Compact', w: 860, h: 1043, label: 'Full static report · 1360 × 1650', alt: 'Full self-contained Arkos HTML report' },
  ];

  const state = { view: 'Panel', theme: 'Dark', size: 'Standard', index: 0 };
  let screenInitialized = false;
  let screenAnim = null;
  let screenGhostAnim = null;

  function renderCapture(idx) {
    state.index = (idx + captures.length) % captures.length;
    const item = captures[state.index];
    state.view = item.view;
    state.theme = item.theme;
    state.size = item.size;
    const prevSrc = screenImg.currentSrc || screenImg.getAttribute('src');
    screen.href = item.href;

    if (screenInitialized && !reduced.matches && !paused && prevSrc && !prevSrc.endsWith(item.webp.slice(1))) {
      screenAnim?.cancel();
      screenGhostAnim?.cancel();
      screen.querySelectorAll('.screen-ghost').forEach(el => el.remove());

      const ghost = document.createElement('img');
      ghost.className = 'screen-ghost';
      ghost.alt = '';
      ghost.setAttribute('aria-hidden', 'true');
      ghost.src = prevSrc;
      screen.append(ghost);

      screenImg.src = item.webp;
      screenImg.width = item.w;
      screenImg.height = item.h;
      screenImg.alt = item.alt;

      const ease = 'cubic-bezier(.22, 1, .36, 1)';
      const gAnim = screenGhostAnim = ghost.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 280, easing: ease, fill: 'forwards' });
      const cleanup = () => {
        ghost.remove();
        if (screenGhostAnim === gAnim) screenGhostAnim = null;
      };
      gAnim.onfinish = cleanup;
      gAnim.oncancel = cleanup;
      screenAnim = screenImg.animate(
        [{ opacity: 0.25, transform: 'scale(1.012)' }, { opacity: 1, transform: 'scale(1)' }],
        { duration: 280, easing: ease }
      );
      screen.classList.remove('retune');
      void screen.offsetWidth;
      screen.classList.add('retune');
    } else {
      screenImg.src = item.webp;
      screenImg.width = item.w;
      screenImg.height = item.h;
      screenImg.alt = item.alt;
    }
    screenInitialized = true;
    provenance.textContent = item.label;

    const vals = [state.view, state.theme, state.size];
    groups.forEach((group, i) => {
      for (const btn of group.querySelectorAll('button')) {
        btn.setAttribute('aria-pressed', String(btn.textContent === vals[i]));
      }
    });
    rackLinks.forEach((link, i) => {
      link.setAttribute('aria-current', String(i === state.index));
    });
  }

  groups.forEach((group, groupIndex) => {
    for (const btn of group.querySelectorAll('button')) {
      btn.onclick = () => {
        const val = btn.textContent;
        if (groupIndex === 0) state.view = val;
        if (groupIndex === 1) state.theme = val;
        if (groupIndex === 2) state.size = val;
        let idx = captures.findIndex(c =>
          state.view === 'Static HTML'
            ? c.view === 'Static HTML' && (state.size === 'Compact' ? c.size === 'Compact' : c.size === 'Standard')
            : c.view === 'Panel' && c.theme === state.theme && c.size === state.size
        );
        if (idx < 0) idx = state.view === 'Static HTML' ? 4 : 0;
        renderCapture(idx);
      };
    }
  });

  function showDialog(idx) {
    renderCapture(idx);
    const item = captures[state.index];
    const img = document.createElement('img');
    img.src = item.webp;
    img.width = item.w;
    img.height = item.h;
    img.alt = item.alt;
    img.decoding = 'async';
    viewport.replaceChildren(img);
    caption.textContent = item.label;
    viewport.classList.remove('zoomed');
    zoom.setAttribute('aria-pressed', 'false');
    if (!dialog.open) dialog.showModal();
    viewport.scrollTo(0, 0);
  }

  screen.onclick = event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    showDialog(state.index);
  };
  rackLinks.forEach((link, i) => {
    link.onclick = event => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      renderCapture(i);
      if (event.detail >= 2) showDialog(i);
    };
  });

  $('#prev').onclick = () => showDialog(state.index - 1);
  $('#next').onclick = () => showDialog(state.index + 1);
  $('#close').onclick = () => dialog.close();
  zoom.onclick = () => {
    const zoomed = viewport.classList.toggle('zoomed');
    zoom.setAttribute('aria-pressed', String(zoomed));
  };
  dialog.onkeydown = event => {
    if (event.key === 'ArrowLeft') { event.preventDefault(); showDialog(state.index - 1); }
    if (event.key === 'ArrowRight') { event.preventDefault(); showDialog(state.index + 1); }
  };
  dialog.onclick = event => {
    if (event.target === dialog) dialog.close();
  };

  renderCapture(0);
}

// Schedule watch & shared ledger vault (#schedule)
if ($('#watch')) {
  const freqButtons = $$('#watch .conditions .pair button');
  const ac = $('#ac');
  const idle = $('#idle');
  const game = $('#game');
  const status = $('#status');
  const cadence = $('#cadence');
  const plan = $('#plan');
  const watch = $('#watch');
  let every = 'daily';

  function updateSchedule() {
    const onAc = ac.getAttribute('aria-checked') === 'true';
    const isIdle = idle.getAttribute('aria-checked') === 'true';
    const inGame = game.getAttribute('aria-checked') === 'true';
    const ready = onAc && isIdle && !inGame;
    watch.classList.toggle('paused', !ready);
    cadence.textContent = every;
    plan.textContent = 'arkos schedule install --volume C: --every ' + every;
    if (inGame) status.textContent = 'Paused: fullscreen game detected (recheck in 10 s)';
    else if (!onAc) status.textContent = 'Waiting: laptop running on battery power';
    else if (!isIdle) status.textContent = 'Waiting: workstation is not yet idle for 5 min';
    else status.textContent = 'Scheduled: ready to scan unelevated';
  }

  for (const btn of freqButtons) {
    btn.onclick = () => {
      every = btn.textContent.toLowerCase();
      for (const peer of freqButtons) peer.setAttribute('aria-pressed', String(peer === btn));
      updateSchedule();
    };
  }
  for (const sw of [ac, idle, game]) {
    sw.onclick = () => {
      const next = sw.getAttribute('aria-checked') !== 'true';
      sw.setAttribute('aria-checked', String(next));
      updateSchedule();
    };
  }
  updateSchedule();

  const drawerNotes = [
    'arkos_snapshots · Scan roots, timestamps and completion status',
    'arkos_dirs · Folder paths, logical bytes, file counts and parent IDs',
    'arkos_files · File names, extensions, modified times and sizes',
  ];
  const drawers = $$('#vault .drawer');
  const record = $('#record');
  drawers.forEach((drawer, i) => {
    drawer.setAttribute('tabindex', '0');
    drawer.setAttribute('role', 'button');
    drawer.setAttribute('aria-label', drawerNotes[i]);
    const pick = () => {
      drawers.forEach((d, idx) => d.classList.toggle('active', idx === i));
      record.textContent = drawerNotes[i];
    };
    drawer.onclick = pick;
    drawer.onkeydown = event => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        pick();
      }
    };
  });
  drawers[0]?.classList.add('active');
}

// Measurements segmented meter (#measurements)
if ($('#measurements .modes')) {
  const modeItems = $$('#measurements .modes > div');
  const benchRows = $$('.bench-table tbody tr[data-mode]');
  const level = $('#level');
  const timeEl = $('#time');
  const metric = $('#metric');
  const specs = [
    { ms: 25, label: '25 ms median', heavy: false, text: 'Depth treemap (Linux) reads only pre-aggregated folder totals (up to 2,049 rows) and zero file rows.' },
    { ms: 87, label: '87 ms median', heavy: false, text: 'Depth treemap (Windows VHD) reads only pre-aggregated folder totals (up to 2,049 rows) and zero file rows.' },
    { ms: 1322, label: '1,322 ms median', heavy: true, text: 'Age heat (Windows VHD) reads all 1,000,000 file entries once to bucket files by modified date.' },
    { ms: 1402, label: '1,402 ms median', heavy: true, text: 'Stats tab (Windows VHD) groups all 1,000,000 file entries by extension and age.' },
  ];

  function selectMode(idx) {
    const spec = specs[idx];
    timeEl.textContent = spec.label;
    level.style.width = Math.min(100, (spec.ms / 1500) * 100).toFixed(2) + '%';
    level.classList.toggle('heavy', spec.heavy);
    metric.textContent = spec.text;
    modeItems.forEach((item, i) => {
      item.setAttribute('aria-pressed', String(i === idx));
      item.classList.toggle('active', i === idx);
    });
    benchRows.forEach((row, i) => row.classList.toggle('active', i === idx));
  }

  for (const list of [modeItems, benchRows]) {
    list.forEach((item, i) => {
      item.setAttribute('role', 'button');
      item.setAttribute('tabindex', '0');
      item.onclick = () => selectMode(i);
      item.onkeydown = event => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          selectMode(i);
        }
      };
    });
  }
  selectMode(0);
}

// Copy verification command (#download)
const copyBtn = $('#copy');
const commandEl = $('#command');
const feedbackEl = $('#feedback');
if (copyBtn && commandEl) {
  copyBtn.onclick = async () => {
    const text = commandEl.textContent.trim();
    try {
      await navigator.clipboard.writeText(text);
      copyBtn.textContent = 'Copied';
      if (feedbackEl) feedbackEl.textContent = 'SHA-256 verification command copied to clipboard.';
    } catch {
      const range = document.createRange();
      range.selectNodeContents(commandEl);
      const sel = window.getSelection();
      sel.removeAllRanges();
      sel.addRange(range);
      copyBtn.textContent = 'Selected';
      if (feedbackEl) feedbackEl.textContent = 'Press Ctrl+C to copy the highlighted command.';
    }
    setTimeout(() => { copyBtn.textContent = 'Copy'; }, 2400);
  };
}

// Scroll choreography (respects reduced motion and pause toggle)
function initReveals() {
  const targets = $$('.chapter, .exhibit > *, .units > .hardware, .bench > *, .bench-table, .limits, .sheet');
  const show = el => { el.classList.remove('waiting'); el.classList.add('in-view'); };
  if (reduced.matches || paused || !('IntersectionObserver' in window)) {
    for (const el of targets) show(el);
    return;
  }
  const io = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      show(entry.target);
      io.unobserve(entry.target);
    }
  }, { rootMargin: '0px 0px 40px' });
  for (const el of targets) {
    if (el.getBoundingClientRect().top < innerHeight) {
      show(el);
      continue;
    }
    el.classList.add('waiting');
    el.addEventListener('focusin', () => show(el), { once: true });
    io.observe(el);
  }
  const sweep = () => {
    for (const el of targets) {
      if (el.classList.contains('waiting') && el.getBoundingClientRect().top <= innerHeight + 60) {
        show(el);
        io.unobserve(el);
      }
    }
  };
  window.addEventListener('scroll', sweep, { passive: true });
}

updateMotion();
initReveals();
