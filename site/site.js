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
      collapseAll: demoRoot.querySelector('[data-demo-collapse-all]'),
      browse: demoRoot.querySelector('[data-demo-browse]'),
      settingsBtn: demoRoot.querySelector('[data-demo-settings-btn]'),
      statusRow: demoRoot.querySelector('[data-demo-status-row]'),
      statusDot: demoRoot.querySelector('[data-demo-status-dot]'),
      statusText: demoRoot.querySelector('[data-demo-status-text]'),
      mcpBtn: demoRoot.querySelector('[data-demo-mcp-btn]'),
      mcpLabel: demoRoot.querySelector('[data-demo-mcp-label]'),
      title: demoRoot.querySelector('[data-demo-title]'),
      subtitle: demoRoot.querySelector('[data-demo-subtitle]'),
      compact: demoRoot.querySelector('[data-demo-compact]'),
      inboxFilter: demoRoot.querySelector('[data-demo-inbox-filter]'),
      markRead: demoRoot.querySelector('[data-demo-mark-read]'),
      muteTopic: demoRoot.querySelector('[data-demo-mute-topic]'),
      banner: demoRoot.querySelector('[data-demo-banner]'),
      bannerText: demoRoot.querySelector('[data-demo-banner-text]'),
      bannerClose: demoRoot.querySelector('[data-demo-banner-close]'),
      body: demoRoot.querySelector('[data-demo-body]'),
      scheduleMenu: demoRoot.querySelector('[data-demo-schedule-menu]'),
      scheduleBtn: demoRoot.querySelector('[data-demo-schedule-btn]'),
      composer: demoRoot.querySelector('[data-demo-composer]'),
      input: demoRoot.querySelector('[data-demo-input]'),
      reset: document.querySelector('[data-demo-reset]'),
      toggles: demoRoot.querySelectorAll('[data-demo-sidebar-toggle]'),
    };

    const CHANNEL_COLORS = ['#38d9a9', '#6c8cff', '#e5b869', '#f07b6e', '#a78bfa', '#45c4e8'];
    const CHANNEL_EMOJIS = ['', '🚀', '🎨', '🛠️', '🔒'];
    const THEMES = [
      { id: 'default', label: 'Default', color: '#6c8cff' },
      { id: 'paper', label: 'Paper', color: '#d9a04a' },
      { id: 'grove', label: 'Grove', color: '#38d9a9' },
      { id: 'ocean', label: 'Ocean', color: '#45c4e8' },
      { id: 'ember', label: 'Ember', color: '#f07b6e' },
      { id: 'iris', label: 'Iris', color: '#a78bfa' },
    ];
    const STATUS_PRESETS = [
      { emoji: '🛠', text: 'Busy' },
      { emoji: '📅', text: 'In a meeting' },
      { emoji: '🚌', text: 'Commuting' },
      { emoji: '🏠', text: 'Working remotely' },
    ];
    const MCP_CLIENTS = [
      {
        id: 'claude',
        label: 'Claude Code',
        hint: 'Run in your terminal to add Piluz for your user:',
        cmd: 'claude mcp add --scope user piluz -- /usr/local/bin/piluz --mcp',
      },
      {
        id: 'codex',
        label: 'Codex',
        hint: 'Add to ~/.codex/config.toml:',
        cmd: '[mcp_servers.piluz]\ncommand = "/usr/local/bin/piluz"\nargs = ["--mcp"]',
      },
      {
        id: 'opencode',
        label: 'opencode',
        hint: 'Add to opencode.json (includes permission rule to ask before sending):',
        cmd: '{\n  "mcp": {\n    "servers": {\n      "piluz": {\n        "type": "local",\n        "command": ["/usr/local/bin/piluz", "--mcp"]\n      }\n    }\n  },\n  "permissions": [\n    { "action": "piluz_send_message", "resource": "*", "effect": "ask" }\n  ]\n}',
      },
      {
        id: 'antigravity',
        label: 'Antigravity',
        hint: 'Add to your MCP server configuration:',
        cmd: '{\n  "mcpServers": {\n    "piluz": {\n      "command": "/usr/local/bin/piluz",\n      "args": ["--mcp"]\n    }\n  }\n}',
      },
      {
        id: 'other',
        label: 'Other',
        hint: 'Stdio MCP command:',
        cmd: '/usr/local/bin/piluz --mcp',
      },
    ];

    const systemLight = window.matchMedia && window.matchMedia('(prefers-color-scheme: light)');

    const createInitialState = () => ({
      active: { kind: 'topic', channel: 'general', topic: 'Welcome' },
      settingsTab: 'appearance',
      mcpClient: 'claude',
      filter: '',
      filterOpen: false,
      compact: false,
      inboxArchived: false,
      banner: '',
      scheduleOpen: false,
      mode: 'dark',
      theme: 'default',
      background: 'none',
      channelIndicator: 'dot',
      sectionFontSize: 13,
      availability: 'online',
      statusEmoji: '',
      statusText: '',
      nextMsgId: 200,
      channels: [
        {
          id: 'general',
          name: 'general',
          desc: 'Release coordination, build checks, and daily updates.',
          color: '#38d9a9',
          emoji: '',
          joined: true,
          muted: false,
          private: false,
          collapsed: false,
          topics: [
            {
              name: 'Welcome',
              unread: 0,
              muted: false,
              time: '10:40 AM',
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
              time: '9:18 AM',
              messages: [
                {
                  id: 4,
                  author: 'Iago',
                  time: '9:12 AM',
                  body: 'Welcome to the Piluz demo workspace. Open Settings to try themes, status, and channel colors.',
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
              time: '11:55 AM',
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
          emoji: '',
          joined: true,
          muted: false,
          private: false,
          collapsed: false,
          topics: [
            {
              name: 'mockups',
              unread: 2,
              muted: false,
              time: '10:11 AM',
              messages: [
                {
                  id: 7,
                  author: 'Ada Lovelace',
                  time: '10:05 AM',
                  body: 'Updated the sidebar density and unread pill contrast for all six themes.',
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
              time: 'Yesterday',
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
          emoji: '',
          joined: false,
          muted: false,
          private: false,
          collapsed: false,
          topics: [
            {
              name: 'releases',
              unread: 0,
              muted: false,
              time: 'Yesterday',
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
          emoji: '',
          joined: true,
          muted: true,
          private: true,
          collapsed: false,
          topics: [
            {
              name: 'roadmap',
              unread: 0,
              muted: false,
              time: 'Mon',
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
          pinned: false,
          muted: false,
          archived: false,
          newAfterId: 101,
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
          pinned: false,
          muted: false,
          archived: false,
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
          pinned: false,
          muted: false,
          archived: false,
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
          pinned: false,
          muted: false,
          archived: false,
          messages: [
            { id: 108, author: 'Ada Lovelace', time: 'Oct 6', body: 'Reading list: Notes on the offline SQLite sync loop.', reactions: [] },
          ],
        },
      ],
      suggested: [
        { name: 'Aaron Moor', initials: 'AM', color: '#a78bfa', status: 'online' },
        { name: 'Beatrice Messina', initials: 'BM', color: '#fb923c', status: 'online' },
      ],
    });

    let state = createInitialState();

    const effectiveMode = () => {
      if (state.mode === 'system') return systemLight && systemLight.matches ? 'light' : 'dark';
      return state.mode;
    };

    const applyAppearance = () => {
      demoRoot.dataset.mode = effectiveMode();
      demoRoot.dataset.theme = state.theme;
      demoRoot.dataset.bg = state.background;
      demoRoot.style.setProperty('--d-section-size', `${state.sectionFontSize}px`);
    };

    const totalChannelUnreads = (ch) => (
      ch.muted || !ch.joined ? 0 : ch.topics.reduce((sum, t) => sum + (t.muted ? 0 : t.unread), 0)
    );
    const totalUnread = () => (
      state.channels.reduce((sum, c) => sum + totalChannelUnreads(c), 0)
      + state.dms.reduce((sum, d) => sum + (d.muted || d.archived ? 0 : d.unread), 0)
    );
    const dmUnread = () => state.dms.reduce((sum, d) => sum + (d.muted || d.archived ? 0 : d.unread), 0);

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

    const setBanner = (msg) => {
      state.banner = msg;
      if (!els.banner || !els.bannerText) return;
      if (msg) {
        els.bannerText.textContent = msg;
        els.banner.hidden = false;
      } else {
        els.banner.hidden = true;
      }
    };

    const setScheduleOpen = (open) => {
      state.scheduleOpen = open;
      if (els.scheduleMenu) els.scheduleMenu.hidden = !open;
      if (els.scheduleBtn) els.scheduleBtn.setAttribute('aria-expanded', String(open));
    };

    const syncSidebarAria = (open) => {
      els.toggles.forEach((btn) => btn.setAttribute('aria-expanded', String(open)));
    };

    const setActive = (target) => {
      state.active = target;
      els.input.value = '';
      setScheduleOpen(false);
      setBanner('');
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

      const joined = state.channels.filter((c) => c.joined);
      const allCollapsed = joined.length > 0 && joined.every((c) => c.collapsed);
      if (els.collapseAll) {
        els.collapseAll.title = allCollapsed ? 'Expand all channels' : 'Collapse all channels';
        els.collapseAll.setAttribute('aria-label', allCollapsed ? 'Expand all channels' : 'Collapse all channels');
      }

      while (els.channels.firstChild) els.channels.removeChild(els.channels.firstChild);
      const q = state.filter.trim().toLowerCase();
      for (const ch of state.channels) {
        if (!ch.joined) continue;
        const chMatch = !q || ch.name.toLowerCase().includes(q);
        const matchingTopics = ch.topics.filter((t) => !q || chMatch || t.name.toLowerCase().includes(q));
        if (!chMatch && matchingTopics.length === 0) continue;

        const isCollapsed = q ? false : Boolean(ch.collapsed);
        const isChannelActive = state.active.kind === 'channel' && state.active.channel === ch.id;
        const row = makeEl('div', `app-ch-row${ch.muted ? ' is-muted' : ''}${isCollapsed ? ' is-collapsed' : ''}${isChannelActive ? ' is-active' : ''}`);

        const toggleBtn = makeEl('button', 'app-ch-toggle');
        toggleBtn.type = 'button';
        toggleBtn.setAttribute('aria-label', `${isCollapsed ? 'Expand' : 'Collapse'} #${ch.name}`);
        toggleBtn.setAttribute('aria-expanded', String(!isCollapsed));
        const chev = makeEl('span', 'app-chevron');
        chev.setAttribute('aria-hidden', 'true');
        chev.innerHTML = '<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M2.5 4.25 6 7.75l3.5-3.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';
        toggleBtn.appendChild(chev);
        toggleBtn.addEventListener('click', () => {
          ch.collapsed = !ch.collapsed;
          renderSidebar();
        });
        row.appendChild(toggleBtn);

        const nameBtn = makeEl('button', `app-ch-name${ch.muted ? ' is-muted' : ''}${state.channelIndicator === 'name' && !ch.muted ? ' app-ch-name--colored' : ''}`);
        nameBtn.type = 'button';
        const label = makeEl('span', 'app-row__label');
        if (ch.emoji) {
          label.appendChild(makeEl('span', 'app-ch-emoji', ch.emoji));
        } else if (state.channelIndicator === 'dot') {
          const dot = makeEl('span', 'app-dot');
          dot.style.background = ch.muted ? '#5b6270' : ch.color;
          label.appendChild(dot);
        }
        const nameText = makeEl('span', 'app-ch-label-text', `#${ch.name}`);
        if (state.channelIndicator === 'name' && !ch.muted) {
          nameBtn.style.setProperty('--ch-color', ch.color);
        }
        label.appendChild(nameText);
        nameBtn.appendChild(label);
        const chCount = totalChannelUnreads(ch);
        if (chCount > 0) nameBtn.appendChild(makeEl('span', 'app-badge', String(chCount)));
        nameBtn.addEventListener('click', () => setActive({ kind: 'channel', channel: ch.id }));
        row.appendChild(nameBtn);
        els.channels.appendChild(row);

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
      if (els.settingsBtn) els.settingsBtn.classList.toggle('is-active', state.active.kind === 'settings');
      if (els.mcpBtn) els.mcpBtn.classList.toggle('is-active', state.active.kind === 'mcp');

      while (els.people.firstChild) els.people.removeChild(els.people.firstChild);
      for (const dm of state.dms) {
        if (dm.archived) continue;
        const isActive = state.active.kind === 'dm' && state.active.id === dm.id;
        const btn = makeEl('button', `app-row${isActive ? ' is-active' : ''}`);
        btn.type = 'button';
        const label = makeEl('span', 'app-row__label');
        label.appendChild(makeEl('span', `app-dot app-dot--${dm.status}`));
        label.appendChild(document.createTextNode(dm.name));
        btn.appendChild(label);
        if (dm.unread > 0 && !dm.muted) btn.appendChild(makeEl('span', 'app-badge', String(dm.unread)));
        btn.addEventListener('click', () => setActive({ kind: 'dm', id: dm.id }));
        els.people.appendChild(btn);
      }

      if (els.statusDot && els.statusText) {
        els.statusDot.className = `app-dot app-dot--${state.availability}`;
        const custom = [state.statusEmoji, state.statusText].filter(Boolean).join(' ').trim();
        els.statusText.textContent = custom || (state.availability === 'online' ? 'Online' : 'Invisible');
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

    const renderCompactRows = (rows) => {
      const list = makeEl('div', 'app-compact-list');
      for (const r of rows) {
        const btn = makeEl('button', 'app-compact-row');
        btn.type = 'button';
        btn.appendChild(makeEl('span', 'app-compact-row__name', r.name));
        btn.appendChild(makeEl('span', 'app-compact-row__preview', r.preview));
        btn.appendChild(makeEl('span', 'app-compact-row__time', r.time));
        if (r.unread > 0) btn.appendChild(makeEl('span', 'app-badge app-badge--accent', String(r.unread)));
        else btn.appendChild(makeEl('span', '', ''));
        btn.addEventListener('click', r.open);
        list.appendChild(btn);
      }
      return list;
    };

    const renderSettings = () => {
      els.title.textContent = 'Settings';
      const wrap = makeEl('div', 'app-settings');
      const nav = makeEl('div', 'app-settings__nav');
      for (const tab of [
        { id: 'account', label: 'Account' },
        { id: 'appearance', label: 'Appearance' },
      ]) {
        const btn = makeEl('button', `app-row${state.settingsTab === tab.id ? ' is-active' : ''}`, tab.label);
        btn.type = 'button';
        btn.dataset.focusKey = `settings-tab:${tab.id}`;
        btn.setAttribute('aria-pressed', String(state.settingsTab === tab.id));
        btn.addEventListener('click', () => {
          state.settingsTab = tab.id;
          render(btn.dataset.focusKey);
        });
        nav.appendChild(btn);
      }
      wrap.appendChild(nav);

      const pane = makeEl('div', 'app-settings__pane');
      if (state.settingsTab === 'account') {
        const profile = makeEl('div', 'app-profile-row');
        const avatar = makeEl('span', 'app-avatar app-avatar--lg', 'AL');
        avatar.style.background = '#a78bfa';
        profile.appendChild(avatar);
        const meta = makeEl('div', '');
        meta.appendChild(makeEl('div', 'app-card__title', 'Ada Lovelace'));
        meta.appendChild(makeEl('p', 'app-card__desc', 'ada@piluz.example'));
        profile.appendChild(meta);
        pane.appendChild(profile);

        const availField = makeEl('div', 'app-field');
        availField.appendChild(makeEl('span', 'app-field__label', 'Availability'));
        const availPills = makeEl('div', 'app-pills');
        for (const opt of [
          { id: 'online', label: 'Online' },
          { id: 'invisible', label: 'Invisible' },
        ]) {
          const active = state.availability === opt.id;
          const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, opt.label);
          btn.type = 'button';
          btn.dataset.focusKey = `avail:${opt.id}`;
          btn.setAttribute('aria-pressed', String(active));
          btn.addEventListener('click', () => {
            state.availability = opt.id;
            render(btn.dataset.focusKey);
          });
          availPills.appendChild(btn);
        }
        availField.appendChild(availPills);
        pane.appendChild(availField);

        const statusField = makeEl('div', 'app-field');
        statusField.appendChild(makeEl('span', 'app-field__label', 'Status'));
        const statusInput = makeEl('input', 'app-composer__input');
        statusInput.type = 'text';
        statusInput.placeholder = 'What is your status?';
        statusInput.value = state.statusText;
        statusInput.setAttribute('aria-label', 'Custom status');
        statusInput.addEventListener('input', () => {
          state.statusText = statusInput.value;
          renderSidebar();
        });
        statusField.appendChild(statusInput);

        const presetRow = makeEl('div', 'app-pills');
        for (const preset of STATUS_PRESETS) {
          const active = state.statusEmoji === preset.emoji && state.statusText === preset.text;
          const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, `${preset.emoji} ${preset.text}`);
          btn.type = 'button';
          btn.dataset.focusKey = `status:${preset.text}`;
          btn.setAttribute('aria-pressed', String(active));
          btn.addEventListener('click', () => {
            state.statusEmoji = preset.emoji;
            state.statusText = preset.text;
            render(btn.dataset.focusKey);
          });
          presetRow.appendChild(btn);
        }
        const clearBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Clear');
        clearBtn.type = 'button';
        clearBtn.dataset.focusKey = 'status:clear';
        clearBtn.addEventListener('click', () => {
          state.statusEmoji = '';
          state.statusText = '';
          render(clearBtn.dataset.focusKey);
        });
        presetRow.appendChild(clearBtn);
        statusField.appendChild(presetRow);
        pane.appendChild(statusField);
      } else {
        const modeField = makeEl('div', 'app-field');
        modeField.appendChild(makeEl('span', 'app-field__label', 'Mode'));
        const modePills = makeEl('div', 'app-pills');
        for (const opt of [
          { id: 'system', label: 'System' },
          { id: 'light', label: 'Light' },
          { id: 'dark', label: 'Dark' },
        ]) {
          const active = state.mode === opt.id;
          const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, opt.label);
          btn.type = 'button';
          btn.dataset.focusKey = `mode:${opt.id}`;
          btn.setAttribute('aria-pressed', String(active));
          btn.addEventListener('click', () => {
            state.mode = opt.id;
            render(btn.dataset.focusKey);
          });
          modePills.appendChild(btn);
        }
        modeField.appendChild(modePills);
        pane.appendChild(modeField);

        const themeField = makeEl('div', 'app-field');
        themeField.appendChild(makeEl('span', 'app-field__label', 'Theme'));
        const grid = makeEl('div', 'app-theme-grid');
        for (const theme of THEMES) {
          const active = state.theme === theme.id;
          const card = makeEl('button', `app-theme-card${active ? ' is-selected' : ''}`);
          card.type = 'button';
          card.dataset.focusKey = `theme:${theme.id}`;
          card.setAttribute('aria-pressed', String(active));
          card.appendChild(makeEl('span', '', theme.label));
          const dot = makeEl('span', 'app-theme-dot');
          dot.style.background = theme.color;
          card.appendChild(dot);
          card.addEventListener('click', () => {
            state.theme = theme.id;
            render(card.dataset.focusKey);
          });
          grid.appendChild(card);
        }
        themeField.appendChild(grid);
        pane.appendChild(themeField);

        const bgField = makeEl('div', 'app-field');
        bgField.appendChild(makeEl('span', 'app-field__label', 'Background'));
        const bgPills = makeEl('div', 'app-pills');
        for (const opt of [
          { id: 'none', label: 'None' },
          { id: 'dots', label: 'Dots' },
          { id: 'grid', label: 'Grid' },
          { id: 'mesh', label: 'Mesh' },
        ]) {
          const active = state.background === opt.id;
          const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, opt.label);
          btn.type = 'button';
          btn.dataset.focusKey = `bg:${opt.id}`;
          btn.setAttribute('aria-pressed', String(active));
          btn.addEventListener('click', () => {
            state.background = opt.id;
            render(btn.dataset.focusKey);
          });
          bgPills.appendChild(btn);
        }
        bgField.appendChild(bgPills);
        pane.appendChild(bgField);

        const indField = makeEl('div', 'app-field');
        indField.appendChild(makeEl('span', 'app-field__label', 'Channel indicator'));
        const indPills = makeEl('div', 'app-pills');
        for (const opt of [
          { id: 'dot', label: 'Color dot' },
          { id: 'name', label: 'Colored channel name' },
        ]) {
          const active = state.channelIndicator === opt.id;
          const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, opt.label);
          btn.type = 'button';
          btn.dataset.focusKey = `ind:${opt.id}`;
          btn.setAttribute('aria-pressed', String(active));
          btn.addEventListener('click', () => {
            state.channelIndicator = opt.id;
            render(btn.dataset.focusKey);
          });
          indPills.appendChild(btn);
        }
        indField.appendChild(indPills);
        pane.appendChild(indField);

        const sizeField = makeEl('div', 'app-field');
        sizeField.appendChild(makeEl('span', 'app-field__label', `Sidebar heading size (${state.sectionFontSize} px)`));
        const slider = makeEl('input', 'app-range');
        slider.type = 'range';
        slider.min = '11';
        slider.max = '20';
        slider.step = '1';
        slider.value = String(state.sectionFontSize);
        slider.setAttribute('aria-label', 'Sidebar heading size');
        slider.addEventListener('input', () => {
          state.sectionFontSize = Number(slider.value);
          applyAppearance();
          sizeField.firstChild.textContent = `Sidebar heading size (${state.sectionFontSize} px)`;
        });
        sizeField.appendChild(slider);
        pane.appendChild(sizeField);
      }

      wrap.appendChild(pane);
      els.body.appendChild(wrap);
    };

    const renderMcp = () => {
      els.title.textContent = 'MCP connections';
      const pane = makeEl('div', 'app-settings__pane');
      const agentsLabel = makeEl('span', 'app-field__label', 'Connected MCP agents');
      pane.appendChild(agentsLabel);
      const list = makeEl('div', 'app-list');
      for (const agent of [
        { name: 'Claude Code', version: 'v2.1.4', detail: 'Connected 10:46 AM (14m), Last tool: save_draft' },
        { name: 'Codex', version: 'v0.19.0', detail: 'Connected 10:56 AM (4m), Last tool: find_conversations' },
      ]) {
        const card = makeEl('div', 'app-card');
        const main = makeEl('div', 'app-card__main');
        const title = makeEl('div', 'app-card__title');
        title.appendChild(makeEl('span', 'app-dot app-dot--online'));
        title.appendChild(document.createTextNode(`${agent.name} `));
        title.appendChild(makeEl('span', 'app-msg__time', agent.version));
        main.appendChild(title);
        main.appendChild(makeEl('p', 'app-card__desc', agent.detail));
        card.appendChild(main);
        list.appendChild(card);
      }
      pane.appendChild(list);

      const setupField = makeEl('div', 'app-field');
      setupField.appendChild(makeEl('span', 'app-field__label', 'Add Piluz to an AI agent'));
      const pills = makeEl('div', 'app-pills');
      for (const client of MCP_CLIENTS) {
        const active = state.mcpClient === client.id;
        const btn = makeEl('button', `btn btn--quiet btn--sm${active ? ' is-selected' : ''}`, client.label);
        btn.type = 'button';
        btn.dataset.focusKey = `mcp:${client.id}`;
        btn.setAttribute('aria-pressed', String(active));
        btn.addEventListener('click', () => {
          state.mcpClient = client.id;
          render(btn.dataset.focusKey);
        });
        pills.appendChild(btn);
      }
      setupField.appendChild(pills);

      const selected = MCP_CLIENTS.find((c) => c.id === state.mcpClient) || MCP_CLIENTS[0];
      setupField.appendChild(makeEl('p', 'app-card__desc', selected.hint));
      const cmdBox = makeEl('div', 'app-mcp-cmd');
      cmdBox.appendChild(makeEl('pre', '', selected.cmd));
      const copyBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Copy');
      copyBtn.type = 'button';
      copyBtn.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(selected.cmd);
          copyBtn.textContent = 'Copied';
        } catch {
          copyBtn.textContent = 'Select';
        }
        setTimeout(() => { copyBtn.textContent = 'Copy'; }, 1600);
      });
      cmdBox.appendChild(copyBtn);
      setupField.appendChild(cmdBox);
      pane.appendChild(setupField);
      els.body.appendChild(pane);
    };

    const renderBody = () => {
      while (els.body.firstChild) els.body.removeChild(els.body.firstChild);
      els.composer.hidden = true;
      els.markRead.hidden = true;
      els.muteTopic.hidden = true;
      if (els.compact) els.compact.hidden = true;
      if (els.inboxFilter) els.inboxFilter.hidden = true;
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

      if (active.kind === 'channel') {
        const ch = state.channels.find((c) => c.id === active.channel);
        if (!ch) return;
        els.title.textContent = `#${ch.name}`;
        els.subtitle.textContent = `${ch.topics.length} topics`;
        if (els.compact) {
          els.compact.hidden = false;
          els.compact.classList.toggle('is-selected', state.compact);
        }
        if (state.compact) {
          els.body.appendChild(renderCompactRows(ch.topics.map((t) => {
            const first = t.messages[0];
            return {
              name: t.name,
              preview: first ? `${first.author}: ${first.body}` : '',
              time: t.time || '',
              unread: ch.muted || t.muted ? 0 : t.unread,
              open: () => setActive({ kind: 'topic', channel: ch.id, topic: t.name }),
            };
          })));
        } else {
          const list = makeEl('div', 'app-list');
          for (const t of ch.topics) {
            const first = t.messages[0];
            const card = makeEl('button', 'app-card app-card--clickable');
            card.type = 'button';
            const main = makeEl('div', 'app-card__main');
            const title = makeEl('div', 'app-card__title', t.name);
            if (t.unread > 0 && !ch.muted && !t.muted) title.appendChild(makeEl('span', 'app-badge app-badge--accent', String(t.unread)));
            main.appendChild(title);
            main.appendChild(makeEl('p', 'app-card__desc', first ? `${first.author}: ${first.body}` : ''));
            card.appendChild(main);
            card.addEventListener('click', () => setActive({ kind: 'topic', channel: ch.id, topic: t.name }));
            list.appendChild(card);
          }
          els.body.appendChild(list);
        }
        return;
      }

      if (active.kind === 'dm') {
        const dm = state.dms.find((d) => d.id === active.id);
        if (!dm) return;
        els.title.textContent = dm.name;
        els.subtitle.textContent = dm.status === 'online' ? 'Online' : dm.status === 'idle' ? 'Idle' : '';
        dm.messages.forEach((m) => {
          els.body.appendChild(renderMessage(m));
          if (dm.newAfterId && m.id === dm.newAfterId) {
            els.body.appendChild(makeEl('div', 'app-new-divider', 'New messages'));
          }
        });
        els.composer.hidden = false;
        els.input.placeholder = `Message ${dm.name}`;
        return;
      }

      if (active.kind === 'inbox') {
        els.title.textContent = state.inboxArchived ? 'Inbox (Archived)' : 'Inbox';
        if (els.inboxFilter) {
          els.inboxFilter.hidden = false;
          els.inboxFilter.textContent = state.inboxArchived ? 'Archived' : 'All';
          els.inboxFilter.classList.toggle('is-selected', state.inboxArchived);
        }
        const dms = state.dms
          .filter((d) => Boolean(d.archived) === state.inboxArchived)
          .sort((a, b) => Number(b.pinned) - Number(a.pinned));
        if (dms.length === 0) {
          els.body.appendChild(makeEl('div', 'app-empty', state.inboxArchived ? 'No archived direct messages.' : 'No direct messages yet.'));
        } else {
          const list = makeEl('div', 'app-list');
          for (const dm of dms) {
            const last = dm.messages[dm.messages.length - 1];
            const card = makeEl('div', 'app-card');
            const avatar = makeEl('span', 'app-avatar', dm.initials);
            avatar.style.background = dm.color;
            card.appendChild(avatar);
            const main = makeEl('div', 'app-card__main');
            const title = makeEl('div', 'app-card__title', `${dm.pinned ? '📌 ' : ''}${dm.name}`);
            if (dm.unread > 0 && !dm.muted) title.appendChild(makeEl('span', 'app-badge app-badge--accent', String(dm.unread)));
            main.appendChild(title);
            main.appendChild(makeEl('p', 'app-card__desc', last ? last.body : ''));
            card.appendChild(main);
            const actions = makeEl('div', 'app-card__actions');
            const openBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Open');
            openBtn.type = 'button';
            openBtn.addEventListener('click', () => setActive({ kind: 'dm', id: dm.id }));
            const pinBtn = makeEl('button', 'btn btn--quiet btn--sm', dm.pinned ? 'Unpin' : 'Pin');
            pinBtn.type = 'button';
            pinBtn.dataset.focusKey = `dm-pin:${dm.id}`;
            pinBtn.setAttribute('aria-pressed', String(Boolean(dm.pinned)));
            pinBtn.addEventListener('click', () => { dm.pinned = !dm.pinned; render(pinBtn.dataset.focusKey); });
            const archBtn = makeEl('button', 'btn btn--quiet btn--sm', dm.archived ? 'Restore' : 'Archive');
            archBtn.type = 'button';
            archBtn.dataset.focusKey = `dm-arch:${dm.id}`;
            archBtn.addEventListener('click', () => { dm.archived = !dm.archived; render(archBtn.dataset.focusKey); });
            actions.appendChild(openBtn);
            actions.appendChild(pinBtn);
            actions.appendChild(archBtn);
            card.appendChild(actions);
            list.appendChild(card);
          }
          els.body.appendChild(list);
        }
        if (!state.inboxArchived) {
          els.body.appendChild(makeEl('div', 'app-subhead', 'Suggested'));
          const slist = makeEl('div', 'app-list');
          for (const person of state.suggested) {
            const card = makeEl('div', 'app-card');
            const avatar = makeEl('span', 'app-avatar', person.initials);
            avatar.style.background = person.color;
            card.appendChild(avatar);
            const main = makeEl('div', 'app-card__main');
            main.appendChild(makeEl('div', 'app-card__title', person.name));
            main.appendChild(makeEl('p', 'app-card__desc', 'Online'));
            card.appendChild(main);
            slist.appendChild(card);
          }
          els.body.appendChild(slist);
        }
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
          if (!dm.muted && !dm.archived && dm.unread > 0) {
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
          if (ch.emoji) {
            title.appendChild(makeEl('span', 'app-ch-emoji', ch.emoji));
          } else {
            const dot = makeEl('span', 'app-dot');
            dot.style.background = ch.color;
            title.appendChild(dot);
          }
          title.appendChild(document.createTextNode(`#${ch.name}${ch.private ? ' (private)' : ''}`));
          main.appendChild(title);
          main.appendChild(makeEl('p', 'app-card__desc', ch.desc));
          card.appendChild(main);
          const actions = makeEl('div', 'app-card__actions');
          if (ch.joined) {
            const swatches = makeEl('span', 'app-swatches');
            for (const c of CHANNEL_COLORS) {
              const sw = makeEl('button', `app-swatch${ch.color === c ? ' is-selected' : ''}`);
              sw.type = 'button';
              sw.style.background = c;
              sw.dataset.focusKey = `ch-color:${ch.id}:${c}`;
              sw.setAttribute('aria-pressed', String(ch.color === c));
              sw.setAttribute('aria-label', `Set #${ch.name} color to ${c}`);
              sw.addEventListener('click', () => { ch.color = c; render(sw.dataset.focusKey); });
              swatches.appendChild(sw);
            }
            actions.appendChild(swatches);
            const emojiBtn = makeEl('button', 'btn btn--quiet btn--sm', ch.emoji ? ch.emoji : 'Emoji');
            emojiBtn.type = 'button';
            emojiBtn.dataset.focusKey = `ch-emoji:${ch.id}`;
            emojiBtn.title = 'Cycle channel emoji';
            emojiBtn.addEventListener('click', () => {
              const next = (CHANNEL_EMOJIS.indexOf(ch.emoji) + 1) % CHANNEL_EMOJIS.length;
              ch.emoji = CHANNEL_EMOJIS[next];
              render(emojiBtn.dataset.focusKey);
            });
            const muteBtn = makeEl('button', 'btn btn--quiet btn--sm', ch.muted ? 'Unmute' : 'Mute');
            muteBtn.type = 'button';
            muteBtn.addEventListener('click', () => { ch.muted = !ch.muted; render(); });
            const leaveBtn = makeEl('button', 'btn btn--quiet btn--sm', 'Leave');
            leaveBtn.type = 'button';
            leaveBtn.addEventListener('click', () => { ch.joined = false; render(); });
            actions.appendChild(emojiBtn);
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
        if (els.compact) {
          els.compact.hidden = false;
          els.compact.classList.toggle('is-selected', state.compact);
        }
        if (state.compact) {
          const rows = [];
          for (const ch of state.channels) {
            if (!ch.joined) continue;
            for (const t of ch.topics) {
              const last = t.messages[t.messages.length - 1];
              if (last) {
                rows.push({
                  name: `#${ch.name} > ${t.name}`,
                  preview: `${last.author}: ${last.body}`,
                  time: last.time,
                  unread: ch.muted || t.muted ? 0 : t.unread,
                  open: () => setActive({ kind: 'topic', channel: ch.id, topic: t.name }),
                });
              }
            }
          }
          els.body.appendChild(renderCompactRows(rows));
        } else {
          for (const ch of state.channels) {
            if (!ch.joined) continue;
            for (const t of ch.topics) {
              const last = t.messages[t.messages.length - 1];
              if (last) els.body.appendChild(renderMessage({ ...last, author: `${last.author} · #${ch.name} > ${t.name}` }));
            }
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
        return;
      }

      if (active.kind === 'settings') {
        renderSettings();
        return;
      }

      if (active.kind === 'mcp') {
        renderMcp();
      }
    };

    const render = (focusKey) => {
      applyAppearance();
      renderSidebar();
      renderBody();
      if (focusKey) {
        const target = [...demoRoot.querySelectorAll('[data-focus-key]')]
          .find((el) => el.dataset.focusKey === focusKey);
        if (target) target.focus();
      }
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

    if (els.collapseAll) {
      els.collapseAll.addEventListener('click', () => {
        const joined = state.channels.filter((c) => c.joined);
        const shouldExpand = joined.every((c) => c.collapsed);
        joined.forEach((c) => { c.collapsed = !shouldExpand; });
        renderSidebar();
      });
    }

    els.browse.addEventListener('click', () => setActive({ kind: 'browse' }));
    if (els.settingsBtn) els.settingsBtn.addEventListener('click', () => setActive({ kind: 'settings' }));
    if (els.statusRow) {
      els.statusRow.addEventListener('click', () => {
        state.settingsTab = 'account';
        setActive({ kind: 'settings' });
      });
    }
    if (els.mcpBtn) els.mcpBtn.addEventListener('click', () => setActive({ kind: 'mcp' }));

    if (els.compact) {
      els.compact.addEventListener('click', () => {
        state.compact = !state.compact;
        renderBody();
      });
    }

    if (els.inboxFilter) {
      els.inboxFilter.addEventListener('click', () => {
        state.inboxArchived = !state.inboxArchived;
        renderBody();
      });
    }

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

    if (els.bannerClose) {
      els.bannerClose.addEventListener('click', () => setBanner(''));
    }

    if (els.scheduleBtn && els.scheduleMenu) {
      els.scheduleBtn.addEventListener('click', () => setScheduleOpen(!state.scheduleOpen));
      els.scheduleMenu.querySelectorAll('[data-demo-schedule]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const when = btn.dataset.demoSchedule;
          const draft = els.input.value.trim();
          setScheduleOpen(false);
          if (!draft) {
            els.input.focus();
            return;
          }
          els.input.value = '';
          setBanner(`Scheduled "${draft}" to send ${when}.`);
        });
      });
    }

    els.composer.addEventListener('submit', (e) => {
      e.preventDefault();
      const text = els.input.value.trim();
      if (!text) return;
      setScheduleOpen(false);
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
        setBanner('');
        setScheduleOpen(false);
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
      if (e.key === 'Escape') {
        if (state.scheduleOpen) {
          setScheduleOpen(false);
        } else if (demoRoot.classList.contains('is-sidebar-open')) {
          demoRoot.classList.remove('is-sidebar-open');
          syncSidebarAria(false);
        }
      }
    });

    if (systemLight && typeof systemLight.addEventListener === 'function') {
      systemLight.addEventListener('change', () => {
        if (state.mode === 'system') applyAppearance();
      });
    }

    render();
  }
})();
