// Проверка «как Plex»: ходит в работающий контейнер так, как это делает Plex Media Server,
// и по каждой проверке говорит, правильный ли ответ.
// Запуск: node tools/fakeplex.mjs [адрес]   (по умолчанию http://127.0.0.1:8485)
// Ключ Кинопоиска не нужен и нигде не печатается.
// Проверки, которым нужен вход на страницу (журнал, обзор, проверка), входят логином из окружения:
// KP_UI_USER и KP_UI_PASSWORD. Без них (или если вход не удался) такие проверки пропускаются:
// в «Итог: N из M» они не считаются, на код выхода сами по себе не влияют. Пароль и cookie не печатаются.
// Запросы на адреса, которые зовёт Plex (/movie, /tv, /img), всегда идут БЕЗ cookie.

const base = (process.argv[2] || 'http://127.0.0.1:8485').replace(/\/+$/, '');
const IDENT = 'tv.plex.agents.custom.mrjosu.kinopoisk.movie';

let total = 0;
let passed = 0;
const skipped = [];

// Одна проверка: fn возвращает null (всё хорошо) или строку «что получено вместо ожидаемого».
async function check(what, fn) {
  total++;
  let problem;
  try {
    problem = await fn();
  } catch (e) {
    problem = `ошибка: ${e && e.message ? e.message : e}`;
  }
  if (problem == null) {
    passed++;
    console.log(`ОК: ${what}`);
  } else {
    console.log(`НЕ ТАК: ${what} — ${problem}`);
  }
}

// Проверка, которую нельзя выполнить (нет входа): не считается ни пройденной, ни проваленной.
function skip(what, reason) {
  skipped.push(what);
  console.log(`ПРОПУЩЕНО: ${what} — ${reason}`);
}

const short = (v) => {
  const s = typeof v === 'string' ? v : JSON.stringify(v);
  return s === undefined ? 'нет значения' : s.length > 160 ? s.slice(0, 160) + '…' : s;
};

// Вход на страницу: cookie сессии (null, пока не вошли) и причина, если войти нельзя.
let cookie = null;
let sessionProblem = null;
const sessionHeaders = () => (cookie ? { Cookie: cookie } : {});
const noSession = () => sessionProblem || 'вход не удался';

// getJson и postMatch по умолчанию идут без cookie, как Plex; auth=true — с cookie сессии.
async function getJson(path, auth = false) {
  const r = await fetch(base + path, {
    headers: { Accept: 'application/json', 'X-Plex-Language': 'ru-RU', ...(auth ? sessionHeaders() : {}) },
  });
  const text = await r.text();
  let body = null;
  try { body = JSON.parse(text); } catch { /* не JSON */ }
  return { status: r.status, body, text };
}

async function postMatch(payload) {
  const r = await fetch(base + '/movie/library/metadata/matches', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json', 'X-Plex-Language': 'ru-RU' },
    body: JSON.stringify(payload),
  });
  const text = await r.text();
  let body = null;
  try { body = JSON.parse(text); } catch { /* не JSON */ }
  return { status: r.status, body, text };
}

const metaOf = (res) => (res.body && res.body.MediaContainer && res.body.MediaContainer.Metadata) || [];
const firstKey = (res) => (metaOf(res)[0] || {}).ratingKey;

// Проверка «первым найден такой ключ».
function expectKey(res, key) {
  if (res.status !== 200) return `статус ${res.status}, ${short(res.text)}`;
  const got = firstKey(res);
  return got === key ? null : `первым ratingKey ${short(got)}, ожидали ${key}`;
}

// Картинка по адресу: HEAD, при 405/403 — GET.
async function checkImage(url) {
  let r = await fetch(url, { method: 'HEAD', redirect: 'follow' });
  if (r.status === 405 || r.status === 403) {
    r = await fetch(url, { method: 'GET', redirect: 'follow' });
    if (r.body) await r.body.cancel().catch(() => {});
  }
  const ct = r.headers.get('content-type') || '';
  if (r.status !== 200) return `статус ${r.status}`;
  if (!ct.startsWith('image/')) return `content-type «${ct}»`;
  return null;
}

