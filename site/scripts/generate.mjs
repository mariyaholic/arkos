// Regenerate the static comparison with node site/scripts/generate.mjs.
// The fixture lists immediate children in layout order and sizes in GiB.
import { readFileSync, writeFileSync } from 'node:fs';

const file = new URL('../index.html', import.meta.url);
const fixture = new URL('../assets/fixtures/snapshots.json', import.meta.url);
const release = JSON.parse(readFileSync(new URL('../assets/release.json', import.meta.url)));
const { root, folders, selection, before, after, denied } = JSON.parse(readFileSync(fixture));
const esc = s => s.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;');
const assets = release.assets.map(({name, size, url, sha256}) =>
  `<div class="artifact"><a href="${esc(url)}">${esc(name)}</a><span>${size.toLocaleString('en-US')} B</span>` +
  (sha256 ? `<code>${esc(sha256)}</code>` : '') + '</div>').join('\n        ');
const sum = (items, side) => items.reduce((n, item) => n + item.size[side], 0);
const delta = node => node.size[1] - node.size[0];
const signed = n => (n > 0 ? '+' : '') + n + ' GiB';
const pct = n => Number((100 * n).toFixed(1)) + '%';
const passes = node => delta(node) >= 1 && delta(node) >= node.size[0] * 0.2;
const groups = Object.entries(folders).map(([name, values], i) => {
  const children = Object.entries(values).map(([label, size], j) => ({
    label, size, path: name + '\\' + label, id: i + '-' + j
  }));
  return { label: name, path: name, children, id: String(i), size: [sum(children, 0), sum(children, 1)] };
});
const total = [sum(groups, 0), sum(groups, 1)];
const all = groups.flatMap(group => [group, ...group.children]);
const alerts = all.filter(node => passes(node) &&
  !node.children?.some(child => passes(child) && delta(child) >= delta(node) / 2));
// This demonstration intentionally features a single suppressed parent.
if (alerts.length !== 1 || !all.some(n => n.path === selection)) {
  throw new Error('Check the selection and growth example in snapshots.json');
}
const winner = alerts[0];
const parent = groups.find(group => group.children.includes(winner));
if (!parent || !passes(parent) || delta(winner) < delta(parent) / 2) {
  throw new Error('The parent must also qualify and be suppressed by its child');
}
const explanation = `<p><code>${esc(winner.path)}</code> grew by ${signed(delta(winner))} (${pct(delta(winner) / winner.size[0])}). It accounts for ${delta(winner)} of the ${delta(parent)} GiB increase in <code>${esc(parent.path)}</code> (${pct(delta(winner) / delta(parent))}). Arkos reports the child alone when it meets both thresholds and accounts for at least half the parent’s growth.</p>`;

function row(node, parentSize) {
  const [a, b] = node.size;
  const share = pct(b / parentSize[1]);
  const path = esc(root + '\\' + node.path);
  const bytes = (b * 2 ** 30).toLocaleString('en-US') + ' B';
  return `<tr data-folder="${node.id}" data-path="${path}" data-bytes="${bytes}" data-before="${(a * 2 ** 30).toLocaleString('en-US')} B" data-share="${pct(a / parentSize[0])}"${node.children ? ' class="parent"' : ''}>
            <th scope="row"><span title="${path}">${esc(node.label)}</span></th>
            <td>${a} GiB</td><td>${b} GiB</td><td>${signed(b-a)}</td><td>${share}</td>
          </tr>`;
}
const table = groups.map(group => `<tbody>
          ${row(group, total)}
          ${group.children.map(n => row(n, group.size)).join('\n          ')}
        </tbody>`).join('\n        ');

// Each cut partitions the remaining rectangle by the two branches' logical bytes.
function cut([x, y, w, h], ratio, vertical) {
  const k = Math.round((vertical ? w : h) * ratio);
  return vertical ? [[x, y, k, h], [x+k, y, w-k, h]] : [[x, y, w, k], [x, y+k, w, h-k]];
}

