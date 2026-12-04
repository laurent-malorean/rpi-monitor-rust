// Tests de la logique pure de l'interface (node web/app.test.js). Lancés par `cargo test` si node est présent.
const assert = require('node:assert/strict');
const t = require('./app.js');

// DOM minimal : juste ce que les composants utilisent (createElement, attributs, enfants, texte).
class FakeEl {
  constructor(tag) { this.tagName = tag.toUpperCase(); this.attrs = {}; this.children = []; this.className = ''; this.nodeType = 1; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return this.attrs[k]; }
  append(...cs) { this.children.push(...cs.map((c) => (typeof c === 'string' ? { nodeType: 3, text: c } : c))); }
  get textContent() { return this.children.map((c) => (c.nodeType === 3 ? c.text : c.textContent)).join(''); }
  set textContent(text) { this.children = text ? [{ nodeType: 3, text: String(text) }] : []; }
  get childElementCount() { return this.children.filter((c) => c.nodeType === 1).length; }
  addEventListener() { /* aucun événement simulé */ }
  get style() { return this._style || (this._style = {}); }
}
const all = (el) => [el, ...el.children.filter((c) => c.nodeType === 1).flatMap(all)];
global.document = {
  createElement: (tag) => new FakeEl(tag),
  createElementNS: (_, tag) => new FakeEl(tag),
  createTextNode: (text) => ({ nodeType: 3, text }),
};

// Contrat commun avec le service : exemples de réponses vérifiés côté Rust (src/server/api.rs).
const example = (name) => JSON.parse(require('node:fs').readFileSync(require('node:path').join(__dirname, '..', 'tests', 'exemples-api', name + '.json'), 'utf8'));

const LEVELS = { warn: 80, bad: 90 }; // seuils d'alerte des disques, tels que l'API les décrit