console.log(`Проверка «как Plex»: ${base}\n`);

// Вход один раз в начале. Пароль и cookie не печатаются.
{
  const user = process.env.KP_UI_USER;
  const password = process.env.KP_UI_PASSWORD;
  if (!user || !password) {
    sessionProblem = 'нужен логин (KP_UI_USER, KP_UI_PASSWORD)';
    console.log(`Вход на страницу: ${sessionProblem}\n`);
  } else {
    try {
      const r = await fetch(base + '/api/auth/login', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify({ user, password }),
      });
      const text = await r.text();
      const setCookie = typeof r.headers.getSetCookie === 'function' ? r.headers.getSetCookie() : [];
      const c = setCookie.map((x) => x.split(';')[0]).find((x) => x.startsWith('kp_session='));
      if (r.status === 200 && c) {
        cookie = c;
        console.log('Вход на страницу: выполнен\n');
      } else {
        let err = '';
        try { err = (JSON.parse(text) || {}).error || ''; } catch { /* не JSON */ }
        sessionProblem = 'вход не удался';
        console.log(`Вход на страницу: не удался, статус ${r.status}${err ? `, «${short(err)}»` : ''}${r.status === 200 ? ' (нет cookie kp_session)' : ''}\n`);
      }
    } catch (e) {
      sessionProblem = 'вход не удался';
      console.log(`Вход на страницу: не удался (${e && e.message ? e.message : e})\n`);
    }
  }
}

let bratCard = null;
let bratImages = null;
let matrixTitle = '—';

await check('GET /movie: identifier и Types[0].type == 1', async () => {
  const r = await getJson('/movie');
  if (r.status !== 200) return `статус ${r.status}`;
  const mp = r.body && r.body.MediaProvider;
  if (!mp) return `нет MediaProvider: ${short(r.text)}`;
  if (mp.identifier !== IDENT) return `identifier ${short(mp.identifier)}`;
  const t = mp.Types && mp.Types[0] && mp.Types[0].type;
  return t === 1 ? null : `Types[0].type = ${short(t)}`;
});

// Записи журнала про сопоставление «Брата»: новейшие первыми.
async function bratJournal() {
  const r = await getJson('/api/journal', true);
  if (r.status !== 200) throw new Error(`журнал: статус ${r.status}`);
  const list = Array.isArray(r.body) ? r.body : (r.body && (r.body.entries || r.body.items)) || [];
  return list.filter((e) => String(e.what).includes('сопоставление') && String(e.hint).includes('Брат'));
}
const sig = (e) => e ? `${e.at}|${e.hint}|${e.outcome}|${e.ms}` : null;

// Журнал читаем ДО запроса, чтобы потом отличить свою запись от старой.
let journalBefore = null;
let journalBeforeErr = null;
if (cookie) {
  try { journalBefore = await bratJournal(); } catch (e) { journalBeforeErr = e.message; }
}

let pathMatchOk = false;
await check('сопоставление «Брат (1997) kp-41519.mkv» с ID в пути → kp-41519', async () => {
  const r = await postMatch({ type: 1, title: 'Брат', year: 1997, filename: 'Брат (1997) kp-41519.mkv', guid: '', manual: 0 });
  const p = expectKey(r, 'kp-41519');
  pathMatchOk = p == null;
  return p;
});

async function noTitleSearchCheck() {
  if (!pathMatchOk) return 'не могу судить: само сопоставление «Брата» по пути не прошло';
  if (journalBeforeErr) return `не могу судить: журнал до запроса не прочитан (${journalBeforeErr})`;
  const after = await bratJournal();
  const newest = after[0];
  if (!newest) return 'в журнале нет записи «сопоставление» про «Брата»';
  const beforeSigs = journalBefore.map(sig);
  const isNew = after.length > journalBefore.length || !beforeSigs.includes(sig(newest));
  if (!isNew) return `новой записи нет, самая свежая старая: ${short(newest)}`;
  const o = String(newest.outcome);
  return o.includes('kp-41519') && o.includes('по kp-ID в пути') ? null : `outcome: ${short(newest.outcome)}`;
}
if (cookie) await check('сопоставление по ID в пути не вызвало поиска по названию (журнал)', noTitleSearchCheck);
else skip('сопоставление по ID в пути не вызвало поиска по названию (журнал)', noSession());

