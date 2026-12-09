// Вход. Текст ошибки сервера выводится только как текст.
(function () {
  'use strict';

  var form = document.getElementById('form');
  var errorBox = document.getElementById('error');
  var wasDefault = false;

  function show(text) { errorBox.textContent = text; }

  // Что написать под формой, решает состояние входа: по умолчанию, из переменных контейнера или свой.
  function setMode(s) {
    wasDefault = !!s.default;
    document.getElementById('note-default').hidden = !s.default;
    document.getElementById('note-preset').hidden = !s.preset;
    document.getElementById('note-forgot').hidden = !!(s.default || s.preset);
    document.getElementById('note-reset').hidden = !s.settingsReset;
    form.hidden = false;
    document.getElementById('user').focus();
  }

  function errorText(resp, body) {
    if (body && typeof body.error === 'string') { return body.error; }
    return 'Ошибка ' + resp.status + '. Попробуйте ещё раз.';
  }

  fetch('/api/auth/state', { credentials: 'same-origin' })
    .then(function (r) { return r.json(); })
    .then(function (s) {
      if (s.loggedIn) { location.replace('/'); return; }
      setMode(s);
    })
    .catch(function () {
      document.getElementById('load-error').textContent = 'Не удалось связаться с программой. Проверьте, что контейнер запущен, и обновите страницу.';
    });

  form.addEventListener('submit', function (ev) {
    ev.preventDefault();
    show('');
    var button = document.getElementById('submit');
    button.disabled = true;
    fetch('/api/auth/login', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ user: document.getElementById('user').value, password: document.getElementById('password').value })
    }).then(function (resp) {
      return resp.json().catch(function () { return null; }).then(function (body) {
        // вход по умолчанию ведёт сразу к настройкам: там просят задать свои логин и пароль
        if (resp.ok) { location.replace(wasDefault ? '/#settings' : '/'); return; }
        show(errorText(resp, body));
        button.disabled = false;
      });
    }).catch(function () {
      show('Не удалось связаться с программой. Попробуйте ещё раз.');
      button.disabled = false;
    });
  });
})();
