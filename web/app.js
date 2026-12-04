'use strict';
// Interface Web de rpi-monitor : sans dépendance, sans HTML dynamique (les valeurs viennent du serveur).

const PERIODS = [
  { s: 900, label: '15 min' },
  { s: 3600, label: '1 h' },
  { s: 21600, label: '6 h' },
  { s: 86400, label: '24 h' },
  { s: 172800, label: '48 h' },
];
const DEFAULT_PERIOD = 3600;
const LOST_AFTER_MS = 5000;

// Les indicateurs (ordre, libellé, unité, décimales, type « line » ou « bar », plage fixe) et les seuils
// d'alerte des disques viennent du service (api/v1/metrics) : la page n'en garde aucune copie.

// ---------- logique pure (testée avec node) ----------

/** Arrondi au supérieur à d décimales, règle commune avec le terminal ; le léger retrait absorbe
 *  l'erreur de virgule flottante (40.1 × 10 = 401.000…06 ne doit pas donner 40.2), jamais « -0 ». */
function ceilTo(v, d) {
  const f = 10 ** d;
  const r = Math.ceil(v * f - 1e-9) / f;
  return r === 0 ? 0 : r;
}

/** Valeur affichée d'un indicateur : arrondie au supérieur, entière sauf la température (1 décimale). */
function fmtValue(v, m) {
  return fmt(v, m.decimals);
}

/** Taille : Mo sous 1 Go, Go sous 1 To, sinon To (une décimale). */
function fmtMemory(mb) {
  if (mb === null || mb === undefined || Number.isNaN(mb)) return '--';
  if (mb < 1024) return ceilTo(mb, 0) + ' Mo';
  return mb >= 1024 * 1024 ? fmt(mb / 1024 / 1024, 1) + ' To' : fmt(mb / 1024, 1) + ' Go';
}

/** Niveau d'alerte d'un disque selon les seuils reçus du service ({ warn, bad }, en %). */
function diskLevel(percent, levels) {
  return percent >= levels.bad ? 'bad' : percent >= levels.warn ? 'warn' : '';
}

function fmt(v, decimals) {
  return v === null || v === undefined || Number.isNaN(v) ? '--' : ceilTo(Number(v), decimals).toFixed(decimals);
}

/** Coupe la série là où il manque des mesures : un trou n'est jamais relié ni rempli de zéros. */
function segments(points, step) {
  const out = [];
  let cur = [];
  for (const p of points) {
    if (cur.length && p[0] - cur[cur.length - 1][0] > step * 2.5) {
      out.push(cur);
      cur = [];
    }
    cur.push(p);
  }
  if (cur.length) out.push(cur);
  return out;
}

function extent(points, fixed) {
  if (fixed) return fixed;
  if (!points.length) return [0, 1];
  let lo = Infinity;
  let hi = -Infinity;
  for (const p of points) {
    lo = Math.min(lo, p[2]);
    hi = Math.max(hi, p[3]);
  }
  const pad = hi > lo ? (hi - lo) * 0.1 : Math.max(Math.abs(hi) * 0.1, 1);
  return [lo - pad, hi + pad];
}

/** Une couleur par cœur (reboucle au-delà de 8). */
function coreColor(i) {
  return `var(--c-core${i % 8})`;
}

function coreLabel(i) {
  return 'Cœur ' + (i + 1);
}

/** Point le plus proche de `ts`, ou null s'il tombe dans un trou (plus de 2,5 pas). */
function nearestPoint(points, ts, step) {
  let best = null;
  for (const p of points) if (!best || Math.abs(p[0] - ts) < Math.abs(best[0] - ts)) best = p;
  return best && Math.abs(best[0] - ts) <= step * 2.5 ? best : null;
}