await check('сопоставление «Брат 2» (2000) → kp-41520', async () => {
  return expectKey(await postMatch({ type: 1, title: 'Брат 2', year: 2000 }), 'kp-41520');
});

await check('сопоставление «The Matrix» (1999) → kp-301', async () => {
  return expectKey(await postMatch({ type: 1, title: 'The Matrix', year: 1999 }), 'kp-301');
});

await check('карточка kp-301: title «Матрица», originalTitle «The Matrix»', async () => {
  const r = await getJson('/movie/library/metadata/kp-301');
  if (r.status !== 200) return `статус ${r.status}`;
  const m = metaOf(r)[0] || {};
  if (m.title !== 'Матрица' || m.originalTitle !== 'The Matrix') {
    return `title ${short(m.title)}, originalTitle ${short(m.originalTitle)}`;
  }
  return null;
});

await check('сопоставление «The Matrix (1999) {imdb-tt0133093}.mkv» → найден kp-301', async () => {
  const r = await postMatch({ type: 1, title: 'The Matrix', year: 1999, filename: 'The Matrix (1999) {imdb-tt0133093}.mkv' });
  if (r.status !== 200) return `статус ${r.status}`;
  const m = metaOf(r)[0];
  if (!m) return `ничего не найдено: ${short(r.text)}`;
  matrixTitle = `${m.title} (${m.year}), ${m.ratingKey}`;
  return m.ratingKey === 'kp-301' ? null : `ratingKey ${short(m.ratingKey)}`;
});
console.log(`    The Matrix нашёлся как: ${matrixTitle}`);

await check('ручной поиск «Брат» (manual=1) → не меньше двух вариантов', async () => {
  const r = await postMatch({ type: 1, title: 'Брат', manual: 1 });
  if (r.status !== 200) return `статус ${r.status}`;
  const n = metaOf(r).length;
  return n >= 2 ? null : `вариантов ${n}`;
});

await check('несуществующее название → size 0 и нет Metadata', async () => {
  const r = await postMatch({ type: 1, title: 'zzqqxx несуществующий фильм 12345', year: 1950 });
  if (r.status !== 200) return `статус ${r.status}`;
  const mc = r.body && r.body.MediaContainer;
  if (!mc) return `нет MediaContainer: ${short(r.text)}`;
  if (mc.size !== 0) return `size ${short(mc.size)}`;
  return mc.Metadata === undefined || (Array.isArray(mc.Metadata) && mc.Metadata.length === 0)
    ? null : `есть Metadata: ${short(mc.Metadata)}`;
});

// Зависит от живых данных Кинопоиска: дата премьеры «Брата» (1997-06-01) — из его прокатных данных.
await check('карточка kp-41519: название, жанры, роли с thumb, дата YYYY-MM-DD', async () => {
  const r = await getJson('/movie/library/metadata/kp-41519');
  if (r.status !== 200) return `статус ${r.status}`;
  const m = metaOf(r)[0];
  if (!m) return `нет Metadata: ${short(r.text)}`;
  bratCard = m;
  const bad = [];
  if (m.title !== 'Брат') bad.push(`title ${short(m.title)}`);
  if (m.year !== 1997) bad.push(`year ${short(m.year)}`);
  if (!Array.isArray(m.Genre) || m.Genre.length === 0) bad.push('нет Genre');
  if (!Array.isArray(m.Role) || m.Role.length === 0) bad.push('нет Role');
  else {
    if (!m.Role.every((x) => x.thumb)) bad.push('у части Role нет thumb');
    if (!String(m.Role[0].tag).includes('Бодров')) bad.push(`первый актёр ${short(m.Role[0].tag)}`);
  }
  if (!Array.isArray(m.Director) || !m.Director.some((d) => String(d.tag).includes('Балабанов'))) {
    bad.push(`Director ${short(m.Director)}`);
  }
  if (!/^\d{4}-\d{2}-\d{2}$/.test(String(m.originallyAvailableAt))) bad.push(`originallyAvailableAt ${short(m.originallyAvailableAt)}`);
  else if (m.originallyAvailableAt !== '1997-06-01') bad.push(`премьера ${m.originallyAvailableAt}, ожидали 1997-06-01`);
  return bad.length ? bad.join('; ') : null;
});

