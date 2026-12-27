/* Piluz landing page: URL-synced tabs, video playback control, and checksum copy. */
(() => {
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  const params = new URLSearchParams(location.search);

  const detectOs = () => {
    const raw = (navigator.userAgentData && navigator.userAgentData.platform)
      || navigator.platform
      || navigator.userAgent
      || '';
    const lower = raw.toLowerCase();
    if (lower.includes('mac') || lower.includes('darwin')) return 'macos';
    if (lower.includes('win')) return 'windows';
    return 'linux';
  };

  const setParam = (key, value) => {
    const next = new URLSearchParams(location.search);
    next.set(key, value);
    const query = next.toString();
    history.replaceState(null, '', `${location.pathname}${query ? `?${query}` : ''}${location.hash}`);
  };

  document.querySelectorAll('[data-tabs]').forEach((group) => {
    const param = group.dataset.tabs;
    const tabs = [...group.querySelectorAll('[role="tab"]')];
    const valid = new Set(tabs.map((t) => t.dataset.tab));

    const select = (tab, { focus = false, syncUrl = false } = {}) => {
      for (const t of tabs) {
        const active = t === tab;
        t.setAttribute('aria-selected', String(active));
        t.tabIndex = active ? 0 : -1;
        const panel = document.getElementById(t.getAttribute('aria-controls'));
        if (panel) panel.hidden = !active;
      }
      if (focus) tab.focus();
      if (syncUrl && param) setParam(param, tab.dataset.tab);
    };

    const requested = param ? params.get(param) : null;
    const fallback = param === 'os' ? detectOs() : null;
    const initial = (requested && valid.has(requested) && requested)
      || (fallback && valid.has(fallback) && fallback)
      || null;
    const initialTab = (initial && tabs.find((t) => t.dataset.tab === initial))
      || tabs.find((t) => t.getAttribute('aria-selected') === 'true')
      || tabs[0];

    if (initialTab) select(initialTab);

    tabs.forEach((tab, i) => {
      tab.addEventListener('click', () => select(tab, { syncUrl: true }));
      tab.addEventListener('keydown', (e) => {
        const target = {
          ArrowRight: i + 1,
          ArrowDown: i + 1,
          ArrowLeft: i - 1,
          ArrowUp: i - 1,
          Home: 0,
          End: tabs.length - 1,
        }[e.key];
        if (target === undefined) return;
        e.preventDefault();
        select(tabs[(target + tabs.length) % tabs.length], { focus: true, syncUrl: true });
      });
    });
  });

  const video = document.querySelector('[data-video]');
  const toggle = document.querySelector('[data-video-toggle]');
  if (video) {
    let paused = still.matches;
    let visible = false;
    const sync = () => {
      if (visible && !paused) video.play().catch(() => {});
      else video.pause();
      if (toggle) {
        toggle.textContent = paused ? 'Play' : 'Pause';
        toggle.setAttribute('aria-pressed', String(paused));
      }
    };
    if (toggle) {
      toggle.hidden = false;
      toggle.addEventListener('click', () => {
        paused = !paused;
        sync();
      });
    }
    if ('IntersectionObserver' in window) {
      new IntersectionObserver(([entry]) => {
        visible = entry.isIntersecting;
        sync();
      }).observe(video);
    } else {
      visible = true;
      sync();
    }
  }

  document.querySelectorAll('[data-copy]').forEach((box) => {
    const code = box.querySelector('[data-copy-text]');
    const button = box.querySelector('[data-copy-btn]');
    const status = box.querySelector('[data-copy-status]');
    if (!code || !button || !status) return;
    button.hidden = false;
    let timer = 0;
    button.addEventListener('click', async () => {
      let copied = true;
      try {
        await navigator.clipboard.writeText(code.textContent);
      } catch {
        copied = false;
      }
      if (!copied) {
        const range = document.createRange();
        range.selectNodeContents(code);
        const sel = getSelection();
        sel.removeAllRanges();
        sel.addRange(range);
      }
      button.textContent = copied ? 'Copied' : 'Selected';
      status.textContent = copied ? 'Command copied' : 'Command selected. Copy it with your keyboard.';
      clearTimeout(timer);
      timer = setTimeout(() => {
        button.textContent = 'Copy';
        status.textContent = '';
      }, 2000);
    });
  });
})();
