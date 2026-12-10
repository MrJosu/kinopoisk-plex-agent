// Кинопоиск для Plex: страница. Без библиотек и сборки.
// Всё, что пришло из журнала и от Кинопоиска (названия, пути к файлам), попадает в страницу только текстом:
// узлы строит `h()` через createElement и textContent, разметка из данных не разбирается нигде.
(function () {
  'use strict';

  var THIN = ' ';
  var MONTHS_GEN = ['января', 'февраля', 'марта', 'апреля', 'мая', 'июня', 'июля', 'августа', 'сентября', 'октября', 'ноября', 'декабря'];
  var MONTHS_SHORT = ['янв', 'фев', 'мар', 'апр', 'мая', 'июн', 'июл', 'авг', 'сен', 'окт', 'ноя', 'дек'];
  var SCREENS = ['overview', 'check', 'journal', 'settings'];
  var TITLES = { overview: 'Обзор', check: 'Проверка', journal: 'Журнал', settings: 'Настройки' };
  var KIND_LABELS = {
    definition: 'Описание провайдера',
    matchMovie: 'Сопоставление фильма',
    matchShow: 'Сопоставление сериала',
    matchSeason: 'Сопоставление сезона',
    matchEpisode: 'Сопоставление серии',
    movie: 'Карточка фильма',
    show: 'Карточка сериала',
    season: 'Карточка сезона',
    episode: 'Карточка серии',
    children: 'Список сезонов или серий',
    images: 'Картинки'
  };
  var REFRESH_MS = 10000;
  var PAGE_SIZE = 50;

  // ——— чистые помощники (их можно вызвать из node, DOM не нужен) ———

  function fmtInt(n) {
    if (n === null || n === undefined || typeof n !== 'number' || !isFinite(n)) { return '—'; }
    var s = String(Math.round(Math.abs(n))).replace(/\B(?=(\d{3})+(?!\d))/g, THIN);
    return (n < 0 ? '−' : '') + s;
  }

  // forms: [1 раз, 2 раза, 5 раз]
  function plural(n, forms) {
    var a = Math.abs(n) % 100;
    var b = a % 10;
    if (a > 10 && a < 20) { return forms[2]; }
    if (b > 1 && b < 5) { return forms[1]; }
    if (b === 1) { return forms[0]; }
    return forms[2];
  }

  function count(n, forms) { return fmtInt(n) + ' ' + plural(n, forms); }

  // Размер в мегабайтах, запятая — десятичный знак. Меньше 0,05 МБ — «меньше 0,1 МБ».
  function fmtMb(bytes) {
    if (typeof bytes !== 'number' || !isFinite(bytes)) { return '—'; }
    if (bytes <= 0) { return '0 МБ'; }
    var mb = bytes / 1048576;
    if (mb < 0.05) { return 'меньше 0,1 МБ'; }
    return mb.toFixed(1).replace('.', ',').replace(/\B(?=(\d{3})+(?!\d))/g, THIN) + ' МБ';
  }

  function fmtMs(ms) { return (ms === null || ms === undefined) ? '—' : fmtInt(ms) + ' мс'; }

  // «38 мс», от секунды — «2,1 с».
  function fmtDuration(ms) {
    if (typeof ms !== 'number' || !isFinite(ms)) { return '—'; }
    if (ms >= 1000) { return (ms / 1000).toFixed(1).replace('.', ',') + ' с'; }
    return fmtInt(ms) + ' мс';
  }

  function capital(s) {
    s = String(s || '');
    if (/^kp-/i.test(s)) { return s; }
    return s.charAt(0).toUpperCase() + s.slice(1);
  }

  // Сколько прошло с момента ts (секунды Unix): «меньше минуты назад», «5 минут назад», «2 часа назад».
  function agoText(ts, nowSec) {
    var d = Math.max(0, Math.floor((nowSec === undefined ? Date.now() / 1000 : nowSec) - ts));
    if (d < 60) { return 'меньше минуты назад'; }
    var m = Math.floor(d / 60);
    if (m < 60) { return count(m, ['минуту', 'минуты', 'минут']) + ' назад'; }
    var h = Math.floor(m / 60);
    if (h < 24) { return count(h, ['час', 'часа', 'часов']) + ' назад'; }
    return count(Math.floor(h / 24), ['день', 'дня', 'дней']) + ' назад';
  }

  function pad2(n) { return (n < 10 ? '0' : '') + n; }

  // «сегодня 00:14», «вчера 19:34», «5 дек, 14:02» (с годом, если год другой).
  function whenText(ts, now) {
    var d = new Date(ts * 1000);
    var n = now instanceof Date ? now : new Date(now === undefined ? Date.now() : now);
    var hm = pad2(d.getHours()) + ':' + pad2(d.getMinutes());
    var day = function (x) { return new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime(); };
    var diff = Math.round((day(n) - day(d)) / 86400000);
    if (diff === 0) { return 'сегодня ' + hm; }
    if (diff === 1) { return 'вчера ' + hm; }
    var date = d.getDate() + ' ' + MONTHS_SHORT[d.getMonth()] + (d.getFullYear() !== n.getFullYear() ? ' ' + d.getFullYear() : '');
    return date + ', ' + hm;
  }

  // «2023-11-09» → «9 ноября 2023»; что не похоже на дату, возвращается как есть.
  function dateRu(s) {
    var m = /^(\d{4})-(\d{2})-(\d{2})/.exec(String(s || ''));
    if (!m) { return String(s || ''); }
    var mon = parseInt(m[2], 10) - 1;
    if (mon < 0 || mon > 11) { return String(s); }
    return parseInt(m[3], 10) + ' ' + MONTHS_GEN[mon] + ' ' + m[1];
  }

  // '#check?q=…&kind=show' → { name, params }
  function parseHash(hash) {
    var raw = String(hash || '').replace(/^#/, '');
    var i = raw.indexOf('?');
    var name = i < 0 ? raw : raw.slice(0, i);
    var params = {};
    if (i >= 0) {
      raw.slice(i + 1).split('&').forEach(function (pair) {
        if (!pair) { return; }
        var j = pair.indexOf('=');
        var k = j < 0 ? pair : pair.slice(0, j);
        var v = j < 0 ? '' : pair.slice(j + 1);
        try { params[decodeURIComponent(k.replace(/\+/g, ' '))] = decodeURIComponent(v.replace(/\+/g, ' ')); } catch (e) { /* битая запись — пропускаем */ }
      });
    }
    return { name: SCREENS.indexOf(name) >= 0 ? name : 'overview', params: params };
  }

  // Пустые значения в адрес не попадают.
  function buildHash(name, params) {
    var parts = [];
    Object.keys(params || {}).forEach(function (k) {
      var v = params[k];
      if (v === null || v === undefined || v === '') { return; }
      parts.push(encodeURIComponent(k) + '=' + encodeURIComponent(String(v)));
    });
    return '#' + name + (parts.length ? '?' + parts.join('&') : '');
  }

  // Сериал это или фильм по виду записи журнала или внимания.
  function kindOfEntry(kind) {
    return /show|season|episode|children/i.test(String(kind || '')) ? 'show' : 'movie';
  }

  // «Понял как: …» из understood: название и год, номер Кинопоиска или путь.
  function understoodText(u) {
    if (!u) { return ''; }
    var parts = [];
    if (u.title) { parts.push('«' + u.title + '»' + (u.year ? ' (' + u.year + ')' : '')); }
    else if (u.year) { parts.push(String(u.year)); }
    if (u.kpId) { parts.push('номер Кинопоиска ' + u.kpId); }
    if (!parts.length && u.path) { parts.push('путь ' + u.path); }
    return parts.join(', ');
  }

  function accountWord(account) {
    if (!account) { return ''; }
    var a = String(account).toUpperCase();
    if (a === 'UNLIMITED') { return 'безлимитный'; }
    if (a === 'FREE') { return 'бесплатный'; }
    return String(account);
  }

  // Состояние ключа для людей: {dot, state, rail}. Ключ один.
  function keyView(k) {
    if (!k.present) { return { dot: '', state: 'нет ключа', rail: 'Ключ не задан' }; }
    if (k.state === 'работает') { return { dot: 'ok', state: 'работает', rail: 'Ключ работает' }; }
    return { dot: /не принят/.test(k.state || '') ? 'err' : 'miss', state: k.state || '', rail: 'Ключ: ' + (k.state || '') };
  }

  // ratings — поле ответа проверки: {kinopoisk, imdb}, числа или null.
  function ratingChips(ratings) {
    var chips = [];
    if (ratings && typeof ratings.kinopoisk === 'number') { chips.push('Кинопоиск ' + ratings.kinopoisk.toFixed(1)); }
    if (ratings && typeof ratings.imdb === 'number') { chips.push('IMDb ' + ratings.imdb.toFixed(1)); }
    return chips;
  }

  function initials(name) {
    var words = String(name || '').trim().split(/\s+/).filter(Boolean);
    return (words.slice(0, 2).map(function (w) { return w.charAt(0); }).join('') || '·').toUpperCase();
  }

  function safeImage(url) {
    return typeof url === 'string' && /^https:\/\//.test(url) ? url : null;
  }

  var helpers = {
    fmtInt: fmtInt, plural: plural, count: count, fmtMb: fmtMb, fmtMs: fmtMs, fmtDuration: fmtDuration, agoText: agoText,
    whenText: whenText, dateRu: dateRu, parseHash: parseHash, buildHash: buildHash, understoodText: understoodText,
    kindOfEntry: kindOfEntry, keyView: keyView, ratingChips: ratingChips, capital: capital, initials: initials, safeImage: safeImage
  };

  if (typeof document === 'undefined') {
    if (typeof module !== 'undefined' && module.exports) { module.exports = helpers; }
    return;
  }

  // ——— DOM ———

  function $(id) { return document.getElementById(id); }

  // h('div', {class: 'x', onclick: fn}, 'текст', узел, [список]) — только createElement и textContent.
  function h(tag, props) {
    var el = document.createElement(tag);
    if (props) {
      Object.keys(props).forEach(function (k) {
        var v = props[k];
        if (v === false && (k === 'spellcheck' || k === 'draggable')) { el.setAttribute(k, 'false'); return; }
        if (v === null || v === undefined || v === false) { return; }
        if (k === 'class') { el.className = v; }
        else if (k === 'text') { el.textContent = v; }
        else if (k.indexOf('on') === 0 && typeof v === 'function') { el.addEventListener(k.slice(2), v); }
        else if (k.indexOf('-') < 0 && k in el) { el[k] = v; }
        else { el.setAttribute(k, v === true ? '' : String(v)); }
      });
    }
    for (var i = 2; i < arguments.length; i++) { addChild(el, arguments[i]); }
    return el;
  }

  function addChild(el, c) {
    if (c === null || c === undefined || c === false) { return; }
    if (Array.isArray(c)) { c.forEach(function (x) { addChild(el, x); }); return; }
    el.appendChild(typeof c === 'object' && c.nodeType ? c : document.createTextNode(String(c)));
  }

  function fill(el) {
    while (el.firstChild) { el.removeChild(el.firstChild); }
    for (var i = 1; i < arguments.length; i++) { addChild(el, arguments[i]); }
    return el;
  }

  function dot(cls) { return h('span', { class: 'dot' + (cls ? ' ' + cls : '') }); }

  // ——— обращения к программе ———

  function ApiError(message, status) {
    this.message = message;
    this.status = status;
  }

  // Сколько ждём ответа: опрос раз в 10 с — 30 секунд (зависший запрос не должен держать новые), прочее — 90.
  var POLL_TIMEOUT_MS = 30000;
  var REQUEST_TIMEOUT_MS = 90000;

  // Один путь для всех обращений: JSON туда и обратно; 401 — сеанс закончился; прочее не 2xx — понятная ошибка;
  // не ответили за срок — тоже обычная ошибка запроса (opts.poll — запрос опроса).
  function api(path, opts) {
    opts = opts || {};
    var init = { method: opts.method || 'GET', credentials: 'same-origin', headers: {} };
    if (opts.body !== undefined) {
      init.headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(opts.body);
    }
    var timedOut = false;
    var timer = null;
    if (typeof AbortController === 'function') {
      var ctl = new AbortController();
      init.signal = ctl.signal;
      timer = setTimeout(function () { timedOut = true; ctl.abort(); }, opts.poll ? POLL_TIMEOUT_MS : REQUEST_TIMEOUT_MS);
    }
    var lateText = 'Программа не ответила вовремя. Попробуйте ещё раз.';
    return fetch(path, init).then(function (resp) {
      return resp.json().catch(function () { return null; }).then(function (data) {
        clearTimeout(timer);
        if (timedOut) { throw new ApiError(lateText, 0); }
        if (resp.status === 401) {
          location.href = '/login';
          throw new ApiError('Сеанс закончился. Войдите заново.', 401);
        }
        if (!resp.ok) {
          throw new ApiError(data && typeof data.error === 'string' && data.error ? data.error : 'Ошибка ' + resp.status + '. Попробуйте ещё раз.', resp.status);
        }
        if (data === null) { throw new ApiError('Сервер ответил непонятно — обновите страницу.', resp.status); }
        return data;
      });
    }, function () {
      clearTimeout(timer);
      throw new ApiError(timedOut ? lateText : 'Не удалось связаться с программой. Проверьте, что контейнер запущен, и попробуйте ещё раз.', 0);
    });
  }

  function errText(e) { return e && e.message ? e.message : 'Что-то пошло не так. Попробуйте ещё раз.'; }

  // ——— сегменты, вспышки, копирование ———

  function setSeg(box, value) {
    Array.prototype.forEach.call(box.querySelectorAll('button'), function (b) {
      var on = b.dataset.v === String(value);
      b.classList.toggle('on', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
  }

  function onSeg(box, fn) {
    box.addEventListener('click', function (ev) {
      var b = ev.target.closest ? ev.target.closest('button') : null;
      if (b && box.contains(b)) { fn(b.dataset.v); }
    });
  }

  var flashTimers = {};
  function flash(el, text, bad, ms) {
    el.textContent = text || '';
    el.className = 'msg' + (text ? (bad ? ' bad' : ' ok') : '');
    clearTimeout(flashTimers[el.id]);
    if (text && !bad) { flashTimers[el.id] = setTimeout(function () { el.textContent = ''; el.className = 'msg'; }, ms || 2500); }
  }

  // navigator.clipboard есть только на https и localhost; по http — обходной путь через выделение и execCommand.
  function copyText(text, inputEl) {
    function legacy() {
      var el = inputEl;
      var temp = false;
      if (!el) {
        el = h('input', { type: 'text', value: text, readOnly: true, class: 'offscreen', 'aria-hidden': 'true', tabIndex: -1 });
        document.body.appendChild(el);
        temp = true;
      }
      var ok = false;
      try {
        el.focus();
        el.select();
        el.setSelectionRange(0, el.value.length);
        ok = document.execCommand('copy');
      } catch (e) { ok = false; }
      if (temp) { el.remove(); }
      return ok;
    }
    if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
      return navigator.clipboard.writeText(text).then(function () { return true; }, function () { return legacy(); });
    }
    return Promise.resolve(legacy());
  }

  function wireCopy(btn, getText, inputEl) {
    var label = btn.textContent;
    var timer = null;
    btn.addEventListener('click', function () {
      copyText(getText(), inputEl).then(function (ok) {
        btn.textContent = ok ? 'Скопировано' : 'Не удалось — выделите и скопируйте';
        clearTimeout(timer);
        timer = setTimeout(function () { btn.textContent = label; }, ok ? 1500 : 4000);
      });
    });
  }

  // ——— общее состояние ———

  var state = {
    screen: 'overview',
    period: 'today',
    overview: null,
    settings: null,
    check: { q: '', kind: 'movie', result: null },
    journal: { q: '', 'class': '', kind: '', source: '', period: 'all', offset: 0 }
  };
  var seq = { overview: 0, check: 0, journal: 0, settings: 0 };
  // сколько запросов обзора и журнала сейчас в пути: опрос раз в 10 с не копит новые, пока старый не ответил
  var pending = { overview: 0, journal: 0 };
  var ticks = 0;

  // ——— левое меню ———

  function renderRail(ov) {
    // число — из полного счёта, а не из длины обрезанного списка
    var n = typeof ov.attentionTotal === 'number' ? ov.attentionTotal : ov.attention.length;
    var badge = $('attention-count');
    badge.hidden = n === 0;
    badge.textContent = fmtInt(n);
    badge.setAttribute('aria-label', n ? 'требует внимания: ' + n : '');
    ov.keys.forEach(function (k) {
      var v = keyView(k);
      var d = $('rail-dot-' + k.slot);
      if (d) {
        d.className = 'dot' + (v.dot ? ' ' + v.dot : '');
        $('rail-key-' + k.slot).textContent = v.rail;
      }
    });
    $('rail-version').textContent = 'Версия ' + (ov.version || '');
  }

  // ——— обзор ———

  var PERIOD_WORDS = { today: 'сегодня', week: 'за 7 дней', all: 'за весь журнал' };

  function loadOverview() {
    var my = ++seq.overview;
    pending.overview++;
    return api('/api/overview?period=' + encodeURIComponent(state.period), { poll: true }).then(function (ov) {
      pending.overview--;
      if (my !== seq.overview) { return; }
      state.overview = ov;
      fill($('ov-error'));
      renderRail(ov);
      if (state.screen === 'overview') { renderOverview(ov); loadSubstitutes(); }
      if (state.screen === 'settings') { renderCache(ov.cache); }
    }, function (e) {
      pending.overview--;
      if (my !== seq.overview) { return; }
      if (state.screen === 'overview') {
        fill($('ov-error'), h('div', { class: 'banner' }, dot('err'), h('div', null, 'Не удалось обновить обзор: ' + errText(e))));
        if (!state.overview) { fill($('ov-attention'), h('p', { class: 'empty' }, 'Данных пока нет.')); }
      }
    });
  }

  // ——— «Подмены»: что в карточках взято не с карточки Кинопоиска ———

  var subsOpen = false;

  // части карточки, взятые не с Кинопоиска, — короткими словами
  function substituteChips(r) {
    var out = [];
    if (r.card === 'tmdb') { out.push('карточка — TMDB'); }
    if (r.poster === 'tmdb') { out.push('обложка — TMDB'); }
    if (r.background === 'tmdb') { out.push('фон — TMDB'); }
    if (r.background === 'still') { out.push('фон — кадр с Кинопоиска'); }
    if (r.photosTmdb > 0) { out.push('фото актёров — TMDB: ' + fmtInt(r.photosTmdb) + ' из ' + fmtInt(r.photosTotal)); }
    return out;
  }

  function loadSubstitutes() {
    return api('/api/substitutes?limit=200', { poll: true }).then(renderSubstitutes, function () { /* обзор покажет сбой сам */ });
  }

  function renderSubstitutes(res) {
    var t = res.totals || {};
    var toggle = $('ov-subs-toggle');
    if (!t.titles) {
      fill($('ov-subs-totals'), 'Подмен нет: всё с Кинопоиска.');
      toggle.hidden = true;
      $('ov-subs-list').hidden = true;
      return;
    }
    var parts = [];
    if (t.card) { parts.push('карточка из TMDB — ' + fmtInt(t.card)); }
    if (t.poster) { parts.push('обложка из TMDB — ' + fmtInt(t.poster)); }
    if (t.background) { parts.push('фон из TMDB — ' + fmtInt(t.background)); }
    if (t.still) { parts.push('кадр вместо фона — ' + fmtInt(t.still)); }
    if (t.photos) { parts.push('фото актёров из TMDB — ' + fmtInt(t.photos)); }
    fill($('ov-subs-totals'), 'Подмены у ' + count(t.titles, ['названия', 'названий', 'названий']) + ': ' + parts.join(', ') + '.');
    toggle.hidden = false;
    toggle.textContent = subsOpen ? 'Скрыть список' : 'Показать список';
    toggle.setAttribute('aria-expanded', subsOpen ? 'true' : 'false');
    var list = $('ov-subs-list');
    list.hidden = !subsOpen;
    var rows = (res.items || []).map(function (r) {
      return h('div', { class: 'need' },
        dot(r.card === 'tmdb' ? 'miss' : 'kp'),
        h('div', null,
          h('div', { class: 't' }, r.title + (r.year ? ' (' + r.year + ')' : '')),
          h('div', { class: 'chips' }, substituteChips(r).map(function (c) { return h('span', { class: 'pill' }, c); }))),
        h('div'));
    });
    if (res.total > rows.length) { rows.push(h('p', { class: 'dim more' }, 'и ещё ' + fmtInt(res.total - rows.length))); }
    fill(list, rows);
  }

  function renderOverview(ov) {
    var s = ov.stats;
    $('ov-plex').textContent = ov.lastPlexTs ? 'Plex обращался ' + agoText(ov.lastPlexTs) : 'Plex ещё не обращался';
    setSeg($('ov-period'), state.period);

    fill($('ov-warnings'), (ov.warnings || []).map(function (w) {
      return h('div', { class: 'banner' }, dot('miss'), h('div', null, w));
    }));

    var kp = ov.kp || {};
    var kpSub = kp.error ? kp.error : (kp.requestsToday === null || kp.requestsToday === undefined ? 'нет данных' : (kp.limit ? 'за сегодня из ' + fmtInt(kp.limit) : 'за сегодня, без лимита'));
    fill($('ov-strip'),
      h('div', null,
        h('small', null, 'Plex спросил ' + PERIOD_WORDS[ov.period || state.period]),
        h('b', null, count(s.total, ['раз', 'раза', 'раз'])),
        h('small', null, h('span', { class: 'ok' }, fmtInt(s.found) + ' найдено'), ', ' + fmtInt(s.notFound) + ' не найдено, ' + count(s.errors, ['ошибка', 'ошибки', 'ошибок']))),
      h('div', null, h('small', null, 'Запросов к Кинопоиску'), h('b', null, fmtInt(kp.requestsToday)), h('small', null, kpSub)),
      h('div', null, h('small', null, 'Кэш'), h('b', null, fmtMb(ov.cache.bytes)), h('small', null, count(ov.cache.entries, ['запись', 'записи', 'записей']))),
      h('div', null,
        h('small', null, 'Ответ Plex в среднем'),
        h('b', null, s.total ? fmtDuration(s.avgMs) : '—'),
        h('small', null, s.total ? 'самый долгий ' + fmtDuration(s.maxMs) : 'ответов пока нет')));

    renderAttention(ov);
    renderRecent(ov.recent || []);
  }

  function goCheck(q, kind) { location.hash = buildHash('check', { q: q, kind: kind }); }

  var pendingFocus = null;

  // Перерисовка строк не должна терять фокус: запоминаем строку и кнопку в ней, потом возвращаем.
  function captureFocus(box) {
    var a = document.activeElement;
    var need = a && a.closest ? a.closest('.need') : null;
    if (!need || !box.contains(need)) { return null; }
    return { key: need.getAttribute('data-key'), idx: Array.prototype.indexOf.call(need.querySelectorAll('button'), a) };
  }

  function restoreFocus(box, f) {
    var target = null;
    if (f && f.key) {
      Array.prototype.forEach.call(box.querySelectorAll('.need'), function (n) {
        if (n.getAttribute('data-key') === f.key) {
          var b = n.querySelectorAll('button');
          target = b[f.idx] || b[0] || null;
        }
      });
    }
    if (!target && f) { target = $('ov-att-head'); }
    if (target) { target.focus(); }
  }

  // Номер из папки мёртв («kp-N: карточки на Кинопоиске нет»): проверка по этому номеру вернёт то же «нет такого ID»,
  // поэтому такая строка ищет вручную — по названию (с годом, как он в подсказке), как строки без номера.
  function deadId(a) { return !!a.title && /kp-\d+: карточки на Кинопоиске нет/.test(a.reason || ''); }

  function renderAttention(ov) {
    var box = $('ov-attention');
    var focusAt = pendingFocus || captureFocus(box);
    pendingFocus = null;
    var rows = ov.attention.map(function (a) {
      var kind = kindOfEntry(a.kind);
      var row = h('div', { class: 'need', 'data-key': a.key });
      var msg = h('div', { class: 'msg bad', role: 'status' });
      var main = a.kpId && !deadId(a)
        ? h('button', { class: 'btn', type: 'button', onclick: function () { goCheck('kp-' + a.kpId, kind); } }, 'Проверить сейчас')
        : h('button', { class: 'btn', type: 'button', onclick: function () { goCheck(a.title, kind); } }, 'Найти вручную');
      // строка об именах файлов: сериал найден, искать нечего — проверить можно образец имени, если он записан
      if (a.class === 'naming') {
        main = a.file ? h('button', { class: 'btn', type: 'button', onclick: function () { goCheck(a.file, 'show'); } }, 'Проверить') : null;
      }
      var hide = h('button', {
        class: 'btn quiet', type: 'button', onclick: function () {
          hide.disabled = true;
          api('/api/attention/hide', { method: 'POST', body: { key: a.key } }).then(function () {
            var sib = row.nextElementSibling || row.previousElementSibling;
            pendingFocus = { key: sib ? sib.getAttribute('data-key') : null, idx: 0 };
            row.remove();
            loadOverview();
          }, function (e) { hide.disabled = false; msg.textContent = errText(e); });
        }
      }, 'Скрыть');
      fill(row,
        dot(a.class === 'error' ? 'err' : 'miss'),
        h('div', null,
          h('div', { class: 't' }, a.title),
          h('div', { class: 'dim' }, capital(a.reason) + ' · ' + whenText(a.ts)),
          msg),
        h('div', { class: 'acts' }, main, hide));
      return row;
    });
    if (!rows.length) {
      rows = [ov.lastPlexTs
        ? h('p', { class: 'empty' }, 'Всё нашлось — здесь появится то, что Plex не смог сопоставить или прочитать')
        : h('p', { class: 'empty' }, 'Plex ещё ничего не спрашивал. Подключите провайдер: ', h('a', { href: '#settings' }, 'Настройки → Подключение к Plex'))];
    } else if (ov.attentionTotal > rows.length) {
      rows.push(h('p', { class: 'dim more' }, 'и ещё ' + fmtInt(ov.attentionTotal - rows.length)));
    }
    fill(box, rows);
    if (focusAt) { restoreFocus(box, focusAt); }
    var un = $('ov-unhide');
    if (ov.attentionHidden > 0) {
      fill(un, h('button', {
        class: 'link', type: 'button', onclick: function () {
          api('/api/attention/unhide-all', { method: 'POST', body: {} }).then(loadOverview, function (e) {
            fill($('ov-error'), h('div', { class: 'banner' }, dot('err'), h('div', null, errText(e))));
          });
        }
      }, 'Показать скрытые (' + fmtInt(ov.attentionHidden) + ')'), ' · ');
    } else {
      fill(un);
    }
  }

  function posterImage(url, alt, cls, eager) {
    var box = h('div', { class: cls });
    var src = safeImage(url);
    if (!src) { box.textContent = 'нет постера'; return box; }
    var img = h('img', { referrerPolicy: 'no-referrer', loading: eager ? 'eager' : 'lazy', alt: alt || '', src: src });
    img.addEventListener('error', function () { img.remove(); box.textContent = 'нет постера'; });
    box.appendChild(img);
    return box;
  }

  function renderRecent(recent) {
    var items = recent.slice(0, 8);
    $('ov-recent-empty').hidden = items.length > 0;
    fill($('ov-recent'), items.map(function (r) {
      return h('button', { class: 'poster', type: 'button', onclick: function () { goCheck('kp-' + r.kpId, r.kind === 'show' ? 'show' : 'movie'); } },
        posterImage(r.poster, '', 'img'),
        h('div', { class: 'n' }, r.title),
        h('div', { class: 'how' }, r.via ? r.via : ''));
    }));
  }

  // ——— проверка ———

  function enterCheck(params) {
    if (params.kind === 'movie' || params.kind === 'show') { state.check.kind = params.kind; }
    setSeg($('check-kind'), state.check.kind);
    if (params.q) {
      $('check-q').value = params.q;
      var season = params.season ? parseInt(params.season, 10) : null;
      runCheck(params.q, state.check.kind, season > 0 || season === 0 ? season : null);
    }
  }

  function runCheck(q, kind, season) {
    if (state.screen !== 'check') { return; }
    q = String(q || '').trim();
    var out = $('check-result');
    if (!q) {
      fill(out, h('p', { class: 'msg bad' }, 'Впишите название, kp-ID или путь к файлу.'));
      return;
    }
    var my = ++seq.check;
    state.check.q = q;
    state.check.kind = kind;
    var go = $('check-go');
    go.disabled = true;
    go.textContent = 'Проверяю…';
    fill(out, h('p', { class: 'dim' }, 'Проверяю…'));
    history.replaceState(null, '', buildHash('check', { q: q, kind: kind, season: season }));
    var body = { query: q, kind: kind };
    if (season !== null && season !== undefined) { body.season = season; }
    api('/api/check', { method: 'POST', body: body }).then(function (r) {
      if (my !== seq.check) { return; }
      state.check.result = r;
      try {
        renderCheck(r, q, kind);
      } catch (err) {
        fill(out, h('div', { class: 'panel none' }, h('p', { class: 'msg bad', role: 'alert' }, 'Не удалось показать ответ. Обновите страницу и попробуйте ещё раз.')));
      }
    }, function (e) {
      if (my !== seq.check) { return; }
      fill(out, h('div', { class: 'panel none' }, h('p', { class: 'msg bad', role: 'alert' }, errText(e))));
    }).then(function () {
      if (my !== seq.check) { return; }
      go.disabled = false;
      go.textContent = 'Проверить';
    });
  }

  function understoodBlock(r, withVia) {
    return h('div', { class: 'understood' },
      h('div', null, h('span', { class: 'dim' }, 'Понял как: '), h('span', { class: 'what' }, understoodText(r.understood) || '—')),
      withVia && r.via ? h('span', { class: 'pill' }, dot('kp'), capital(r.viaText)) : null);
  }

  function copyBtn(text, label) {
    var b = h('button', { class: 'btn', type: 'button' }, label);
    wireCopy(b, function () { return text; });
    return b;
  }

  function renderCheck(r, q, kind) {
    var out = $('check-result');
    var notes = (r.notes || []).length
      ? h('ul', { class: 'notes' }, r.notes.map(function (n) { return h('li', null, n); }))
      : null;
    if (!r.metadata) {
      var cands = (r.candidates || []).map(function (c) {
        return h('div', { class: 'need' },
          dot('kp'),
          h('div', null,
            h('div', { class: 't' }, c.title + (c.year ? ' (' + c.year + ')' : '')),
            h('div', { class: 'dim' }, (c.kind === 'show' ? 'Сериал' : 'Фильм') + ', kp-' + c.kpId)),
          h('div', { class: 'acts' },
            copyBtn('kp-' + c.kpId, 'Скопировать kp-ID'),
            h('button', {
              class: 'btn', type: 'button', onclick: function () {
                var k = c.kind === 'show' ? 'show' : 'movie';
                $('check-q').value = 'kp-' + c.kpId;
                state.check.kind = k;
                setSeg($('check-kind'), k);
                runCheck('kp-' + c.kpId, k, null);
              }
            }, 'Проверить этот')));
      });
      // запасной путь: на Кинопоиске нет, карточка будет из TMDB
      var tmdb = r.tmdb ? h('p', null, h('span', { class: 'pill' }, 'из TMDB'), ' ', h('span', { class: 'dim' }, 'ключ в Plex: ' + r.tmdb.key)) : null;
      fill(out, understoodBlock(r, false),
        h('div', { class: 'panel none' }, h('p', null, r.viaText || 'Ничего не нашёл.'), tmdb, notes),
        cands.length ? h('div', { class: 'panel block' }, h('div', { class: 'block-head' }, h('h2', null, 'Подходящие записи')), cands) : null);
      return;
    }

    var m = r.metadata;
    var isShow = m.type === 'show';
    var meta = [];
    if (m.year) { meta.push(String(m.year)); }
    if (m.originallyAvailableAt) { meta.push((isShow ? 'первая серия ' : 'премьера ') + dateRu(m.originallyAvailableAt)); }
    if (m.contentRating) { meta.push(String(m.contentRating).replace(/^ru\//, '')); }
    var countries = (m.Country || []).map(function (c) { return c.tag; }).filter(Boolean);
    if (countries.length) { meta.push(countries.join(', ')); }

    var chips = (m.Genre || []).map(function (g) { return h('span', { class: 'pill' }, g.tag); })
      .concat(ratingChips(r.ratings).map(function (t) { return h('span', { class: 'pill' }, t); }));

    var roles = m.Role || [];
    var cast = roles.slice(0, 12).map(function (p) {
      var photo = safeImage(p.thumb);
      var face;
      if (photo) {
        face = h('img', { referrerPolicy: 'no-referrer', loading: 'lazy', alt: '', src: photo });
        face.addEventListener('error', function () { face.replaceWith(h('i', null, initials(p.tag))); });
      } else {
        face = h('i', null, initials(p.tag));
      }
      return h('div', null, face, h('span', { class: 'nm' }, p.tag));
    });
    var castBox = cast.length ? h('div', { class: 'cast' }) : null;

    var show = isShow ? showPart(r, q, kind) : null;
    var refresh = h('button', { class: 'btn quiet', type: 'button' }, 'Обновить из Кинопоиска');
    var token = seq.check;
    refresh.addEventListener('click', function () {
      refresh.disabled = true;
      refresh.textContent = 'Обновляю…';
      api('/api/cache/forget', { method: 'POST', body: { kpId: r.kpId } }).then(function () {
        if (token !== seq.check || state.screen !== 'check') { return; }
        runCheck(q, kind, isShow ? r.season : null);
      }, function (e) {
        refresh.disabled = false;
        refresh.textContent = 'Обновить из Кинопоиска';
        fill($('check-note'), h('span', { class: 'msg bad' }, errText(e)));
      });
    });

    fill(out,
      understoodBlock(r, true),
      h('div', { class: 'panel card' },
        posterImage(m.thumb, '', 'img', true),
        h('div', null,
          h('h2', null, m.title),
          m.originalTitle ? h('p', { class: 'dim' }, m.originalTitle) : null,
          meta.length ? h('p', { class: 'dim' }, meta.join(', ')) : null,
          chips.length ? h('div', { class: 'chips' }, chips) : null,
          r.plot ? h('p', { class: 'summary' }, r.plot) : null,
          castBox,
          show,
          notes,
          h('div', { class: 'card-actions' }, refresh, h('span', { id: 'check-note', role: 'status' })))));
    if (castBox) {
      fitCast(castBox, cast, roles.length);
      castFit = function () { fitCast(castBox, cast, roles.length); };
    } else {
      castFit = null;
    }
  }

  // Актёры в один ряд: сколько влезло, последним — «+N ещё»; слова не рвутся.
  var castFit = null;
  function fitCast(box, items, total) {
    var width = box.clientWidth || 0;
    var cap = Math.max(1, Math.floor((width + 14) / (74 + 14)));
    var shown = items.length <= cap && total <= cap ? items.length : Math.max(0, cap - 1);
    var parts = items.slice(0, shown);
    // «+N» — сколько актёров осталось за кадром: всего минус те, что действительно показаны
    if (total > parts.length) { parts.push(h('div', null, h('i', null, '+' + fmtInt(total - parts.length)), 'ещё')); }
    fill(box, parts);
  }

  function showPart(r, q, kind) {
    var seasons = (r.seasons || []).filter(function (s) { return s.onKinopoisk; });
    var chips = seasons.length
      ? h('div', { class: 'chips' }, seasons.map(function (s) {
        return h('button', {
          class: 'pill' + (s.index === r.season ? ' on' : ''), type: 'button', 'aria-pressed': s.index === r.season ? 'true' : 'false',
          onclick: function () { runCheck(q, kind, s.index); }
        }, s.title || 'Сезон ' + s.index);
      }))
      : null;
    var eps = (r.episodes || []).filter(function (e) { return !e.synthetic; });
    var table = h('table', { class: 'eps' },
      h('thead', null, h('tr', null, h('th', null, 'Сезон ' + r.season), h('th', null, 'Название'), h('th', null, 'Дата'))),
      h('tbody', null, eps.map(function (e) {
        var named = e.title && e.title !== 'Серия ' + e.index;
        return h('tr', null,
          h('td', null, 'Серия ' + e.index),
          h('td', named ? null : { class: 'dim' }, named ? e.title : 'на Кинопоиске названия нет'),
          h('td', { class: 'nowrap' }, e.date ? dateRu(e.date) : '—'));
      })));
    var line = eps.length
      ? 'Кинопоиск знает ' + count(r.kpEpisodes || eps.length, ['серию', 'серии', 'серий']) + ', Plex получит список до ' + fmtInt(r.offered) + '-й'
      : 'Кинопоиск не знает серий этого сезона — Plex получит «Серия 1» … «Серия ' + fmtInt(r.offered) + '»';
    return h('div', null, chips,
      h('div', { class: 'panel eps-panel' },
        eps.length ? h('div', { class: 'scroll' }, table) : null,
        h('div', eps.length ? { class: 'foot' } : { class: 'foot nofoot' }, h('span', null, line))));
  }

  // ——— журнал ———

  function journalQuery(withPaging) {
    var j = state.journal;
    var p = [];
    [['q', j.q], ['class', j['class']], ['kind', j.kind], ['source', j.source], ['period', j.period]].forEach(function (kv) {
      if (kv[1]) { p.push(kv[0] + '=' + encodeURIComponent(kv[1])); }
    });
    if (withPaging) { p.push('offset=' + j.offset, 'limit=' + PAGE_SIZE); }
    return p.join('&');
  }

  function journalHash() {
    var j = state.journal;
    return buildHash('journal', {
      q: j.q, 'class': j['class'], kind: j.kind, source: j.source, period: j.period === 'all' ? '' : j.period, offset: j.offset || ''
    });
  }

  function enterJournal(params) {
    var j = state.journal;
    j.q = (params.q || '').slice(0, 200);
    j['class'] = ['found', 'notFound', 'error', 'info'].indexOf(params['class']) >= 0 ? params['class'] : '';
    j.kind = Object.prototype.hasOwnProperty.call(KIND_LABELS, params.kind) ? params.kind : '';
    j.source = params.source === 'net' || params.source === 'cache' ? params.source : '';
    j.period = params.period === 'today' || params.period === 'week' ? params.period : 'all';
    var off = parseInt(params.offset, 10);
    j.offset = off > 0 ? off : 0;
    syncJournalControls();
    loadJournal();
  }

  function syncJournalControls() {
    var j = state.journal;
    $('j-q').value = j.q;
    setSeg($('j-class'), j['class']);
    $('j-kind').value = j.kind;
    $('j-source').value = j.source;
    $('j-period').value = j.period;
    $('j-export').href = '/api/journal/export' + (journalQuery(false) ? '?' + journalQuery(false) : '');
  }

  // Любое изменение отбора: адрес обновляется без перехода, список читается заново.
  function changeJournal(patch, keepOffset) {
    Object.keys(patch).forEach(function (k) { state.journal[k] = patch[k]; });
    if (!keepOffset) { state.journal.offset = 0; }
    history.replaceState(null, '', journalHash());
    syncJournalControls();
    loadJournal();
  }

  function loadJournal(quiet) {
    var my = ++seq.journal;
    if (!quiet && !$('j-body').firstChild) { $('j-count').textContent = 'Загружаю…'; }
    pending.journal++;
    api('/api/journal/search?' + journalQuery(true), { poll: true }).then(function (r) {
      pending.journal--;
      if (my !== seq.journal) { return; }
      renderJournal(r);
    }, function (e) {
      pending.journal--;
      if (my !== seq.journal) { return; }
      $('j-count').textContent = '';
      showJournalEmpty(h('span', { class: 'msg bad' }, errText(e)));
    });
  }

  function showJournalEmpty(content) {
    fill($('j-body'));
    $('j-body').parentElement.hidden = true;
    var e = $('j-empty');
    e.hidden = false;
    fill(e, content);
  }

  function renderJournal(r) {
    var j = state.journal;
    var items = r.items || [];
    var table = $('j-body').parentElement;
    if (!items.length) {
      var unfiltered = !j.q && !j['class'] && !j.kind && !j.source && j.period === 'all';
      showJournalEmpty(unfiltered
        ? ['Plex ещё ничего не спрашивал. Подключите провайдер: ', h('a', { href: '#settings' }, 'Настройки → Подключение к Plex')]
        : 'Ничего не найдено — измените поиск или фильтры');
      $('j-count').textContent = r.total ? 'Записей: ' + fmtInt(r.total) + ', на этой странице нет' : '0 записей';
    } else {
      table.hidden = false;
      $('j-empty').hidden = true;
      fill($('j-body'), items.map(journalRow));
      var shown = j.offset > 0 ? 'Записи ' + fmtInt(j.offset + 1) + '–' + fmtInt(j.offset + items.length) : count(items.length, ['запись', 'записи', 'записей']);
      $('j-count').textContent = shown + ' из ' + fmtInt(r.total) + (j.period === 'today' ? ' за сегодня' : j.period === 'week' ? ' за 7 дней' : '');
    }
    $('j-prev').disabled = j.offset <= 0;
    $('j-next').disabled = j.offset + items.length >= r.total;
  }

  function journalRow(it) {
    var cls = it['class'] === 'found' ? 'ok' : it['class'] === 'notFound' ? 'miss' : it['class'] === 'error' ? 'err' : '';
    var what = KIND_LABELS[it.kind] || capital(it.what);
    var href = it.kpId ? buildHash('check', { q: 'kp-' + it.kpId, kind: kindOfEntry(it.kind) }) : null;
    var tr = h('tr', { class: href ? 'go' : null },
      h('td', null, dot(cls)),
      h('td', null, whenText(it.ts)),
      h('td', null, href ? h('a', { class: 'rowlink', href: href }, what) : what, it.hint ? h('span', { class: 'sub' }, it.hint) : null),
      h('td', null, capital(it.outcome), it.via && String(it.outcome || '').indexOf(it.via) < 0 ? h('span', { class: 'sub' }, it.via) : null),
      h('td', null, it.fromCache ? 'кэш' : 'сеть'),
      h('td', { class: 'num' }, fmtMs(it.ms)));
    if (href) {
      tr.addEventListener('click', function (ev) {
        if (ev.target.closest && ev.target.closest('a')) { return; }
        location.hash = href;
      });
    }
    return tr;
  }

  // ——— настройки ———

  function enterSettings() {
    var my = ++seq.settings;
    fill($('st-error'));
    api('/api/settings').then(function (s) {
      if (my !== seq.settings) { return; }
      state.settings = s;
      renderKeys(s.keys);
      applyCards(s.cards);
      renderAddresses(s.addresses);
      renderLogin(s.auth);
      maybeReveal();
    }, function (e) {
      if (my !== seq.settings) { return; }
      fill($('st-error'), h('div', { class: 'banner' }, dot('err'), h('div', null, 'Не удалось прочитать настройки: ' + errText(e))));
    });
    if (state.overview) { renderCache(state.overview.cache); }
    loadOverview();
  }

  var keyNotes = {};

  function renderKeys(keys, focusSlot) {
    fill($('st-keys'), keys.map(keyRow));
    keys.forEach(function (k) { keyNotes[k.slot] = null; });
    if (focusSlot) { focusMain(focusSlot); }
  }

  // Фокус на главную кнопку строки ключа («Заменить» или «Добавить»): прежняя кнопка заменена перерисовкой.
  function focusMain(slot) {
    var b = document.querySelector('#st-keys [data-slot="' + slot + '"] .acts button');
    if (b) { b.focus(); }
  }

  function sourceWord(k) { return k.fromPage ? 'задан здесь' : 'задан в настройках контейнера'; }

  function keyRow(k) {
    var row = h('div', { class: 'keyrow', 'data-slot': k.slot });
    var mode = 'view';
    var v = keyView(k);
    var note = keyNotes[k.slot];

    function draw() {
      if (mode === 'edit') { return drawEdit(); }
      var acct = [accountWord(k.account), v.state].filter(Boolean).join(', ');
      var used = k.used === null || k.used === undefined ? '' : count(k.used, ['запрос', 'запроса', 'запросов']) + ' сегодня' + (k.limit ? ' из ' + fmtInt(k.limit) : '') + '. ';
      var tail = k.present ? used + (k.tail ? 'Ключ скрыт, оканчивается на …' + k.tail : 'Ключ скрыт') + ' · ' + sourceWord(k) : 'Ключ не задан';
      var removable = k.present && k.fromPage;
      var acts = [];
      if (mode === 'confirm') {
        acts = [];
      } else {
        acts.push(h('button', { class: 'btn', type: 'button', onclick: function () { mode = 'edit'; note = null; draw(); } }, k.present ? 'Заменить' : 'Добавить'));
        if (removable) { acts.push(h('button', { class: 'btn quiet', type: 'button', onclick: function () { mode = 'confirm'; note = null; draw(); var no = row.querySelector('.ask .quiet'); if (no) { no.focus(); } } }, 'Убрать')); }
      }
      var ask = null;
      var out = null;
      if (mode === 'confirm') {
        var yes = h('button', { class: 'btn', type: 'button' }, 'Да, убрать');
        // ошибка — под рядом с кнопками, а не внутри него
        out = h('div', { class: 'msg bad', role: 'status' });
        yes.addEventListener('click', function () {
          yes.disabled = true;
          api('/api/settings/key/' + k.slot, { method: 'DELETE' }).then(function (r) {
            keyNotes[k.slot] = r.message || 'Ключ убран.';
            renderKeys(r.keys, k.slot);
            loadOverview();
          }, function (e) { yes.disabled = false; out.textContent = errText(e); });
        });
        ask = h('div', { class: 'ask' },
          h('span', null, 'Убрать ключ, заданный здесь? Останется ключ из настроек контейнера, если он есть.'),
          yes, h('button', { class: 'btn quiet', type: 'button', onclick: function () { mode = 'view'; draw(); focusMain(k.slot); } }, 'Отмена'));
      }
      fill(row,
        dot(v.dot),
        h('div', null,
          h('div', null, h('b', null, 'Ключ'), ' ', h('span', { class: 'dim' }, '— ' + acct)),
          h('div', { class: 'faint small' }, tail),
          note ? h('div', { class: 'msg ok small', role: 'status' }, note) : null,
          ask,
          out),
        h('div', { class: 'acts' }, acts));
    }

    function drawEdit() {
      var input = h('input', { class: 'input', type: 'password', autocomplete: 'off', spellcheck: false, maxLength: 200, required: true, 'aria-label': 'Ключ Кинопоиска', placeholder: 'Ключ API Кинопоиска' });
      var msg = h('div', { class: 'msg', role: 'status' });
      var save = h('button', { class: 'btn primary', type: 'submit' }, 'Сохранить');
      var form = h('form', null, input, save,
        h('button', { class: 'btn', type: 'button', onclick: function () { mode = 'view'; draw(); focusMain(k.slot); } }, 'Отмена'));
      form.addEventListener('submit', function (ev) {
        ev.preventDefault();
        var key = input.value.trim();
        if (!key) { msg.className = 'msg bad'; msg.textContent = 'Впишите ключ.'; return; }
        save.disabled = true;
        input.disabled = true;
        msg.className = 'msg dim';
        msg.textContent = 'Проверяю ключ…';
        api('/api/settings/key', { method: 'POST', body: { slot: k.slot, key: key } }).then(function (r) {
          input.value = '';
          keyNotes[k.slot] = r.message || 'Ключ сохранён.';
          renderKeys(r.keys, k.slot);
          loadOverview();
        }, function (e) {
          input.disabled = false;
          save.disabled = false;
          msg.className = 'msg bad';
          msg.textContent = errText(e);
          input.focus();
        });
      });
      fill(row,
        dot(v.dot),
        h('div', null,
          h('div', null, h('b', null, 'Ключ'), ' ', h('span', { class: 'dim' }, k.present ? '— заменить ключ' : '— добавить ключ')),
          form, msg,
          h('div', { class: 'faint small' }, 'Ключ нигде не показывается: после сохранения видны только последние четыре знака.')),
        h('div'));
      input.focus();
    }

    draw();
    return row;
  }

  var CARD_FIELDS = ['summaryRatings', 'foreignOriginal', 'personPhotos', 'faceCrop', 'exactDates', 'tmdbPhotos', 'tmdbArt', 'kpStills', 'tmdbCards'];
  var currentCards = null;
  var TMDB_HINT = 'Крупнее и лучше кадрированы. Если в TMDB фото нет — берётся с Кинопоиска.';
  var TMDB_NO_KEY = 'Нужен бесплатный ключ TMDB: переменная KP_TMDB_KEY в настройках контейнера.';
  var TMDB_ART_HINT = 'Когда на Кинопоиске нет фона или обложки, они берутся из TMDB.';
  var TMDB_CARDS_HINT = 'Если на Кинопоиске фильма или сериала ещё нет, карточка собирается из TMDB. Когда запись появится на Кинопоиске, исправьте совпадение вручную.';
  // настройки без переменной контейнера: без значения со страницы действует «включено»
  var NO_ENV = ['tmdbPhotos', 'faceCrop', 'tmdbArt', 'kpStills', 'tmdbCards'];

  function applyCards(cards) {
    currentCards = cards;
    $('c-summaryRatings').checked = !!cards.summaryRatings;
    $('c-exactDates').checked = !!cards.exactDates;
    // без ключа TMDB переключатель не действует: он выключен и недоступен, подсказка говорит, чего не хватает
    $('c-tmdbPhotos').disabled = !cards.tmdbAvailable;
    $('c-tmdbPhotos').checked = !!cards.tmdbAvailable && !!cards.tmdbPhotos;
    fill($('hint-tmdbPhotos'), cards.tmdbAvailable ? TMDB_HINT : TMDB_NO_KEY);
    $('c-tmdbArt').disabled = !cards.tmdbAvailable;
    $('c-tmdbArt').checked = !!cards.tmdbAvailable && !!cards.tmdbArt;
    fill($('hint-tmdbArt'), cards.tmdbAvailable ? TMDB_ART_HINT : TMDB_NO_KEY);
    $('c-kpStills').checked = !!cards.kpStills;
    $('c-tmdbCards').disabled = !cards.tmdbAvailable;
    $('c-tmdbCards').checked = !!cards.tmdbAvailable && !!cards.tmdbCards;
    fill($('hint-tmdbCards'), cards.tmdbAvailable ? TMDB_CARDS_HINT : TMDB_NO_KEY);
    // обрезка по лицу — только в режиме «лицо крупнее» со встроенным шаблоном сервиса картинок
    $('c-faceCrop').disabled = !cards.faceCropAvailable;
    $('c-faceCrop').checked = !!cards.faceCropAvailable && !!cards.faceCrop;
    setSeg($('c-foreignOriginal'), cards.foreignOriginal ? 'true' : 'false');
    // «с провайдера» нельзя выбрать, пока нет общедоступного адреса: отказ с сервера со страницы не вызвать
    var own = $('c-personPhotos').querySelector('option[value="own"]');
    own.disabled = !cards.ownPhotosAvailable;
    own.textContent = cards.ownPhotosAvailable ? 'С адреса провайдера' : 'С провайдера — нужен общий адрес';
    // сохранено «с провайдера», а адреса нет: действуют уменьшенные через сервис картинок — их и показываем выбранными,
    // неактивный вариант не выбран, заметка под рядом остаётся
    var ownOff = cards.personPhotos === 'own' && !cards.ownPhotosAvailable;
    $('c-personPhotos').value = ownOff ? 'proxy' : cards.personPhotos;
    $('note-personPhotos').hidden = !ownOff;
    CARD_FIELDS.forEach(function (f) {
      var box = $('src-' + f);
      var noEnv = NO_ENV.indexOf(f) >= 0;
      if (cards.fromPage && cards.fromPage[f]) {
        fill(box, 'Задано здесь · ', h('button', { class: 'link', type: 'button', onclick: function () { saveCard(f, null); } }, noEnv ? 'Вернуть по умолчанию' : 'Вернуть как в контейнере'));
      } else {
        fill(box, noEnv ? 'по умолчанию' : 'из настроек контейнера');
      }
    });
  }

  function saveCard(field, value) {
    var body = {};
    body[field] = value;
    api('/api/settings/cards', { method: 'POST', body: body }).then(function (r) {
      applyCards(r.cards);
      flash($('flash-' + field), 'Сохранено');
    }, function (e) {
      applyCards(currentCards);
      flash($('flash-' + field), errText(e), true);
    });
  }

  function renderAddresses(addresses) {
    Array.prototype.forEach.call(document.querySelectorAll('input[data-path]'), function (inp) {
      var path = inp.getAttribute('data-path');
      var fromApi = addresses && (path === '/movie' ? addresses.movie : addresses.tv);
      inp.value = fromApi || (location.origin + path);
    });
  }

  // Блок «Вход»: форма смены логина и пароля; при логине из переменных контейнера формы нет, есть объяснение.
  function renderLogin(auth) {
    var form = $('pw-form');
    if (auth.preset) {
      form.hidden = true;
      fill($('st-login'), 'Логин и пароль заданы в настройках контейнера (KP_UI_USER, KP_UI_PASSWORD); менять их можно только там.');
      return;
    }
    form.hidden = false;
    fill($('st-login'), 'Сейчас вход — логин ', h('b', null, auth.user || ''), '.');
    // чужие правки в поле не затираем: подставляем логин, только пока человек его не трогал
    if (!form.dataset.touched) { $('pw-user').value = auth.user || ''; }
  }

  // ——— вход по умолчанию: полоса сверху ———

  var authState = null;
  var firstAuthState = true;
  // Куда привести человека к блоку «Вход», когда настройки и состояние входа загружены: 'scroll' или 'focus' (на логин).
  var reveal = null;

  function showDefaultBanner(on) { $('default-banner').hidden = !on; }

  // Режим входа берётся только из /api/auth/state: полоса есть, пока вход — admin / admin.
  function loadAuthState() {
    return api('/api/auth/state').then(function (s) {
      authState = s;
      showDefaultBanner(!!s.default);
      if (state.settings && state.settings.auth) { state.settings.auth.user = s.user; renderLogin(state.settings.auth); }
      // вход по умолчанию ведёт сразу к блоку «Вход»: на экране настроек при первой загрузке страницы
      if (firstAuthState && s.default && state.screen === 'settings' && !reveal) { reveal = 'scroll'; }
      firstAuthState = false;
      maybeReveal();
      return s;
    }, function () { /* полоса остаётся как была; ошибку покажет следующий запрос */ });
  }

  function revealLogin(focus) {
    var block = $('st-login-block');
    if (block && block.scrollIntoView) { block.scrollIntoView({ block: 'start' }); }
    if (focus && !$('pw-form').hidden) { $('pw-user').focus(); }
  }

  function maybeReveal() {
    if (!reveal || state.screen !== 'settings' || !state.settings || !authState) { return; }
    var focus = reveal === 'focus';
    reveal = null;
    revealLogin(focus);
  }

  function goLoginForm() {
    if (state.screen === 'settings') { revealLogin(true); return; }
    reveal = 'focus';
    location.hash = '#settings';
  }

  function renderCache(cache) {
    fill($('st-cache'), 'Кэш ', h('span', { class: 'dim' }, '— ' + fmtMb(cache.bytes) + ', ' + count(cache.entries, ['запись', 'записи', 'записей'])));
  }

  function wireSettings() {
    $('c-summaryRatings').addEventListener('change', function (ev) { saveCard('summaryRatings', ev.target.checked); });
    $('c-exactDates').addEventListener('change', function (ev) { saveCard('exactDates', ev.target.checked); });
    $('c-tmdbPhotos').addEventListener('change', function (ev) { saveCard('tmdbPhotos', ev.target.checked); });
    $('c-faceCrop').addEventListener('change', function (ev) { saveCard('faceCrop', ev.target.checked); });
    $('c-tmdbArt').addEventListener('change', function (ev) { saveCard('tmdbArt', ev.target.checked); });
    $('c-kpStills').addEventListener('change', function (ev) { saveCard('kpStills', ev.target.checked); });
    $('c-tmdbCards').addEventListener('change', function (ev) { saveCard('tmdbCards', ev.target.checked); });
    onSeg($('c-foreignOriginal'), function (v) {
      setSeg($('c-foreignOriginal'), v);
      saveCard('foreignOriginal', v === 'true');
    });
    $('c-personPhotos').addEventListener('change', function (ev) { saveCard('personPhotos', ev.target.value); });
    // сохранено «с провайдера», а адреса нет: кнопка в заметке закрепляет то, что и так действует
    $('photos-proxy').addEventListener('click', function () { saveCard('personPhotos', 'proxy'); });

    Array.prototype.forEach.call(document.querySelectorAll('[data-copy]'), function (btn) {
      var inp = $(btn.getAttribute('data-copy'));
      wireCopy(btn, function () { return inp.value; }, inp);
    });

    $('default-set').addEventListener('click', goLoginForm);
    $('ov-subs-toggle').addEventListener('click', function () {
      subsOpen = !subsOpen;
      loadSubstitutes();
    });
    var form = $('pw-form');
    $('pw-user').addEventListener('input', function () { form.dataset.touched = '1'; });
    form.addEventListener('submit', function (ev) {
      ev.preventDefault();
      var msg = $('pw-msg');
      var user = $('pw-user').value.trim();
      var oldP = $('pw-old').value;
      var newP = $('pw-new').value;
      msg.className = 'msg bad';
      if (!user) { msg.textContent = 'Впишите логин.'; return; }
      if (newP.length < 8) { msg.textContent = 'Новый пароль короче 8 знаков. Придумайте подлиннее.'; return; }
      var save = $('pw-save');
      save.disabled = true;
      msg.className = 'msg';
      msg.textContent = 'Сохраняю…';
      api('/api/auth/password', { method: 'POST', body: { old: oldP, 'new': newP, user: user } }).then(function () {
        $('pw-old').value = '';
        $('pw-new').value = '';
        delete form.dataset.touched;
        flash(msg, 'Сохранено', false, 5000);
        save.disabled = false;
        // сервер закрыл все прежние сессии и выдал новую; полосу и «Сейчас вход…» обновляет свежее состояние
        loadAuthState();
      }, function (e) {
        save.disabled = false;
        msg.className = 'msg bad';
        msg.textContent = errText(e);
      });
    });

    var ask = $('cache-ask');
    var clear = $('cache-clear');
    clear.addEventListener('click', function () { ask.hidden = false; clear.hidden = true; fill($('cache-msg')); });
    $('cache-no').addEventListener('click', function () { ask.hidden = true; clear.hidden = false; });
    $('cache-yes').addEventListener('click', function () {
      $('cache-yes').disabled = true;
      api('/api/cache/clear', { method: 'POST', body: {} }).then(function (r) {
        renderCache(r);
        if (state.overview) { state.overview.cache = r; }
        flash($('cache-msg'), 'Кэш очищен');
      }, function (e) { flash($('cache-msg'), errText(e), true); }).then(function () {
        $('cache-yes').disabled = false;
        ask.hidden = true;
        clear.hidden = false;
      });
    });
  }

  // ——— переходы и запуск ———

  function route() {
    var r = parseHash(location.hash);
    state.screen = r.name;
    document.body.dataset.screen = r.name;
    document.title = TITLES[r.name] + ' — Кинопоиск для Plex';
    Array.prototype.forEach.call(document.querySelectorAll('.nav a'), function (a) {
      if (a.dataset.n === r.name) { a.setAttribute('aria-current', 'page'); } else { a.removeAttribute('aria-current'); }
    });
    window.scrollTo(0, 0);
    if (r.name === 'overview') {
      if (state.overview) { renderOverview(state.overview); }
      loadOverview();
    } else if (r.name === 'check') {
      enterCheck(r.params);
    } else if (r.name === 'journal') {
      enterJournal(r.params);
    } else {
      enterSettings();
    }
  }

  // Раз в 10 секунд, пока вкладка видна: обзор; журнал — только первая страница без поиска.
  // Левое меню живёт от обзора, поэтому на других экранах он читается реже (раз в минуту).
  function tick() {
    if (document.hidden) { return; }
    ticks++;
    if ((state.screen === 'overview' || ticks % 6 === 0) && pending.overview === 0) { loadOverview(); }
    if (state.screen === 'journal' && state.journal.offset === 0 && !state.journal.q && pending.journal === 0) { loadJournal(true); }
  }

  function boot() {
    // журнал: выбор вида запроса
    var kindSel = $('j-kind');
    kindSel.appendChild(h('option', { value: '', text: 'Любой запрос' }));
    Object.keys(KIND_LABELS).forEach(function (k) { kindSel.appendChild(h('option', { value: k, text: KIND_LABELS[k] })); });

    onSeg($('ov-period'), function (v) { state.period = v; setSeg($('ov-period'), v); loadOverview(); });
    onSeg($('check-kind'), function (v) { state.check.kind = v; setSeg($('check-kind'), v); });
    $('check-form').addEventListener('submit', function (ev) {
      ev.preventDefault();
      runCheck($('check-q').value, state.check.kind, null);
    });

    var timer = null;
    $('j-q').addEventListener('input', function () {
      clearTimeout(timer);
      timer = setTimeout(function () { changeJournal({ q: $('j-q').value.trim() }); }, 300);
    });
    $('j-q').addEventListener('keydown', function (ev) {
      if (ev.key === 'Enter') { clearTimeout(timer); changeJournal({ q: $('j-q').value.trim() }); }
    });
    onSeg($('j-class'), function (v) { changeJournal({ 'class': v }); });
    $('j-kind').addEventListener('change', function (ev) { changeJournal({ kind: ev.target.value }); });
    $('j-source').addEventListener('change', function (ev) { changeJournal({ source: ev.target.value }); });
    $('j-period').addEventListener('change', function (ev) { changeJournal({ period: ev.target.value }); });
    $('j-prev').addEventListener('click', function () { changeJournal({ offset: Math.max(0, state.journal.offset - PAGE_SIZE) }, true); });
    $('j-next').addEventListener('click', function () { changeJournal({ offset: state.journal.offset + PAGE_SIZE }, true); });

    wireSettings();

    $('logout').addEventListener('click', function () {
      api('/api/auth/logout', { method: 'POST', body: {} }).then(function () { location.href = '/login'; }, function () { location.href = '/login'; });
    });

    window.addEventListener('hashchange', route);
    loadAuthState();
    window.addEventListener('resize', function () { if (castFit && state.screen === 'check') { castFit(); } });
    document.addEventListener('visibilitychange', function () { if (!document.hidden) { tick(); } });
    setInterval(tick, REFRESH_MS);
    route();
  }

  boot();
})();