/** Texte du bandeau d'état dégradé (route de santé), ou null s'il n'y a rien à signaler. */
function healthMessage(health, metrics) {
  if (!health || health.state !== 'degrade') return null;
  const reasons = [];
  const label = (id) => (metrics || []).find((m) => m.id === id)?.label || id;
  const frozen = Object.entries(health.sensors || {}).filter(([, s]) => s.frozen).map(([id]) => label(id));
  if (frozen.length) reasons.push('plus de nouvelle mesure depuis plus d’une minute (' + frozen.join(', ') + ')');
  const save = health.save;
  if (save && save.last_error_ts !== null && !(save.last_ok_ts > save.last_error_ts)) reasons.push('la dernière sauvegarde de l’historique a échoué (' + save.last_error + ')');
  return 'Service dégradé' + (reasons.length ? ' : ' + reasons.join(' ; ') : '') + '.';
}

function isConnectionLost(lastOkMs, nowMs) {
  return !lastOkMs || nowMs - lastOkMs > LOST_AFTER_MS;
}

function formatDuration(s) {
  if (s < 90) return Math.round(s) + ' s';
  const min = Math.round(s / 60);
  if (min < 90) return min + ' min';
  const h = Math.floor(min / 60);
  const m = min % 60;
  return m ? h + ' h ' + String(m).padStart(2, '0') : h + ' h';
}

/** Deux plus grandes unités d'une durée, en [nombre, unité] : [[3, 'j'], [4, 'h']] ; vide sous 1 min. */
function uptimeParts(s) {
  const min = Math.floor(Math.max(0, s) / 60);
  const parts = [[Math.floor(min / 1440), 'j'], [Math.floor(min / 60) % 24, 'h'], [min % 60, 'min']];
  const first = parts.findIndex((p) => p[0] > 0);
  return first < 0 ? [] : parts.slice(first, first + 2).filter((p) => p[0] > 0);
}

/** Durée de la tuile Disponibilité : deux plus grandes unités, comme le terminal (« 3 j 4 h », « 4 h 12 min »). */
function fmtUptime(s) {
  const p = uptimeParts(s);
  return p.length ? p.map(([n, u]) => n + ' ' + u).join(' ') : 'moins d’1 min';
}

const localOffset = (ts) => -new Date(ts * 1000).getTimezoneOffset() * 60;

/** « JJ/MM/AAAA hh:mm » à l'heure locale ; `offset(ts)` = décalage du fuseau en secondes. */
function fmtDateTime(ts, offset = localOffset) {
  const d = new Date((Math.floor(ts) + offset(ts)) * 1000);
  const p = (n) => String(n).padStart(2, '0');
  return p(d.getUTCDate()) + '/' + p(d.getUTCMonth() + 1) + '/' + d.getUTCFullYear() + ' ' + p(d.getUTCHours()) + ':' + p(d.getUTCMinutes());
}

/** Tuile Disponibilité : [libellé, valeur] dans l'ordre d'affichage, « indisponible » sans mesure. */
function uptimeLines(up, now, offset = localOffset) {
  const u = up || {};
  const ok = (v) => v !== null && v !== undefined;
  const boot = ok(u.boot_ts) ? fmtDateTime(u.boot_ts, offset).split(' ') : null;
  return [
    ['Allumé depuis', boot ? fmtUptime(now - u.boot_ts) + ' · le ' + boot[0] + ' à ' + boot[1] : 'indisponible'],
    ['Service actif depuis', ok(u.started_ts) ? fmtUptime(now - u.started_ts) : 'indisponible'],
    ['Charge moyenne', ok(u.load) ? u.load.map((v) => v.toFixed(2)).join(' · ') + ' (1, 5, 15 min)' : 'indisponible'],
    ['Historique disponible depuis', ok(u.history_since_ts) ? fmtDateTime(u.history_since_ts, offset) : 'indisponible'],
  ];
}

function pathFor(seg, x, y) {
  return seg.map((p, i) => (i ? 'L' : 'M') + x(p[0]).toFixed(1) + ' ' + y(p[1]).toFixed(1)).join('');
}