await check('картинки kp-41519: есть coverPoster и background', async () => {
  const r = await getJson('/movie/library/metadata/kp-41519/images');
  if (r.status !== 200) return `статус ${r.status}`;
  const imgs = r.body && r.body.MediaContainer && r.body.MediaContainer.Image;
  if (!Array.isArray(imgs)) return `нет Image: ${short(r.text)}`;
  bratImages = imgs;
  const types = new Set(imgs.map((i) => i.type));
  const miss = ['coverPoster', 'background'].filter((t) => !types.has(t));
  return miss.length ? `нет типов: ${miss.join(', ')} (есть: ${[...types].join(', ')})` : null;
});

await check('неверный ключ abc → 400', async () => {
  const r = await getJson('/movie/library/metadata/abc');
  return r.status === 400 ? null : `статус ${r.status}`;
});

await check('несуществующий kp-999999999 → 404', async () => {
  const r = await getJson('/movie/library/metadata/kp-999999999');
  return r.status === 404 ? null : `статус ${r.status}`;
});

// Картинки: все из /images и thumb первых трёх актёров; не больше 30, по очереди.
const urls = [];
if (bratImages) for (const i of bratImages) if (i.url) urls.push(i.url);
if (bratCard && Array.isArray(bratCard.Role)) for (const a of bratCard.Role.slice(0, 3)) if (a.thumb) urls.push(a.thumb);
const uniq = [...new Set(urls)].slice(0, 30);

await check(`картинки Брата отвечают 200 и image/* (проверено адресов: ${uniq.length})`, async () => {
  if (uniq.length === 0) return 'нет ни одного адреса картинки';
  const bad = [];
  for (const u of uniq) {
    let p;
    try { p = await checkImage(u); } catch (e) { p = `ошибка: ${e.message}`; }
    if (p) bad.push(`${u} → ${p}`);
  }
  return bad.length ? `${bad.length} из ${uniq.length} не прошли: ${bad.slice(0, 3).join('; ')}` : null;
});
console.log(`    Адресов картинок проверено: ${uniq.length}; хосты: ${[...new Set(uniq.map((u) => { try { return new URL(u).host; } catch { return u; } }))].join(', ') || '—'}`);

// ---------------------------------------------------------------------------------------------
// Сериалы: адрес /tv. Запросы такие же, как у Plex.
// ---------------------------------------------------------------------------------------------
console.log('\nСериалы (/tv)');

const TV_IDENT = 'tv.plex.agents.custom.mrjosu.kinopoisk.tv';

// Сопоставление сезона: у POST язык и страна — заголовками.
async function postSeasonMatch(payload) {
  const r = await fetch(base + '/tv/library/metadata/matches', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Accept: 'application/json',
      'X-Plex-Language': 'ru-RU',
      'X-Plex-Country': 'US',
    },
    body: JSON.stringify(payload),
  });
  const text = await r.text();
  let body = null;
  try { body = JSON.parse(text); } catch { /* не JSON */ }
  return { status: r.status, body, text };
}

// Тело сопоставления сезона — как его присылает Plex 1.43.6.
function seasonBody(parentTitle, parentYear, index, filename) {
  return {
    type: 3,
    parentTitle,
    parentYear,
    index,
    includeChildren: 1,
    filename,
    includeElements: 'Directory,Children,Video',
    includeFields: 'guid,parentGuid,title,parentTitle,thumb,parentThumb,index,originallyAvailableAt,year,type',
  };
}

