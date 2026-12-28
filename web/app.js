// Home file server: the whole interface. Plain DOM, no libraries.
// Texts come from strings.<language>.js (S), icons from icons.js (ICONS).
'use strict';

(function () {
  // Permission flags, the same values as on the server.
  const P = { UPLOAD: 1, MKDIR: 2, RENAME: 4, MOVE: 8, DELETE: 16, META: 32, ALL: 63 };
  const ADMIN_ACTOR = '@admin';
  // Name of the downloaded key file; the instructions for programs name it too.
  const KEY_FILE_NAME = 'home-server-key.txt';
  const PROTECTED_DIR = 'default';
  const PARALLEL_UPLOADS = 2;
  const REFRESH_MS = 10000;

  const $app = document.getElementById('app');

  const st = {
    user: null,     // { name, admin, perms }
    view: '',       // files | log | settings
    path: '',       // current folder, relative to the storage root
    listing: null,  // last answer of /api/list for the current folder
    sel: new Set(), // names selected in the current folder
    anchor: null,   // name ticked last: the other end of a Shift + click range
    flash: null,    // { dir, name }: the row to point at when that folder is drawn
    page: 0,        // which page of a long folder is shown, counted from 0
  };

  // ------------------------------------------------------------ helpers

  function h(tag, attrs) {
    const el = document.createElement(tag);
    if (attrs) {
      for (const key in attrs) {
        const value = attrs[key];
        if (value === null || value === undefined || value === false) continue;
        if (key === 'class') el.className = value;
        else if (key === 'text') el.textContent = value;
        else if (key.startsWith('on')) el.addEventListener(key.slice(2), value);
        else if (value === true) el.setAttribute(key, '');
        else el.setAttribute(key, value);
      }
    }
    for (let i = 2; i < arguments.length; i++) append(el, arguments[i]);
    return el;
  }

  function append(el, kid) {
    if (kid === null || kid === undefined || kid === false) return;
    if (Array.isArray(kid)) kid.forEach(function (k) { append(el, k); });
    else if (kid instanceof Node) el.appendChild(kid);
    else el.appendChild(document.createTextNode(String(kid)));
  }

  function ico(name, cls) {
    const span = h('span', { class: 'ico' + (cls ? ' ' + cls : ''), 'aria-hidden': 'true' });
    span.innerHTML = ICONS[name] || '';
    return span;
  }

  // Text by key with {placeholders} filled in.
  function t(key, vars) {
    let text = S[key];
    for (const k in vars) text = text.split('{' + k + '}').join(vars[k]);
    return text;
  }

  function errText(e) {
    return (e && S.errors[e.code]) || S.errors.unknown;
  }

  function fmtSize(bytes) {
    let value = Number(bytes) || 0;
    let unit = 0;
    while (value >= 1024 && unit < S.units.length - 1) {
      value /= 1024;
      unit++;
    }
    const digits = unit === 0 ? 0 : value < 10 ? 2 : value < 100 ? 1 : 0;
    return value.toFixed(digits).replace('.', S.decimal) + ' ' + S.units[unit];
  }

  function fmtDate(seconds) {
    if (!seconds) return '—';
    return new Date(seconds * 1000).toLocaleString(S.locale, {
      day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit',
    });
  }

  function can(perm) {
    return !!st.user && (st.user.admin || (st.user.perms & perm) === perm);
  }

  function joinPath(dir, name) {
    return dir ? dir + '/' + name : name;
  }

  function parentPath(path) {
    const i = path.lastIndexOf('/');
    return i < 0 ? '' : path.slice(0, i);
  }

  function encodePath(path) {
    return path.split('/').filter(Boolean).map(encodeURIComponent).join('/');
  }

  function fileUrl(path, download) {
    return '/f/' + encodePath(path) + (download ? '?dl=1' : '');
  }

  function pathHash(path) {
    return '#/' + encodePath(path);
  }

  function isProtected(dir, entry) {
    return dir === '' && entry.dir && entry.name.toLowerCase() === PROTECTED_DIR;
  }

  // A folder is shown under the name people gave it; the name on disk is
  // Latin and may differ.
  function shown(entry) {
    return entry.label || entry.name;
  }

  function privateChip(entry) {
    if (!entry.private) return null;
    const text = entry.private_by ? S.private_chip + ' · ' + actorName(entry.private_by) : S.private_chip;
    return h('span', { class: 'via-chip private-chip', text: text });
  }

  // "1 file", "2 files": the form of the word depends on the number, and
  // on the language how.
  function fmtFiles(n) {
    const forms = S.files_count;
    const form = forms[new Intl.PluralRules(S.locale).select(n)] || forms.other;
    return form.split('{n}').join(n.toLocaleString(S.locale));
  }

  // How many files a folder holds, the folders inside it included. A folder
  // that is not counted yet has no chip.
  function countChip(entry) {
    if (!entry.dir || entry.files == null) return null;
    return h('span', { class: 'count-chip', title: S.files_count_title, text: fmtFiles(entry.files) });
  }

  // `via` is the program that did it for that person ("Claude Code").
  function actorName(actor, via) {
    const name = actor === ADMIN_ACTOR ? S.admin_name : actor;
    return via ? t('via_actor', { who: name, name: via }) : name;
  }

  // How deep a row of a tree stands; the stylesheet shifts it by this.
  function setDepth(el, depth) {
    el.style.setProperty('--depth', String(depth));
    return el;
  }

  function isMobile() {
    return window.matchMedia('(max-width: 640px)').matches;
  }

  // The order of the list. By name: folders first (Default on top in the
  // root), then by name. By size or by date: folders and files together,
  // since a folder has a size of its own; what is not counted yet goes last.
  // Without `sort`: by name, A to Z.
  function byShownName(a, b) {
    return shown(a).localeCompare(shown(b), S.lang, { numeric: true, sensitivity: 'base' });
  }

  function sortEntries(entries, dir, sort) {
    const by = sort ? sort.by : 'name';
    const turn = sort && sort.desc ? -1 : 1;
    const byName = byShownName;
    return entries.sort(function (a, b) {
      if (by === 'name') {
        const pa = isProtected(dir, a) ? 0 : 1;
        const pb = isProtected(dir, b) ? 0 : 1;
        if (pa !== pb) return pa - pb;
        if (a.dir !== b.dir) return a.dir ? -1 : 1;
        return turn * byName(a, b);
      }
      const va = by === 'size' ? a.size : a.mtime;
      const vb = by === 'size' ? b.size : b.mtime;
      if ((va == null) !== (vb == null)) return va == null ? 1 : -1;
      if (va != null && va !== vb) return turn * (va - vb);
      return byName(a, b);
    });
  }

  // The person's own order of a folder: every item knows its place (`pos`);
  // what came into the folder later has none and goes to the end, by name.
  function sortOwn(entries) {
    return entries.sort(function (a, b) {
      if ((a.pos == null) !== (b.pos == null)) return a.pos == null ? 1 : -1;
      if (a.pos != null && a.pos !== b.pos) return a.pos - b.pos;
      return byShownName(a, b);
    });
  }

  function ownOrder(data) {
    return !!(data && data.view && data.view.custom);
  }

  // Puts a fresh listing into the order the person looks at it in.
  function arrange(data, path) {
    if (ownOrder(data)) sortOwn(data.entries);
    else sortEntries(data.entries, path, st.sort);
  }

  // The chosen order is kept in the browser, one for all folders. The
  // first click on Size or Modified shows the biggest or the newest first.
  const SORT_KEY = 'fs_sort';
  const SORT_FIRST_DESC = { name: false, size: true, date: true };

  function loadSort() {
    let kept = '';
    try { kept = localStorage.getItem(SORT_KEY) || ''; } catch (e) { /* storage is switched off: the default order */ }
    const parts = kept.split(':');
    return { by: parts[0] in SORT_FIRST_DESC ? parts[0] : 'name', desc: parts[1] === 'desc' };
  }
  st.sort = loadSort();

  function setSort(by) {
    // A click on a column header leaves the person's own order: the order
    // itself is kept and comes back with its switch.
    const own = st.view === 'files' && ownOrder(st.listing);
    st.sort = { by: by, desc: own ? SORT_FIRST_DESC[by] : st.sort.by === by ? !st.sort.desc : SORT_FIRST_DESC[by] };
    try { localStorage.setItem(SORT_KEY, by + ':' + (st.sort.desc ? 'desc' : 'asc')); } catch (e) { /* kept until the page is closed */ }
    if (!st.listing || st.view !== 'files') return;
    if (own) {
      st.listing.view.custom = false;
      saveView({ custom: false });
    }
    // In a folder of several pages the ticked rows would scatter over them.
    if (pageCount() > 1) st.sel.clear();
    st.page = 0;
    sortEntries(st.listing.entries, st.path, st.sort);
    renderFiles();
    const again = document.querySelector('.sort-btn[data-sort="' + by + '"]');
    if (again) again.focus();
  }

  async function api(method, url, body) {
    const options = { method: method, headers: {}, credentials: 'same-origin' };
    if (body !== undefined) {
      options.headers['Content-Type'] = 'application/json';
      options.body = JSON.stringify(body);
    }
    let response;
    try {
      response = await fetch(url, options);
    } catch (e) {
      throw { code: 'network' };
    }
    let data = null;
    try {
      data = await response.json();
    } catch (e) { /* not JSON */ }
    if (!response.ok) {
      const error = data && data.error ? data : { error: 'unknown' };
      error.code = error.error;
      if (response.status === 401 && error.code === 'auth') authLost();
      throw error;
    }
    return data;
  }

  // ------------------------------------------------------------- toasts

  let toastHost = null;

  function toast(text, kind) {
    if (!toastHost) {
      toastHost = h('div', { class: 'toasts', 'aria-live': 'polite' });
      document.body.appendChild(toastHost);
    }
    const el = h('div', { class: 'toast' + (kind ? ' ' + kind : ''), text: text });
    toastHost.appendChild(el);
    setTimeout(function () { el.classList.add('gone'); }, kind === 'error' ? 6000 : 3000);
    setTimeout(function () { el.remove(); }, kind === 'error' ? 6400 : 3400);
  }

  // ----------------------------------------------------------- overlays
  //
  // Dialogs, menus and viewers are overlays. Each one adds a history entry,
  // so the Back button of a phone closes the overlay instead of leaving the
  // folder.

  const overlays = [];
  let skipPop = 0;
  const popWaiters = [];

  function openOverlay(el, onClose) {
    const overlay = { el: el, onClose: onClose, closed: false };
    overlays.push(overlay);
    document.body.appendChild(el);
    document.body.classList.add('locked');
    history.pushState({ overlay: overlays.length }, '');
    return overlay;
  }

  // Resolves once the history entry of the overlay is gone, so the caller
  // can navigate safely afterwards.
  function closeOverlay(overlay, viaHistory) {
    if (!overlay || overlay.closed) return Promise.resolve();
    overlay.closed = true;
    const index = overlays.indexOf(overlay);
    if (index >= 0) overlays.splice(index, 1);
    overlay.el.remove();
    if (!overlays.length) document.body.classList.remove('locked');
    if (overlay.onClose) overlay.onClose();
    if (viaHistory) return Promise.resolve();
    return new Promise(function (resolve) {
      skipPop++;
      popWaiters.push(resolve);
      history.back();
      setTimeout(resolve, 400);
    });
  }

  window.addEventListener('popstate', function () {
    if (skipPop > 0) {
      skipPop--;
      const waiter = popWaiters.shift();
      if (waiter) waiter();
      return;
    }
    const top = overlays[overlays.length - 1];
    if (top) closeOverlay(top, true);
  });

  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && overlays.length) {
      e.preventDefault();
      closeOverlay(overlays[overlays.length - 1]);
    }
  });

  function closeAllOverlays() {
    overlays.slice().reverse().forEach(function (o) { closeOverlay(o); });
  }

  // A dialog. With `submit` it is a form: the primary button runs the async
  // function, an error stays in the dialog, success closes it and calls `done`.
  function modal(opts) {
    const errorEl = h('div', { class: 'form-error', role: 'alert' });
    const okBtn = opts.submit
      ? h('button', { class: 'btn ' + (opts.danger ? 'danger' : 'primary'), type: 'submit', text: opts.okText || S.ok })
      : null;
    const cancelBtn = h('button', {
      class: 'btn', type: 'button', text: opts.submit ? S.cancel : S.close,
      onclick: function () { ctl.close(); },
    });
    const box = h(opts.submit ? 'form' : 'div',
      { class: 'modal' + (opts.cls ? ' ' + opts.cls : ''), role: 'dialog', 'aria-modal': 'true', novalidate: !!opts.submit },
      h('div', { class: 'modal-head' },
        h('h2', { text: opts.title }),
        h('button', { class: 'icon-btn', type: 'button', 'aria-label': S.close, onclick: function () { ctl.close(); } }, ico('close'))),
      h('div', { class: 'modal-body' }, opts.body, errorEl),
      h('div', { class: 'modal-foot' }, opts.extra, h('span', { class: 'grow' }), cancelBtn, okBtn));
    const wrap = h('div', { class: 'overlay' }, box);
    wrap.addEventListener('mousedown', function (e) { if (e.target === wrap) ctl.close(); });

    let busy = false;
    const ctl = {
      el: box,
      close: function () { return closeOverlay(overlay); },
      error: function (text) { errorEl.textContent = text || ''; },
    };
    if (opts.submit) {
      box.addEventListener('submit', async function (e) {
        e.preventDefault();
        if (busy) return;
        busy = true;
        okBtn.disabled = true;
        ctl.error('');
        try {
          const result = await opts.submit(ctl);
          if (result === false) return;
          await ctl.close();
          if (opts.done) opts.done();
        } catch (err) {
          ctl.error(typeof err === 'string' ? err : errText(err));
        } finally {
          busy = false;
          okBtn.disabled = false;
        }
      });
    }
    const overlay = openOverlay(wrap, opts.onClose);
    const focusEl = box.querySelector('[data-autofocus]') || (isMobile() ? null : box.querySelector('input:not([disabled]), textarea:not([disabled])'));
    if (focusEl) {
      focusEl.focus();
      if (focusEl.dataset.select) {
        const dot = focusEl.value.lastIndexOf('.');
        focusEl.setSelectionRange(0, focusEl.dataset.select === 'stem' && dot > 0 ? dot : focusEl.value.length);
      }
    }
    return ctl;
  }

  function confirmDialog(opts) {
    return new Promise(function (resolve) {
      let answer = false;
      modal({
        title: opts.title,
        body: h('p', { class: 'modal-text', text: opts.text }),
        okText: opts.okText,
        danger: opts.danger,
        submit: async function () { answer = true; },
        onClose: function () { resolve(answer); },
      });
    });
  }

  function field(label, control, hint) {
    return h('label', { class: 'field' },
      h('span', { class: 'field-label', text: label }),
      control,
      hint ? h('span', { class: 'field-hint', text: hint }) : null);
  }

  // A menu: a popover next to the button on a wide screen, a sheet at the
  // bottom on a phone.
  function openMenu(anchor, items) {
    const list = h('div', { class: 'menu', role: 'menu' });
    const wrap = h('div', { class: 'overlay menu-overlay' }, list);
    wrap.addEventListener('mousedown', function (e) { if (e.target === wrap) closeOverlay(overlay); });
    items.forEach(function (item) {
      if (!item) return;
      list.appendChild(h('button', {
        class: 'menu-item' + (item.danger ? ' danger' : ''), type: 'button', role: 'menuitem',
        onclick: function () { closeOverlay(overlay).then(item.action); },
      }, ico(item.icon), h('span', { text: item.text })));
    });
    const overlay = openOverlay(wrap);
    if (!isMobile()) {
      const rect = anchor.getBoundingClientRect();
      const width = list.offsetWidth;
      const height = list.offsetHeight;
      let left = Math.min(rect.right - width, window.innerWidth - width - 8);
      let top = rect.bottom + 4;
      if (top + height > window.innerHeight - 8) top = Math.max(8, rect.top - height - 4);
      list.style.left = Math.max(8, left) + 'px';
      list.style.top = top + 'px';
    }
  }

  async function copyText(text) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch (e) { /* fall through to the old way */ }
    // The page is served over plain HTTP, where the clipboard API is not
    // available, so the classic selection trick is the main path.
    const area = h('textarea', { class: 'clip-helper', readonly: true });
    area.value = text;
    document.body.appendChild(area);
    area.select();
    area.setSelectionRange(0, text.length);
    let done = false;
    try {
      done = document.execCommand('copy');
    } catch (e) { /* not supported */ }
    area.remove();
    return done;
  }

  // -------------------------------------------------------- boot / auth

  document.title = S.app_title;

  async function boot() {
    let info;
    try {
      info = await api('GET', '/api/state');
    } catch (e) {
      renderFatal(errText(e));
      return;
    }
    if (!info.setup) {
      renderSetup();
    } else if (!info.user) {
      renderLogin(info.lock || 0);
    } else {
      st.user = info.user;
      renderShell();
      route();
    }
  }

  function authLost() {
    if (!st.user) return;
    player.stop();
    search.quiet();
    st.user = null;
    uploads.abortAll();
    closeAllOverlays();
    renderLogin(0);
  }

  // ----------------------------------------------------------- language

  // The languages of the interface, each under its own name. The texts
  // are in web/strings.<code>.js; the server sends the file of the
  // language kept in this cookie, else of the browser's language.
  const LANGS = [
    ['en', 'English'], ['ru', 'Русский'], ['uk', 'Українська'], ['es', 'Español'],
    ['fr', 'Français'], ['it', 'Italiano'], ['de', 'Deutsch'],
  ];

  function langPicker() {
    const select = h('select', { class: 'input lang-select', 'aria-label': S.settings_lang },
      LANGS.map(function (lang) { return h('option', { value: lang[0], text: lang[1] }); }));
    select.value = S.lang;
    select.addEventListener('change', function () {
      document.cookie = 'fs_lang=' + select.value + '; Max-Age=31536000; Path=/; SameSite=Lax';
      location.reload();
    });
    return select;
  }

  function authCard(title, intro, fields, submitText, onSubmit) {
    const errorEl = h('div', { class: 'form-error', role: 'alert' });
    const button = h('button', { class: 'btn primary block', type: 'submit', text: submitText });
    const form = h('form', { class: 'card auth-card', novalidate: true },
      h('div', { class: 'auth-logo' }, ico('logo')),
      h('h1', { text: title }),
      intro ? h('p', { class: 'muted', text: intro }) : null,
      fields, errorEl, button);
    form.addEventListener('submit', function (e) {
      e.preventDefault();
      onSubmit({ error: function (text) { errorEl.textContent = text || ''; }, button: button });
    });
    $app.textContent = '';
    $app.appendChild(h('div', { class: 'auth' }, h('div', { class: 'auth-col' }, form, h('div', { class: 'auth-lang' }, langPicker()))));
    return { errorEl: errorEl, button: button };
  }

  function renderFatal(text) {
    $app.textContent = '';
    $app.appendChild(h('div', { class: 'auth' },
      h('div', { class: 'card auth-card' },
        h('p', { text: text }),
        h('button', { class: 'btn primary block', type: 'button', text: S.retry, onclick: boot }))));
  }

  function renderSetup() {
    const password = h('input', { class: 'input', type: 'password', autocomplete: 'new-password', maxlength: '128' });
    const password2 = h('input', { class: 'input', type: 'password', autocomplete: 'new-password', maxlength: '128' });
    const root = h('input', { class: 'input', type: 'text', autocomplete: 'off', spellcheck: 'false', placeholder: 'D:\\Files' });
    authCard(S.setup_title, S.setup_intro, [
      field(S.setup_password, password, S.setup_password_hint),
      field(S.setup_password2, password2),
      field(S.setup_root, root, S.setup_root_hint),
    ], S.setup_submit, async function (form) {
      if (password.value.length < 8) return form.error(S.errors.weak_password);
      if (password.value !== password2.value) return form.error(S.setup_mismatch);
      if (!root.value.trim()) return form.error(S.errors.bad_root);
      form.button.disabled = true;
      form.error('');
      try {
        await api('POST', '/api/setup', { password: password.value, root_dir: root.value });
        boot();
      } catch (e) {
        form.error(errText(e));
        form.button.disabled = false;
      }
    });
    password.focus();
  }

  function renderLogin(lockSeconds) {
    const pin = h('input', {
      class: 'input pin-input', type: 'password', autocomplete: 'off', maxlength: '128',
      'aria-label': S.login_label, placeholder: S.login_label,
    });
    let timer = null;
    const card = authCard(S.login_title, S.login_hint, [pin], S.login_submit, async function (form) {
      if (!pin.value) return;
      form.button.disabled = true;
      form.error('');
      try {
        await api('POST', '/api/login', { pin: pin.value });
        clearInterval(timer);
        boot();
        return;
      } catch (e) {
        if (e.code === 'locked') {
          lock(e.retry || 60);
          return;
        }
        form.error(e.code === 'bad_pin' ? t('login_left', { n: e.left }) : errText(e));
        pin.value = '';
        pin.focus();
      }
      form.button.disabled = false;
    });

    // Countdown of the pause after too many wrong attempts.
    function lock(seconds) {
      clearInterval(timer);
      let left = seconds;
      pin.value = '';
      pin.disabled = true;
      card.button.disabled = true;
      function tick() {
        if (left <= 0) {
          clearInterval(timer);
          card.errorEl.textContent = '';
          pin.disabled = false;
          card.button.disabled = false;
          pin.focus();
          return;
        }
        card.errorEl.textContent = t('login_locked', { n: left });
        left--;
      }
      tick();
      timer = setInterval(tick, 1000);
    }

    if (lockSeconds > 0) lock(lockSeconds);
    else pin.focus();
  }

  async function logout() {
    try {
      await api('POST', '/api/logout');
    } catch (e) { /* the cookie is cleared by the server when it can */ }
    player.stop();
    search.quiet();
    st.user = null;
    uploads.abortAll();
    location.hash = '#/';
    renderLogin(0);
  }

  // -------------------------------------------------------------- shell

  function renderShell() {
    $app.textContent = '';
    const name = st.user.admin ? S.admin_name : st.user.name;
    const header = h('header', { class: 'top' });
    const finder = search.mount(header);
    append(header, [
      h('button', {
        class: 'icon-btn side-toggle', type: 'button', title: S.tree_title, 'aria-label': S.tree_title,
        onclick: function () { tree.show(!document.body.classList.contains('side-open')); },
      }, ico('tree')),
      h('a', { class: 'brand', href: '#/' }, ico('logo'), h('span', { text: S.app_title })),
      finder.box,
      finder.opener,
      h('a', { class: 'icon-btn settings-btn', href: '#~settings', title: S.menu_settings, 'aria-label': S.menu_settings }, ico('gear')),
      h('button', { class: 'btn ghost user-btn', type: 'button', onclick: function (e) { userMenu(e.currentTarget); } },
        ico('user'), h('span', { class: 'user-name', text: name }), ico('chev_down', 'small'))]);
    $app.appendChild(header);
    const side = h('aside', { class: 'side', id: 'side' });
    $app.appendChild(h('div', { class: 'shell' }, side, h('main', { id: 'main' })));
    // On a narrow screen the tree slides in over the page; a tap beside it puts it away.
    $app.appendChild(h('div', { class: 'side-shade', onclick: function () { tree.show(false); } }));
    tree.mount(side);
    uploads.mount();
  }

  function userMenu(anchor) {
    openMenu(anchor, [
      { icon: 'home', text: S.menu_files, action: function () { location.hash = '#/'; } },
      st.user.admin && { icon: 'log', text: S.menu_log, action: function () { location.hash = '#~log'; } },
      { icon: 'gear', text: S.menu_settings, action: function () { location.hash = '#~settings'; } },
      { icon: 'logout', text: S.logout, action: logout },
    ]);
  }

  function parseHash() {
    const hash = location.hash || '#/';
    if (hash.startsWith('#~')) return { view: hash.slice(2), path: '' };
    let path = '';
    try {
      path = hash.slice(1).split('/').filter(Boolean).map(decodeURIComponent).join('/');
    } catch (e) { /* a broken link leads to the root */ }
    return { view: 'files', path: path };
  }

  function route() {
    if (!st.user) return;
    const target = parseHash();
    if (target.view !== 'files' || target.path !== player.dir()) player.stop();
    tree.show(false);
    if (target.view === 'log' && st.user.admin) {
      st.view = 'log';
      renderLog();
      tree.sync();
    } else if (target.view === 'settings') {
      st.view = 'settings';
      renderSettings();
      tree.sync();
    } else {
      if (st.view !== 'files' || st.path !== target.path) {
        st.sel.clear();
        st.page = 0;
      }
      st.view = 'files';
      st.path = target.path;
      st.listing = null;
      // Until the folder asked for arrives, the list on the screen is the
      // old one: it must not take clicks meant for a folder that is gone.
      const old = document.getElementById('main');
      if (old) old.classList.add('stale');
      loadFiles();
    }
    window.scrollTo(0, 0);
  }

  window.addEventListener('hashchange', route);

  function mainEl(cls) {
    const main = document.getElementById('main');
    main.textContent = '';
    main.className = cls;
    return main;
  }

  // Breadcrumbs. Without `onPick` they are links, with it they are buttons
  // (used inside the folder picker).
  function crumbs(path, onPick, labels) {
    const nav = h('nav', { class: 'crumbs', 'aria-label': S.root_name });
    const parts = path ? path.split('/') : [];
    function item(label, target, isLast, isRoot) {
      const content = [isRoot ? ico('home') : null, h('span', { text: label })];
      if (isLast) return h('span', { class: 'crumb current', 'aria-current': 'page' }, content);
      if (onPick) return h('button', { class: 'crumb', type: 'button', onclick: function () { onPick(target); } }, content);
      return h('a', { class: 'crumb', href: pathHash(target) }, content);
    }
    nav.appendChild(item(S.root_name, '', parts.length === 0, true));
    let acc = '';
    parts.forEach(function (part, i) {
      acc = joinPath(acc, part);
      nav.appendChild(ico('chev_right', 'small sep'));
      nav.appendChild(item((labels && labels[i]) || part, acc, i === parts.length - 1, false));
    });
    // On a narrow screen a long path scrolls; show its end.
    setTimeout(function () { nav.scrollLeft = nav.scrollWidth; }, 0);
    return nav;
  }

  // ------------------------------------------------- the tree of folders
  // Always at the side: every folder of the storage, opened level by level
  // with the plus signs, as in a file manager. A click on a name goes
  // there. The way to the open folder is opened by itself.

  const tree = (function () {
    const levels = new Map(); // folder path -> the folders in it: [{ name, label, kids, private }]
    const open = new Set();   // folders whose inside is shown
    let host = null;
    let nav = null;
    let cameTo = null;        // the folder the way was opened for last
    let token = 0;

    function current() {
      return st.view === 'files' ? st.path : null;
    }

    function wayTo(path) {
      const way = [];
      let acc = '';
      (path ? path.split('/') : []).forEach(function (part) {
        way.push(acc);
        acc = joinPath(acc, part);
      });
      return way; // the folders above `path`, the storage itself first
    }

    function mount(el) {
      host = el;
      nav = h('nav', { class: 'tree', 'aria-label': S.tree_title });
      host.textContent = '';
      host.appendChild(h('div', { class: 'tree-title', text: S.tree_title }));
      host.appendChild(nav);
      levels.clear();
      open.clear();
      cameTo = null;
    }

    // Asks the server about every level on the screen and draws the tree.
    async function sync() {
      if (!host || !st.user) return;
      const here = current();
      if (here !== null && here !== cameTo) {
        wayTo(here).forEach(function (path) { if (path) open.add(path); });
        cameTo = here;
      }
      const paths = [''].concat(Array.from(open));
      const mine = ++token;
      let data;
      try {
        data = await api('POST', '/api/tree', { paths: paths });
      } catch (e) {
        return; // the tree stays as it was; the list tells about the trouble
      }
      if (mine !== token || !host) return;
      levels.clear();
      paths.forEach(function (path) {
        if (data.levels[path]) levels.set(path, data.levels[path]);
        else open.delete(path); // the folder is gone
      });
      paint(true);
    }

    async function toggle(path) {
      if (open.has(path)) {
        open.delete(path);
        paint(false);
        return;
      }
      open.add(path);
      if (!levels.has(path)) {
        try {
          const data = await api('POST', '/api/tree', { paths: [path] });
          if (data.levels[path]) levels.set(path, data.levels[path]);
        } catch (e) {
          open.delete(path);
          toast(errText(e), 'error');
        }
      }
      paint(false);
      const again = nav.querySelector('.tree-plus[data-path="' + CSS.escape(path) + '"]');
      if (again) again.focus();
    }

    function branch(parent, depth, out) {
      const folders = sortEntries((levels.get(parent) || []).map(function (f) { return Object.assign({ dir: true }, f); }), parent);
      folders.forEach(function (folder) {
        const path = joinPath(parent, folder.name);
        const isOpen = open.has(path) && levels.has(path);
        const here = path === current();
        const plus = folder.kids
          ? h('button', {
            class: 'tree-plus', type: 'button', 'data-path': path, 'aria-expanded': isOpen ? 'true' : 'false',
            title: isOpen ? S.tree_collapse : S.tree_expand, 'aria-label': (isOpen ? S.tree_collapse : S.tree_expand) + ': ' + shown(folder),
            onclick: function () { toggle(path); },
          }, ico(isOpen ? 'minus_box' : 'plus_box'))
          : h('span', { class: 'tree-plus none' });
        out.appendChild(setDepth(h('div', { class: 'tree-row' + (here ? ' current' : '') },
          plus,
          h('a', { class: 'tree-link', href: pathHash(path), title: shown(folder), 'aria-current': here ? 'page' : null },
            ico('t_folder', 'ft ft-folder'),
            h('span', { class: 'tree-name', text: shown(folder) }),
            folder.private ? ico('lock', 'small tree-lock') : null)), Math.min(depth, 14)));
        if (isOpen) branch(path, depth + 1, out);
      });
    }

    function paint(reveal) {
      if (!nav) return;
      nav.textContent = '';
      const atRoot = current() === '';
      nav.appendChild(setDepth(h('div', { class: 'tree-row root' + (atRoot ? ' current' : '') },
        h('a', { class: 'tree-link', href: '#/', 'aria-current': atRoot ? 'page' : null },
          ico('home'), h('span', { class: 'tree-name', text: S.root_name }))), 0));
      branch('', 0, nav);
      if (!reveal) return;
      const row = nav.querySelector('.tree-row.current');
      if (row && row.scrollIntoView) row.scrollIntoView({ block: 'nearest' });
    }

    // The narrow-screen drawer.
    function show(on) {
      document.body.classList.toggle('side-open', !!on);
    }

    return { mount: mount, sync: sync, show: show };
  })();

  // -------------------------------------------------------------- files

  let reloadTimer = null;

  function reloadSoon() {
    clearTimeout(reloadTimer);
    reloadTimer = setTimeout(function () {
      if (st.user && st.view === 'files') loadFiles();
    }, 250);
  }

  async function loadFiles() {
    const path = st.path;
    let data;
    try {
      data = await api('GET', '/api/list?path=' + encodeURIComponent(path));
    } catch (e) {
      if (!st.user || st.view !== 'files' || path !== st.path) return;
      if (e.code === 'not_found' && path) {
        toast(errText(e), 'error');
        location.hash = pathHash(parentPath(path));
        return;
      }
      const main = mainEl('files');
      main.appendChild(crumbs(path));
      main.appendChild(h('div', { class: 'empty' }, h('p', { text: errText(e) }),
        h('button', { class: 'btn', type: 'button', text: S.retry, onclick: loadFiles })));
      return;
    }
    if (!st.user || st.view !== 'files' || path !== st.path) return;
    arrange(data, path);
    st.listing = data;
    const names = new Set(data.entries.map(function (e) { return e.name; }));
    st.sel.forEach(function (name) { if (!names.has(name)) st.sel.delete(name); });
    renderFiles();
    tree.sync();
  }

  // Files put into the folder with Explorer show up without a manual reload:
  // the open folder is re-read quietly while the page is visible, and drawn
  // again only when something has changed.
  async function quietRefresh() {
    if (!st.user || st.view !== 'files' || !st.listing || document.hidden || overlays.length || drag.on || viewSaves) return;
    const path = st.path;
    let data;
    try {
      data = await api('GET', '/api/list?path=' + encodeURIComponent(path));
    } catch (e) {
      if (e.code === 'not_found' && st.view === 'files' && path === st.path && !overlays.length) loadFiles();
      return;
    }
    if (!st.user || st.view !== 'files' || path !== st.path || overlays.length || drag.on || viewSaves) return;
    arrange(data, path);
    if (JSON.stringify(data) === JSON.stringify(st.listing)) return;
    st.listing = data;
    const names = new Set(data.entries.map(function (e) { return e.name; }));
    st.sel.forEach(function (name) { if (!names.has(name)) st.sel.delete(name); });
    renderFiles();
    tree.sync();
  }

  setInterval(quietRefresh, REFRESH_MS);
  document.addEventListener('visibilitychange', function () {
    if (!document.hidden) quietRefresh();
  });

  let barHost = null;
  let fileInput = null;

  function renderFiles() {
    const data = st.listing;
    // The row somebody came for may be on another page of a long folder.
    if (st.flash && st.flash.dir === st.path) {
      const at = data.entries.findIndex(function (e) { return e.name === st.flash.name; });
      if (at >= 0) st.page = Math.floor(at / pageSize());
    }
    st.page = Math.max(0, Math.min(st.page, pageCount() - 1));
    const main = mainEl('files');
    const head = h('div', { class: 'files-head' }, crumbs(st.path, null, data.crumbs));
    const own = Object.assign({
      name: st.path.split('/').pop(), dir: true, kind: 'folder', title: data.title, desc: data.desc,
      label: data.crumbs && data.crumbs.length ? data.crumbs[data.crumbs.length - 1] : null,
    }, data.own || {});
    if (data.private) head.appendChild(privateChip(own.private ? own : { private: true }));
    // On the main page: how much the whole storage holds.
    if (!st.path && data.total) {
      head.appendChild(h('span', { class: 'total', title: S.total_title },
        h('span', { class: 'count-chip', text: fmtFiles(data.total.files) }),
        h('span', { class: 'total-size', text: fmtSize(data.total.size) })));
    }
    if (st.path) {
      head.appendChild(h('button', {
        class: 'icon-btn', type: 'button', title: S.act_props, 'aria-label': S.act_props,
        onclick: function () {
          openProps(own, parentPath(st.path));
        },
      }, ico('info')));
    }
    main.appendChild(head);
    if (data.title || data.desc) {
      main.appendChild(h('div', { class: 'folder-info' },
        data.title ? h('div', { class: 'folder-title', text: data.title }) : null,
        data.desc ? h('div', { class: 'folder-desc', text: data.desc }) : null));
    }

    fileInput = h('input', { type: 'file', multiple: true, class: 'hidden-input', tabindex: '-1' });
    fileInput.addEventListener('change', function () {
      if (fileInput.files.length) uploads.add(Array.from(fileInput.files), st.path);
      fileInput.value = '';
    });
    main.appendChild(fileInput);

    barHost = h('div', { class: 'bar-host' });
    main.appendChild(barHost);
    renderBar();
    const playerHost = h('div', { class: 'player-host' });
    main.appendChild(playerHost);

    if (!data.entries.length) {
      main.appendChild(h('div', { class: 'empty' },
        ico('t_folder', 'ft ft-folder big'),
        h('p', { class: 'empty-title', text: S.empty_folder }),
        h('p', { class: 'muted', text: can(P.UPLOAD) ? S.empty_hint_rw : S.empty_hint_ro })));
      player.mount(playerHost, st.path, playOrder(data));
      return;
    }

    const byHand = ownOrder(data);
    const pages = pageCount();
    if (pages > 1) main.appendChild(pager('top'));
    const list = h('div', { class: 'list' + (byHand ? ' own-order' : ''), role: 'list' });
    const headCell = h('span', { class: 'c-check' });
    headCheck = null;
    if ((can(P.MOVE) || can(P.DELETE)) && selectableEntries().length) {
      headCheck = h('input', { class: 'check', type: 'checkbox', title: S.select_all, 'aria-label': S.select_all });
      headCheck.addEventListener('change', function () {
        if (headCheck.checked) selectableEntries().forEach(function (e) { st.sel.add(e.name); });
        else st.sel.clear();
        applySelection();
      });
      headCell.appendChild(headCheck);
    }
    // The column headers sort the list; a second click turns the order round.
    const sortHead = function (cls, by, text) {
      const on = !byHand && st.sort.by === by;
      const tip = on ? (st.sort.desc ? S.sort_down : S.sort_up) : S.sort_by;
      return h('span', { class: cls },
        h('button', {
          class: 'sort-btn' + (on ? ' on' : ''), type: 'button', title: tip, 'aria-label': text + ': ' + tip,
          'aria-pressed': on ? 'true' : 'false', 'data-sort': by, 'data-dir': on ? (st.sort.desc ? 'desc' : 'asc') : null,
          onclick: function () { setSort(by); },
        }, h('span', { text: text }), on ? ico(st.sort.desc ? 'sort_down' : 'sort_up', 'sort-ico') : null));
    };
    list.appendChild(h('div', { class: 'row list-head' },
      headCell, h('span', { class: 'c-icon' }),
      sortHead('c-name', 'name', S.col_name),
      sortHead('c-size', 'size', S.col_size),
      sortHead('c-date', 'date', S.col_date),
      h('span', { class: 'c-more' })));
    const below = data.view && data.view.tree ? belowMap(data.below || []) : null;
    pageEntries().forEach(function (entry) {
      list.appendChild(renderRow(entry));
      if (below && entry.dir) appendBelow(list, below, entry.name, 1);
    });
    main.appendChild(list);
    if (below && data.below_cut) main.appendChild(h('p', { class: 'list-note muted', text: S.tree_cut }));
    if (pages > 1) main.appendChild(pager('bottom'));
    syncHeadCheck();
    player.mount(playerHost, st.path, playOrder(data));
    drag.paint();
    flashRow();
  }

  // The player goes through a folder by name, whatever column the list is
  // sorted by; in the person's own order it follows that order.
  function playOrder(data) {
    const copy = data.entries.slice();
    return ownOrder(data) ? copy : sortEntries(copy, st.path);
  }

  // ----------------------------------------------- pages of a long folder
  // A folder with more items than the general setting allows is shown in
  // pages, so that thousands of rows do not slow the browser down.

  function pageSize() {
    const size = st.listing && st.listing.page_size;
    return size > 0 ? size : 100;
  }

  function pageCount() {
    return Math.max(1, Math.ceil(st.listing.entries.length / pageSize()));
  }

  function pageEntries() {
    const size = pageSize();
    return st.listing.entries.slice(st.page * size, (st.page + 1) * size);
  }

  // Ticked rows do not follow to another page: what is acted on is always
  // in front of the person.
  function goPage(page, where) {
    if (!st.listing) return;
    st.page = page;
    st.sel.clear();
    renderFiles();
    if (where === 'bottom') window.scrollTo(0, 0);
    const again = document.querySelector('.pager[data-where="' + where + '"] .pager-btn.on');
    if (again && !drag.on) again.focus({ preventScroll: true });
  }

  function pager(where) {
    const pages = pageCount();
    const size = pageSize();
    const total = st.listing.entries.length;
    const nav = h('nav', { class: 'pager', 'aria-label': S.page_title, 'data-where': where });
    const button = function (page, content, label, cls) {
      const off = page < 0 || page >= pages;
      const el = h('button', {
        class: 'pager-btn' + (cls ? ' ' + cls : '') + (page === st.page ? ' on' : ''), type: 'button',
        title: label, 'aria-label': label, 'aria-current': page === st.page ? 'page' : null,
        'data-page': off ? null : String(page),
        onclick: function () { if (page !== st.page) goPage(page, where); },
      }, content);
      el.disabled = off;
      return el;
    };
    nav.appendChild(button(st.page - 1, ico('chev_left'), S.page_prev, 'step'));
    // First, last and the pages around the open one; gaps are dots.
    const near = isMobile() ? 1 : 2;
    let last = -1;
    for (let page = 0; page < pages; page++) {
      if (page !== 0 && page !== pages - 1 && Math.abs(page - st.page) > near) continue;
      if (page - last > 1) nav.appendChild(h('span', { class: 'pager-gap', text: '…' }));
      nav.appendChild(button(page, String(page + 1), t('page_n', { n: page + 1 })));
      last = page;
    }
    nav.appendChild(button(st.page + 1, ico('chev_right'), S.page_next, 'step'));
    nav.appendChild(h('span', {
      class: 'pager-range',
      text: t('page_range', {
        from: (st.page * size + 1).toLocaleString(S.locale),
        to: Math.min(total, (st.page + 1) * size).toLocaleString(S.locale),
        total: total.toLocaleString(S.locale),
      }),
    }));
    return nav;
  }

  // ------------------------------------------------ subfolders as a tree
  // With the switch on, every folder of the list has its subfolders under
  // it, shifted to the right, all the way down. They are for looking and
  // for going there; what can be done with a folder is in its own folder.

  function belowMap(below) {
    const map = new Map();
    below.forEach(function (item) {
      const cut = item.path.lastIndexOf('/');
      const parent = item.path.slice(0, cut);
      const entry = Object.assign({ name: item.path.slice(cut + 1), dir: true, kind: 'folder' }, item);
      if (!map.has(parent)) map.set(parent, []);
      map.get(parent).push(entry);
    });
    map.forEach(function (kids) { sortEntries(kids, '/', ownOrder(st.listing) ? null : st.sort); });
    return map;
  }

  function appendBelow(list, below, parent, depth) {
    (below.get(parent) || []).forEach(function (sub) {
      list.appendChild(renderSubRow(sub, depth));
      appendBelow(list, below, sub.path, depth + 1);
    });
  }

  function renderSubRow(sub, depth) {
    const size = sub.size == null ? null : fmtSize(sub.size);
    const row = setDepth(h('div', { class: 'row sub-row', role: 'listitem' }), Math.min(depth, 12));
    row.dataset.sub = sub.path;
    row.appendChild(h('span', { class: 'c-check' }));
    row.appendChild(h('span', { class: 'c-icon' }));
    row.appendChild(h('span', { class: 'c-name' },
      h('span', { class: 'name-line' },
        ico('t_folder', 'ft ft-folder sub-ico'),
        h('a', { class: 'name', href: pathHash(joinPath(st.path, sub.path)), text: shown(sub) }),
        privateChip(sub),
        countChip(sub)),
      h('span', { class: 'sub', text: S.folder_label + (size ? ' · ' + size : '') + ' · ' + fmtDate(sub.mtime) })));
    row.appendChild(h('span', { class: 'c-size', text: size || '—' }));
    row.appendChild(h('span', { class: 'c-date', text: fmtDate(sub.mtime) }));
    row.appendChild(h('span', { class: 'c-more' }));
    return row;
  }

  // ------------------------------------------- how a person sees a folder
  // The person's own order of the open folder and the switch of the tree
  // are kept on the server, one set per person and folder.

  let viewSaves = 0; // changes on their way to the server: the quiet re-read waits for them

  function saveView(change) {
    const dir = st.path;
    viewSaves++;
    return api('POST', '/api/view', Object.assign({ dir: dir }, change)).then(function () {
      viewSaves--;
    }, function (e) {
      viewSaves--;
      toast(errText(e), 'error');
      if (st.view === 'files' && st.path === dir) loadFiles();
    });
  }

  function allNames() {
    return st.listing.entries.map(function (e) { return e.name; });
  }

  // Switching the own order on for the first time starts from the order
  // on the screen; later it brings back what the person arranged.
  function setOwnOrder(on) {
    if (!st.listing) return;
    const view = st.listing.view;
    const change = { custom: on };
    if (on && !view.ordered) change.order = allNames();
    view.custom = on;
    if (on) view.ordered = true;
    st.sel.clear();
    st.page = 0;
    saveView(change).then(function () {
      if (st.view === 'files') loadFiles();
    });
  }

  function setTree(on) {
    if (!st.listing) return;
    st.listing.view.tree = on;
    saveView({ tree: on }).then(function () {
      if (st.view === 'files') loadFiles();
    });
  }

  // Moves an item of the open folder to stand before another one (or to
  // the very end) and remembers the new order.
  function moveEntry(name, beforeName) {
    if (!st.listing) return false;
    const entries = st.listing.entries;
    const from = entries.findIndex(function (e) { return e.name === name; });
    if (from < 0 || name === beforeName) return false;
    const moved = entries.splice(from, 1)[0];
    const to = beforeName == null ? entries.length : entries.findIndex(function (e) { return e.name === beforeName; });
    entries.splice(to < 0 ? entries.length : to, 0, moved);
    if (entries.indexOf(moved) === from) return false;
    entries.forEach(function (e, i) { e.pos = i; });
    saveView({ order: allNames() });
    return true;
  }

  // Dragging a row by its handle, with the mouse or a finger. The listeners
  // sit on the window, so the drag lives through a redraw of the list:
  // holding the row over a page button turns the page.
  const drag = (function () {
    const EDGE = 70;      // pixels from the edge of the window where the page scrolls by itself
    const FLIP_MS = 650;  // hold over a page button this long to turn the page
    let name = null;
    let ghost = null;
    let target = null;    // { before: name or null }
    let point = { x: 0, y: 0 };
    let from = { x: 0, y: 0 }; // where the row was taken
    let scroller = null;
    let flip = null;      // { page, timer }

    function topRows() {
      return Array.prototype.slice.call(document.querySelectorAll('.list .row[data-name]'));
    }

    function clearMarks() {
      document.querySelectorAll('.drop-before, .drop-after').forEach(function (row) {
        row.classList.remove('drop-before', 'drop-after');
      });
    }

    // The item the dragged row would stand before, by the height of the
    // pointer: a folder with its subfolders under it counts as one block.
    function aim() {
      clearMarks();
      target = null;
      const rows = topRows();
      if (!rows.length) return;
      // Above the list means the top of the page, below it the end; a row
      // carried aside of the list (over the tree of folders) goes nowhere.
      const listBox = rows[0].parentNode.getBoundingClientRect();
      if (point.x < listBox.left - 20 || point.x > listBox.right + 20) return;
      let at = rows.length;
      for (let i = 0; i < rows.length; i++) {
        const top = rows[i].getBoundingClientRect().top;
        const bottom = i + 1 < rows.length ? rows[i + 1].getBoundingClientRect().top : listBox.bottom;
        if (point.y < (top + bottom) / 2) { at = i; break; }
      }
      if (at < rows.length) {
        target = { before: rows[at].dataset.name };
        rows[at].classList.add('drop-before');
      } else {
        // After the last row of this page: before the first of the next.
        const next = st.listing.entries[(st.page + 1) * pageSize()];
        target = { before: next ? next.name : null };
        const all = document.querySelectorAll('.list .row:not(.list-head)');
        if (all.length) all[all.length - 1].classList.add('drop-after');
      }
    }

    function overPager() {
      const el = document.elementFromPoint(point.x, point.y);
      const button = el && el.closest ? el.closest('.pager-btn[data-page]') : null;
      const page = button ? Number(button.dataset.page) : -1;
      if (page < 0 || page === st.page) {
        if (flip) { clearTimeout(flip.timer); flip = null; }
        return;
      }
      if (flip && flip.page === page) return;
      if (flip) clearTimeout(flip.timer);
      flip = {
        page: page,
        timer: setTimeout(function () {
          flip = null;
          st.page = page;
          renderFiles();
          aim();
        }, FLIP_MS),
      };
    }

    function move(e) {
      point = { x: e.clientX, y: e.clientY };
      ghost.style.transform = 'translate(' + (point.x + 14) + 'px, ' + (point.y + 10) + 'px)';
      aim();
      overPager();
    }

    function stop() {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', drop);
      window.removeEventListener('pointercancel', cancel);
      window.removeEventListener('keydown', key, true);
      clearInterval(scroller);
      if (flip) clearTimeout(flip.timer);
      flip = null;
      if (ghost) ghost.remove();
      ghost = null;
      document.body.classList.remove('dragging');
      clearMarks();
      const was = name;
      name = null;
      return was;
    }

    function drop() {
      const goal = target;
      const was = stop();
      if (goal && moveEntry(was, goal.before)) {
        // The row may have gone to another page: follow it there.
        const at = st.listing.entries.findIndex(function (e) { return e.name === was; });
        const page = Math.floor(at / pageSize());
        if (page !== st.page) st.flash = { dir: st.path, name: was };
        st.page = page;
      }
      renderFiles();
    }

    function cancel() {
      stop();
      renderFiles();
    }

    function key(e) {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      cancel();
    }

    function start(e, entry) {
      if (name !== null || !st.listing || (e.pointerType === 'mouse' && e.button !== 0)) return;
      e.preventDefault();
      // A finger keeps its events on the element it touched first; let them
      // go to whatever is under it, as with a mouse.
      try { e.target.releasePointerCapture(e.pointerId); } catch (err) { /* was not captured */ }
      name = entry.name;
      point = { x: e.clientX, y: e.clientY };
      from = point;
      ghost = h('div', { class: 'drag-ghost' }, ico('t_' + entry.kind, 'ft ft-' + entry.kind), h('span', { text: shown(entry) }));
      document.body.appendChild(ghost);
      document.body.classList.add('dragging');
      window.addEventListener('pointermove', move);
      window.addEventListener('pointerup', drop);
      window.addEventListener('pointercancel', cancel);
      window.addEventListener('keydown', key, true);
      scroller = setInterval(function () {
        // A row taken near the edge of the window does not run away at once:
        // the page scrolls only when the row has been carried some way.
        const carried = Math.abs(point.y - from.y) > 24;
        const step = point.y < EDGE + 60 ? -14 : point.y > window.innerHeight - EDGE ? 14 : 0;
        if (!step || !carried || flip) return;
        window.scrollBy(0, step);
        aim();
      }, 16);
      paint();
      move(e);
    }

    // After a redraw: the dragged row is shown as taken out.
    function paint() {
      if (name === null) return;
      topRows().forEach(function (row) { row.classList.toggle('dragged', row.dataset.name === name); });
    }

    return {
      start: start,
      paint: paint,
      get on() { return name !== null; },
    };
  })();

  // The handle of a row in the own order: drag it, or press the arrow keys.
  function gripCell(entry) {
    const grip = h('button', {
      class: 'grip', type: 'button', title: S.drag_handle, 'aria-label': shown(entry) + ': ' + S.drag_handle,
    }, ico('grip'));
    grip.addEventListener('pointerdown', function (e) { drag.start(e, entry); });
    grip.addEventListener('keydown', function (e) {
      if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
      e.preventDefault();
      if (!st.listing) return;
      const entries = st.listing.entries;
      const at = entries.indexOf(entry);
      const before = e.key === 'ArrowUp' ? entries[at - 1] : entries[at + 2];
      if (e.key === 'ArrowUp' ? at <= 0 : at >= entries.length - 1) return;
      if (!moveEntry(entry.name, before ? before.name : null)) return;
      st.page = Math.floor(entries.indexOf(entry) / pageSize());
      renderFiles();
      const rows = document.querySelectorAll('.list .row[data-name]');
      for (let i = 0; i < rows.length; i++) {
        if (rows[i].dataset.name === entry.name) rows[i].querySelector('.grip').focus();
      }
    });
    return grip;
  }

  // The checkbox in the list header: ticks or clears every row at once.
  let headCheck = null;

  // Everything that can be ticked: the permanent folder cannot.
  function selectableEntries() {
    return pageEntries().filter(function (e) { return !isProtected(st.path, e); });
  }

  function syncHeadCheck() {
    if (!headCheck) return;
    const all = selectableEntries();
    const chosen = all.filter(function (e) { return st.sel.has(e.name); }).length;
    headCheck.checked = all.length > 0 && chosen === all.length;
    headCheck.indeterminate = chosen > 0 && chosen < all.length;
  }

  // Brings the rows, the header checkbox and the bar in line with st.sel.
  function applySelection() {
    document.querySelectorAll('.list .row[data-name]').forEach(function (row) {
      const on = st.sel.has(row.dataset.name);
      row.classList.toggle('selected', on);
      const box = row.querySelector('.check');
      if (box) box.checked = on;
    });
    syncHeadCheck();
    renderBar();
  }

  // ------------------------------------------------------------------ search
  // The box in the header finds files and folders by name in the whole
  // storage while the person types. A found recording can be listened to
  // right in the list; "Go to folder" opens the folder and points at the
  // file there.
  const SEARCH_MIN = 2;      // characters before a search starts
  const SEARCH_DELAY = 250;  // quiet milliseconds after the last key

  // Points at the row the person came for: scrolls to it and lights it up.
  function flashRow() {
    const want = st.flash;
    st.flash = null;
    if (!want || want.dir !== st.path) return;
    const rows = document.querySelectorAll('#main .row');
    for (let i = 0; i < rows.length; i++) {
      if (rows[i].dataset.name !== want.name) continue;
      rows[i].scrollIntoView({ block: 'center' });
      rows[i].classList.remove('flash');
      void rows[i].offsetWidth; // lets the animation start again
      rows[i].classList.add('flash');
      return;
    }
  }

  const search = (function () {
    const audio = new Audio();
    audio.preload = 'none';
    let top = null;
    let wrap = null;
    let input = null;
    let panel = null;
    let clearBtn = null;
    let timer = null;
    let token = 0;       // only the answer to the latest question is drawn
    let asked = '';      // the query the panel shows the answer to
    let playing = null;  // path of the recording that is being listened to

    function isOpen() {
      return !!panel && !panel.hidden;
    }

    function paintProgress() {
      if (!panel || playing === null) return;
      const rows = panel.querySelectorAll('.hit.playing .hit-progress');
      const part = audio.duration ? 100 * audio.currentTime / audio.duration : 0;
      for (let i = 0; i < rows.length; i++) rows[i].style.width = part + '%';
    }

    function paintPlaying() {
      if (!panel) return;
      const rows = panel.querySelectorAll('.hit');
      for (let i = 0; i < rows.length; i++) {
        const row = rows[i];
        const on = row.dataset.path === playing;
        row.classList.toggle('playing', on);
        const sounding = on && !audio.paused;
        const btn = row.querySelector('.hit-play');
        if (btn && btn.dataset.sounding !== String(sounding)) {
          const label = sounding ? S.player_pause : S.player_play;
          btn.dataset.sounding = String(sounding);
          btn.textContent = '';
          btn.appendChild(ico(sounding ? 'pause' : 'play'));
          btn.title = label;
          btn.setAttribute('aria-label', label + ': ' + row.dataset.shown);
        }
        if (!on) row.querySelector('.hit-progress').style.width = '0';
      }
      paintProgress();
    }

    // Stops the recording that is listened to from the list.
    function quiet() {
      if (playing === null) return;
      playing = null;
      audio.pause();
      audio.removeAttribute('src');
      audio.load();
      paintPlaying();
    }

    audio.addEventListener('play', paintPlaying);
    audio.addEventListener('pause', paintPlaying);
    audio.addEventListener('timeupdate', paintProgress);
    audio.addEventListener('ended', function () {
      playing = null;
      paintPlaying();
    });
    audio.addEventListener('error', function () {
      if (playing === null) return;
      playing = null;
      paintPlaying();
      toast(S.player_error, 'error');
    });

    function listen(hit) {
      if (playing === hit.path) {
        if (audio.paused) audio.play().catch(function () { /* shown by the error event */ });
        else audio.pause();
        return;
      }
      player.hush(); // the player of the open folder gives way
      playing = hit.path;
      audio.src = fileUrl(hit.path);
      audio.play().catch(function () { /* shown by the error event */ });
      paintPlaying();
    }

    function hide() {
      if (!panel) return;
      panel.hidden = true;
      top.classList.remove('search-open');
      quiet();
    }

    function show() {
      panel.hidden = false;
      top.classList.add('search-open');
    }

    // Closes the list and, on a phone, the row of the search box as well.
    function close() {
      if (!panel) return;
      hide();
      top.classList.remove('searching');
      input.blur();
    }

    function clear() {
      clearTimeout(timer);
      token++;
      asked = '';
      input.value = '';
      clearBtn.hidden = true;
      panel.textContent = '';
      hide();
      input.focus();
    }

    // Opens the folder of what was found; a file is pointed at there.
    function go(hit) {
      const folder = hit.dir ? hit.path : hit.folder;
      close();
      st.flash = hit.dir ? null : { dir: folder, name: hit.name };
      if (st.view === 'files' && st.path === folder && st.listing) renderFiles(); // turns to the page the file is on
      else location.hash = pathHash(folder);
    }

    // The name with the words of the query marked in it.
    function marked(text, words) {
      const lower = text.toLowerCase();
      if (lower.length !== text.length) return [text];
      const cover = new Array(text.length).fill(false);
      words.forEach(function (word) {
        for (let at = lower.indexOf(word); at >= 0; at = lower.indexOf(word, at + word.length)) {
          for (let i = at; i < at + word.length; i++) cover[i] = true;
        }
      });
      const out = [];
      let from = 0;
      for (let i = 1; i <= text.length; i++) {
        if (i < text.length && cover[i] === cover[from]) continue;
        const piece = text.slice(from, i);
        out.push(cover[from] ? h('mark', { text: piece }) : piece);
        from = i;
      }
      return out;
    }

    function note(text) {
      return h('div', { class: 'search-note', text: text });
    }

    function render(query, data) {
      panel.textContent = '';
      show();
      if (playing !== null && !data.hits.some(function (hit) { return hit.path === playing; })) quiet();
      if (!data.hits.length) {
        panel.appendChild(note(S.search_none));
        return;
      }
      const words = query.toLowerCase().split(' ').filter(Boolean);
      const list = h('div', { class: 'hits', role: 'list' });
      data.hits.forEach(function (hit) {
        const name = hit.label || hit.name;
        const where = [S.app_title].concat(hit.trail).join(' / ');
        const row = h('div', { class: 'hit', role: 'listitem' });
        row.dataset.path = hit.path;
        row.dataset.shown = name;
        const link = h('a', { class: 'hit-name', href: pathHash(hit.dir ? hit.path : hit.folder), title: name },
          marked(name, hit.marks ? hit.marks.map(function (part) { return part.toLowerCase(); }) : words));
        link.addEventListener('click', function (e) {
          // Ctrl, Shift or the middle button open the folder in a new tab as usual.
          if (e.ctrlKey || e.metaKey || e.shiftKey || e.button !== 0) return;
          e.preventDefault();
          go(hit);
        });
        row.appendChild(h('span', { class: 'hit-icon' }, ico('t_' + hit.kind, 'ft ft-' + hit.kind)));
        row.appendChild(h('span', { class: 'hit-text' }, link,
          hit.title ? h('span', { class: 'caption', text: hit.title }) : null,
          h('span', { class: 'hit-where', text: hit.dir ? where : where + ' · ' + fmtSize(hit.size) })));
        const tools = h('span', { class: 'hit-tools' });
        if (hit.kind === 'audio') {
          tools.appendChild(h('button', { class: 'icon-btn hit-play', type: 'button', onclick: function () { listen(hit); } }));
        }
        tools.appendChild(h('button', {
          class: 'btn hit-go', type: 'button', title: S.search_go, 'aria-label': S.search_go + ': ' + name,
          onclick: function () { go(hit); },
        }, ico('t_folder'), h('span', { class: 'hit-go-text', text: S.search_go })));
        row.appendChild(tools);
        row.appendChild(h('span', { class: 'hit-progress' }));
        list.appendChild(row);
      });
      panel.appendChild(list);
      if (data.partial) panel.appendChild(note(S.search_partial));
      else if (data.total > data.hits.length) panel.appendChild(note(t('search_more', { shown: data.hits.length, total: data.total })));
      paintPlaying();
    }

    function ask() {
      clearTimeout(timer);
      const query = input.value.trim().split(' ').filter(Boolean).join(' ');
      if (query.length < SEARCH_MIN) {
        token++;
        asked = '';
        panel.textContent = '';
        hide();
        return;
      }
      if (query === asked) {
        if (!isOpen()) show();
        return;
      }
      const mine = ++token;
      api('GET', '/api/search?q=' + encodeURIComponent(query)).then(function (data) {
        if (mine !== token || !panel) return;
        asked = query;
        render(query, data);
      }, function (e) {
        if (mine !== token || !panel) return;
        asked = '';
        panel.textContent = '';
        panel.appendChild(note(errText(e)));
        show();
      });
    }

    // Arrow keys walk through what was found.
    function step(from, by) {
      const names = Array.prototype.slice.call(panel.querySelectorAll('.hit-name'));
      const at = names.indexOf(from) + by;
      if (at < 0) input.focus();
      else if (at < names.length) names[at].focus();
    }

    // Clicks beside the box and a move to another page close the list.
    document.addEventListener('pointerdown', function (e) {
      if (!wrap || !isOpen() || wrap.contains(e.target)) return;
      hide();
    });
    window.addEventListener('hashchange', function () {
      if (panel) close();
    });

    return {
      quiet: quiet,
      // Builds the box for the header: the button that opens it on a phone,
      // and the box itself.
      mount: function (header) {
        top = header;
        token++;
        asked = '';
        playing = null;
        input = h('input', {
          class: 'input search-input', type: 'text', name: 'search', inputmode: 'search', enterkeyhint: 'search',
          placeholder: S.search_placeholder, 'aria-label': S.search_label, maxlength: '100',
          autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false',
        });
        clearBtn = h('button', {
          class: 'icon-btn search-clear', type: 'button', title: S.search_clear, 'aria-label': S.search_clear, hidden: true,
          onclick: clear,
        }, ico('close'));
        panel = h('div', { class: 'search-panel', hidden: true });
        wrap = h('div', { class: 'search', role: 'search' },
          h('div', { class: 'search-box' }, ico('search', 'search-ico'), input, clearBtn, panel));
        const opener = h('button', {
          class: 'icon-btn search-toggle', type: 'button', title: S.search_label, 'aria-label': S.search_label,
          onclick: function () {
            if (top.classList.toggle('searching')) input.focus();
            else close();
          },
        }, ico('search'));
        input.addEventListener('input', function () {
          clearBtn.hidden = input.value === '';
          clearTimeout(timer);
          timer = setTimeout(ask, SEARCH_DELAY);
        });
        input.addEventListener('focus', function () {
          if (asked && panel.childNodes.length) show();
        });
        input.addEventListener('keydown', function (e) {
          if (e.key === 'Enter') {
            ask();
          } else if (e.key === 'Escape') {
            if (isOpen()) hide();
            else if (input.value) clear();
            else close();
          } else if (e.key === 'ArrowDown' && isOpen()) {
            const first = panel.querySelector('.hit-name');
            if (first) {
              e.preventDefault();
              first.focus();
            }
          }
        });
        panel.addEventListener('keydown', function (e) {
          const name = e.target.closest('.hit') && e.target.closest('.hit').querySelector('.hit-name');
          if (e.key === 'Escape') {
            hide();
            input.focus();
          } else if (name && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
            e.preventDefault();
            step(name, e.key === 'ArrowDown' ? 1 : -1);
          }
        });
        return { opener: opener, box: wrap };
      },
    };
  })();

  // ------------------------------------------------------------ audio player
  // Shown above the list of a folder that holds audio files (a stray text
  // file or two does not matter). The <audio> element lives outside the page,
  // so redrawing the list does not interrupt the sound. The place where a
  // person stopped is kept on the server per person, not in the browser.

  const PLAYER_MAX_OTHER = 2;   // files of other kinds tolerated in an "audio folder"
  const PLAYER_SAVE_MS = 10000; // how often the position is sent while playing

  const player = (function () {
    const audio = new Audio();
    audio.preload = 'metadata';
    let dir = null;      // folder the player belongs to; null while it is off
    let tracks = [];     // audio entries in the order of the list
    let index = 0;
    let startAt = 0;     // second to jump to once the file is loaded
    let touched = false; // the person played or moved something: worth saving
    let lastSave = 0;
    let ui = null;       // elements of the card that is on the page now
    let seeking = false;
    let failed = false;
    let askToken = 0;

    function current() {
      return tracks[index] || null;
    }

    function trackTitle(entry) {
      return entry.title || shown(entry).replace(/\.[^.]+$/, '');
    }

    function clock(seconds) {
      if (!isFinite(seconds) || seconds < 0) return '–:––';
      const total = Math.floor(seconds);
      const hours = Math.floor(total / 3600);
      const minutes = Math.floor((total % 3600) / 60);
      const two = function (n) { return ('0' + n).slice(-2); };
      return (hours ? hours + ':' + two(minutes) : minutes) + ':' + two(total % 60);
    }

    function position() {
      return startAt > 0 ? startAt : (audio.currentTime || 0);
    }

    function isPlaying() {
      return !audio.paused && !audio.ended;
    }

    function paint() {
      if (!ui) return;
      const entry = current();
      const playing = isPlaying();
      ui.title.textContent = entry ? trackTitle(entry) : '';
      ui.count.textContent = t('player_count', { n: index + 1, total: tracks.length });
      ui.play.textContent = '';
      ui.play.appendChild(ico(playing ? 'pause' : 'play'));
      ui.play.title = playing ? S.player_pause : S.player_play;
      ui.play.setAttribute('aria-label', ui.play.title);
      ui.prev.disabled = index === 0 && position() < 1;
      ui.next.disabled = index >= tracks.length - 1;
      const duration = audio.duration;
      const known = isFinite(duration) && duration > 0;
      if (!seeking) {
        ui.seek.max = String(known ? Math.floor(duration) : Math.max(1, Math.ceil(position())));
        ui.seek.value = String(Math.floor(position()));
        ui.time.textContent = clock(position()) + ' / ' + clock(known ? duration : NaN);
      }
      ui.note.textContent = failed ? S.player_error : '';
    }

    function markRow() {
      const name = dir !== null && dir === st.path && current() ? current().name : null;
      document.querySelectorAll('.list .row[data-name]').forEach(function (row) {
        row.classList.toggle('playing', row.dataset.name === name);
      });
    }

    function mediaInfo() {
      const entry = current();
      if (!entry || !('mediaSession' in navigator) || !window.MediaMetadata) return;
      navigator.mediaSession.metadata = new MediaMetadata({
        title: trackTitle(entry),
        album: dir ? dir.split('/').pop() : S.root_name,
      });
    }

    function load(i, second, autoplay) {
      index = i;
      startAt = second > 0 ? second : 0;
      failed = false;
      const entry = current();
      if (!entry) return;
      audio.src = fileUrl(joinPath(dir, entry.name));
      if (autoplay) audio.play().catch(function () { /* shown by the error event */ });
      paint();
      markRow();
      mediaInfo();
    }

    // `leaving` uses a beacon: the only request a closing page still sends.
    function save(leaving) {
      const entry = current();
      if (dir === null || !entry || !touched) return;
      lastSave = Date.now();
      const body = { dir: dir, file: entry.name, position: Math.floor(position()) };
      if (leaving && navigator.sendBeacon) {
        navigator.sendBeacon('/api/listen', new Blob([JSON.stringify(body)], { type: 'application/json' }));
      } else {
        api('POST', '/api/listen', body).catch(function () { /* the next save will do */ });
      }
    }

    function toggle() {
      touched = true;
      if (audio.paused) audio.play().catch(function () { /* shown by the error event */ });
      else audio.pause();
    }

    function goPrev() {
      touched = true;
      const playing = isPlaying();
      // Like every player: first back to the start of the file, then one file back.
      if (position() > 5 || index === 0) load(index, 0, playing);
      else load(index - 1, 0, playing);
      save();
    }

    function goNext() {
      if (index >= tracks.length - 1) return;
      touched = true;
      load(index + 1, 0, isPlaying());
      save();
    }

    function seekTo(second) {
      touched = true;
      if (audio.readyState === 0) startAt = second;
      else audio.currentTime = second;
      paint();
      save();
    }

    audio.addEventListener('loadedmetadata', function () {
      if (startAt > 0) {
        const second = Math.min(startAt, Math.max(0, audio.duration - 1));
        startAt = 0;
        audio.currentTime = second;
      }
      paint();
    });
    audio.addEventListener('timeupdate', function () {
      paint();
      if (isPlaying() && Date.now() - lastSave > PLAYER_SAVE_MS) save();
    });
    audio.addEventListener('durationchange', paint);
    audio.addEventListener('play', function () {
      search.quiet(); // one sound at a time
      paint();
    });
    audio.addEventListener('pause', function () {
      paint();
      if (!audio.ended) save();
    });
    audio.addEventListener('ended', function () {
      if (index < tracks.length - 1) {
        load(index + 1, 0, true);
      } else {
        // The last file is over: next time the folder starts from the top.
        load(0, 0, false);
      }
      save();
    });
    audio.addEventListener('error', function () {
      if (dir === null) return;
      failed = true;
      paint();
    });

    if ('mediaSession' in navigator) {
      const on = function (action, handler) {
        try { navigator.mediaSession.setActionHandler(action, handler); } catch (e) { /* not supported */ }
      };
      on('play', function () { if (dir !== null) toggle(); });
      on('pause', function () { if (dir !== null) toggle(); });
      on('previoustrack', function () { if (dir !== null) goPrev(); });
      on('nexttrack', function () { if (dir !== null) goNext(); });
    }

    window.addEventListener('pagehide', function () { save(true); });
    document.addEventListener('visibilitychange', function () { if (document.hidden) save(true); });

    function buildCard(host) {
      const play = h('button', { class: 'player-play', type: 'button', onclick: toggle });
      const prev = h('button', { class: 'icon-btn', type: 'button', title: S.player_prev, 'aria-label': S.player_prev, onclick: goPrev }, ico('skip_prev'));
      const next = h('button', { class: 'icon-btn', type: 'button', title: S.player_next, 'aria-label': S.player_next, onclick: goNext }, ico('skip_next'));
      const seek = h('input', { class: 'player-seek', type: 'range', min: '0', max: '1', step: '1', value: '0', 'aria-label': S.player_seek });
      const title = h('div', { class: 'player-title' });
      const count = h('div', { class: 'player-count' });
      const time = h('div', { class: 'player-time' });
      const note = h('div', { class: 'player-note' });
      seek.addEventListener('input', function () {
        seeking = true;
        time.textContent = clock(Number(seek.value)) + ' / ' + clock(audio.duration);
      });
      seek.addEventListener('change', function () {
        seeking = false;
        seekTo(Number(seek.value));
      });
      host.appendChild(h('div', { class: 'player' },
        h('div', { class: 'player-buttons' }, prev, play, next),
        h('div', { class: 'player-body' },
          h('div', { class: 'player-line' }, title, count),
          seek,
          h('div', { class: 'player-line' }, time, note))));
      ui = { play: play, prev: prev, next: next, seek: seek, title: title, count: count, time: time, note: note };
    }

    function stop() {
      if (dir === null) return;
      save();
      askToken++;
      audio.pause();
      audio.removeAttribute('src');
      audio.load();
      dir = null;
      tracks = [];
      index = 0;
      startAt = 0;
      ui = null;
      markRow();
    }

    // Called on every redraw of a folder. Puts the card on the page when the
    // folder is an "audio folder" and keeps a running playback untouched.
    function mount(host, path, entries) {
      const files = entries.filter(function (e) { return !e.dir; });
      const audios = files.filter(function (e) { return e.kind === 'audio'; });
      const others = files.length - audios.length;
      ui = null;
      seeking = false;
      if (!audios.length || others > PLAYER_MAX_OTHER || others > audios.length) {
        if (dir === path) stop();
        return;
      }
      if (dir === path) {
        const name = current() ? current().name : null;
        tracks = audios;
        const i = tracks.findIndex(function (e) { return e.name === name; });
        buildCard(host);
        if (i < 0) load(0, 0, false); // the file that was playing is gone
        else index = i;
        paint();
        markRow();
        return;
      }
      stop();
      dir = path;
      tracks = audios;
      touched = false;
      buildCard(host);
      load(0, 0, false);
      const token = ++askToken;
      api('GET', '/api/listen?dir=' + encodeURIComponent(path)).then(function (saved) {
        if (token !== askToken || dir !== path || touched || !saved.file) return;
        const i = tracks.findIndex(function (e) { return e.name === saved.file; });
        if (i >= 0) load(i, saved.position, false);
      }, function () { /* no saved place: start from the top */ });
    }

    return {
      mount: mount,
      stop: stop,
      dir: function () { return dir; },
      // Pauses the playback when something else is about to sound.
      hush: function () {
        if (dir !== null && !audio.paused) audio.pause();
      },
      // Plays this file of the open folder; false when the player is not on.
      playName: function (name) {
        if (dir === null || dir !== st.path) return false;
        const i = tracks.findIndex(function (e) { return e.name === name; });
        if (i < 0) return false;
        touched = true;
        if (i === index) toggle();
        else { load(i, 0, true); save(); }
        return true;
      },
    };
  })();

  function selectedEntries() {
    return st.listing.entries.filter(function (e) { return st.sel.has(e.name); });
  }

  // Toolbar, or the selection bar while something is ticked.
  function renderBar() {
    barHost.textContent = '';
    if (st.sel.size) {
      const chosen = selectedEntries();
      const single = chosen.length === 1 ? chosen[0] : null;
      barHost.appendChild(h('div', { class: 'bar selection' },
        h('button', { class: 'icon-btn', type: 'button', title: S.clear_selection, 'aria-label': S.clear_selection, onclick: clearSelection }, ico('close')),
        h('span', { class: 'bar-count', text: t('selected', { n: chosen.length }) }),
        h('span', { class: 'grow' }),
        single && !single.dir ? barButton('download', S.act_download, function () { download(joinPath(st.path, single.name)); }) : null,
        can(P.MOVE) ? barButton('move', S.act_move, function () { moveItems(chosen); }) : null,
        can(P.DELETE) ? barButton('trash', S.act_delete, function () { deleteItems(chosen); }, 'danger') : null));
      return;
    }
    const bar = h('div', { class: 'bar' });
    if (can(P.UPLOAD)) {
      bar.appendChild(h('button', { class: 'btn primary', type: 'button', onclick: function () { fileInput.click(); } },
        ico('upload'), h('span', { text: S.upload })));
    }
    if (can(P.MKDIR)) {
      bar.appendChild(h('button', { class: 'btn new-folder-btn', type: 'button', title: S.new_folder, onclick: function () { newFolder(st.path, loadFiles); } },
        ico('folder_plus'), h('span', { class: 'btn-text', text: S.new_folder })));
    }
    // How this person sees this folder: their own order, subfolders as a tree.
    const view = st.listing && st.listing.view;
    if (view && st.listing.entries.length) {
      const toggle = function (icon, text, tip, on, cls, onclick) {
        return h('button', {
          class: 'btn compact view-toggle ' + cls + (on ? ' on' : ''), type: 'button', title: tip,
          'aria-pressed': on ? 'true' : 'false', onclick: onclick,
        }, ico(icon), h('span', { class: 'btn-text', text: text }));
      };
      bar.appendChild(h('span', { class: 'grow' }));
      if (st.listing.entries.length > 1) {
        bar.appendChild(toggle('grip', S.own_order, S.own_order_title, view.custom, 'own-toggle', function () { setOwnOrder(!view.custom); }));
      }
      if (view.tree || st.listing.entries.some(function (e) { return e.dir; })) {
        bar.appendChild(toggle('tree', S.tree_view, S.tree_view_title, view.tree, 'tree-toggle', function () { setTree(!view.tree); }));
      }
    }
    if (bar.childNodes.length) barHost.appendChild(bar);
  }

  function barButton(icon, text, onclick, cls) {
    return h('button', { class: 'btn compact' + (cls ? ' ' + cls : ''), type: 'button', title: text, onclick: onclick },
      ico(icon), h('span', { class: 'btn-text', text: text }));
  }

  function clearSelection() {
    st.sel.clear();
    applySelection();
  }

  function renderRow(entry) {
    const path = joinPath(st.path, entry.name);
    const fixed = isProtected(st.path, entry);
    const row = h('div', { class: 'row' + (st.sel.has(entry.name) ? ' selected' : ''), role: 'listitem' });
    row.dataset.name = entry.name;

    const check = h('span', { class: 'c-check' });
    if (!fixed && (can(P.MOVE) || can(P.DELETE))) {
      const box = h('input', { class: 'check', type: 'checkbox', 'aria-label': S.select_item + ': ' + shown(entry) });
      box.checked = st.sel.has(entry.name);
      // Shift + click ticks (or clears) everything between this row and the
      // row clicked before, the way spreadsheets and file managers do.
      box.addEventListener('mousedown', function (e) { if (e.shiftKey) e.preventDefault(); });
      box.addEventListener('click', function (e) {
        const anchor = st.anchor;
        st.anchor = entry.name;
        if (!e.shiftKey || !anchor || anchor === entry.name) return;
        const names = selectableEntries().map(function (x) { return x.name; });
        const from = names.indexOf(anchor);
        const to = names.indexOf(entry.name);
        if (from < 0 || to < 0) return;
        names.slice(Math.min(from, to), Math.max(from, to) + 1).forEach(function (name) {
          if (box.checked) st.sel.add(name);
          else st.sel.delete(name);
        });
        applySelection();
      });
      box.addEventListener('change', function () {
        if (box.checked) st.sel.add(entry.name);
        else st.sel.delete(entry.name);
        row.classList.toggle('selected', box.checked);
        syncHeadCheck();
        renderBar();
      });
      check.appendChild(box);
    }
    row.appendChild(check);

    row.appendChild(h('span', { class: 'c-icon' }, ico('t_' + entry.kind, 'ft ft-' + entry.kind)));
    if (ownOrder(st.listing)) check.insertBefore(gripCell(entry), check.firstChild);

    const link = h('a', { class: 'name', href: entry.dir ? pathHash(path) : fileUrl(path), text: shown(entry) });
    link.addEventListener('click', function (e) {
      // Ctrl, Shift or the middle button open the item in a new tab as usual.
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.button !== 0) return;
      e.preventDefault();
      openEntry(entry);
    });
    // A folder: the size of everything in it, once it is counted.
    const size = entry.dir && entry.size == null ? null : fmtSize(entry.size);
    const sub = entry.dir ? S.folder_label + (size ? ' · ' + size : '') : size;
    row.appendChild(h('span', { class: 'c-name' },
      h('span', { class: 'name-line' }, link,
        entry.kind === 'unknown'
          ? h('button', {
            class: 'info-btn', type: 'button', title: S.unknown_btn, 'aria-label': S.unknown_btn,
            onclick: function () { openUnknownInfo(entry); },
          }, 'i')
          : null,
        entry.via ? h('span', { class: 'via-chip', title: t('via_title', { name: entry.via }), text: entry.via }) : null,
        privateChip(entry),
        countChip(entry)),
      entry.title ? h('span', { class: 'caption', text: entry.title }) : null,
      h('span', { class: 'sub', text: sub + ' · ' + fmtDate(entry.mtime) })));

    row.appendChild(h('span', { class: 'c-size', text: size || '—' }));
    row.appendChild(h('span', { class: 'c-date', text: fmtDate(entry.mtime) }));
    row.appendChild(h('span', { class: 'c-more' },
      h('button', {
        class: 'icon-btn', type: 'button', title: S.actions, 'aria-label': S.actions + ': ' + shown(entry),
        onclick: function (e) { entryMenu(e.currentTarget, entry); },
      }, ico('more'))));
    return row;
  }

  function entryMenu(anchor, entry) {
    const path = joinPath(st.path, entry.name);
    const fixed = isProtected(st.path, entry);
    openMenu(anchor, [
      { icon: 'open', text: S.act_open, action: function () { openEntry(entry); } },
      !entry.dir && { icon: 'download', text: S.act_download, action: function () { download(path); } },
      entry.kind === 'video' && { icon: 'link', text: S.act_copy_link, action: function () { copyLink(path); } },
      { icon: 'info', text: S.act_props, action: function () { openProps(entry, st.path); } },
      !fixed && can(P.RENAME) && { icon: 'edit', text: S.act_rename, action: function () { renameEntry(entry); } },
      !fixed && can(P.MOVE) && { icon: 'move', text: S.act_move, action: function () { moveItems([entry]); } },
      !fixed && can(P.DELETE) && { icon: 'trash', text: S.act_delete, danger: true, action: function () { deleteItems([entry]); } },
    ]);
  }

  function openEntry(entry) {
    const path = joinPath(st.path, entry.name);
    if (entry.dir) {
      location.hash = pathHash(path);
    } else if (entry.kind === 'image') {
      openImage(entry);
    } else if (entry.kind === 'video') {
      openVideo(entry);
    } else if (entry.kind === 'audio' && player.playName(entry.name)) {
      // played by the player above the list
    } else if (entry.kind === 'text' || entry.kind === 'code' || entry.kind === 'pdf' || entry.kind === 'audio') {
      window.open(fileUrl(path), '_blank', 'noopener');
    } else {
      download(path);
    }
  }

  function download(path) {
    const a = h('a', { href: fileUrl(path, true), download: '' });
    document.body.appendChild(a);
    a.click();
    a.remove();
  }

  async function copyLink(path) {
    let url;
    try {
      url = location.origin + (await api('GET', '/api/link?path=' + encodeURIComponent(path))).url;
    } catch (e) {
      toast(errText(e), 'error');
      return;
    }
    if (await copyText(url)) {
      toast(S.link_copied);
      return;
    }
    const input = h('input', { class: 'input', type: 'text', readonly: true, value: url, 'data-autofocus': '1', 'data-select': 'all' });
    modal({
      title: S.link_title,
      body: [h('p', { class: 'modal-text', text: S.link_manual }), input, h('p', { class: 'field-hint', text: S.link_note })],
    });
  }

  function newFolder(dir, after) {
    const input = h('input', { class: 'input', type: 'text', maxlength: '200', autocomplete: 'off', 'data-autofocus': '1' });
    modal({
      title: S.new_folder_title,
      body: field(S.new_folder_label, input, S.new_folder_hint),
      okText: S.create,
      submit: async function () {
        const name = input.value.trim();
        if (!name) return false;
        await api('POST', '/api/mkdir', { dir: dir, name: name });
      },
      done: after,
    });
  }

  function renameEntry(entry) {
    const input = h('input', {
      class: 'input', type: 'text', maxlength: entry.dir ? '200' : '255', autocomplete: 'off', value: shown(entry),
      'data-autofocus': '1', 'data-select': entry.dir ? 'all' : 'stem',
    });
    modal({
      title: S.rename_title,
      body: field(S.rename_label, input, entry.dir ? S.rename_folder_hint : null),
      okText: S.act_rename,
      submit: async function () {
        const name = input.value.trim();
        if (!name) return false;
        if (name !== shown(entry)) await api('POST', '/api/rename', { path: joinPath(st.path, entry.name), name: name });
      },
      done: function () {
        st.sel.delete(entry.name);
        loadFiles();
      },
    });
  }

  // Tells the outcome of an operation on several items.
  function reportBatch(result, doneKey) {
    if (!result.errors.length) {
      toast(t(doneKey, { n: result.done }));
      return;
    }
    const reason = S.errors[result.errors[0].error] || S.errors.unknown;
    toast(t('done_partial', { n: result.done, m: result.errors.length, reason: reason }), 'error');
  }

  async function deleteItems(entries) {
    const dir = st.path;
    const text = entries.length === 1
      ? t(entries[0].dir ? 'delete_one_dir' : 'delete_one', { name: shown(entries[0]) })
      : t('delete_many', { n: entries.length });
    const yes = await confirmDialog({ title: S.delete_title, text: text, okText: S.act_delete, danger: true });
    if (!yes) return;
    try {
      const result = await api('POST', '/api/delete', {
        paths: entries.map(function (e) { return joinPath(dir, e.name); }),
      });
      reportBatch(result, 'done_deleted');
    } catch (e) {
      toast(errText(e), 'error');
    }
    st.sel.clear();
    loadFiles();
  }

  async function moveItems(entries) {
    const dir = st.path;
    const paths = entries.map(function (e) { return joinPath(dir, e.name); });
    const blocked = entries.filter(function (e) { return e.dir; }).map(function (e) { return joinPath(dir, e.name); });
    const dest = await pickFolder({ title: S.move_title, okText: S.move_here, start: dir, blocked: blocked });
    if (dest === null) return;
    try {
      const result = await api('POST', '/api/move', { paths: paths, dest: dest });
      reportBatch(result, 'done_moved');
    } catch (e) {
      toast(errText(e), 'error');
    }
    st.sel.clear();
    loadFiles();
  }

  // Folder chooser: walk the tree, optionally make a new folder on the way.
  // Resolves with the chosen path, or null when cancelled.
  function pickFolder(opts) {
    return new Promise(function (resolve) {
      let current = opts.start || '';
      let chosen = null;
      const crumbsHost = h('div', { class: 'picker-crumbs' });
      const listHost = h('div', { class: 'picker-list' });

      async function load() {
        const drawCrumbs = function (labels) {
          crumbsHost.textContent = '';
          crumbsHost.appendChild(crumbs(current, function (target) { current = target; load(); }, labels));
        };
        drawCrumbs(null);
        listHost.textContent = '';
        listHost.appendChild(h('div', { class: 'muted pad', text: S.loading }));
        const path = current;
        try {
          const data = await api('GET', '/api/list?path=' + encodeURIComponent(path));
          if (path !== current) return;
          drawCrumbs(data.crumbs);
          const dirs = sortEntries(data.entries.filter(function (e) { return e.dir; }), path);
          listHost.textContent = '';
          if (!dirs.length) listHost.appendChild(h('div', { class: 'muted pad', text: S.move_no_folders }));
          dirs.forEach(function (entry) {
            const target = joinPath(path, entry.name);
            const isBlocked = (opts.blocked || []).some(function (b) { return b.toLowerCase() === target.toLowerCase(); });
            listHost.appendChild(h('button', {
              class: 'picker-row', type: 'button', disabled: isBlocked,
              onclick: function () { current = target; load(); },
            }, ico('t_folder', 'ft ft-folder'), h('span', { class: 'grow', text: shown(entry) }), privateChip(entry), ico('chev_right', 'small')));
          });
        } catch (e) {
          listHost.textContent = '';
          listHost.appendChild(h('div', { class: 'form-error pad', text: errText(e) }));
        }
      }

      modal({
        title: opts.title,
        cls: 'modal-picker',
        body: [crumbsHost, listHost],
        okText: opts.okText,
        extra: can(P.MKDIR)
          ? h('button', { class: 'btn', type: 'button', title: S.new_folder, onclick: function () { newFolder(current, load); } },
            ico('folder_plus'), h('span', { class: 'btn-text', text: S.new_folder }))
          : null,
        submit: async function () { chosen = current; },
        onClose: function () { resolve(chosen); },
      });
      load();
    });
  }

  // --------------------------------------------------------- properties

  function infoRow(label, value) {
    return h('div', { class: 'info-row' }, h('dt', { text: label }), h('dd', null, value));
  }

  function openProps(entry, dir) {
    const path = joinPath(dir, entry.name);
    const editable = can(P.META);
    const title = h('input', {
      class: 'input', type: 'text', maxlength: '200', value: entry.title || '',
      placeholder: editable ? S.props_caption_ph : '', disabled: !editable,
    });
    const desc = h('textarea', {
      class: 'input', rows: '4', maxlength: '5000',
      placeholder: editable ? S.props_desc_ph : '', disabled: !editable,
    });
    desc.value = entry.desc || '';

    const facts = h('dl', { class: 'info' });
    facts.appendChild(infoRow(S.props_type, entry.dir ? S.kinds.folder : S.kinds[entry.kind] + (entry.mime ? ' · ' + entry.mime : '')));
    if (entry.size != null) facts.appendChild(infoRow(S.props_size, fmtSize(entry.size) + (entry.size >= 1024 ? ' (' + entry.size.toLocaleString(S.locale) + ' ' + S.units[0] + ')' : '')));
    if (entry.dir && entry.files != null) facts.appendChild(infoRow(S.props_files, entry.files.toLocaleString(S.locale)));
    if (entry.label) facts.appendChild(infoRow(S.props_disk_name, entry.name));
    if (entry.ctime) facts.appendChild(infoRow(S.props_created, fmtDate(entry.ctime)));
    if (entry.mtime) facts.appendChild(infoRow(S.props_modified, fmtDate(entry.mtime)));
    if (!entry.dir) {
      facts.appendChild(infoRow(S.props_uploaded, entry.up_at ? fmtDate(entry.up_at) : '— (' + S.props_not_uploaded + ')'));
      if (entry.up_by) facts.appendChild(infoRow(S.props_uploaded_by, actorName(entry.up_by, entry.via)));
    }

    // A private folder: only its owner and the administrator see it.
    const lock = h('input', { type: 'checkbox', class: 'check' });
    lock.checked = !!entry.private;
    const lockRow = entry.dir && entry.can_private
      ? h('label', { class: 'private-row' }, lock,
        h('span', { class: 'private-text' },
          h('span', { class: 'private-title', text: S.private_label }),
          h('span', { class: 'field-hint', text: st.user.admin ? S.private_hint_admin : S.private_hint_user })))
      : null;

    modal({
      title: S.props_title,
      body: [
        h('div', { class: 'props-head' }, ico('t_' + entry.kind, 'ft ft-' + entry.kind + ' big'),
          h('div', { class: 'props-name', text: shown(entry) }), privateChip(entry)),
        field(S.props_caption, title),
        field(S.props_desc, desc),
        lockRow,
        facts,
      ],
      okText: S.save,
      submit: editable || lockRow
        ? async function () {
          if (editable) await api('POST', '/api/meta', { path: path, title: title.value, desc: desc.value });
          if (lockRow && lock.checked !== !!entry.private) await api('POST', '/api/private', { path: path, private: lock.checked });
        }
        : null,
      done: function () {
        toast(S.saved);
        if (st.view === 'files') loadFiles();
      },
    });
  }

  // The "i" button of a file whose type the server does not know.
  async function openUnknownInfo(entry) {
    const path = joinPath(st.path, entry.name);
    let probe;
    try {
      probe = await api('GET', '/api/probe?path=' + encodeURIComponent(path));
    } catch (e) {
      toast(errText(e), 'error');
      return;
    }
    const ext = probe.ext;
    let why;
    if (!ext) why = S.unknown_why_no_ext;
    else if (S.known_other[ext]) why = t('unknown_why_known', { ext: ext, what: S.known_other[ext] });
    else why = t('unknown_why_ext', { ext: ext });
    const looks = probe.sniff && S.sniff[probe.sniff]
      ? t('unknown_looks', { what: S.sniff[probe.sniff] })
      : S.unknown_looks_none;

    const todo = h('ul', { class: 'todo' });
    todo.appendChild(h('li', { text: S.unknown_do_download }));
    if (can(P.RENAME)) {
      todo.appendChild(h('li', { text: probe.sniff_ext ? t('unknown_do_rename', { ext: probe.sniff_ext }) : S.unknown_do_rename_any }));
    }
    if (can(P.META)) todo.appendChild(h('li', { text: S.unknown_do_describe }));

    const facts = h('dl', { class: 'info' });
    facts.appendChild(infoRow(S.unknown_ext, ext ? '.' + ext : S.unknown_no_ext));
    facts.appendChild(infoRow(S.unknown_mime, probe.mime));
    facts.appendChild(infoRow(S.unknown_size, fmtSize(probe.size)));

    modal({
      title: S.unknown_title,
      body: [
        h('div', { class: 'props-head' }, ico('t_unknown', 'ft ft-unknown big'), h('div', { class: 'props-name', text: shown(entry) })),
        facts,
        h('h3', { class: 'sub-title', text: S.unknown_why }),
        h('p', { class: 'modal-text', text: why }),
        h('p', { class: 'modal-text', text: looks }),
        h('h3', { class: 'sub-title', text: S.unknown_do }),
        todo,
      ],
      extra: h('button', { class: 'btn', type: 'button', onclick: function () { download(path); } },
        ico('download'), h('span', { text: S.act_download })),
    });
  }

  // ------------------------------------------------------------ viewers

  function viewerShell(titleEl, tools, stage, onClose) {
    const wrap = h('div', { class: 'overlay viewer' },
      h('div', { class: 'viewer-bar' }, titleEl, h('span', { class: 'grow' }), tools,
        h('button', { class: 'icon-btn light', type: 'button', title: S.close, 'aria-label': S.close, onclick: function () { closeOverlay(overlay); } }, ico('close'))),
      stage);
    const overlay = openOverlay(wrap, onClose);
    stage.addEventListener('click', function (e) { if (e.target === stage) closeOverlay(overlay); });
    return overlay;
  }

  // Photos open on the page, with arrows to the other photos of the folder.
  function openImage(entry) {
    const dir = st.path;
    const images = st.listing.entries.filter(function (e) { return e.kind === 'image'; });
    let index = Math.max(0, images.findIndex(function (e) { return e.name === entry.name; }));

    const title = h('div', { class: 'viewer-title' });
    const img = h('img', { class: 'viewer-media', alt: '' });
    const failed = h('div', { class: 'viewer-msg', hidden: true, text: S.view_image_failed });
    const save = h('a', { class: 'icon-btn light', title: S.act_download, 'aria-label': S.act_download, download: '' }, ico('download'));
    const prev = h('button', { class: 'viewer-nav prev', type: 'button', title: S.view_prev, 'aria-label': S.view_prev, onclick: function () { show(index - 1); } }, ico('chev_left'));
    const next = h('button', { class: 'viewer-nav next', type: 'button', title: S.view_next, 'aria-label': S.view_next, onclick: function () { show(index + 1); } }, ico('chev_right'));
    const stage = h('div', { class: 'viewer-stage' }, img, failed, prev, next);

    function show(i) {
      index = (i + images.length) % images.length;
      const item = images[index];
      const path = joinPath(dir, item.name);
      failed.hidden = true;
      img.hidden = false;
      img.src = fileUrl(path);
      title.textContent = item.title ? item.title + ' · ' + item.name : item.name;
      save.href = fileUrl(path, true);
      prev.hidden = next.hidden = images.length < 2;
    }
    img.addEventListener('error', function () {
      img.hidden = true;
      failed.hidden = false;
    });

    function onKey(e) {
      if (e.key === 'ArrowLeft') show(index - 1);
      else if (e.key === 'ArrowRight') show(index + 1);
    }
    document.addEventListener('keydown', onKey);

    // Swipe left or right on a touch screen.
    let touchX = null;
    stage.addEventListener('touchstart', function (e) { touchX = e.touches.length === 1 ? e.touches[0].clientX : null; }, { passive: true });
    stage.addEventListener('touchend', function (e) {
      if (touchX === null || images.length < 2) return;
      const dx = e.changedTouches[0].clientX - touchX;
      if (Math.abs(dx) > 60) show(index + (dx < 0 ? 1 : -1));
      touchX = null;
    }, { passive: true });

    viewerShell(title, save, stage, function () { document.removeEventListener('keydown', onKey); });
    show(index);
  }

  // Video plays in the page; seeking works through HTTP Range requests.
  function openVideo(entry) {
    const path = joinPath(st.path, entry.name);
    const title = h('div', { class: 'viewer-title', text: entry.title ? entry.title + ' · ' + shown(entry) : shown(entry) });
    const video = h('video', { class: 'viewer-media', controls: true, autoplay: true, playsinline: true, preload: 'metadata', src: fileUrl(path) });
    const failed = h('div', { class: 'viewer-msg', hidden: true, text: S.view_video_failed });
    video.addEventListener('error', function () {
      video.hidden = true;
      failed.hidden = false;
    });
    const tools = [
      h('button', { class: 'btn compact light', type: 'button', title: S.act_copy_link, onclick: function () { copyLink(path); } },
        ico('link'), h('span', { class: 'btn-text', text: S.act_copy_link })),
      h('a', { class: 'icon-btn light', title: S.act_download, 'aria-label': S.act_download, href: fileUrl(path, true), download: '' }, ico('download')),
    ];
    const stage = h('div', { class: 'viewer-stage' }, video, failed);
    viewerShell(title, tools, stage, function () {
      video.pause();
      video.removeAttribute('src');
      video.load();
    });
  }

  // ------------------------------------------------------------ uploads

  const uploads = (function () {
    const items = [];
    let seq = 0;
    let panel = null;
    let headText = null;
    let listEl = null;
    let collapsed = false;

    function mount() {
      if (panel) panel.remove();
      headText = h('span', { class: 'grow uploads-title' });
      listEl = h('div', { class: 'uploads-list' });
      panel = h('section', { class: 'uploads', hidden: true, 'aria-label': S.uploads_title },
        h('div', { class: 'uploads-head' },
          headText,
          h('button', { class: 'btn compact', type: 'button', text: S.uploads_clear, onclick: clearFinished }),
          h('button', {
            class: 'icon-btn', type: 'button', title: S.uploads_toggle, 'aria-label': S.uploads_toggle,
            onclick: function () {
              collapsed = !collapsed;
              panel.classList.toggle('collapsed', collapsed);
            },
          }, ico('chev_down'))),
        listEl);
      document.body.appendChild(panel);
      items.forEach(function (item) { listEl.appendChild(item.row); });
      refreshHead();
    }

    function active() {
      return items.filter(function (u) { return u.status === 'queued' || u.status === 'active'; }).length;
    }

    function refreshHead() {
      if (!panel) return;
      panel.hidden = items.length === 0;
      document.body.classList.toggle('has-uploads', items.length > 0);
      const finished = items.filter(function (u) { return u.status === 'done'; }).length;
      headText.textContent = active()
        ? t('uploads_progress', { done: finished, total: items.length })
        : t('uploads_done', { n: finished });
    }

    function add(files, dir) {
      if (!can(P.UPLOAD)) {
        toast(S.no_upload_rights, 'error');
        return;
      }
      files.forEach(function (file) {
        const item = { id: ++seq, file: file, dir: dir, status: 'queued', xhr: null, samples: [] };
        item.bar = h('div', { class: 'progress-fill' });
        item.state = h('div', { class: 'upload-state', text: S.upload_queued });
        item.button = h('button', {
          class: 'icon-btn', type: 'button', title: S.upload_cancel, 'aria-label': S.upload_cancel,
          onclick: function () { cancelOrRemove(item); },
        }, ico('close'));
        item.row = h('div', { class: 'upload' },
          h('div', { class: 'upload-main' },
            h('div', { class: 'upload-name', text: file.name, title: joinPath(dir, file.name) }),
            item.state,
            h('div', { class: 'progress' }, item.bar)),
          item.button);
        items.push(item);
        listEl.appendChild(item.row);
      });
      if (collapsed) {
        collapsed = false;
        panel.classList.remove('collapsed');
      }
      refreshHead();
      pump();
    }

    function pump() {
      while (items.filter(function (u) { return u.status === 'active'; }).length < PARALLEL_UPLOADS) {
        const next = items.find(function (u) { return u.status === 'queued'; });
        if (!next) break;
        start(next);
      }
    }

    function speedOf(item, loaded) {
      const now = Date.now();
      item.samples.push([now, loaded]);
      while (item.samples.length > 2 && now - item.samples[0][0] > 4000) item.samples.shift();
      const first = item.samples[0];
      const elapsed = (now - first[0]) / 1000;
      return elapsed > 0.3 ? (loaded - first[1]) / elapsed : 0;
    }

    function start(item) {
      item.status = 'active';
      item.row.classList.add('active');
      const xhr = new XMLHttpRequest();
      item.xhr = xhr;
      item.id = randomId();
      xhr.open('PUT', '/api/upload?dir=' + encodeURIComponent(item.dir) +
        '&name=' + encodeURIComponent(item.file.name) +
        '&mtime=' + Math.max(0, Math.floor(item.file.lastModified || 0)) + '&id=' + item.id);
      xhr.upload.addEventListener('progress', function (e) {
        if (!e.lengthComputable) return;
        item.sent = e.loaded;
        const percent = e.total ? Math.floor((e.loaded / e.total) * 100) : 100;
        item.bar.style.width = percent + '%';
        const speed = speedOf(item, e.loaded);
        item.state.textContent = percent + '%' +
          (speed > 0 ? ' · ' + fmtSize(speed) + S.per_second : '') +
          ' · ' + fmtSize(e.loaded) + ' / ' + fmtSize(e.total);
      });
      xhr.addEventListener('load', function () {
        let data = null;
        try {
          data = JSON.parse(xhr.responseText);
        } catch (e) { /* not JSON */ }
        if (xhr.status === 200 && data) {
          const saved = data.label || data.name;
          finish(item, 'done', saved === item.file.name ? S.upload_done : t('upload_done_renamed', { name: saved }));
          if (st.user && st.view === 'files' && st.path === item.dir) reloadSoon();
        } else {
          const code = data && data.error;
          if (xhr.status === 401 && code === 'auth') authLost();
          finish(item, 'error', S.errors[code] || S.errors.upload_failed);
        }
      });
      xhr.addEventListener('error', function () { explainBreak(item); });
      xhr.addEventListener('abort', function () { finish(item, 'canceled', S.upload_canceled); });
      xhr.send(item.file);
    }

    function randomId() {
      const bytes = new Uint8Array(12);
      crypto.getRandomValues(bytes);
      return Array.from(bytes, function (b) { return ('0' + b.toString(16)).slice(-2); }).join('');
    }

    // The browser reports every broken upload the same way ("error"), also
    // when the server refused the file and answered: an answer sent while the
    // file is still going out is lost. So the cause is worked out here:
    // 1. read the first and the last byte of the file again: a file the
    //    browser can no longer read (a phone attached by cable, a removed
    //    drive) fails, a lost connection does not;
    // 2. tell the server what was seen and ask what it knows about the upload.
    function explainBreak(item) {
      const file = item.file;
      const size = file.size;
      const percent = size ? Math.floor(((item.sent || 0) / size) * 100) : 0;
      let probe;
      try {
        probe = file.slice(0, 1).arrayBuffer().then(function () {
          return size > 1 ? file.slice(size - 1).arrayBuffer() : null;
        });
      } catch (e) {
        probe = Promise.reject(e);
      }
      probe.then(function () { return true; }, function () { return false; }).then(function (readable) {
        const report = {
          id: item.id, name: file.name, size: size, sent: item.sent || 0,
          readable: readable, mtime: file.lastModified || 0,
        };
        return api('POST', '/api/upload-failed', report).then(function (reply) {
          if (reply.error && reply.error !== 'upload_aborted') {
            // The server refused the file: show its reason.
            return S.errors[reply.error] || S.errors.upload_failed;
          }
          if (!readable) return t('upload_unreadable', { percent: percent });
          if (reply.known) return t('upload_lost', { percent: percent });
          return t('upload_not_received', { percent: percent });
        }, function () {
          return readable ? t('upload_no_server', { percent: percent }) : t('upload_unreadable', { percent: percent });
        });
      }).then(function (text) { finish(item, 'error', text); });
    }

    function finish(item, status, text) {
      if (item.status !== 'active' && item.status !== 'queued') return;
      item.status = status;
      item.xhr = null;
      item.row.classList.remove('active');
      item.row.classList.add(status);
      item.state.textContent = text;
      if (status === 'done') item.bar.style.width = '100%';
      item.button.title = S.close;
      refreshHead();
      pump();
    }

    function cancelOrRemove(item) {
      if (item.status === 'active') {
        item.xhr.abort();
      } else if (item.status === 'queued') {
        finish(item, 'canceled', S.upload_canceled);
      } else {
        item.row.remove();
        items.splice(items.indexOf(item), 1);
        refreshHead();
      }
    }

    function clearFinished() {
      items.slice().forEach(function (item) {
        if (item.status !== 'active' && item.status !== 'queued') {
          item.row.remove();
          items.splice(items.indexOf(item), 1);
        }
      });
      refreshHead();
    }

    function abortAll() {
      items.slice().forEach(function (item) {
        if (item.status === 'active') item.xhr.abort();
        else if (item.status === 'queued') finish(item, 'canceled', S.upload_canceled);
      });
      items.length = 0;
      if (panel) {
        panel.remove();
        panel = null;
      }
      document.body.classList.remove('has-uploads');
    }

    window.addEventListener('beforeunload', function (e) {
      if (active()) {
        e.preventDefault();
        e.returnValue = S.upload_leave;
      }
    });

    return { mount: mount, add: add, abortAll: abortAll };
  })();

  // Drag files from the desktop onto the page.
  const DROP_IDLE_MS = 1500;
  (function () {
    let depth = 0;
    let zone = null;

    function hasFiles(e) {
      return !!e.dataTransfer && Array.prototype.indexOf.call(e.dataTransfer.types || [], 'Files') >= 0;
    }

    function ready() {
      return !!st.user && st.view === 'files' && !overlays.length;
    }

    function hide() {
      depth = 0;
      clearTimeout(watchdog);
      if (zone) zone.hidden = true;
    }

    // The browser keeps sending "dragover" while something is dragged over
    // the page. When they stop and neither "drop" nor "dragleave" came (a
    // file dragged from a phone on a cable that Windows failed to hand over,
    // a drag cancelled by a system dialog), the overlay would stay forever.
    let watchdog = 0;
    function alive() {
      clearTimeout(watchdog);
      watchdog = setTimeout(hide, DROP_IDLE_MS);
    }

    window.addEventListener('dragenter', function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (!ready()) return;
      depth++;
      if (!zone) {
        zone = h('div', { class: 'dropzone', hidden: true }, h('div', { class: 'dropzone-box' }, ico('upload'), h('span', { text: S.drop_here })));
        document.body.appendChild(zone);
      }
      zone.hidden = false;
      alive();
    });
    window.addEventListener('dragover', function (e) {
      if (!hasFiles(e)) return;
      // Without this the browser would open the dropped file instead.
      e.preventDefault();
      e.dataTransfer.dropEffect = ready() && can(P.UPLOAD) ? 'copy' : 'none';
      if (zone && !zone.hidden) alive();
    });
    window.addEventListener('dragleave', function (e) {
      if (!hasFiles(e)) return;
      depth--;
      if (depth <= 0) hide();
    });
    window.addEventListener('drop', function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      hide();
      if (!ready()) return;
      if (!can(P.UPLOAD)) {
        toast(S.no_upload_rights, 'error');
        return;
      }
      const files = [];
      const folders = [];
      const list = e.dataTransfer.items;
      if (list && list.length && list[0].webkitGetAsEntry) {
        // The entries have to be taken now: after the event the browser
        // forgets what was dropped.
        for (let i = 0; i < list.length; i++) {
          if (list[i].kind !== 'file') continue;
          const fsEntry = list[i].webkitGetAsEntry();
          if (fsEntry && fsEntry.isDirectory) {
            folders.push(fsEntry);
            continue;
          }
          const file = list[i].getAsFile();
          if (file) files.push(file);
        }
      } else {
        Array.prototype.push.apply(files, e.dataTransfer.files);
      }
      const dir = st.path;
      if (files.length) uploads.add(files, dir);
      if (folders.length) {
        if (can(P.MKDIR)) uploadFolders(folders, dir);
        else toast(S.drop_folders_skipped, 'error');
      } else if (!files.length) {
        toast(S.drop_no_files, 'error');
      }
    });

    // A dropped folder arrives as a tree. The same tree is made on the
    // server (the names on disk are the server's choice), then every file
    // is uploaded into its folder.
    function readFolder(entry) {
      return new Promise(function (resolve) {
        const node = { name: entry.name, files: [], folders: [] };
        const reader = entry.createReader();
        const jobs = [];
        (function next() {
          // The browser hands out the entries of a folder in portions.
          reader.readEntries(function (batch) {
            if (!batch.length) {
              Promise.all(jobs).then(function () { resolve(node); });
              return;
            }
            batch.forEach(function (child) {
              if (child.isDirectory) {
                jobs.push(readFolder(child).then(function (sub) { node.folders.push(sub); }));
              } else {
                jobs.push(new Promise(function (done) {
                  child.file(function (file) { node.files.push(file); done(); }, function () { node.unread = true; done(); });
                }));
              }
            });
            next();
          }, function () {
            node.unread = true;
            Promise.all(jobs).then(function () { resolve(node); });
          });
        })();
      });
    }

    async function sendFolder(node, dir, report) {
      const made = await api('POST', '/api/mkdir', { dir: dir, name: node.name });
      const target = joinPath(dir, made.name);
      report.folders++;
      if (node.unread) report.unread = true;
      if (node.files.length) {
        report.files += node.files.length;
        uploads.add(node.files, target);
      }
      for (let i = 0; i < node.folders.length; i++) await sendFolder(node.folders[i], target, report);
    }

    async function uploadFolders(entries, dir) {
      const report = { folders: 0, files: 0, unread: false };
      try {
        const trees = await Promise.all(entries.map(readFolder));
        for (let i = 0; i < trees.length; i++) await sendFolder(trees[i], dir, report);
      } catch (err) {
        toast(errText(err), 'error');
      }
      if (report.folders) toast(t('drop_folders_made', { n: report.folders, files: report.files }));
      if (report.unread) toast(S.drop_folder_unread, 'error');
      if (st.view === 'files' && st.path === dir) loadFiles();
    }
  })();

  // ------------------------------------------------------ admin: journal

  function pageHead(title) {
    return h('div', { class: 'page-head' },
      h('a', { class: 'icon-btn', href: '#/', title: S.menu_files, 'aria-label': S.menu_files }, ico('chev_left')),
      h('h1', { text: title }));
  }

  function renderLog() {
    const main = mainEl('page');
    main.appendChild(pageHead(S.log_title));
    main.appendChild(h('p', { class: 'field-hint log-hint', text: S.log_keep_hint }));
    const table = h('div', { class: 'log card', hidden: true });
    table.appendChild(h('div', { class: 'log-row log-head' },
      h('span', { text: S.log_when }), h('span', { text: S.log_who }),
      h('span', { text: S.log_what }), h('span', { text: S.log_object })));
    const moreBtn = h('button', { class: 'btn', type: 'button', text: S.log_more, hidden: true, onclick: load });
    const status = h('div', { class: 'muted pad', text: S.loading });
    main.appendChild(table);
    main.appendChild(status);
    main.appendChild(h('div', { class: 'center' }, moreBtn));
    let before = 0;

    function detail(item) {
      if (item.action === 'rename') return t('log_renamed_to', { name: item.detail });
      if (item.action === 'move') return t('log_moved_to', { path: item.detail });
      if (item.action === 'upload') return fmtSize(item.detail);
      if (item.action === 'delete' && item.detail === 'dir') return S.log_folder;
      if (item.action === 'agent_add' || item.action === 'agent_remove') return item.detail;
      if (item.action === 'mailbox_on' || item.action === 'mailbox_off') return item.detail;
      if (item.action === 'mkdir' && item.detail) return t('log_shown_as', { name: item.detail });
      return '';
    }

    async function load() {
      moreBtn.disabled = true;
      let data;
      try {
        data = await api('GET', '/api/admin/log?before=' + before);
      } catch (e) {
        status.hidden = false;
        status.textContent = errText(e);
        return;
      }
      if (st.view !== 'log') return;
      status.hidden = true;
      if (data.items.length) table.hidden = false;
      if (!data.items.length && !before) {
        status.hidden = false;
        status.textContent = S.log_empty;
      }
      data.items.forEach(function (item) {
        before = item.id;
        const extra = detail(item);
        table.appendChild(h('div', { class: 'log-row' },
          h('span', { class: 'log-when', text: fmtDate(item.ts) }),
          h('span', { class: 'log-who' },
            h('span', { class: 'log-who-name', text: actorName(item.actor) }),
            item.via ? h('span', { class: 'log-via', text: t('via_only', { name: item.via }) }) : null),
          h('span', { class: 'log-what log-' + item.action, text: S.log_actions[item.action] || item.action }),
          h('span', { class: 'log-object' },
            h('span', { class: 'log-path', text: item.path }),
            extra ? h('span', { class: 'log-detail', text: extra }) : null)));
      });
      moreBtn.hidden = !data.more;
      moreBtn.disabled = false;
    }
    load();
  }

  // ----------------------------------------------------------- settings

  // One page for everything: the language for everybody, the rest for
  // the administrator.
  async function renderSettings() {
    const main = mainEl('page');
    main.appendChild(pageHead(S.settings_title));
    main.appendChild(h('section', { class: 'card section' },
      h('h2', { text: S.settings_lang }),
      h('p', { class: 'field-hint', text: S.settings_lang_hint }),
      langPicker()));
    if (!st.user.admin) return;
    const status = h('div', { class: 'muted pad', text: S.loading });
    main.appendChild(status);
    let config;
    try {
      config = await api('GET', '/api/admin/settings');
    } catch (e) {
      status.textContent = errText(e);
      return;
    }
    if (st.view !== 'settings') return;
    status.remove();

    function saveForm(inputs, body, after) {
      const errorEl = h('div', { class: 'form-error', role: 'alert' });
      const button = h('button', { class: 'btn primary', type: 'submit', text: S.save });
      const form = h('form', { class: 'inline-form', novalidate: true }, h('div', { class: 'inline-row' }, inputs, button), errorEl);
      form.addEventListener('submit', async function (e) {
        e.preventDefault();
        button.disabled = true;
        errorEl.textContent = '';
        try {
          await api('POST', '/api/admin/settings', body());
          toast(S.saved);
          if (after) after();
        } catch (err) {
          errorEl.textContent = errText(err);
        }
        button.disabled = false;
      });
      return form;
    }

    // Storage folder
    const root = h('input', { class: 'input', type: 'text', value: config.root_dir, autocomplete: 'off', spellcheck: 'false', 'aria-label': S.settings_root });
    main.appendChild(h('section', { class: 'card section' },
      h('h2', { text: S.settings_root }),
      h('p', { class: 'field-hint', text: S.settings_root_hint }),
      saveForm(root, function () { return { root_dir: root.value }; })));

    // Network name and addresses
    const host = h('input', { class: 'input host-input', type: 'text', value: config.mdns_name, maxlength: '63', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none', 'aria-label': S.settings_host });
    const addresses = h('div', { class: 'addresses' });
    function showAddresses(name) {
      const port = config.port === 80 ? '' : ':' + config.port;
      addresses.textContent = '';
      [name + '.local'].concat(config.addresses).forEach(function (address) {
        const url = 'http://' + address + port;
        addresses.appendChild(h('a', { class: 'address', href: url, text: url }));
      });
    }
    showAddresses(config.mdns_name);
    main.appendChild(h('section', { class: 'card section' },
      h('h2', { text: S.settings_host }),
      h('p', { class: 'field-hint', text: S.settings_host_hint }),
      saveForm([h('span', { class: 'host-wrap' }, host, h('span', { class: 'host-suffix', text: '.local' }))],
        function () { return { mdns_name: host.value }; },
        function () {
          host.value = host.value.trim().toLowerCase();
          showAddresses(host.value);
        }),
      h('h3', { class: 'sub-title', text: S.settings_addr }),
      addresses,
      h('p', { class: 'field-hint', text: S.settings_addr_hint })));

    // The list of files: pages of a long folder, subfolders as a tree
    const pageInput = h('input', {
      class: 'input short-input', type: 'number', name: 'page_size', value: String(config.page_size),
      min: String(config.page_size_min), max: String(config.page_size_max), step: '1', inputmode: 'numeric', 'aria-label': S.settings_page_size,
    });
    const treeBox = h('input', { class: 'check', type: 'checkbox', name: 'tree_default' });
    treeBox.checked = config.tree_default;
    main.appendChild(h('section', { class: 'card section list-section' },
      h('h2', { text: S.settings_list }),
      h('label', { class: 'private-row' }, treeBox,
        h('span', { class: 'private-text' },
          h('span', { class: 'private-title', text: S.settings_tree }),
          h('span', { class: 'field-hint', text: S.settings_tree_hint }))),
      h('h3', { class: 'sub-title', text: S.settings_page_size }),
      h('p', { class: 'field-hint', text: S.settings_page_size_hint }),
      saveForm(pageInput, function () { return { page_size: Math.round(Number(pageInput.value)) || 0, tree_default: treeBox.checked }; })));

    // Users
    const usersHost = h('div', { class: 'users' });
    main.appendChild(h('section', { class: 'card section' },
      h('div', { class: 'section-head' },
        h('h2', { text: S.settings_users }),
        h('button', { class: 'btn primary', type: 'button', onclick: function () { userDialog(null, loadUsers); } },
          ico('plus'), h('span', { text: S.add }))),
      usersHost));

    async function loadUsers() {
      let data;
      try {
        data = await api('GET', '/api/admin/users');
      } catch (e) {
        usersHost.textContent = errText(e);
        return;
      }
      usersHost.textContent = '';
      if (!data.users.length) usersHost.appendChild(h('p', { class: 'muted', text: S.settings_no_users }));
      data.users.forEach(function (user) {
        const full = (user.perms & P.ALL) === P.ALL;
        usersHost.appendChild(h('div', { class: 'user-row' },
          ico('user'),
          h('span', { class: 'grow user-row-name', text: user.name }),
          h('span', { class: 'badge' + (full ? ' full' : ''), text: full ? S.rights_full : S.rights_ro }),
          h('button', { class: 'icon-btn', type: 'button', title: S.edit, 'aria-label': S.edit + ': ' + user.name, onclick: function () { userDialog(user, loadUsers); } }, ico('edit')),
          h('button', { class: 'icon-btn danger', type: 'button', title: S.remove, 'aria-label': S.remove + ': ' + user.name, onclick: function () { deleteUser(user, loadUsers); } }, ico('trash'))));
      });
    }
    loadUsers();

    // Keys for programs (Claude Code)
    const keysHost = h('div', { class: 'users' });
    main.appendChild(h('section', { class: 'card section keys-section' },
      h('div', { class: 'section-head' },
        h('h2', { text: S.keys_title }),
        h('button', { class: 'btn primary', type: 'button', onclick: function () { keyDialog(loadKeys); } },
          ico('plus'), h('span', { text: S.keys_add }))),
      h('p', { class: 'field-hint', text: S.keys_hint }),
      keysHost));

    async function loadKeys() {
      let data;
      try {
        data = await api('GET', '/api/admin/agent-keys');
      } catch (e) {
        keysHost.textContent = errText(e);
        return;
      }
      keysHost.textContent = '';
      if (!data.items.length) keysHost.appendChild(h('p', { class: 'muted', text: S.keys_none }));
      data.items.forEach(function (key) {
        const used = key.last_used ? t('keys_used', { when: fmtDate(key.last_used) }) : S.keys_never_used;
        keysHost.appendChild(h('div', { class: 'user-row' },
          ico('key'),
          h('span', { class: 'grow key-row-text' },
            h('span', { class: 'user-row-name', text: key.name }),
            h('span', { class: 'key-row-sub', text: t('keys_made', { when: fmtDate(key.created) }) + ' · ' + used })),
          h('span', { class: 'badge' + (key.write ? ' full' : ''), text: key.write ? S.keys_rights_rw : S.rights_ro }),
          h('button', { class: 'icon-btn danger', type: 'button', title: S.keys_destroy, 'aria-label': S.keys_destroy + ': ' + key.name, onclick: function () { destroyKey(key, loadKeys); } }, ico('trash'))));
      });
    }
    loadKeys();
    mailboxSection(main, config.mailbox);
  }

  // The mailbox: an agent on the internet leaves letters on a trusted
  // server, this server comes by for them. Off until the administrator
  // enters the address and the key.
  function mailboxSection(main, box) {
    const on = h('input', { class: 'check', type: 'checkbox', name: 'mb_on' });
    on.checked = box.on;
    const url = h('input', { class: 'input', type: 'url', name: 'mb_url', value: box.url, maxlength: '300', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none', placeholder: 'https://' });
    const key = h('input', { class: 'input', type: 'password', name: 'mb_key', maxlength: '200', autocomplete: 'new-password', placeholder: box.key_set ? S.mailbox_key_saved : '' });
    const every = h('input', { class: 'input short-input', type: 'number', name: 'mb_every', min: '1', max: '3600', step: '1', value: String(box.every) });
    const name = h('input', { class: 'input', type: 'text', name: 'mb_name', maxlength: '40', autocomplete: 'off', value: box.name });
    const rights = h('select', { class: 'input', name: 'mb_rights' },
      h('option', { value: '0', text: S.rights_ro }),
      h('option', { value: '1', text: S.keys_rights_rw }));
    // Before the first set-up the usual case is offered: an agent that
    // delivers files. Nothing is allowed until the form is saved.
    rights.value = box.write || !box.key_set ? '1' : '0';
    const stateEl = h('p', { class: 'mailbox-state' });
    const errorEl = h('div', { class: 'form-error', role: 'alert' });
    const save = h('button', { class: 'btn primary', type: 'submit', text: S.save });
    const check = h('button', { class: 'btn', type: 'button', text: S.mailbox_check });

    // Two ways to the mailbox: at an address, or through SSH. Only the
    // fields of the chosen way are shown.
    const mode = h('select', { class: 'input', name: 'mb_mode' },
      h('option', { value: 'direct', text: S.mailbox_mode_direct }),
      h('option', { value: 'ssh', text: S.mailbox_mode_ssh }));
    mode.value = box.mode;
    const sshHost = h('input', { class: 'input', type: 'text', name: 'mb_ssh_host', value: box.ssh.host, maxlength: '255', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const sshPort = h('input', { class: 'input short-input', type: 'number', name: 'mb_ssh_port', min: '1', max: '65535', step: '1', value: String(box.ssh.port) });
    const sshUser = h('input', { class: 'input', type: 'text', name: 'mb_ssh_user', value: box.ssh.user, maxlength: '64', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const sshAuth = h('select', { class: 'input', name: 'mb_ssh_auth' },
      h('option', { value: 'key', text: S.mailbox_ssh_auth_key }),
      h('option', { value: 'password', text: S.mailbox_ssh_auth_password }));
    sshAuth.value = box.ssh.auth;
    const sshKeyPath = h('input', { class: 'input', type: 'text', name: 'mb_ssh_key_path', value: box.ssh.key_path, maxlength: '500', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const sshSecret = h('input', { class: 'input', type: 'password', name: 'mb_ssh_secret', maxlength: '500', autocomplete: 'new-password' });
    const sshTarget = h('input', { class: 'input', type: 'text', name: 'mb_ssh_target', value: box.ssh.target, maxlength: '300', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const secretLabel = h('span', { class: 'field-label' });
    const secretHint = h('span', { class: 'field-hint', text: S.mailbox_ssh_passphrase_hint });
    const secretField = h('label', { class: 'field' }, secretLabel, sshSecret, secretHint);
    // The key file: a path on the computer of the server, or a file chosen
    // here. A browser gives a page the content of a chosen file and never
    // its path, so a chosen key is sent to the server and kept there.
    let chosenKey = null;
    let typedPath = '';
    const keyFile = h('input', { type: 'file', name: 'mb_ssh_key_file', hidden: true, tabindex: '-1' });
    const chooseKey = h('button', { class: 'btn', type: 'button', name: 'mb_ssh_key_choose', text: S.mailbox_ssh_key_choose });
    const chosenText = h('span');
    const unchoose = h('button', { class: 'link-btn', type: 'button', text: S.cancel });
    const chosenLine = h('p', { class: 'field-hint key-chosen', hidden: true }, chosenText, ' ', unchoose);
    sshKeyPath.setAttribute('aria-label', S.mailbox_ssh_key_path);
    const keyPathField = h('div', { class: 'field' },
      h('span', { class: 'field-label', text: S.mailbox_ssh_key_path }),
      h('div', { class: 'input-with-btn' }, sshKeyPath, chooseKey),
      chosenLine,
      h('span', { class: 'field-hint', text: S.mailbox_ssh_key_path_hint }),
      keyFile);
    function showKey() {
      sshKeyPath.disabled = !!chosenKey;
      chosenLine.hidden = !chosenKey;
      chosenText.textContent = chosenKey ? t('mailbox_ssh_key_chosen', { name: chosenKey.name }) : '';
      sshKeyPath.placeholder = !chosenKey && box.ssh.key_stored ? t('mailbox_ssh_key_stored', { name: box.ssh.key_name }) : '';
    }
    chooseKey.addEventListener('click', function () { keyFile.click(); });
    unchoose.addEventListener('click', function () {
      chosenKey = null;
      sshKeyPath.value = typedPath;
      showKey();
    });
    keyFile.addEventListener('change', function () {
      const file = keyFile.files[0];
      keyFile.value = '';
      if (!file) return;
      errorEl.textContent = '';
      // A key is a few kilobytes of text; anything big is another file.
      if (file.size > 32 * 1024) {
        errorEl.textContent = S.errors.mailbox_ssh_key_big;
        return;
      }
      const reader = new FileReader();
      reader.onload = function () {
        if (!chosenKey) typedPath = sshKeyPath.value;
        chosenKey = { name: file.name, text: String(reader.result) };
        sshKeyPath.value = '';
        showKey();
      };
      reader.onerror = function () { errorEl.textContent = S.errors.unknown; };
      reader.readAsText(file);
    });
    const serverKeyText = h('span');
    const forget = h('button', { class: 'link-btn', type: 'button', text: S.mailbox_ssh_forget });
    const serverKeyLine = h('p', { class: 'field-hint server-key' }, serverKeyText, ' ', forget);
    const urlField = field(S.mailbox_url, url, S.mailbox_url_hint);
    const everyField = field(S.mailbox_every, every, S.mailbox_every_hint);
    const sshGroup = h('div', { class: 'mailbox-ssh' },
      h('p', { class: 'field-hint', text: S.mailbox_mode_ssh_hint }),
      h('div', { class: 'field-pair wide-first' },
        field(S.mailbox_ssh_host, sshHost),
        field(S.mailbox_ssh_port, sshPort)),
      h('div', { class: 'field-pair' },
        field(S.mailbox_ssh_user, sshUser),
        field(S.mailbox_ssh_auth, sshAuth)),
      keyPathField,
      secretField,
      field(S.mailbox_ssh_target, sshTarget, S.mailbox_ssh_target_hint),
      serverKeyLine);
    function showWay() {
      const ssh = mode.value === 'ssh';
      const byPassword = sshAuth.value === 'password';
      sshGroup.hidden = !ssh;
      urlField.hidden = ssh;
      everyField.hidden = ssh;
      keyPathField.hidden = byPassword;
      secretLabel.textContent = byPassword ? S.mailbox_ssh_password : S.mailbox_ssh_passphrase;
      secretHint.hidden = byPassword;
      // The saved secret belongs to the saved way of signing in.
      const kept = box.ssh.secret_set && box.ssh.auth === sshAuth.value;
      sshSecret.placeholder = kept ? S.mailbox_ssh_secret_saved : '';
      showKey();
      serverKeyLine.hidden = !box.ssh.server_key;
      serverKeyText.textContent = t('mailbox_ssh_server_key', { key: box.ssh.server_key });
    }
    mode.addEventListener('change', showWay);
    sshAuth.addEventListener('change', showWay);

    function showState(now) {
      box = now;
      let text = S.mailbox_state_off;
      let cls = 'off';
      if (box.state === 'ok') {
        text = t('mailbox_state_ok', { when: fmtDate(box.last_ok) });
        cls = 'ok';
      } else if (box.state === 'error' && box.last_error) {
        text = t('mailbox_state_error', { why: S.errors[box.last_error.code] || S.errors.unknown });
        cls = 'error';
      } else if (box.ready) {
        text = S.mailbox_state_waiting;
      }
      stateEl.textContent = text;
      stateEl.className = 'mailbox-state ' + cls;
      const placed = box.mode === 'ssh' ? box.ssh.host && box.ssh.user : box.url;
      check.disabled = !(placed && box.key_set);
      key.placeholder = box.key_set ? S.mailbox_key_saved : '';
      showWay();
    }
    showState(box);

    // The connection is made a moment after saving: look again shortly.
    let refresh = null;
    function watch(times) {
      clearTimeout(refresh);
      if (!times) return;
      refresh = setTimeout(async function () {
        if (st.view !== 'settings' || !stateEl.isConnected) return;
        try {
          showState((await api('GET', '/api/admin/settings')).mailbox);
        } catch (e) { /* the next look may work */ }
        watch(times - 1);
      }, 2000);
    }

    const form = h('form', { novalidate: true },
      h('label', { class: 'private-row' }, on, h('span', { class: 'private-text' }, h('span', { class: 'private-title', text: S.mailbox_on }))),
      field(S.mailbox_mode, mode),
      urlField,
      sshGroup,
      field(S.mailbox_key, key, S.mailbox_key_hint),
      everyField,
      field(S.mailbox_name, name, S.mailbox_name_hint),
      field(S.mailbox_rights, rights, S.mailbox_rights_hint),
      errorEl,
      h('div', { class: 'form-actions' }, save, check));
    async function store(forgetServer) {
      save.disabled = true;
      errorEl.textContent = '';
      try {
        const answer = await api('POST', '/api/admin/mailbox', {
          on: on.checked, url: url.value, key: key.value, every: parseInt(every.value, 10) || 0,
          name: name.value, write: rights.value === '1',
          mode: mode.value, ssh_host: sshHost.value, ssh_port: parseInt(sshPort.value, 10) || 0, ssh_user: sshUser.value,
          ssh_auth: sshAuth.value, ssh_key_path: chosenKey ? '' : sshKeyPath.value, ssh_secret: sshSecret.value, ssh_target: sshTarget.value,
          ssh_key_text: chosenKey ? chosenKey.text : '', ssh_key_name: chosenKey ? chosenKey.name : '',
          ssh_forget_server: !!forgetServer,
        });
        key.value = '';
        sshSecret.value = '';
        url.value = answer.mailbox.url;
        name.value = answer.mailbox.name;
        sshHost.value = answer.mailbox.ssh.host;
        sshUser.value = answer.mailbox.ssh.user;
        chosenKey = null;
        sshKeyPath.value = answer.mailbox.ssh.key_path;
        sshTarget.value = answer.mailbox.ssh.target;
        showState(answer.mailbox);
        toast(forgetServer ? S.mailbox_ssh_forget_done : S.saved);
        watch(6);
      } catch (err) {
        errorEl.textContent = errText(err);
      }
      save.disabled = false;
    }
    form.addEventListener('submit', function (e) {
      e.preventDefault();
      store(false);
    });
    forget.addEventListener('click', function () { store(true); });
    check.addEventListener('click', async function () {
      check.disabled = true;
      errorEl.textContent = '';
      try {
        await api('POST', '/api/admin/mailbox/check');
        toast(S.mailbox_check_ok);
      } catch (err) {
        errorEl.textContent = errText(err);
      }
      check.disabled = false;
    });
    main.appendChild(h('section', { class: 'card section mailbox-section' },
      h('h2', { text: S.mailbox_title }),
      h('p', { class: 'field-hint', text: S.mailbox_hint }),
      stateEl,
      form));
  }

  function keyDialog(after) {
    const name = h('input', { class: 'input', type: 'text', maxlength: '40', autocomplete: 'off', value: S.keys_default_name });
    const rights = h('select', { class: 'input' },
      h('option', { value: '1', text: S.keys_rights_rw }),
      h('option', { value: '0', text: S.rights_ro }));
    let made = null;
    modal({
      title: S.keys_add_title,
      body: [
        field(S.keys_name, name, S.keys_name_hint),
        field(S.user_rights, rights, S.keys_rights_hint),
      ],
      okText: S.keys_add,
      submit: async function () {
        made = await api('POST', '/api/admin/agent-keys', { name: name.value, write: rights.value === '1' });
      },
      done: function () {
        after();
        if (made) showKey(made);
      },
    });
  }

  // The key exists in readable form only here, right after it was made.
  function showKey(made) {
    const value = h('input', { class: 'input key-value', type: 'text', readonly: true, value: made.key, spellcheck: 'false', 'aria-label': S.keys_shown_title });
    value.addEventListener('focus', function () { value.select(); });
    const copy = h('button', { class: 'btn', type: 'button', onclick: async function () {
      if (await copyText(made.key)) {
        toast(S.keys_copied);
        return;
      }
      value.focus();
      value.select();
      toast(S.keys_copy_manual);
    } }, ico('copy'), h('span', { text: S.keys_copy }));
    const save = h('button', { class: 'btn primary', type: 'button', onclick: function () {
      // A one-line file that curl reads as a request header: -H @file
      const blob = new Blob(['Authorization: Bearer ' + made.key + '\n'], { type: 'text/plain' });
      const a = h('a', { href: URL.createObjectURL(blob), download: KEY_FILE_NAME });
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(function () { URL.revokeObjectURL(a.href); }, 10000);
    } }, ico('download'), h('span', { text: S.keys_save_file }));
    modal({
      title: S.keys_shown_title,
      body: [
        h('p', { class: 'modal-text', text: t('keys_shown_text', { name: made.name }) }),
        value,
        h('div', { class: 'key-actions' }, save, copy),
        h('p', { class: 'field-hint', text: t('keys_file_hint', { file: KEY_FILE_NAME }) }),
      ],
    });
  }

  async function destroyKey(key, after) {
    const yes = await confirmDialog({
      title: S.keys_destroy_title, text: t('keys_destroy_text', { name: key.name }), okText: S.keys_destroy, danger: true,
    });
    if (!yes) return;
    try {
      await api('DELETE', '/api/admin/agent-keys/' + key.id);
    } catch (e) {
      toast(errText(e), 'error');
    }
    after();
  }

  function userDialog(user, after) {
    const name = h('input', { class: 'input', type: 'text', maxlength: '50', autocomplete: 'off', value: user ? user.name : '', 'data-autofocus': user ? null : '1' });
    const pin = h('input', { class: 'input', type: 'text', maxlength: '128', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const rights = h('select', { class: 'input' },
      h('option', { value: '0', text: S.rights_ro }),
      h('option', { value: String(P.ALL), text: S.rights_full }));
    rights.value = user && (user.perms & P.ALL) === P.ALL ? String(P.ALL) : '0';
    modal({
      title: user ? S.user_edit : S.user_add,
      body: [
        field(S.user_name, name),
        field(user ? S.user_pin_new : S.user_pin, pin, user ? S.user_pin_keep : S.user_pin_hint),
        field(S.user_rights, rights),
      ],
      okText: user ? S.save : S.add,
      submit: async function () {
        const body = { name: name.value, perms: Number(rights.value) };
        if (pin.value || !user) body.pin = pin.value;
        await api('POST', user ? '/api/admin/users/' + user.id : '/api/admin/users', body);
      },
      done: function () {
        toast(S.saved);
        after();
      },
    });
  }

  async function deleteUser(user, after) {
    const yes = await confirmDialog({
      title: S.user_delete_title, text: t('user_delete_text', { name: user.name }), okText: S.remove, danger: true,
    });
    if (!yes) return;
    try {
      await api('DELETE', '/api/admin/users/' + user.id);
    } catch (e) {
      toast(errText(e), 'error');
    }
    after();
  }

  boot();
})();