function eventLines(events, limit) {
  return events
    .slice()
    .reverse()
    .slice(0, limit)
    .map((e) => ({ start: e.start, end: e.end, duration: e.end - e.start, peak: e.peak }));
}

// ---------- affichage ----------

const state = {
  period: DEFAULT_PERIOD,
  current: null,
  history: null,
  stats: null,
  events: null,
  lastOk: 0,
  needLogin: false,
  inflight: { current: false, slow: false },
  lastSlow: 0,
  metrics: null, // description des indicateurs reçue du service
  diskLevels: null,
  health: null, // dernière réponse de la route de santé
};

function h(tag, props, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === 'class') el.className = v;
    else if (v !== undefined && v !== null) el.setAttribute(k, v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c.nodeType ? c : document.createTextNode(String(c)));
  }
  return el;
}

const SVG = ['http:', '', 'www.w3.org', '2000', 'svg'].join('/'); // espace de noms XML, pas une ressource chargée
function s(tag, props) {
  const el = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(props || {})) el.setAttribute(k, v);
  return el;
}

// ---------- composants (design system : docs/design-system.md) ----------

/** Affichage unique d'une donnée absente : jamais un zéro, toujours un texte. */
function emptyState(text, tag = 'div') {
  return h(tag, { class: 'empty' }, text);
}

/** Carte titrée : même structure pour les indicateurs et les blocs (Disques, Top RAM). */
function card(id, title, ...body) {
  return h('section', { class: 'card', id }, h('h2', null, ...title), ...body);
}

/** Liste sans puces : Disques, Top RAM, événements. */
function list(kind) {
  return h('ul', { class: 'list ' + kind });
}