function layer(side) {
  const [video, projects, audio, archive, tools] = groups;
  const value = n => n.size[side];
  const leftSize = value(video) + value(audio);
  const [left, right] = cut([0, 0, 1200, 760], leftSize / total[side], true);
  const [v, a] = cut(left, value(video) / leftSize, false);
  const [p, lower] = cut(right, value(projects) / (total[side] - leftSize), false);
  const [ar, t] = cut(lower, value(archive) / (value(archive) + value(tools)), true);

  function tile(node, [x, y, w, h]) {
    const group = !!node.children;
    const large = w > 390 && h > 170;
    const small = w < 210 || h < 80;
    const size = value(node) + ' GiB';
    const classes = ['tile', 'zone' + node.id[0], group ? 'group' : 'leaf',
      large ? 'large' : small ? 'small' : '', node.path === selection ? 'selected' : '',
      alerts.includes(node) ? 'alert' : ''].join(' ');
    const text = group
      ? `<text x="16" y="29">${esc(node.label)}</text><text class="amount" x="${w-17}" y="29" text-anchor="end">${size}</text>`
      : `<use href="#relief" class="relief" transform="translate(${w * 0.78} ${Math.round(h * 0.64)}) rotate(${Number(node.id.at(-1))*75})"/>
              <text x="${large ? 32 : 16}" y="${large ? 64 : small ? 34 : 43}">${esc(node.label)}</text>
              <text class="amount" x="${large ? 32 : 16}" y="${large ? 107 : 77}">${size}</text>
              ${alerts.includes(node) ? '<path class="marker" d="M24 10h65" stroke="currentColor" stroke-width="4"/>' : ''}
              <use class="pin" href="#pin" x="${w-36}" y="${h-36}"/>`;
    return `<svg x="${x+3}" y="${y+3}" width="${w-6}" height="${h-6}" class="${classes.trim()}" data-folder="${node.id}">
              <title>${esc(root + '\\' + node.path)}, snapshot #${side ? after : before}, ${size}</title>
              <rect class="fill" width="100%" height="100%"/>
              ${text}
              <rect class="underlay" width="100%" height="100%"/>
              <rect class="edge" width="100%" height="100%"/>
            </svg>`;
  }

  function branch(group, [x, y, w, h], vertical, stack) {
    const [first, second, third] = group.children;
    const [one, rest] = cut([x, y+46, w, h-46], value(first) / value(group), vertical);
    const items = [tile(group, [x, y, w, 49]), tile(first, one)];
    if (third) {
      const [two, three] = cut(rest, value(second) / (value(second) + value(third)), stack);
      items.push(tile(second, two), tile(third, three));
    } else items.push(tile(second, rest));
    return items.join('\n            ');
  }
  return [branch(video, v, false, true), branch(audio, a, true), branch(projects, p, true, false),
    branch(archive, ar, false, true), branch(tools, t, false, false)].join('\n            ');
}

// Reuse a set of nested contour lines across tiles, clipped by each viewport.
// One shared compound path keeps the wipe to two clipped layers.
const contour = [[-94,-32],[-85,-88],[-46,-49],[-13,-86],[20,-123],[37,-99],
  [50,-64],[63,-29],[114,-65],[98,-9],[82,47],[60,30],[49,61],[38,92],
  [2,108],[-28,89],[-58,70],[-54,40],[-94,38],[-134,36],[-106,3],[-94,-32]];
const relief = Array.from({length: 48}, (_, i) => {
  const angle = i * Math.PI / 90;
  const c = (i+1) * Math.cos(angle) / 10;
  const s = (i+1) * Math.sin(angle) / 10;
  const [start, ...points] = contour.map(([x,y]) =>
    Math.round(c*x - s*y) + ',' + Math.round(s*x + c*y));
  return 'M' + start + 'C' + points.join(' ') + 'Z';
}).join('\n              ');
const map = `<svg id="map" viewBox="0 0 1200 760" width="1200" height="760" role="img" aria-labelledby="map-title">
          <title id="map-title">Folder sizes for snapshots #${before} and #${after}. The comparison table below lists every folder.</title>
          <defs>
            <path id="relief" vector-effect="non-scaling-stroke" d="${relief}"/>
            <g id="pin" fill="none" stroke="currentColor" stroke-width="2">
              <circle r="15"/><circle r="4" fill="currentColor"/><path d="M-23 0h13m20 0h13M0-23v13m0 20v13"/>
            </g>
            <clipPath id="new"><rect width="1200" height="760"/></clipPath>
            <clipPath id="old"><rect x="1200" width="0" height="760"/></clipPath>
          </defs>
          <g clip-path="url(#new)">
            ${layer(1)}
          </g>
          <g clip-path="url(#old)">
            ${layer(0)}
          </g>
          <path id="bracket" fill="none"/>
          <g id="divider" class="js-only" transform="translate(600 0)">
            <path stroke="#100e15" stroke-width="11" d="M0 0V760"/>
            <path stroke="#f5d18c" stroke-width="5" d="M0 0V760"/>
            <path d="M0 324l42 56-42 56-42-56Z" fill="url(#brass)" stroke="#251824" stroke-width="5"/>
            <path d="M0 343l28 37-28 37-28-37Z" fill="#332a27" stroke="#f6d898" stroke-width="3"/>
            <path stroke="#ffe0a3" stroke-width="4" fill="none" d="M-6 371l-8 9 8 9m12-18 8 9-8 9"/>
            <rect x="-32" width="64" height="760" fill="transparent"/>
          </g>
        </svg>`;
let html = readFileSync(file, 'utf8');
for (const [name, block] of Object.entries({map, table, alert: explanation, assets})) {
  const start = '<!-- generated:' + name + ' -->';
  const end = '<!-- end:' + name + ' -->';
  const indent = name === 'alert' ? '      ' : '        ';
  if (html.indexOf(start) < 0 || html.indexOf(end) < html.indexOf(start)) {
    throw new Error('Missing HTML markers for ' + name);
  }
  html = html.slice(0, html.indexOf(start) + start.length) + '\n' + indent + block + '\n' + indent + html.slice(html.indexOf(end));
}
const initial = all.find(n => n.path === selection);
const container = groups.find(group => group.children.includes(initial));
const fields = {
  'root-path': esc(root), totals: total.join(' → ') + ' GiB',
  path: esc(root + '\\' + selection),
  bytes: (initial.size[1] * 2 ** 30).toLocaleString('en-US') + ' B',
  delta: signed(delta(initial)), share: pct(initial.size[1] / (container?.size[1] ?? total[1])),
  denied: 'denied: ' + denied
};
for (const [id, text] of Object.entries(fields)) {
  html = html.replace(new RegExp('(id="' + id + '">)[^<]+'), (_, tag) => tag + text);
}
writeFileSync(file, html);