const childrenOf = (m) => (m && m.Children && Array.isArray(m.Children.Metadata) ? m.Children.Metadata : []);

// Общая часть: ответ 200 и первая запись.
function firstMeta(res) {
  if (res.status !== 200) return { problem: `статус ${res.status}, ${short(res.text)}` };
  const m = metaOf(res)[0];
  return m ? { m } : { problem: `нет Metadata: ${short(res.text)}` };
}

await check('GET /tv: identifier и типы 2, 3, 4', async () => {
  const r = await getJson('/tv');
  if (r.status !== 200) return `статус ${r.status}`;
  const mp = r.body && r.body.MediaProvider;
  if (!mp) return `нет MediaProvider: ${short(r.text)}`;
  if (mp.identifier !== TV_IDENT) return `identifier ${short(mp.identifier)}`;
  const types = (mp.Types || []).map((t) => t.type);
  return [2, 3, 4].every((t) => types.includes(t)) ? null : `Types: ${short(types)}`;
});

// Зависит только от устойчивых фактов: «Ликвидация» (kp-378244); список серий провайдер дополняет номерами до 150 и больше.
await check('сопоставление сезона 1 «Ликвидация» (kp-378244 в пути) → kp-378244-s1, список серий не короче 150', async () => {
  const r = await postSeasonMatch(seasonBody(
    'Ликвидация', 2007, 1,
    'Ликвидация (2007) kp-378244/Season 1/Ликвидация (2007) - S01E01.mkv'));
  const f = firstMeta(r);
  if (f.problem) return f.problem;
  const m = f.m;
  const bad = [];
  if (m.ratingKey !== 'kp-378244-s1') bad.push(`ratingKey ${short(m.ratingKey)}`);
  if (m.parentRatingKey !== 'kp-378244') bad.push(`parentRatingKey ${short(m.parentRatingKey)}`);
  const ch = childrenOf(m);
  if (!m.Children || !(m.Children.size >= 150)) bad.push(`Children.size ${short(m.Children && m.Children.size)}, ожидали не меньше 150`);
  if (ch.length === 0) bad.push('в Children нет серий');
  else {
    const first = ch.slice(0, 14).map((e) => Number(e.index));
    if (first.length < 14 || first.some((n, i) => n !== i + 1)) bad.push(`первые 14 номеров серий ${short(first)}, ожидали 1…14`);
  }
  return bad.length ? bad.join('; ') : null;
});

// Зависит от живых данных Кинопоиска: название первой серии «Пилотная серия».
await check('сопоставление сезона по названию «Breaking Bad» (2008), без kp-ID → kp-404900-s1', async () => {
  const r = await postSeasonMatch(seasonBody(
    'Breaking Bad', 2008, 1,
    'Breaking Bad (2008)/Season 1/Breaking Bad (2008) - S01E01.mkv'));
  const f = firstMeta(r);
  if (f.problem) return f.problem;
  const m = f.m;
  const bad = [];
  if (m.ratingKey !== 'kp-404900-s1') bad.push(`ratingKey ${short(m.ratingKey)}`);
  if (m.parentTitle !== 'Во все тяжкие') bad.push(`parentTitle ${short(m.parentTitle)}`);
  const ch = childrenOf(m);
  if (ch.length === 0) bad.push('в Children нет серий');
  else if (ch[0].title !== 'Пилотная серия') bad.push(`первая серия «${short(ch[0].title)}», ожидали «Пилотная серия»`);
  return bad.length ? bad.join('; ') : null;
});