/** Barre de progression accessible, bornée à 0..100, colorée selon le niveau d'alerte. */
function meter(percent, label, levels) {
  const pct = Math.min(100, Math.max(0, percent));
  const level = diskLevel(percent, levels);
  return h('div', { class: 'meter', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': Math.round(pct), 'aria-label': label },
    h('div', { class: level ? 'fill ' + level : 'fill', style: 'width:' + pct.toFixed(1) + '%' }));
}

function timeLabel(ts, period) {
  const d = new Date(ts * 1000);
  const hm = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  return period > 86400 ? d.toLocaleDateString([], { day: '2-digit', month: '2-digit' }) + ' ' + hm : hm;
}

const W = 600;
const H = 120;

function drawChart(box, m, points, step, period, now, cores) {
  const perCore = m.id === 'cpu' && cores.some((c) => c.length);
  box.textContent = '';
  const t0 = now - period;
  const x = (ts) => ((ts - t0) / period) * W;
  const [lo, hi] = extent(points, m.range);
  const y = (v) => H - 3 - ((v - lo) / (hi - lo || 1)) * (H - 6);
  const svg = s('svg', { viewBox: `0 0 ${W} ${H}`, preserveAspectRatio: 'none', role: 'img' });
  for (const f of [0.25, 0.5, 0.75]) svg.append(s('line', { class: 'grid', x1: 0, x2: W, y1: H * f, y2: H * f }));
  const color = `var(--c-${m.id})`;
  if (m.kind === 'bar') {
    for (const p of points) {
      const bh = Math.max(p[1] > 0 ? 3 : 0, p[1] * (H - 6));
      svg.append(s('rect', { class: 'bar', x: x(p[0]).toFixed(1), y: (H - 3 - bh).toFixed(1), width: Math.max(1.5, (step / period) * W).toFixed(1), height: bh.toFixed(1), fill: color }));
    }
  } else if (perCore) {
    cores.forEach((pts, i) => {
      for (const seg of segments(pts, step)) {
        svg.append(s('path', { class: 'line thin', d: pathFor(seg, x, y), stroke: coreColor(i) }));
        if (seg.length === 1) svg.append(s('circle', { cx: x(seg[0][0]), cy: y(seg[0][1]), r: 2, fill: coreColor(i) }));
      }
    });
  } else {
    for (const seg of segments(points, step)) {
      const top = seg.map((p, i) => (i ? 'L' : 'M') + x(p[0]).toFixed(1) + ' ' + y(p[3]).toFixed(1)).join('');
      const bottom = seg.slice().reverse().map((p) => 'L' + x(p[0]).toFixed(1) + ' ' + y(p[2]).toFixed(1)).join('');
      svg.append(s('path', { class: 'band', d: top + bottom + 'Z', fill: color }));
      svg.append(s('path', { class: 'line', d: pathFor(seg, x, y), stroke: color }));
      if (seg.length === 1) svg.append(s('circle', { cx: x(seg[0][0]), cy: y(seg[0][1]), r: 2, fill: color }));
    }
  }
  const cursor = s('line', { class: 'cursor', y1: 0, y2: H, x1: 0, x2: 0 });
  cursor.setAttribute('visibility', 'hidden');
  svg.append(cursor);
  box.append(svg);
  if (m.kind === 'line') {
    box.append(h('span', { class: 'ylab top' }, fmt(hi, m.decimals)), h('span', { class: 'ylab bottom' }, fmt(lo, m.decimals)));
  }
  if (!points.length && !perCore) box.append(emptyState('Aucune donnée sur la période'));

  const tip = h('div', { class: 'tip' });
  tip.hidden = true;
  box.append(tip);
  const move = (ev) => {
    const r = svg.getBoundingClientRect();
    const ts = t0 + ((ev.clientX - r.left) / r.width) * period;
    const best = nearestPoint(points, ts, step);
    if (!best) return leave();
    cursor.setAttribute('x1', x(best[0]));
    cursor.setAttribute('x2', x(best[0]));
    cursor.setAttribute('visibility', 'visible');
    tip.textContent = '';
    if (perCore) {
      tip.append(h('div', null, timeLabel(best[0], period) + ' · moyenne ' + fmtValue(best[1], m) + ' %'));
      cores.forEach((pts, i) => {
        const p = nearestPoint(pts, ts, step);
        tip.append(h('div', null, h('span', { class: 'swatch', style: 'background:' + coreColor(i) }), coreLabel(i) + ' : ' + (p ? fmtValue(p[1], m) + ' %' : '--')));
      });
    } else {
      const val = m.kind === 'bar' ? Math.round(best[1] * 100) + ' % du temps' : fmt(best[1], m.decimals) + ' ' + m.unit;
      tip.textContent = timeLabel(best[0], period) + ' · ' + val;
    }
    tip.hidden = false;
    const left = ((x(best[0]) / W) * r.width);
    tip.style.left = Math.min(Math.max(left - 40, 0), r.width - tip.offsetWidth) + 'px';
  };
  const leave = () => {
    cursor.setAttribute('visibility', 'hidden');
    tip.hidden = true;
  };
  svg.addEventListener('pointermove', move);
  svg.addEventListener('pointerleave', leave);
}

function eventList(events, period) {
  const lines = eventLines(events || [], 5);
  const ul = list('events');
  if (!lines.length) ul.append(emptyState('Aucun événement sur la période', 'li'));
  else ul.append(...lines.map((e) => h('li', null, timeLabel(e.start, period) + ' → ' + timeLabel(e.end, period) + ' (' + formatDuration(e.duration) + ')')));
  return ul;
}

const cards = {};
let topRam;
let disks;
let uptime;
let uptimeValue;
let uptimeSince;

function ensureCards() {
  const main = document.getElementById('app');
  if (main.childElementCount) return;
  for (const m of state.metrics) {
    const c = {
      title: h('span'),
      info: h('span'),
      value: h('div', { class: 'value empty' }, '--'),
      stats: h('div', { class: 'stats' }),
      detail: h('div'),
      legend: h('div', { class: 'legend' }),
      chart: h('div', { class: 'chart' }),
      axis: h('div', { class: 'axis' }, h('span'), h('span')),
      events: h('div'),
    };
    const el = card('card-' + m.id, [c.title, c.info], h('div', { class: 'head' }, c.value, c.stats), c.detail, c.legend, c.chart, c.axis, c.events);
    cards[m.id] = c;
    main.append(el);
    if (m.id === 'cpu') {
      disks = list('disks');
      main.append(card('card-disks', ['Disques'], disks));
    }
    if (m.id === 'swap') {
      topRam = list('top-ram');
      main.append(card('card-top-ram', ['Top RAM (applications)'], topRam));
    }
  }
  uptime = list('uptime');
  uptimeValue = h('div', { class: 'value empty' }, '--');
  uptimeSince = h('div', { class: 'detail' });
  main.append(card('card-uptime', ['Disponibilité'], uptimeValue, uptimeSince, uptime));
}

function renderUptime(cur) {
  const now = cur ? cur.ts : Date.now() / 1000;
  const up = cur && cur.uptime;
  const [boot, ...rest] = uptimeLines(up, now);
  // durée depuis le démarrage en gros, comme la valeur des autres cartes ; la date dessous
  const parts = up && up.boot_ts !== null && up.boot_ts !== undefined ? uptimeParts(now - up.boot_ts) : null;
  uptimeValue.className = parts ? 'value' : 'value empty';
  uptimeValue.textContent = '';
  if (!parts) uptimeValue.append('indisponible');
  else if (!parts.length) uptimeValue.append('moins d’1 ', h('small', null, 'min'));
  else parts.forEach(([n, u], i) => uptimeValue.append((i ? ' ' : '') + n, h('small', null, u)));
  uptimeSince.textContent = parts ? 'Allumé depuis ' + boot[1].split(' · ')[1] : '';
  uptime.textContent = '';
  for (const [label, value] of rest) {
    uptime.append(h('li', null, h('span', { class: 'name' }, label), value === 'indisponible' ? emptyState(value, 'span') : h('b', null, value)));
  }
}

function renderDisks(items) {
  disks.textContent = '';
  if (!items || !items.length) return disks.append(emptyState('indisponible', 'li'));
  for (const d of items) {
    disks.append(h('li', null,
      h('div', { class: 'row' }, h('span', { class: 'name' }, d.mount), h('span', { class: 'size' }, fmtMemory(d.used_mb) + ' / ' + fmtMemory(d.total_mb) + ' · ' + fmt(d.percent, 0) + ' %')),
      meter(d.percent, d.mount, state.diskLevels)));
  }
}

function renderTopRam(items) {
  topRam.textContent = '';
  if (!items || !items.length) return topRam.append(emptyState('indisponible', 'li'));
  for (const p of items) topRam.append(h('li', null, h('span', { class: 'name' }, p.name), h('b', null, fmtMemory(p.mb)), h('span', { class: 'pct' }, fmt(p.percent, 1) + ' %')));
}

function setValue(c, text, unit, available) {
  c.value.className = available ? 'value' : 'value empty';
  c.value.textContent = '';
  c.value.append(available ? text : 'indisponible');
  if (available && unit) c.value.append(h('small', null, unit));
}

function render() {
  if (!state.metrics) return;
  ensureCards();
  const cur = state.current;
  const now = cur ? cur.ts : Date.now() / 1000;
  document.getElementById('demo').hidden = !(cur && cur.demo);
  renderTopRam(cur && cur.top_ram);
  renderDisks(cur && cur.disks);
  renderUptime(cur);
  for (const m of state.metrics) {
    const c = cards[m.id];
    const info = cur && cur.metrics[m.id];
    c.title.textContent = info ? info.label : m.id;
    if (info) {
      if (m.id === 'fan') {
        setValue(c, info.active ? 'Actif' : 'Arrêté', '', info.active !== null);
        c.detail.textContent = '';
        c.detail.append(h('div', { class: 'detail' }, `niveau ${fmt(info.state, 0)} · PWM ${fmt(info.pwm, 0)} · ${fmt(info.rpm, 0)} tr/min`));
      } else if (m.id === 'throttle') {
        setValue(c, info.active ? 'En cours' : 'Aucun', '', info.active !== null);
        c.detail.textContent = '';
        const pills = [...(info.now || []).map((f) => h('span', { class: 'pill bad' }, f)), ...(info.since_boot || []).filter((f) => !(info.now || []).includes(f)).map((f) => h('span', { class: 'pill' }, f + ' (depuis le boot)'))];
        c.detail.append(h('div', null, pills));
      } else {
        setValue(c, fmtValue(info.value, m), info.unit, info.value !== null);
      }
    }
    const st = state.stats && state.stats.stats[m.id];
    c.stats.textContent = '';
    if (m.kind === 'line') {
      c.stats.append(...(st ? [h('span', null, 'min ', h('b', null, fmtValue(st.min, m))), h('span', null, 'moy ', h('b', null, fmtValue(st.mean, m))), h('span', null, 'max ', h('b', null, fmtValue(st.max, m)))] : [h('span', null, 'indisponible')]));
    } else if (st) {
      c.stats.append(h('span', null, 'actif ', h('b', null, Math.round(st.mean * 100) + ' %')), h('span', null, 'du temps'));
    }
    if (state.history && state.history.series[m.id]) {
      const cores = m.id === 'cpu' ? state.history.cpu_cores || [] : [];
      c.legend.textContent = '';
      if (cores.some((p) => p.length)) {
        cores.forEach((_, i) => c.legend.append(h('span', null, h('span', { class: 'swatch', style: 'background:' + coreColor(i) }), coreLabel(i))));
      }
      drawChart(c.chart, m, state.history.series[m.id], state.history.step_s, state.history.period_s, now, cores);
      const [a, b] = c.axis.children;
      a.textContent = timeLabel(now - state.history.period_s, state.history.period_s);
      b.textContent = 'maintenant';
    }
    if (m.kind === 'bar' && state.events) {
      c.events.textContent = '';
      c.events.append(eventList(state.events.events[m.id], state.history ? state.history.period_s : state.period));
    }
  }
}

// ---------- réseau ----------

class AuthError extends Error {}

async function api(path) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), 4000);
  try {
    const r = await fetch(path, { credentials: 'same-origin', cache: 'no-store', signal: ctl.signal });
    if (r.status === 401) throw new AuthError();
    if (!r.ok) throw new Error('HTTP ' + r.status);
    return await r.json();
  } finally {
    clearTimeout(timer);
  }
}

