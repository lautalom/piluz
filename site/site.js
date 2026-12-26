/* Piluz landing page. Every feature here adds to a page that already reads without scripts. */
(() => {
  const root = document.documentElement;
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  const token = (name) => getComputedStyle(root).getPropertyValue(name).trim();

  /* The bar leaves on the way down and comes back on the way up or on keyboard focus. */
  const bar = document.querySelector('[data-bar]');
  const toggle = bar.querySelector('.bar__toggle');
  const links = document.getElementById(toggle.getAttribute('aria-controls'));
  const setMenu = (open) => {
    toggle.setAttribute('aria-expanded', String(open));
    links.classList.toggle('is-open', open);
  };
  toggle.addEventListener('click', () => setMenu(toggle.getAttribute('aria-expanded') !== 'true'));
  links.addEventListener('click', (e) => { if (e.target.closest('a')) setMenu(false); });
  bar.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || toggle.getAttribute('aria-expanded') !== 'true') return;
    setMenu(false);
    toggle.focus();
  });
  let lastY = scrollY, queued = false;
  addEventListener('scroll', () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      const y = scrollY;
      if (Math.abs(y - lastY) < 6) return;
      const menuOpen = toggle.getAttribute('aria-expanded') === 'true';
      bar.classList.toggle('is-away', y > lastY && y > 240 && !menuOpen && !bar.contains(document.activeElement));
      lastY = y;
    });
  }, { passive: true });
  bar.addEventListener('focusin', () => bar.classList.remove('is-away'));

  /* The hero field: value noise on an 8 by 16 cell. Raw traffic sits left of the client, and the
     names on the lanes are event types that crates/zapi deserializes. It moves for four seconds,
     then rests until a pointer crosses the hero, so nothing needs a pause button. */
  const canvas = document.querySelector('[data-field]');
  const ground = canvas && canvas.closest('[data-field-ground]');
  const ctx = canvas && canvas.getContext('2d');
  if (ctx) {
    const CW = 8, CH = 16, RAMP = ' .:-=+*#%@', RUN = 4000;
    const EVENTS = ['message', 'reaction', 'typing', 'presence', 'update_message', 'user_topic', 'update_message_flags', 'subscription', 'heartbeat'];
    const inks = ['--color-glyph-1', '--color-glyph-2', '--color-glyph-3', '--color-glyph-4', '--color-accent-deep'].map(token);
    const named = token('--color-ink-2');
    const face = `500 13.333px ${token('--font-outlier')}`;
    let cols = 0, rows = 0, clear = [], edge = 0, clock = 40, speed = 0, until = 0, seen = false, last = 0, frame = 0;
    const lens = { x: -99, y: -99 };

    const hash = (x, y) => { let h = Math.imul(x, 374761393) + Math.imul(y, 668265263); h = Math.imul(h ^ (h >>> 13), 1274126177); return ((h ^ (h >>> 16)) >>> 0) / 4294967296; };
    const smooth = (t) => t * t * (3 - 2 * t);
    const noise = (x, y) => {
      const xi = Math.floor(x), yi = Math.floor(y), u = smooth(x - xi), v = smooth(y - yi);
      const a = hash(xi, yi), b = hash(xi + 1, yi), c = hash(xi, yi + 1), d = hash(xi + 1, yi + 1);
      return a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v;
    };
    const distance = (r, x, y) => Math.hypot(Math.max(r.l - x, 0, x - r.r) * 0.5, Math.max(r.t - y, 0, y - r.b));

    const measure = () => {
      const box = ground.getBoundingClientRect(), dpr = Math.min(devicePixelRatio || 1, 2);
      canvas.width = Math.round(box.width * dpr);
      canvas.height = Math.round(box.height * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      cols = Math.ceil(box.width / CW);
      rows = Math.floor(box.height / CH);
      clear = [...document.querySelectorAll('[data-field-clear]')].map((el) => {
        const r = el.getBoundingClientRect();
        return { l: (r.left - box.left) / CW, r: (r.right - box.left) / CW, t: (r.top - box.top) / CH, b: (r.bottom - box.top) / CH };
      });
      // A gutter too narrow for a word stays empty, so no lane shows as a stray fragment there.
      if (clear[0].l < 14) for (const r of clear) { if (r.l < 14) r.l = -99; if (r.r > cols - 14) r.r = cols + 99; }
      edge = clear.length > 1 && clear[1].l > clear[0].l + 10 ? clear[1].l : cols * 0.6;
    };

    const draw = () => {
      ctx.clearRect(0, 0, cols * CW, rows * CH);
      ctx.font = face;
      ctx.textBaseline = 'middle';
      for (let y = 0; y < rows; y++) {
        const lane = y % 3 === 1;
        const word = EVENTS[Math.floor(y / 3) % EVENTS.length];
        const start = Math.floor((hash(y, 7) * cols + clock * 2.2) % (cols + 30)) - 24;
        // A name shows whole or not at all: never cut by the text, the client or the screen edge.
        let whole = lane && start >= 0 && start + word.length <= cols;
        for (let i = 0; whole && i < word.length; i++) whole = clear.every((r) => distance(r, start + i, y) >= 2.8);
        for (let x = 0; x < cols; x++) {
          const near = Math.min(...clear.map((r) => distance(r, x, y)));
          if (near < 1.6) continue;
          const room = Math.min(1, (near - 1.6) / 3);
          const raw = Math.max(0, Math.min(1, (edge + 6 - x) / 40));
          if (whole && x >= start && x < start + word.length) {
            ctx.fillStyle = start < edge - 14 ? inks[3] : named;
            ctx.fillText(word[x - start], x * CW, y * CH + CH / 2);
            continue;
          }
          if (whole && (x === start - 1 || x === start + word.length)) continue;
          const flow = noise(x * 0.045 - clock * 0.16, y * 0.34) * 0.7 + noise(x * 0.13 - clock * 0.3, y * 0.9 + 40) * 0.3;
          let d = Math.max(0, (flow - 0.43) * 2.1) * raw;
          if (lane) d = Math.max(d, 0.14 + 0.1 * (1 - raw));
          const pull = Math.hypot((x - lens.x) * 0.5, y - lens.y);
          if (pull < 5) d += (1 - pull / 5) * 0.4;
          d = Math.min(0.99, d * room);
          const glyph = RAMP[Math.floor(d * RAMP.length)];
          if (glyph === ' ') continue;
          ctx.fillStyle = inks[Math.min(inks.length - 1, Math.floor(d * inks.length))];
          ctx.fillText(glyph, x * CW, y * CH + CH / 2);
        }
      }
      ground.classList.add('is-drawn');
    };

    const tick = (now) => {
      frame = 0;
      if (!seen || still.matches || document.hidden) return;
      if (now - last >= 33) {
        const dt = Math.min(0.1, (now - last) / 1000);
        last = now;
        speed += ((now < until ? 1 : 0) - speed) * Math.min(1, dt * 3);
        clock += speed * dt;
        draw();
      }
      if (now < until || speed > 0.02) frame = requestAnimationFrame(tick);
    };
    const wake = (ms) => {
      if (still.matches || !seen) return;
      until = Math.max(until, performance.now() + ms);
      if (!frame) { last = performance.now(); frame = requestAnimationFrame(tick); }
    };

    const start = () => { measure(); draw(); };
    (document.fonts ? document.fonts.load(face).catch(() => {}) : Promise.resolve()).then(start);
    start();
    let first = true;
    new IntersectionObserver(([e]) => { seen = e.isIntersecting; if (seen && first) { first = false; wake(RUN); } }).observe(ground);
    new ResizeObserver(start).observe(ground);
    const hero = ground.parentElement;
    hero.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'touch' || still.matches) return;
      const box = ground.getBoundingClientRect();
      lens.x = (e.clientX - box.left) / CW;
      lens.y = (e.clientY - box.top) / CH;
      wake(600);
    }, { passive: true });
    hero.addEventListener('pointerleave', () => { lens.x = lens.y = -99; wake(200); });
  }

  /* Tabs: arrow keys, Home and End move the choice. Without this script every panel shows. */
  document.querySelectorAll('[data-switch]').forEach((area) => {
    const tabs = [...area.querySelectorAll('[role="tab"]')];
    const show = (tab, focus) => {
      for (const t of tabs) {
        const on = t === tab;
        t.setAttribute('aria-selected', String(on));
        t.tabIndex = on ? 0 : -1;
        document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
      }
      if (focus) tab.focus();
    };
    show(tabs.find((t) => t.getAttribute('aria-selected') === 'true') || tabs[0]);
    tabs.forEach((tab, i) => {
      tab.addEventListener('click', () => show(tab));
      tab.addEventListener('keydown', (e) => {
        const to = { ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1, ArrowUp: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        show(tabs[(to + tabs.length) % tabs.length], true);
      });
    });
  });

  /* The map: pointing at a crate, or focusing it, lights its imports and its entry in the list. */
  const map = document.querySelector('[data-map]');
  if (map) {
    const edges = [...map.querySelectorAll('[data-edge]')];
    const notes = [...document.querySelectorAll('[data-crate-note]')];
    const light = (crate) => {
      map.toggleAttribute('data-active', !!crate);
      for (const e of edges) e.classList.toggle('is-on', !!crate && e.dataset.edge.split(' ').includes(crate));
      for (const n of notes) n.classList.toggle('is-on', n.dataset.crateNote === crate);
    };
    const focused = () => { const el = document.activeElement; return map.contains(el) ? el.dataset.crate : null; };
    map.querySelectorAll('[data-crate]').forEach((node) => {
      node.addEventListener('pointerenter', () => light(node.dataset.crate));
      node.addEventListener('pointerleave', () => light(focused()));
      node.addEventListener('focus', () => light(node.dataset.crate));
      node.addEventListener('blur', () => light(null));
    });
  }

  /* Copy: the key says Copied only after the clipboard took the text. */
  document.querySelectorAll('[data-copy]').forEach((box) => {
    const text = box.querySelector('[data-copy-text]'), key = box.querySelector('[data-copy-key]'), status = box.querySelector('[data-copy-status]');
    let timer = 0;
    key.addEventListener('click', async () => {
      let done = true;
      try { await navigator.clipboard.writeText(text.textContent); } catch { done = false; }
      if (!done) getSelection().selectAllChildren(text);
      key.textContent = done ? 'Copied' : 'Selected';
      status.textContent = done ? 'Command copied' : 'Command selected. Copy it with your keyboard.';
      clearTimeout(timer);
      timer = setTimeout(() => { key.textContent = 'Copy'; status.textContent = ''; }, 2000);
    });
  });

  /* A video dropped into a slot plays only on screen and gets its Pause key. */
  document.addEventListener('slotvideo', (e) => {
    const video = e.detail, key = document.querySelector(`[data-slot-toggle="${e.target.dataset.slot}"]`);
    let held = still.matches, onScreen = false;
    const sync = () => {
      if (onScreen && !held) video.play().catch(() => {}); else video.pause();
      if (key) key.textContent = held ? 'Play' : 'Pause';
    };
    if (key) { key.hidden = false; key.addEventListener('click', () => { held = !held; sync(); }); }
    new IntersectionObserver(([entry]) => { onScreen = entry.isIntersecting; sync(); }).observe(video);
  });
})();