const tests = {
  'composant meter : barre accessible, bornée à 0..100, niveau d alerte'() {
    const m = t.meter(85, '/', LEVELS);
    assert.equal(m.className, 'meter');
    assert.equal(m.getAttribute('role'), 'progressbar');
    assert.equal(m.getAttribute('aria-valuenow'), '85');
    assert.equal(m.getAttribute('aria-label'), '/');
    assert.equal(m.children[0].className, 'fill warn');
    assert.equal(m.children[0].getAttribute('style'), 'width:85.0%');
    assert.equal(t.meter(95, 'x', LEVELS).children[0].className, 'fill bad');
    assert.equal(t.meter(10, 'x', LEVELS).children[0].className, 'fill');
    assert.equal(t.meter(150, 'x', LEVELS).getAttribute('aria-valuenow'), '100');
    assert.equal(t.meter(-5, 'x', LEVELS).children[0].getAttribute('style'), 'width:0.0%');
  },
  'composant emptyState : un seul affichage « pas de donnée », avec son texte'() {
    const e = t.emptyState('indisponible', 'li');
    assert.equal(e.tagName, 'LI');
    assert.equal(e.className, 'empty');
    assert.equal(e.textContent, 'indisponible');
    assert.equal(t.emptyState('Aucune donnée').tagName, 'DIV');
  },
  'composant card : section titrée, même structure pour les indicateurs et les blocs'() {
    const body = t.emptyState('x');
    const c = t.card('card-disks', ['Disques'], body);
    assert.equal(c.tagName, 'SECTION');
    assert.equal(c.className, 'card');
    assert.equal(c.getAttribute('id'), 'card-disks');
    assert.equal(c.children[0].tagName, 'H2');
    assert.equal(c.children[0].textContent, 'Disques');
    assert.equal(c.children[1], body);
  },
  'composant list : listes Disques, Top RAM et événements partagent la classe list'() {
    assert.equal(t.list('disks').className, 'list disks');
    assert.equal(t.list('disks').tagName, 'UL');
  },
  'fmt : null et NaN donnent -- (jamais 0)'() {
    assert.equal(t.fmt(null, 1), '--');
    assert.equal(t.fmt(undefined, 1), '--');
    assert.equal(t.fmt(NaN, 1), '--');
    assert.equal(t.fmt(0, 1), '0.0');
    assert.equal(t.fmt(41.256, 1), '41.3');
    assert.equal(t.fmt(41.21, 1), '41.3', 'arrondi au supérieur');
    assert.equal(t.fmt(-0.04, 1), '0.0');
  },
  'fmtValue : arrondi au supérieur, entier sauf la température (1 décimale)'() {
    const by = (id) => ({ decimals: id === 'temp' ? 1 : 0 }); // décimales telles que l'API les décrit
    assert.equal(t.fmtValue(0.3, by('cpu')), '1');
    assert.equal(t.fmtValue(14.7, by('cpu')), '15');
    assert.equal(t.fmtValue(12, by('cpu')), '12', 'une valeur entière ne monte pas');
    assert.equal(t.fmtValue(0, by('cpu')), '0');
    assert.equal(t.fmtValue(1513.6, by('freq')), '1514');
    assert.equal(t.fmtValue(46.34, by('temp')), '46.4', 'arrondi au supérieur aussi avec une décimale');
    assert.equal(t.fmtValue(40.1, by('temp')), '40.1', 'pas de dixième en trop dû au calcul en virgule flottante');
    assert.equal(t.fmtValue(null, by('cpu')), '--', 'indisponible, jamais 0');
    assert.equal(t.fmtValue(NaN, by('temp')), '--');
  },
  'coreColor / coreLabel : une couleur par cœur, qui reboucle au-delà de 8'() {
    assert.equal(t.coreColor(0), 'var(--c-core0)');
    assert.equal(t.coreColor(3), 'var(--c-core3)');
    assert.equal(t.coreColor(8), 'var(--c-core0)');
    assert.equal(t.coreLabel(0), 'Cœur 1');
    assert.equal(t.coreLabel(3), 'Cœur 4');
  },
  'nearestPoint : le point le plus proche, ou rien dans un trou'() {
    const pts = [[0, 1, 1, 1], [10, 2, 2, 2], [5000, 3, 3, 3]];
    assert.equal(t.nearestPoint(pts, 11, 10)[1], 2);
    assert.equal(t.nearestPoint(pts, 2500, 10), null, 'au milieu d un trou');
    assert.equal(t.nearestPoint([], 5, 10), null);
  },
  'fmtMemory : Mo en dessous de 1 Go, Go avec une décimale au-dessus'() {
    assert.equal(t.fmtMemory(512.4), '513 Mo');
    assert.equal(t.fmtMemory(1536), '1.5 Go');
    assert.equal(t.fmtMemory(1030), '1.1 Go', 'arrondi au supérieur');
    assert.equal(t.fmtMemory(null), '--');
  },
  'diskLevel : normal, alerte puis critique selon les seuils reçus'() {
    assert.deepEqual([50, 80, 89.9, 90, 100].map((p) => t.diskLevel(p, LEVELS)), ['', 'warn', 'warn', 'bad', 'bad']);
  },
  'fmtMemory : To à partir de 1024 Go'() {
    assert.equal(t.fmtMemory(1536 * 1024), '1.5 To');
  },
  'segments : un trou coupe la courbe au lieu de la relier'() {
    const pts = [[0, 1, 1, 1], [10, 2, 2, 2], [20, 3, 3, 3], [5000, 4, 4, 4], [5010, 5, 5, 5]];
    const segs = t.segments(pts, 10);
    assert.equal(segs.length, 2);
    assert.deepEqual(segs.map((s) => s.length), [3, 2]);
    assert.deepEqual(t.segments([], 10), []);
  },
  'segments : un pas rééchantillonné tolère un trou de deux pas'() {
    const pts = [[0, 1, 1, 1], [350, 2, 2, 2], [700, 3, 3, 3]];
    assert.equal(t.segments(pts, 350).length, 1);
  },
  'extent : plage fixe pour les pourcentages, auto sinon, jamais vide'() {
    assert.deepEqual(t.extent([[0, 5, 1, 9]], [0, 100]), [0, 100]);
    const [lo, hi] = t.extent([[0, 40, 38, 45], [10, 41, 39, 50]], null);
    assert.ok(lo <= 38 && hi >= 50 && hi > lo);
    const [a, b] = t.extent([[0, 40, 40, 40]], null);
    assert.ok(b > a, 'plage non nulle pour une valeur constante');
    assert.deepEqual(t.extent([], null), [0, 1]);
  },
  'connexion perdue après 5 s sans réponse'() {
    assert.equal(t.isConnectionLost(1000, 5000), false);
    assert.equal(t.isConnectionLost(1000, 7000), true);
    assert.equal(t.isConnectionLost(0, 7000), true, 'jamais connecté');
  },
  'formatDuration'() {
    assert.equal(t.formatDuration(30), '30 s');
    assert.equal(t.formatDuration(600), '10 min');
    assert.equal(t.formatDuration(5400), '1 h 30');
    assert.equal(t.formatDuration(7200), '2 h');
  },
  'pathFor : M puis L, coordonnées bornées'() {
    const d = t.pathFor([[0, 10, 0, 0], [10, 20, 0, 0]], (ts) => ts * 2, (v) => 100 - v);
    assert.equal(d, 'M0.0 90.0L20.0 80.0');
  },
  'periods : 15 min à 48 h, 1 h par défaut'() {
    assert.deepEqual(t.PERIODS.map((p) => p.s), [900, 3600, 21600, 86400, 172800]);
    assert.equal(t.DEFAULT_PERIOD, 3600);
  },
  'diskLevel : suit les seuils reçus, sans valeur écrite dans la page'() {
    assert.equal(t.diskLevel(75, { warn: 70, bad: 95 }), 'warn');
  },
  'contrat : la page affiche les exemples de réponses du service, sans valeur manquante'() {
    const page = { app: new FakeEl('main'), demo: new FakeEl('div') };
    global.document.getElementById = (id) => page[id];
    const d = example('metrics');
    Object.assign(t.state, { metrics: d.metrics, diskLevels: d.disk_levels, current: example('current'), history: example('history'), stats: example('stats'), events: example('events') });
    t.render();
    const card = (id) => page.app.children.find((c) => c.getAttribute('id') === 'card-' + id);
    assert.equal(page.app.childElementCount, d.metrics.length + 3, 'une carte par indicateur, plus Disques, Top RAM et Disponibilité');
    assert.ok(!page.app.textContent.includes('indisponible'), 'chaque champ des exemples est lu');
    assert.ok(!page.app.textContent.includes('NaN') && !page.app.textContent.includes('undefined'));
    const broken = all(page.app).flatMap((e) => Object.values(e.attrs)).filter((v) => v.includes('NaN') || v.includes('undefined'));
    assert.deepEqual(broken, [], 'graphiques dessinés avec des nombres');
    assert.equal(page.demo.hidden, true);
    assert.ok(card('cpu').textContent.includes('CPU28%'), 'CPU 27,7 % arrondi au supérieur');
    assert.ok(card('temp').textContent.includes('50.5°C'));
    assert.ok(card('cpu').textContent.includes('min 20moy 24max 28'), card('cpu').textContent);
    assert.ok(card('cpu').textContent.includes('Cœur 1Cœur 2'), 'une courbe par cœur');
    assert.ok(card('fan').textContent.includes('0 tr/min'));
    assert.ok(card('throttle').textContent.includes('sous-tension (depuis le boot)'));
    assert.equal(all(card('fan')).filter((e) => e.tagName === 'LI').length, 1, 'un épisode du ventilateur');
    assert.deepEqual(all(card('disks')).filter((e) => e.className.startsWith('fill')).map((e) => e.className), ['fill', 'fill bad']);
    assert.ok(card('top-ram').textContent.includes('chromium'));
    assert.equal(page.app.children.at(-1), card('uptime'), 'Disponibilité en dernier, après Throttling');
    const big = all(card('uptime')).find((e) => e.className === 'value');
    assert.equal(big && big.textContent, '3j 1h', 'durée depuis le démarrage en gros, unités en petit');
    assert.deepEqual(all(big).filter((e) => e.tagName === 'SMALL').map((e) => e.textContent), ['j', 'h']);
    assert.ok(card('uptime').textContent.includes('Allumé depuis le '), card('uptime').textContent);
    assert.ok(card('uptime').textContent.includes('Service actif depuis1 h'));
    assert.ok(card('uptime').textContent.includes('0.52 · 0.48 · 0.40 (1, 5, 15 min)'));
    const health = example('health');
    assert.equal(typeof health.version, 'string');
  },
  'healthMessage : rien quand tout va bien ou au démarrage, sinon ce qui ne va pas'() {
    const metrics = example('metrics').metrics;
    const ok = example('health');
    assert.equal(ok.state, 'operationnel');
    assert.equal(t.healthMessage(ok, metrics), null);
    assert.equal(t.healthMessage({ ...ok, state: 'inconnu' }, metrics), null);
    const frozen = { ...ok, state: 'degrade', sensors: { ...ok.sensors, cpu: { last_ts: 1, frozen: true }, temp: { last_ts: 1, frozen: true } } };
    assert.equal(t.healthMessage(frozen, metrics), 'Service dégradé : plus de nouvelle mesure depuis plus d’une minute (CPU, Température).');
    const failing = { ...ok, state: 'degrade', save: { last_ok_ts: 1, last_error_ts: 2, last_error: 'disque plein' } };
    assert.equal(t.healthMessage(failing, metrics), 'Service dégradé : la dernière sauvegarde de l’historique a échoué (disque plein).');
    assert.equal(t.healthMessage({ state: 'degrade' }, metrics), 'Service dégradé.', 'sans détail (pas de session)');
  },
  'uptimeLines : mêmes libellés et formats que le terminal, indisponible jamais à zéro'() {
    const now = 1700000000;
    const up = { boot_ts: now - 266000, started_ts: now - 720, load: [0.52, 0.48, 0.4], history_since_ts: now - 7200 };
    assert.deepEqual(t.uptimeLines(up, now, () => 0), [
      ['Allumé depuis', '3 j 1 h · le 11/11/2023 à 20:20'],
      ['Service actif depuis', '12 min'],
      ['Charge moyenne', '0.52 · 0.48 · 0.40 (1, 5, 15 min)'],
      ['Historique disponible depuis', '14/11/2023 20:13'],
    ]);
    const none = t.uptimeLines({ boot_ts: null, started_ts: null, load: null, history_since_ts: null }, now, () => 0);
    assert.deepEqual(none.map((l) => l[1]), ['indisponible', 'indisponible', 'indisponible', 'indisponible']);
    assert.deepEqual(t.uptimeLines(undefined, now, () => 0).map((l) => l[1]), none.map((l) => l[1]), 'pas encore de réponse');
    assert.equal(t.fmtDateTime(1709210000, () => 3600), '29/02/2024 13:33', 'fuseau local, année bissextile');
  },
  'uptimeParts : nombres et unités séparés pour la valeur en gros'() {
    assert.deepEqual(t.uptimeParts(3 * 86400 + 4 * 3600 + 60), [[3, 'j'], [4, 'h']]);
    assert.deepEqual(t.uptimeParts(30), []);
  },
  'fmtUptime : deux plus grandes unités, jamais « 0 min » ni négatif'() {
    assert.equal(t.fmtUptime(59.9), 'moins d’1 min');
    assert.equal(t.fmtUptime(750), '12 min');
    assert.equal(t.fmtUptime(4 * 3600 + 720), '4 h 12 min');
    assert.equal(t.fmtUptime(3630), '1 h');
    assert.equal(t.fmtUptime(2 * 86400 + 3540), '2 j');
    assert.equal(t.fmtUptime(-5), 'moins d’1 min');
  },
  'eventLines : plus récents d abord, limités'() {
    const ev = Array.from({ length: 8 }, (_, i) => ({ start: i * 100, end: i * 100 + 60, peak: 1 }));
    const lines = t.eventLines(ev, 5);
    assert.equal(lines.length, 5);
    assert.equal(lines[0].start, 700);
    assert.equal(lines[0].duration, 60);
  },
};

let failed = 0;
for (const [name, fn] of Object.entries(tests)) {
  try { fn(); console.log('ok  -', name); } catch (e) { failed++; console.log('FAIL-', name, '\n', e.message); }
}
process.exit(failed ? 1 : 0);