function showLogin(on) {
  state.needLogin = on;
  document.getElementById('login').hidden = !on;
  document.getElementById('app').hidden = on;
  document.getElementById('logout').hidden = on;
  if (on) document.getElementById('password').focus();
}

function updateStatus() {
  const lost = isConnectionLost(state.lastOk, Date.now());
  const st = document.getElementById('status');
  st.className = 'status ' + (state.needLogin ? '' : lost ? 'lost' : 'ok');
  document.getElementById('status-text').textContent = state.needLogin ? 'Connexion requise' : lost ? 'Connexion perdue' : 'Connecté';
  const banner = document.getElementById('banner');
  const degraded = lost ? null : healthMessage(state.health, state.metrics);
  banner.hidden = state.needLogin || !(lost || degraded);
  banner.className = degraded ? 'banner warn' : 'banner';
  banner.textContent = degraded || (state.lastOk ? 'Connexion avec le serveur perdue : nouvelle tentative chaque seconde. Les valeurs affichées ne sont plus à jour.' : 'Impossible de joindre le serveur.');
  document.getElementById('app').classList.toggle('stale', lost && !state.needLogin);
}

async function guarded(kind, fn) {
  if (state.inflight[kind] || document.hidden || state.needLogin) return;
  state.inflight[kind] = true;
  try {
    await fn();
    state.lastOk = Date.now();
  } catch (e) {
    if (e instanceof AuthError) showLogin(true);
  } finally {
    state.inflight[kind] = false;
  }
}