await check('сериал kp-404900 с includeChildren=1: type show, сезоны 1–5 и сезоны сверх списка Кинопоиска (0 и 7)', async () => {
  const f = firstMeta(await getJson('/tv/library/metadata/kp-404900?includeChildren=1'));
  if (f.problem) return f.problem;
  const m = f.m;
  const bad = [];
  if (m.type !== 'show') bad.push(`type ${short(m.type)}`);
  const keys = childrenOf(m).map((c) => c.ratingKey);
  for (const n of [1, 2, 3, 4, 5, 0, 7]) {
    if (!keys.includes(`kp-404900-s${n}`)) bad.push(`в Children нет сезона ${n}`);
  }
  return bad.length ? bad.join('; ') : null;
});

// Зависит от живых данных Кинопоиска: название первой серии «Пилотная серия».
await check('сезон kp-404900-s1: серии с названиями, первая «Пилотная серия»', async () => {
  const f = firstMeta(await getJson('/tv/library/metadata/kp-404900-s1?includeChildren=1'));
  if (f.problem) return f.problem;
  const m = f.m;
  if (m.type !== 'season') return `type ${short(m.type)}`;
  const ch = childrenOf(m);
  if (ch.length === 0) return 'в Children нет серий';
  return ch[0].title === 'Пилотная серия' ? null : `первая серия «${short(ch[0].title)}»`;
});

// Зависит от живых данных Кинопоиска: название «Фелина» и дата 2013-09-29.
await check('серия kp-404900-s5-e16: type episode, «Фелина», 2013-09-29', async () => {
  const f = firstMeta(await getJson('/tv/library/metadata/kp-404900-s5-e16'));
  if (f.problem) return f.problem;
  const m = f.m;
  const bad = [];
  if (m.type !== 'episode') bad.push(`type ${short(m.type)}`);
  if (m.title !== 'Фелина') bad.push(`title ${short(m.title)}`);
  if (m.originallyAvailableAt !== '2013-09-29') bad.push(`дата ${short(m.originallyAvailableAt)}`);
  return bad.length ? bad.join('; ') : null;
});

// Серии нулевого сезона всегда «Серия N»: у Кинопоиска для него данных нет.
await check('нулевой сезон «Ликвидации»: kp-378244-s0, все серии «Серия N»', async () => {
  const r = await postSeasonMatch(seasonBody(
    'Ликвидация', 2007, 0,
    'Ликвидация (2007) kp-378244/Specials/Ликвидация (2007) - S00E01.mkv'));
  const f = firstMeta(r);
  if (f.problem) return f.problem;
  const m = f.m;
  if (m.ratingKey !== 'kp-378244-s0') return `ratingKey ${short(m.ratingKey)}`;
  const ch = childrenOf(m);
  if (ch.length === 0) return 'в Children нет серий';
  const odd = ch.filter((e) => !/^Серия \d+$/.test(String(e.title)));
  return odd.length ? `не «Серия N»: ${short(odd.slice(0, 3).map((e) => e.title))}` : null;
});

await check('/extras у сериала kp-404900 → 200 и пустой контейнер', async () => {
  const r = await getJson('/tv/library/metadata/kp-404900/extras');
  if (r.status !== 200) return `статус ${r.status}`;
  const mc = r.body && r.body.MediaContainer;
  if (!mc) return `нет MediaContainer: ${short(r.text)}`;
  const n = Array.isArray(mc.Metadata) ? mc.Metadata.length : 0;
  return mc.size === 0 && n === 0 ? null : `size ${short(mc.size)}, записей ${n}`;
});

await check('сопоставление сезона, когда карточки нет (kp-14999990 не существует) → 200 и ни одной записи с этим номером', async () => {
  const r = await postSeasonMatch(seasonBody(
    'Несуществующий', 2000, 1,
    'Несуществующий (2000) kp-14999990/Season 1/Несуществующий (2000) - S01E01.mkv'));
  if (r.status !== 200) return `статус ${r.status}, ${short(r.text)}`;
  const gone = metaOf(r).filter((m) => String(m.ratingKey).startsWith('kp-14999990'));
  return gone.length ? `есть запись с несуществующим номером: ${short(gone[0].ratingKey)}` : null;
});

