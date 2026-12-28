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
})();