const refreshCurrent = () => guarded('current', async () => {
  if (!state.metrics) {
    const d = await api('api/v1/metrics');
    Object.assign(state, { metrics: d.metrics, diskLevels: d.disk_levels });
  }
  state.current = await api('api/v1/metrics/current');
  render();
});

const refreshSlow = () => guarded('slow', async () => {
  const p = state.period;
  const [history, stats, events, health] = await Promise.all([
    api('api/v1/metrics/history?period=' + p),
    api('api/v1/metrics/stats?period=' + p),
    api('api/v1/metrics/events?period=' + p),
    api('api/v1/health'),
  ]);
  state.health = health;
  document.getElementById('version').textContent = 'v' + health.version;
  if (p !== state.period) return; // la période a changé pendant la requête
  Object.assign(state, { history, stats, events, lastSlow: Date.now() });
  render();
});

function tick() {
  refreshCurrent();
  const every = state.period <= 3600 ? 10000 : 30000;
  if (Date.now() - state.lastSlow >= every) refreshSlow();
  updateStatus();
}

function setPeriod(sec) {
  state.period = sec;
  state.lastSlow = 0;
  try { localStorage.setItem('rpimon.period', String(sec)); } catch (_) { /* stockage indisponible : sans effet */ }
  for (const b of document.querySelectorAll('#periods button')) b.setAttribute('aria-pressed', String(Number(b.dataset.s) === sec));
  refreshSlow();
}

