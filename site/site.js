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

  const RELEASES_API = 'https://api.github.com/repos/lautalom/piluz/releases?per_page=10';
  const MAX_VERIFY_BYTES = 256 * 1024 * 1024;
  const PACKAGE_RE = /\.(tar\.zst|tar\.gz|dmg|zip)$/i;

  const parseSha256Digest = (raw) => {
    if (typeof raw !== 'string') return null;
    const match = /^sha256:([0-9a-f]{64})$/i.exec(raw.trim());
    return match ? match[1].toLowerCase() : null;
  };

  const formatMiB = (bytes) => `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;

  const bytesToHex = (buffer) => {
    const view = new Uint8Array(buffer);
    let hex = '';
    for (let i = 0; i < view.length; i += 1) {
      hex += view[i].toString(16).padStart(2, '0');
    }
    return hex;
  };

  const parseReleases = (payload) => {
    if (!Array.isArray(payload)) return [];
    const releases = [];
    for (const entry of payload) {
      if (!entry || entry.draft) continue;
      const assets = Array.isArray(entry.assets)
        ? entry.assets
          .filter((a) => a && typeof a.name === 'string' && typeof a.browser_download_url === 'string')
          .map((a) => ({
            name: a.name,
            size: typeof a.size === 'number' ? a.size : 0,
            url: a.browser_download_url,
            sha256: parseSha256Digest(a.digest),
          }))
        : [];
      releases.push({
        tag: typeof entry.tag_name === 'string' ? entry.tag_name : '',
        prerelease: Boolean(entry.prerelease),
        assets,
      });
    }
    return releases;
  };

  const pickLatestRelease = (releases) => (
    releases.find((r) => !r.prerelease) || releases[0] || null
  );

  const pickOsAsset = (release, os) => {
    if (!release) return null;
    if (os === 'linux') return release.assets.find((a) => /linux-x86_64\.tar\.zst$/i.test(a.name)) || null;
    if (os === 'macos') return release.assets.find((a) => /macos-arm64\.dmg$/i.test(a.name)) || null;
    if (os === 'windows') return release.assets.find((a) => /windows-x86_64\.zip$/i.test(a.name)) || null;
    return null;
  };

  const matchReleaseAsset = (releases, hex, fileName) => {
    const latest = pickLatestRelease(releases);
    let expectedForName = null;
    if (fileName) {
      for (const release of releases) {
        const byName = release.assets.find((a) => a.name === fileName && a.sha256);
        if (byName) {
          expectedForName = { release, asset: byName };
          break;
        }
      }
    }
    for (const release of releases) {
      const byHash = release.assets.find((a) => a.sha256 === hex);
      if (byHash) {
        return {
          kind: release === latest ? 'latest' : 'older',
          release,
          asset: byHash,
          latest,
          expectedForName,
        };
      }
    }
    return {
      kind: 'mismatch',
      release: null,
      asset: null,
      latest,
      expectedForName,
    };
  };

  const isTrustedGitHubUrl = (raw) => {
    try {
      const url = new URL(raw);
      return url.protocol === 'https:' && url.hostname === 'github.com';
    } catch {
      return false;
    }
  };

  let releasesPromise = null;
  const loadReleases = () => {
    if (releasesPromise) return releasesPromise;
    releasesPromise = fetch(RELEASES_API, {
      headers: { Accept: 'application/vnd.github+json' },
    })
      .then((res) => {
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return res.json();
      })
      .then(parseReleases)
      .catch((err) => {
        releasesPromise = null;
        throw err;
      });
    return releasesPromise;
  };

  const applyReleaseMetadata = (releases) => {
    const latest = pickLatestRelease(releases);
    if (!latest) return;

    document.querySelectorAll('[data-download-os]').forEach((link) => {
      const asset = pickOsAsset(latest, link.dataset.downloadOs);
      if (asset && isTrustedGitHubUrl(asset.url)) link.href = asset.url;
    });

    document.querySelectorAll('[data-size-os]').forEach((slot) => {
      const os = slot.dataset.sizeOs;
      const asset = pickOsAsset(latest, os);
      if (!asset || asset.size <= 0) return;
      slot.textContent = os === 'linux' ? formatMiB(asset.size) : ` (${formatMiB(asset.size)})`;
    });

    const sumsAsset = latest.assets.find((a) => a.name === 'SHA256SUMS.txt');
    if (sumsAsset && isTrustedGitHubUrl(sumsAsset.url)) {
      document.querySelectorAll('[data-sums-link]').forEach((link) => {
        link.href = sumsAsset.url;
      });
    }

    const manifestAsset = latest.assets.find((a) => a.name === 'latest.json');
    if (manifestAsset && isTrustedGitHubUrl(manifestAsset.url)) {
      document.querySelectorAll('[data-manifest-link]').forEach((link) => {
        link.href = manifestAsset.url;
      });
    }

    const sumsWrap = document.querySelector('[data-sums-wrap]');
    const sumsTitle = document.querySelector('[data-sums-title]');
    const sumsList = document.querySelector('[data-sums-list]');
    if (!sumsWrap || !sumsTitle || !sumsList) return;

    const packages = latest.assets.filter((a) => PACKAGE_RE.test(a.name) && a.sha256);
    if (packages.length === 0) return;

    while (sumsList.firstChild) sumsList.removeChild(sumsList.firstChild);
    for (const pkg of packages) {
      const dt = document.createElement('dt');
      dt.textContent = pkg.name;
      const dd = document.createElement('dd');
      dd.textContent = pkg.sha256;
      sumsList.appendChild(dt);
      sumsList.appendChild(dd);
    }
    sumsTitle.textContent = latest.tag ? `SHA-256 digests (${latest.tag})` : 'SHA-256 digests';
    sumsWrap.hidden = false;
  };

  if (typeof fetch === 'function') {
    loadReleases().then(applyReleaseMetadata).catch(() => {});
  }

  const verifyRoot = document.querySelector('[data-verify]');
  const subtle = window.crypto && window.crypto.subtle;
  if (verifyRoot && subtle && typeof subtle.digest === 'function') {
    const drop = verifyRoot.querySelector('[data-verify-drop]');
    const input = verifyRoot.querySelector('[data-verify-input]');
    const pickBtn = verifyRoot.querySelector('[data-verify-btn]');
    const result = verifyRoot.querySelector('[data-verify-result]');
    const verdict = verifyRoot.querySelector('[data-verify-verdict]');
    const hashRow = verifyRoot.querySelector('[data-verify-hash-row]');
    const hashEl = verifyRoot.querySelector('[data-verify-hash]');
    const copyBtn = verifyRoot.querySelector('[data-verify-copy]');
    const copyStatus = verifyRoot.querySelector('[data-verify-copy-status]');
    const expected = verifyRoot.querySelector('[data-verify-expected]');

    if (drop && input && pickBtn && result && verdict && hashRow && hashEl && copyBtn && copyStatus && expected) {
      verifyRoot.hidden = false;
      let verifySeq = 0;
      let copyTimer = 0;

      const showResult = (state, message, hex = '', expectedText = '') => {
        result.hidden = false;
        verdict.dataset.state = state;
        verdict.textContent = message;
        if (hex) {
          hashEl.textContent = hex;
          hashRow.hidden = false;
        } else {
          hashEl.textContent = '';
          hashRow.hidden = true;
        }
        if (expectedText) {
          expected.textContent = expectedText;
          expected.hidden = false;
        } else {
          expected.textContent = '';
          expected.hidden = true;
        }
      };

      const verifyFile = async (file) => {
        verifySeq += 1;
        const seq = verifySeq;
        if (!file) return;
        if (file.size === 0) {
          showResult('err', 'The selected file is empty.');
          return;
        }
        if (file.size > MAX_VERIFY_BYTES) {
          showResult('err', 'Files larger than 256 MiB cannot be checked in the browser. Use the command above.');
          return;
        }
        showResult('working', `Computing SHA-256 for ${file.name}...`);

        let hex;
        try {
          const buffer = await file.arrayBuffer();
          const digest = await subtle.digest('SHA-256', buffer);
          hex = bytesToHex(digest);
        } catch {
          if (seq === verifySeq) showResult('err', 'Could not read that file in the browser.');
          return;
        }
        if (seq !== verifySeq) return;

        let releases;
        try {
          releases = await loadReleases();
        } catch {
          if (seq === verifySeq) {
            showResult(
              'warn',
              'Could not load GitHub release digests. Compare this SHA-256 against SHA256SUMS.txt on GitHub.',
              hex,
            );
          }
          return;
        }
        if (seq !== verifySeq) return;

        applyReleaseMetadata(releases);
        const match = matchReleaseAsset(releases, hex, file.name);
        if (match.kind === 'latest') {
          showResult('ok', `Matches ${match.asset.name} (${match.release.tag}).`, hex);
        } else if (match.kind === 'older') {
          const latestNote = match.latest && match.latest.tag ? ` Latest is ${match.latest.tag}.` : '';
          showResult('warn', `Matches older release ${match.asset.name} (${match.release.tag}).${latestNote}`, hex);
        } else if (match.expectedForName) {
          showResult(
            'err',
            `Does not match ${match.expectedForName.asset.name} (${match.expectedForName.release.tag}).`,
            hex,
            `Expected: ${match.expectedForName.asset.sha256}`,
          );
        } else {
          showResult('err', 'Does not match any published digest from the latest 10 GitHub releases.', hex);
        }
      };

      pickBtn.addEventListener('click', () => input.click());
      input.addEventListener('change', () => {
        const file = input.files && input.files[0];
        input.value = '';
        verifyFile(file);
      });

      drop.addEventListener('dragover', (e) => {
        e.preventDefault();
        drop.classList.add('is-dragover');
      });
      drop.addEventListener('dragleave', (e) => {
        if (!drop.contains(e.relatedTarget)) drop.classList.remove('is-dragover');
      });
      drop.addEventListener('drop', (e) => {
        e.preventDefault();
        drop.classList.remove('is-dragover');
        const file = e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0];
        verifyFile(file);
      });

      copyBtn.addEventListener('click', async () => {
        let copied = true;
        try {
          await navigator.clipboard.writeText(hashEl.textContent);
        } catch {
          copied = false;
        }
        if (!copied) {
          const range = document.createRange();
          range.selectNodeContents(hashEl);
          const sel = getSelection();
          sel.removeAllRanges();
          sel.addRange(range);
        }
        copyBtn.textContent = copied ? 'Copied' : 'Selected';
        copyStatus.textContent = copied ? 'SHA-256 copied' : 'SHA-256 selected. Copy it with your keyboard.';
        clearTimeout(copyTimer);
        copyTimer = setTimeout(() => {
          copyBtn.textContent = 'Copy';
          copyStatus.textContent = '';
        }, 2000);
      });
    }
  }

  /* Interactive Piluz demo */
  const demoRoot = document.querySelector('[data-demo]');
  if (demoRoot) {
    const els = {
      views: demoRoot.querySelector('[data-demo-views]'),
      channels: demoRoot.querySelector('[data-demo-channels]'),
      people: demoRoot.querySelector('[data-demo-people]'),
      filter: demoRoot.querySelector('[data-demo-filter]'),
      filterToggle: demoRoot.querySelector('[data-demo-filter-toggle]'),
      browse: demoRoot.querySelector('[data-demo-browse]'),
      title: demoRoot.querySelector('[data-demo-title]'),
      subtitle: demoRoot.querySelector('[data-demo-subtitle]'),
      body: demoRoot.querySelector('[data-demo-body]'),
      composer: demoRoot.querySelector('[data-demo-composer]'),
      input: demoRoot.querySelector('[data-demo-input]'),
      markRead: demoRoot.querySelector('[data-demo-mark-read]'),
      muteTopic: demoRoot.querySelector('[data-demo-mute-topic]'),
      reset: document.querySelector('[data-demo-reset]'),
      toggles: demoRoot.querySelectorAll('[data-demo-sidebar-toggle]'),
    };

    const createInitialState = () => ({
      active: { kind: 'topic', channel: 'general', topic: 'Welcome' },
      filter: '',
      filterOpen: false,
      nextMsgId: 200,
      channels: [
        {
          id: 'general',
          name: 'general',
          desc: 'Release coordination, build checks, and daily updates.',
          color: '#38d9a9',
          joined: true,
          muted: false,
          private: false,
          collapsed: false,
          topics: [
            {
              name: 'Welcome',
              unread: 0,
              muted: false,
              messages: [
                {
                  id: 1,
                  author: 'Ada Lovelace',
                  time: '10:16 AM',
                  body: '/todo Release checklist',
                  todo: {
                    title: 'Release checklist',
                    items: [
                      { text: 'Ship read-only UI', desc: 'Rune views for every block', done: true },
                      { text: 'Wire app to zsync', desc: '', done: false },
                      { text: 'Write release notes', desc: 'Mention the offline cache', done: false },
                    ],
                  },
                  reactions: [
                    { emoji: '🎉', count: 2, reacted: false },
                    { emoji: ':zulip:', count: 1, reacted: false },
                  ],
                },
                {
                  id: 2,
                  author: 'Cordelia Lear',
                  time: '10:20 AM (edited)',
                  body: 'Live updates are in. Reactions and typing show up without a reload.',
                  reactions: [
                    { emoji: ':shipit:', count: 1, reacted: false },
                    { emoji: '🎉', count: 1, reacted: false },
                    { emoji: '👍', count: 3, reacted: true },
                  ],
                },
                {
                  id: 3,
                  author: 'Cordelia Lear',
                  time: '10:40 AM',
                  body: 'Budget check for the offsite:',
                  math: '∑ (i=1..3) cᵢ ≤ 4200',
                  reactions: [],
                },
              ],
            },
            {
              name: 'getting started',
              unread: 2,
              muted: false,
              messages: [
                {
                  id: 4,
                  author: 'Iago',
                  time: '9:12 AM',
                  body: 'Welcome to the Piluz demo workspace. Click around topics, toggle reactions, or post a message below.',
                  reactions: [{ emoji: '👋', count: 3, reacted: false }],
                },
                {
                  id: 5,
                  author: 'Zoe Quinn',
                  time: '9:18 AM',
                  body: 'Messages stay cached locally in SQLite so switching topics feels instant.',
                  reactions: [],
                },
              ],
            },
            {
              name: 'lunch',
              unread: 0,
              muted: false,
              messages: [
                {
                  id: 6,
                  author: 'Cordelia Lear',
                  time: '11:55 AM',
                  body: 'Ramen at 12:30? Reply if you want to join.',
                  reactions: [{ emoji: '🍜', count: 2, reacted: false }],
                },
              ],
            },
          ],
        },
        {
          id: 'design',
          name: 'design',
          desc: 'Interface layout, typography, and icon drafts.',
          color: '#6c8cff',
          joined: true,
          muted: false,
          private: false,
          topics: [
            {
              name: 'mockups',
              unread: 2,
              muted: false,
              messages: [
                {
                  id: 7,
                  author: 'Ada Lovelace',
                  time: '10:05 AM',
                  body: 'Updated the sidebar density and unread pill contrast for dark mode.',
                  reactions: [{ emoji: '✨', count: 2, reacted: false }],
                },
                {
                  id: 8,
                  author: 'Zoe Quinn',
                  time: '10:11 AM',
                  body: 'Looks crisp. The channel filter keeps long workspace lists manageable.',
                  reactions: [],
                },
              ],
            },
            {
              name: 'icons',
              unread: 1,
              muted: false,
              messages: [
                {
                  id: 9,
                  author: 'Cordelia Lear',
                  time: 'Yesterday',
                  body: 'Exported the 512px mark as SVG and PNG for Linux, macOS, and Windows.',
                  reactions: [],
                },
              ],
            },
          ],
        },
        {
          id: 'ops',
          name: 'ops',
          desc: 'Release pipelines, signing keys, and Docker test runs.',
          color: '#e5b869',
          joined: false,
          muted: false,
          private: false,
          topics: [
            {
              name: 'releases',
              unread: 0,
              muted: false,
              messages: [
                {
                  id: 10,
                  author: 'Iago',
                  time: 'Yesterday',
                  body: 'Signed `latest.json` verified across all three targets.',
                  reactions: [],
                },
              ],
            },
          ],
        },
        {
          id: 'core-team',
          name: 'core-team',
          desc: 'Private coordination for maintainers.',
          color: '#a78bfa',
          joined: true,
          muted: true,
          private: true,
          topics: [
            {
              name: 'roadmap',
              unread: 0,
              muted: false,
              messages: [
                {
                  id: 11,
                  author: 'Ada Lovelace',
                  time: 'Mon',
                  body: 'Next milestone focuses on faster cold search and keyboard navigation.',
                  reactions: [],
                },
              ],
            },
          ],
        },
      ],
      dms: [
        {
          id: 'iago',
          name: 'Iago',
          initials: 'IA',
          color: '#67e8f9',
          status: 'online',
          unread: 2,
          messages: [
            { id: 101, author: 'Iago', time: '10:35 AM', body: 'Did the release notes go out?', reactions: [] },
            { id: 102, author: 'Ada Lovelace', time: '10:37 AM', body: 'Not yet. I am waiting for the macOS build.', reactions: [] },
            { id: 103, author: 'Iago', time: '10:40 AM', body: 'Fine by me. Could you add the new `--help` flag to them?', reactions: [] },
            { id: 104, author: 'Ada Lovelace', time: '10:50 AM', body: 'Done, it is in the second section.', reactions: [] },
            { id: 105, author: 'Iago', time: '10:59 AM', body: 'Great. I will bring the printed copies to the review.', reactions: [] },
          ],
        },
        {
          id: 'cordelia',
          name: 'Cordelia Lear',
          initials: 'CL',
          color: '#f59e0b',
          status: 'idle',
          unread: 0,
          messages: [
            { id: 106, author: 'Cordelia Lear', time: 'Yesterday', body: 'Can one of you check the dark mode contrast on the Unread view?', reactions: [] },
          ],
        },
        {
          id: 'zoe',
          name: 'Zoe Quinn',
          initials: 'ZQ',
          color: '#f472b6',
          status: 'online',
          unread: 0,
          messages: [
            { id: 107, author: 'Zoe Quinn', time: '3h ago', body: 'Thanks, the crash is gone on Wayland.', reactions: [] },
          ],
        },
        {
          id: 'ada',
          name: 'Ada Lovelace (you)',
          initials: 'AL',
          color: '#94a3b8',
          status: 'online',
          unread: 0,
          messages: [
            { id: 108, author: 'Ada Lovelace', time: 'Oct 6', body: 'Reading list: Notes on the offline SQLite sync loop.', reactions: [] },
          ],
        },
      ],
    });

    let state = createInitialState();

    const totalChannelUnreads = (ch) => (
      ch.muted || !ch.joined ? 0 : ch.topics.reduce((sum, t) => sum + (t.muted ? 0 : t.unread), 0)
    );
    const totalUnread = () => (
      state.channels.reduce((sum, c) => sum + totalChannelUnreads(c), 0)
      + state.dms.reduce((sum, d) => sum + d.unread, 0)
    );
    const dmUnread = () => state.dms.reduce((sum, d) => sum + d.unread, 0);

    const makeEl = (tag, className, text) => {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text !== undefined) node.textContent = text;
      return node;
    };

    const appendFormattedBody = (parent, text) => {
      const parts = String(text).split(/(`[^`]+`)/g);
      for (const part of parts) {
        if (part.startsWith('`') && part.endsWith('`') && part.length > 2) {
          parent.appendChild(makeEl('code', '', part.slice(1, -1)));
        } else if (part) {
          parent.appendChild(document.createTextNode(part));
        }
      }
    };

    const syncSidebarAria = (open) => {
      els.toggles.forEach((btn) => btn.setAttribute('aria-expanded', String(open)));
    };

    const setActive = (target) => {
      state.active = target;
      els.input.value = '';
      if (target.kind === 'topic') {
        const ch = state.channels.find((c) => c.id === target.channel);
        const topic = ch && ch.topics.find((t) => t.name === target.topic);
        if (topic) topic.unread = 0;
      } else if (target.kind === 'dm') {
        const dm = state.dms.find((d) => d.id === target.id);
        if (dm) dm.unread = 0;
      }
      demoRoot.classList.remove('is-sidebar-open');
      syncSidebarAria(false);
      render();
    };

    const renderSidebar = () => {
      while (els.views.firstChild) els.views.removeChild(els.views.firstChild);
      const navItems = [
        { id: 'inbox', label: 'Inbox', count: dmUnread(), accent: false },
        { id: 'unread', label: 'Unread', count: totalUnread(), accent: true },
        { id: 'feed', label: 'Combined Feed', count: 0, accent: false },
        { id: 'mentions', label: 'Mentions', count: 1, accent: false },
        { id: 'starred', label: 'Starred', count: 2, accent: false },
      ];
      for (const item of navItems) {
        const btn = makeEl('button', `app-row${state.active.kind === item.id ? ' is-active' : ''}`);
        btn.type = 'button';
        btn.appendChild(makeEl('span', 'app-row__label', item.label));
        if (item.count > 0) {
          btn.appendChild(makeEl('span', `app-badge${item.accent ? ' app-badge--accent' : ''}`, String(item.count)));
        }
        btn.addEventListener('click', () => setActive({ kind: item.id }));
        els.views.appendChild(btn);
      }

      while (els.channels.firstChild) els.channels.removeChild(els.channels.firstChild);
      const q = state.filter.trim().toLowerCase();
      for (const ch of state.channels) {
        if (!ch.joined) continue;
        const chMatch = !q || ch.name.toLowerCase().includes(q);
        const matchingTopics = ch.topics.filter((t) => !q || chMatch || t.name.toLowerCase().includes(q));
        if (!chMatch && matchingTopics.length === 0) continue;

        const isCollapsed = q ? false : Boolean(ch.collapsed);
        const chBtn = makeEl('button', `app-row app-row--channel${ch.muted ? ' is-muted' : ''}${isCollapsed ? ' is-collapsed' : ''}`);
        chBtn.type = 'button';
        chBtn.setAttribute('aria-expanded', String(!isCollapsed));
        const chLabel = makeEl('span', 'app-row__label');
        const chev = makeEl('span', 'app-chevron');
        chev.setAttribute('aria-hidden', 'true');
        chev.innerHTML = '<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M2.5 4.25 6 7.75l3.5-3.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';
        chLabel.appendChild(chev);
        const dot = makeEl('span', 'app-dot');
        dot.style.background = ch.muted ? '#5b6270' : ch.color;
        chLabel.appendChild(dot);
        chLabel.appendChild(document.createTextNode(`#${ch.name}`));
        chBtn.appendChild(chLabel);
        const chCount = totalChannelUnreads(ch);
        if (chCount > 0) chBtn.appendChild(makeEl('span', 'app-badge', String(chCount)));
        chBtn.addEventListener('click', () => {
          ch.collapsed = !ch.collapsed;
          renderSidebar();
        });
        els.channels.appendChild(chBtn);

        if (isCollapsed) continue;
        for (const t of matchingTopics) {
          const isActive = state.active.kind === 'topic'
            && state.active.channel === ch.id
            && state.active.topic === t.name;
          const tBtn = makeEl('button', `app-row app-row--topic${isActive ? ' is-active' : ''}`);
          tBtn.type = 'button';
          tBtn.appendChild(makeEl('span', 'app-row__label', t.name));
          if (t.unread > 0 && !ch.muted && !t.muted) {
            tBtn.appendChild(makeEl('span', 'app-badge', String(t.unread)));
          }
          tBtn.addEventListener('click', () => setActive({ kind: 'topic', channel: ch.id, topic: t.name }));
          els.channels.appendChild(tBtn);
        }
      }

      els.browse.classList.toggle('is-active', state.active.kind === 'browse');

      while (els.people.firstChild) els.people.removeChild(els.people.firstChild);
      for (const dm of state.dms) {
        const isActive = state.active.kind === 'dm' && state.active.id === dm.id;
        const btn = makeEl('button', `app-row${isActive ? ' is-active' : ''}`);
        btn.type = 'button';
        const label = makeEl('span', 'app-row__label');
        label.appendChild(makeEl('span', `app-dot app-dot--${dm.status}`));
        label.appendChild(document.createTextNode(dm.name));
        btn.appendChild(label);
        if (dm.unread > 0) btn.appendChild(makeEl('span', 'app-badge', String(dm.unread)));
        btn.addEventListener('click', () => setActive({ kind: 'dm', id: dm.id }));
        els.people.appendChild(btn);
      }
    };

    const renderMessage = (msg) => {
      const wrap = makeEl('article', 'app-msg');
      const head = makeEl('div', 'app-msg__head');
      head.appendChild(makeEl('span', 'app-msg__author', msg.author));
      head.appendChild(makeEl('span', 'app-msg__time', msg.time));
      wrap.appendChild(head);

      const body = makeEl('p', 'app-msg__body');
      appendFormattedBody(body, msg.body);
      wrap.appendChild(body);

      if (msg.math) {
        wrap.appendChild(makeEl('div', 'app-math', msg.math));
      }

      if (msg.todo) {
        const box = makeEl('div', 'app-todo');
        box.appendChild(makeEl('div', 'app-todo__title', msg.todo.title));
        msg.todo.items.forEach((item) => {
          const row = makeEl('label', `app-todo__item${item.done ? ' is-done' : ''}`);
          const cb = document.createElement('input');
          cb.type = 'checkbox';
          cb.checked = item.done;
          cb.addEventListener('change', () => {
            item.done = cb.checked;
            render();
          });
          const textWrap = makeEl('span', 'app-todo__text', item.text);
          if (item.desc) textWrap.appendChild(makeEl('span', 'app-todo__desc', item.desc));
          row.appendChild(cb);
          row.appendChild(textWrap);
          box.appendChild(row);
        });
        const form = makeEl('form', 'app-todo__form');
        const input = makeEl('input', 'app-todo__input');
        input.type = 'text';
        input.placeholder = 'Add task';
        input.setAttribute('aria-label', 'Add task');
        const addBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Add');
        addBtn.type = 'submit';
        form.appendChild(input);
        form.appendChild(addBtn);
        form.addEventListener('submit', (e) => {
          e.preventDefault();
          const val = input.value.trim();
          if (!val) return;
          msg.todo.items.push({ text: val, desc: '', done: false });
          render();
        });
        box.appendChild(form);
        wrap.appendChild(box);
      }

      if (msg.reactions && msg.reactions.length > 0) {
        const row = makeEl('div', 'app-reactions');
        for (const r of msg.reactions) {
          const btn = makeEl('button', `app-react${r.reacted ? ' is-reacted' : ''}`);
          btn.type = 'button';
          btn.textContent = `${r.emoji} ${r.count}`;
          btn.setAttribute('aria-pressed', String(r.reacted));
          btn.addEventListener('click', () => {
            r.reacted = !r.reacted;
            r.count += r.reacted ? 1 : -1;
            render();
          });
          row.appendChild(btn);
        }
        wrap.appendChild(row);
      }

      return wrap;
    };

    const renderBody = () => {
      while (els.body.firstChild) els.body.removeChild(els.body.firstChild);
      els.composer.hidden = true;
      els.markRead.hidden = true;
      els.muteTopic.hidden = true;
      els.subtitle.textContent = '';

      const { active } = state;

      if (active.kind === 'topic') {
        const ch = state.channels.find((c) => c.id === active.channel);
        const topic = ch && ch.topics.find((t) => t.name === active.topic);
        if (!ch || !topic) return;
        els.title.textContent = `#${ch.name} > ${topic.name}`;
        els.subtitle.textContent = topic.muted ? 'Muted' : '';
        els.muteTopic.hidden = false;
        els.muteTopic.title = topic.muted ? 'Unmute topic' : 'Mute topic';
        els.muteTopic.setAttribute('aria-label', topic.muted ? 'Unmute topic' : 'Mute topic');
        topic.messages.forEach((m) => els.body.appendChild(renderMessage(m)));
        els.composer.hidden = false;
        els.input.placeholder = `Message #${ch.name} > ${topic.name}`;
        return;
      }

      if (active.kind === 'dm') {
        const dm = state.dms.find((d) => d.id === active.id);
        if (!dm) return;
        els.title.textContent = dm.name;
        els.subtitle.textContent = dm.status === 'online' ? 'Online' : dm.status === 'idle' ? 'Idle' : '';
        dm.messages.forEach((m) => els.body.appendChild(renderMessage(m)));
        els.composer.hidden = false;
        els.input.placeholder = `Message ${dm.name}`;
        return;
      }

      if (active.kind === 'inbox') {
        els.title.textContent = 'Inbox';
        const list = makeEl('div', 'app-list');
        for (const dm of state.dms) {
          const last = dm.messages[dm.messages.length - 1];
          const card = makeEl('button', 'app-card app-card--clickable');
          card.type = 'button';
          const avatar = makeEl('span', 'app-avatar', dm.initials);
          avatar.style.background = dm.color;
          card.appendChild(avatar);
          const main = makeEl('div', 'app-card__main');
          main.appendChild(makeEl('div', 'app-card__title', dm.name));
          main.appendChild(makeEl('p', 'app-card__desc', last ? last.body : ''));
          card.appendChild(main);
          if (dm.unread > 0) card.appendChild(makeEl('span', 'app-badge app-badge--accent', String(dm.unread)));
          card.addEventListener('click', () => setActive({ kind: 'dm', id: dm.id }));
          list.appendChild(card);
        }
        els.body.appendChild(list);
        return;
      }

      if (active.kind === 'unread') {
        els.title.textContent = 'Unread';
        const entries = [];
        for (const ch of state.channels) {
          if (!ch.joined || ch.muted) continue;
          for (const t of ch.topics) {
            if (!t.muted && t.unread > 0) {
              entries.push({
                title: `#${ch.name} > ${t.name}`,
                preview: t.messages[t.messages.length - 1]?.body || '',
                count: t.unread,
                open: () => setActive({ kind: 'topic', channel: ch.id, topic: t.name }),
                clear: () => { t.unread = 0; render(); },
              });
            }
          }
        }
        for (const dm of state.dms) {
          if (dm.unread > 0) {
            entries.push({
              title: dm.name,
              preview: dm.messages[dm.messages.length - 1]?.body || '',
              count: dm.unread,
              open: () => setActive({ kind: 'dm', id: dm.id }),
              clear: () => { dm.unread = 0; render(); },
            });
          }
        }
        if (entries.length === 0) {
          els.body.appendChild(makeEl('div', 'app-empty', 'All caught up. No unread messages.'));
          return;
        }
        els.markRead.hidden = false;
        const list = makeEl('div', 'app-list');
        for (const entry of entries) {
          const card = makeEl('div', 'app-card');
          const main = makeEl('div', 'app-card__main');
          const title = makeEl('div', 'app-card__title', entry.title);
          title.appendChild(makeEl('span', 'app-badge app-badge--accent', String(entry.count)));
          main.appendChild(title);
          main.appendChild(makeEl('p', 'app-card__desc', entry.preview));
          card.appendChild(main);
          const actions = makeEl('div', 'app-card__actions');
          const openBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Open');
          openBtn.type = 'button';
          openBtn.addEventListener('click', entry.open);
          const readBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Mark read');
          readBtn.type = 'button';
          readBtn.addEventListener('click', entry.clear);
          actions.appendChild(openBtn);
          actions.appendChild(readBtn);
          card.appendChild(actions);
          list.appendChild(card);
        }
        els.body.appendChild(list);
        return;
      }

      if (active.kind === 'browse') {
        els.title.textContent = 'Browse channels';
        const list = makeEl('div', 'app-list');
        for (const ch of state.channels) {
          const card = makeEl('div', 'app-card');
          const main = makeEl('div', 'app-card__main');
          const title = makeEl('div', 'app-card__title');
          const dot = makeEl('span', 'app-dot');
          dot.style.background = ch.color;
          title.appendChild(dot);
          title.appendChild(document.createTextNode(`#${ch.name}${ch.private ? ' (private)' : ''}`));
          main.appendChild(title);
          main.appendChild(makeEl('p', 'app-card__desc', ch.desc));
          card.appendChild(main);
          const actions = makeEl('div', 'app-card__actions');
          if (ch.joined) {
            const muteBtn = makeEl('button', 'btn btn--quiet btn--sm', ch.muted ? 'Unmute' : 'Mute');
            muteBtn.type = 'button';
            muteBtn.addEventListener('click', () => { ch.muted = !ch.muted; render(); });
            const leaveBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Leave');
            leaveBtn.type = 'button';
            leaveBtn.addEventListener('click', () => { ch.joined = false; render(); });
            actions.appendChild(muteBtn);
            actions.appendChild(leaveBtn);
          } else {
            const joinBtn = makeEl('button', 'btn btn--primary btn--sm', 'Join');
            joinBtn.type = 'button';
            joinBtn.addEventListener('click', () => { ch.joined = true; render(); });
            actions.appendChild(joinBtn);
          }
          card.appendChild(actions);
          list.appendChild(card);
        }
        els.body.appendChild(list);
        return;
      }

      if (active.kind === 'feed') {
        els.title.textContent = 'Combined Feed';
        for (const ch of state.channels) {
          if (!ch.joined) continue;
          for (const t of ch.topics) {
            const last = t.messages[t.messages.length - 1];
            if (last) els.body.appendChild(renderMessage({ ...last, author: `${last.author} · #${ch.name} > ${t.name}` }));
          }
        }
        return;
      }

      if (active.kind === 'mentions') {
        els.title.textContent = 'Mentions';
        const general = state.channels.find((c) => c.id === 'general');
        const msg = general && general.topics[0] && general.topics[0].messages[1];
        if (msg) els.body.appendChild(renderMessage(msg));
        return;
      }

      if (active.kind === 'starred') {
        els.title.textContent = 'Starred';
        const general = state.channels.find((c) => c.id === 'general');
        const mathMsg = general && general.topics[0] && general.topics[0].messages[2];
        const iago = state.dms.find((d) => d.id === 'iago');
        const dmMsg = iago && iago.messages[iago.messages.length - 1];
        if (mathMsg) els.body.appendChild(renderMessage(mathMsg));
        if (dmMsg) els.body.appendChild(renderMessage(dmMsg));
      }
    };

    const render = () => {
      renderSidebar();
      renderBody();
    };

    els.filter.addEventListener('input', () => {
      state.filter = els.filter.value;
      renderSidebar();
    });

    if (els.filterToggle) {
      els.filterToggle.addEventListener('click', () => {
        state.filterOpen = !state.filterOpen;
        els.filter.hidden = !state.filterOpen;
        els.filterToggle.setAttribute('aria-expanded', String(state.filterOpen));
        if (state.filterOpen) {
          els.filter.focus();
        } else {
          state.filter = '';
          els.filter.value = '';
          renderSidebar();
        }
      });
    }

    els.browse.addEventListener('click', () => setActive({ kind: 'browse' }));

    els.markRead.addEventListener('click', () => {
      for (const ch of state.channels) {
        for (const t of ch.topics) t.unread = 0;
      }
      for (const dm of state.dms) dm.unread = 0;
      render();
    });

    els.muteTopic.addEventListener('click', () => {
      if (state.active.kind !== 'topic') return;
      const ch = state.channels.find((c) => c.id === state.active.channel);
      const topic = ch && ch.topics.find((t) => t.name === state.active.topic);
      if (topic) {
        topic.muted = !topic.muted;
        render();
      }
    });

    els.composer.addEventListener('submit', (e) => {
      e.preventDefault();
      const text = els.input.value.trim();
      if (!text) return;
      const now = new Date().toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
      const msg = {
        id: state.nextMsgId++,
        author: 'Ada Lovelace',
        time: now,
        body: text,
        reactions: [],
      };
      if (state.active.kind === 'topic') {
        const ch = state.channels.find((c) => c.id === state.active.channel);
        const topic = ch && ch.topics.find((t) => t.name === state.active.topic);
        if (topic) topic.messages.push(msg);
      } else if (state.active.kind === 'dm') {
        const dm = state.dms.find((d) => d.id === state.active.id);
        if (dm) dm.messages.push(msg);
      }
      els.input.value = '';
      render();
      els.body.scrollTop = els.body.scrollHeight;
    });

    if (els.reset) {
      els.reset.hidden = false;
      els.reset.addEventListener('click', () => {
        state = createInitialState();
        els.filter.value = '';
        els.filter.hidden = true;
        if (els.filterToggle) els.filterToggle.setAttribute('aria-expanded', 'false');
        els.input.value = '';
        render();
      });
    }

    els.toggles.forEach((btn) => {
      btn.addEventListener('click', () => {
        const open = demoRoot.classList.toggle('is-sidebar-open');
        syncSidebarAria(open);
      });
    });

    demoRoot.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && demoRoot.classList.contains('is-sidebar-open')) {
        demoRoot.classList.remove('is-sidebar-open');
        syncSidebarAria(false);
      }
    });

    render();
  }
})();