await check('ручной поиск сериала «Ликвидация» (2007, manual=1) → есть show, первым kp-378244', async () => {
  const r = await postSeasonMatch({ type: 2, title: 'Ликвидация', year: 2007, manual: 1 });
  if (r.status !== 200) return `статус ${r.status}, ${short(r.text)}`;
  const list = metaOf(r);
  if (list.length < 1) return `ничего не найдено: ${short(r.text)}`;
  const bad = [];
  if (!list.some((m) => m.type === 'show')) bad.push(`нет записей type show (типы: ${short(list.map((m) => m.type))})`);
  if (list[0].ratingKey !== 'kp-378244') bad.push(`первым ratingKey ${short(list[0].ratingKey)}`);
  return bad.length ? bad.join('; ') : null;
});

await check('неверный ключ kp-1-sx у сериала → 400', async () => {
  const r = await getJson('/tv/library/metadata/kp-1-sx');
  return r.status === 400 ? null : `статус ${r.status}`;
});

await check('постраничная выдача серий сезона: size 5, totalSize не меньше 150', async () => {
  const r = await getJson('/tv/library/metadata/kp-404900-s1/children?X-Plex-Container-Start=0&X-Plex-Container-Size=5');
  if (r.status !== 200) return `статус ${r.status}`;
  const mc = r.body && r.body.MediaContainer;
  if (!mc) return `нет MediaContainer: ${short(r.text)}`;
  const bad = [];
  if (mc.size !== 5) bad.push(`size ${short(mc.size)}`);
  if (!(mc.totalSize >= 150)) bad.push(`totalSize ${short(mc.totalSize)}`);
  return bad.length ? bad.join('; ') : null;
});

await check('картинки сериала kp-404900: есть хотя бы один coverPoster', async () => {
  const r = await getJson('/tv/library/metadata/kp-404900/images');
  if (r.status !== 200) return `статус ${r.status}`;
  const imgs = r.body && r.body.MediaContainer && r.body.MediaContainer.Image;
  if (!Array.isArray(imgs)) return `нет Image: ${short(r.text)}`;
  return imgs.some((i) => i.type === 'coverPoster' && i.url) ? null : `нет coverPoster с адресом (типы: ${short([...new Set(imgs.map((i) => i.type))])})`;
});

// Пять сезонов Кинопоиска по 150 серий — не меньше 750 (у сериала с большим числом серий было бы больше).
await check('все серии сериала kp-404900 (grandchildren): size 5, totalSize не меньше 750', async () => {
  const r = await getJson('/tv/library/metadata/kp-404900/grandchildren?X-Plex-Container-Start=0&X-Plex-Container-Size=5');
  if (r.status !== 200) return `статус ${r.status}`;
  const mc = r.body && r.body.MediaContainer;
  if (!mc) return `нет MediaContainer: ${short(r.text)}`;
  const bad = [];
  if (mc.size !== 5) bad.push(`size ${short(mc.size)}`);
  if (!(mc.totalSize >= 750)) bad.push(`totalSize ${short(mc.totalSize)}`);
  return bad.length ? bad.join('; ') : null;
});

// ---------------------------------------------------------------------------------------------
// Страница и вход: что открыто без входа, что закрыто, и что видно после входа.
// ---------------------------------------------------------------------------------------------
console.log('\nСтраница и вход');

// Запрос без перехода по редиректам; auth=true — с cookie сессии.
async function rawGet(path, auth = false) {
  const r = await fetch(base + path, { redirect: 'manual', headers: auth ? sessionHeaders() : {} });
  const text = await r.text();
  return { status: r.status, headers: r.headers, text };
}

await check('GET / без входа → 303 на /login', async () => {
  const r = await rawGet('/');
  if (r.status !== 303) return `статус ${r.status}`;
  const loc = r.headers.get('location');
  return loc === '/login' ? null : `Location ${short(loc)}`;
});

await check('GET /api/journal без входа → 401', async () => {
  const r = await rawGet('/api/journal');
  return r.status === 401 ? null : `статус ${r.status}`;
});