async function showVersion() {
  try {
    const h = await api('api/v1/health');
    document.getElementById('version').textContent = 'v' + h.version;
  } catch (_) { /* affichée au prochain chargement */ }
}

function start() {
  try {
    const saved = Number(localStorage.getItem('rpimon.period'));
    if (PERIODS.some((p) => p.s === saved)) state.period = saved;
  } catch (_) { /* ignoré */ }
  const nav = document.getElementById('periods');
  for (const p of PERIODS) nav.append(h('button', { type: 'button', 'data-s': p.s, 'aria-pressed': String(p.s === state.period) }, p.label));
  nav.addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (b) setPeriod(Number(b.dataset.s));
  });
  document.getElementById('login-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const err = document.getElementById('login-error');
    err.textContent = '';
    try {
      const r = await fetch('api/v1/login', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ password: document.getElementById('password').value }) });
      if (!r.ok) {
        const body = await r.json().catch(() => ({}));
        err.textContent = body.error || 'Échec de la connexion';
        return;
      }
      document.getElementById('password').value = '';
      showLogin(false);
      state.lastSlow = 0;
      tick();
    } catch (_) {
      err.textContent = 'Serveur injoignable';
    }
  });
  document.getElementById('logout').addEventListener('click', async () => {
    try { await fetch('api/v1/logout', { method: 'POST', credentials: 'same-origin' }); } catch (_) { /* ignoré */ }
    showLogin(true);
  });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { state.lastSlow = 0; tick(); } });
  document.getElementById('logout').hidden = false;
  showVersion();
  tick();
  setInterval(tick, 1000);
}

if (typeof module !== 'undefined' && module.exports) {
  module.exports = { state, render, uptimeLines, uptimeParts, fmtUptime, fmtDateTime, healthMessage, emptyState, card, list, meter, diskLevel, fmtMemory, coreColor, coreLabel, nearestPoint, fmtValue, fmt, segments, extent, isConnectionLost, formatDuration, pathFor, eventLines, PERIODS, DEFAULT_PERIOD };
} else {
  start();
}