await check('GET /login → 200 и HTML', async () => {
  const r = await rawGet('/login');
  const ct = r.headers.get('content-type') || '';
  if (r.status !== 200) return `статус ${r.status}`;
  return ct.includes('text/html') ? null : `content-type «${ct}»`;
});

await check('GET /assets/app.js → 200 и JavaScript', async () => {
  const r = await rawGet('/assets/app.js');
  const ct = r.headers.get('content-type') || '';
  if (r.status !== 200) return `статус ${r.status}`;
  return ct.includes('javascript') ? null : `content-type «${ct}»`;
});

const NEED = (what, fn) => (cookie ? check(what, fn) : skip(what, noSession()));
const authJson = (path, init = {}) => fetch(base + path, {
  ...init,
  headers: { Accept: 'application/json', ...(init.headers || {}), ...sessionHeaders() },
}).then(async (r) => {
  const text = await r.text();
  let body = null;
  try { body = JSON.parse(text); } catch { /* не JSON */ }
  return { status: r.status, body, text };
});

let providerVersion = null;
try { providerVersion = ((await getJson('/healthz')).body || {}).version; } catch { /* проверка ниже скажет */ }

await NEED('GET /api/overview?period=today с входом → 200, stats.total число, version как в /healthz', async () => {
  const r = await authJson('/api/overview?period=today');
  if (r.status !== 200) return `статус ${r.status}, ${short(r.text)}`;
  const b = r.body || {};
  const bad = [];
  if (typeof (b.stats && b.stats.total) !== 'number') bad.push(`stats.total ${short(b.stats && b.stats.total)}`);
  if (!providerVersion) bad.push('версия из /healthz не получена');
  else if (b.version !== providerVersion) bad.push(`version ${short(b.version)}, в /healthz ${short(providerVersion)}`);
  return bad.length ? bad.join('; ') : null;
});

await NEED('GET /api/journal/search?class=found&limit=1 с входом → total не меньше 1', async () => {
  const r = await authJson('/api/journal/search?class=found&limit=1');
  if (r.status !== 200) return `статус ${r.status}, ${short(r.text)}`;
  const t = r.body && r.body.total;
  return typeof t === 'number' && t >= 1 ? null : `total ${short(t)}`;
});

const journalTotal = async () => {
  const r = await authJson('/api/journal/search?limit=1');
  const t = r.body && r.body.total;
  if (r.status !== 200 || typeof t !== 'number') throw new Error(`журнал: статус ${r.status}, total ${short(t)}`);
  return t;
};

let totalBefore = null;
let totalBeforeErr = null;
if (cookie) {
  try { totalBefore = await journalTotal(); } catch (e) { totalBeforeErr = e.message; }
}

await NEED('POST /api/check {kp-378244, show} с входом → metadata.ratingKey kp-378244, один сезон на Кинопоиске', async () => {
  const r = await authJson('/api/check', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ query: 'kp-378244', kind: 'show' }),
  });
  if (r.status !== 200) return `статус ${r.status}, ${short(r.text)}`;
  const rk = r.body && r.body.metadata && r.body.metadata.ratingKey;
  if (rk !== 'kp-378244') return `metadata.ratingKey ${short(rk)}`;
  const onKp = ((r.body && r.body.seasons) || []).filter((s) => s.onKinopoisk);
  return onKp.length === 1 ? null : `сезонов на Кинопоиске ${onKp.length}, ожидали 1`;
});

await NEED('проверка из страницы не добавила записей в журнал', async () => {
  if (totalBeforeErr) return `не могу судить: ${totalBeforeErr}`;
  const after = await journalTotal();
  return after === totalBefore ? null : `записей было ${totalBefore}, стало ${after}`;
});

console.log(`\nИтог: ${passed} из ${total}${skipped.length ? `; пропущено: ${skipped.length}` : ''}`);
if (skipped.length) {
  console.log('Пропущено (нужен вход на страницу):');
  for (const w of skipped) console.log(`  - ${w}`);
}
process.exit(passed === total ? 0 : 1);
