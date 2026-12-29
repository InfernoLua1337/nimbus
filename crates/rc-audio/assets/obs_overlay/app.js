/* Nimbus Now Playing — OBS Studio & TikTok LIVE Overlay + Interactive Studio */
(() => {
  'use strict';

  const FOOTER_LINES = [
    () => `Играет в <b>Nimbus</b>`,
    () => `<b>Nimbus</b> · без браузера`,
    () => `<b>126 МБ RAM</b> · без лагов`,
    () => `Караоке · Jam · <b>Волна</b>`,
    () => `Плеер для <b>Windows</b>`,
    () => `<b>Nimbus</b> · allah-agency.lol`,
  ];

  const PEEK_HINTS = {
    smart: 'Новый трек → открывается с футером Nimbus, потом сворачивается в мини-пилюлю с кольцом прогресса. На 50% и в финале (-12 с) мягко напоминает о себе.',
    flash: 'Между треками полностью исчезает (0% помех). Выезжает на старт нового трека, при желании на 50% и в финале.',
    always: 'Карточка и футер Nimbus всегда открыты. Удобно для Just Chatting и музыкальных стримов.',
    mini: 'Всегда компактная пилюля 40 px с кольцом прогресса вокруг обложки и редким упоминанием Nimbus.',
  };

  // Base OBS Browser Source dimensions (1×). Multiplied by dpr (default 2×!) for razor-sharp rendering!
  const OBS_DIMS = {
    island: [460, 150],
    card: [456, 166],
    tiktok: [396, 156],
    compact: [390, 86],
    ribbon: [600, 96],
  };

  const RING_CIRCUMFERENCE = 2 * Math.PI * 16;

  function makeSvgCover(c1, c2, c3, label) {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200">
      <defs>
        <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stop-color="${c1}"/>
          <stop offset="55%" stop-color="${c2}"/>
          <stop offset="100%" stop-color="${c3}"/>
        </linearGradient>
        <radialGradient id="r" cx="0.28" cy="0.24" r="0.65">
          <stop offset="0%" stop-color="rgba(255,255,255,0.42)"/>
          <stop offset="100%" stop-color="rgba(255,255,255,0)"/>
        </radialGradient>
      </defs>
      <rect width="200" height="200" fill="url(#g)"/>
      <circle cx="145" cy="148" r="76" fill="rgba(0,0,0,0.28)"/>
      <rect width="200" height="200" fill="url(#r)"/>
      <text x="16" y="178" fill="rgba(255,255,255,0.88)" font-family="sans-serif" font-size="16" font-weight="700" letter-spacing="1">${label}</text>
    </svg>`;
    return 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
  }

  const DEMO_TRACKS = [
    {
      track_id: 901,
      title: 'Одна дома',
      artist: 'ROCKET',
      duration_secs: 138,
      artwork_url: makeSvgCover('#1e3a6e', '#4c79c4', '#0d1424', '01'),
      accentRgb: [130, 186, 255],
    },
    {
      track_id: 902,
      title: 'Очень длинное название трека для проверки плавного скролла (feat. Ghost)',
      artist: 'шиммер · Night Drive Sessions',
      duration_secs: 184,
      artwork_url: makeSvgCover('#4b1e63', '#a65ce6', '#160d24', '02'),
      accentRgb: [192, 134, 255],
    },
    {
      track_id: 903,
      title: 'Midnight Mirage',
      artist: 'kairo / archive',
      duration_secs: 162,
      artwork_url: makeSvgCover('#0e4739', '#2ec98c', '#091815', '03'),
      accentRgb: [92, 224, 168],
    },
    {
      track_id: 904,
      title: 'Огни ночного города',
      artist: 'FLINTANA',
      duration_secs: 149,
      artwork_url: makeSvgCover('#5c231c', '#e86f4c', '#1c0d0c', '04'),
      accentRgb: [255, 148, 118],
    },
  ];

  // Parse URL params
  const params = new URLSearchParams(window.location.search);
  const isOverlay =
    params.get('view') === 'overlay' ||
    window.location.pathname.replace(/\/+$/, '').endsWith('/overlay');

  const clampNum = (v, lo, hi, fb) => {
    const n = parseFloat(v);
    return Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : fb;
  };
  const pickEnum = (v, allowed, fb) => (allowed.includes(v) ? v : fb);
  const parseBool = (v, fb) => {
    if (v === null || v === '') return fb;
    return !(v === '0' || v === 'false' || v === 'off');
  };

  const cfg = {
    ratio: pickEnum(params.get('ratio'), ['16:9', '9:16'], '16:9'),
    layout: pickEnum(params.get('layout'), ['island', 'card', 'tiktok', 'compact', 'ribbon'], 'island'),
    peek: pickEnum(params.get('peek'), ['smart', 'flash', 'always', 'mini'], 'smart'),
    pos: pickEnum(params.get('pos'), ['tl', 'tc', 'tr', 'ml', 'bl', 'bc', 'br'], 'tc'),
    theme: pickEnum(params.get('theme'), ['graphite', 'stealth', 'frosted'], 'graphite'),
    accent: pickEnum(params.get('accent'), ['cover', 'ice', 'mono'], 'cover'),
    scale: clampNum(params.get('scale'), 0.7, 1.35, 1),
    hold: Math.round(clampNum(params.get('hold'), 4, 20, 8)),
    opacity: clampNum(params.get('opacity'), 0.45, 1, 0.92),
    footer: parseBool(params.get('footer'), true),
    pauseHide: parseBool(params.get('pauseHide'), true),
    winter: parseBool(params.get('winter'), false),
    dpr: pickEnum(params.get('dpr'), ['1', '2'], '2') === '1' ? 1 : 2,
    midPeek: parseBool(params.get('midPeek'), true),
    tag: (params.get('tag') || 't.me/nimbusclient').slice(0, 28),
    port: Math.round(
      clampNum(
        params.get('port'),
        1024,
        65535,
        (window.location.protocol === 'http:' || window.location.protocol === 'https:') && window.location.port
          ? parseInt(window.location.port, 10)
          : 17895
      )
    ),
    source: pickEnum(params.get('source'), ['auto', 'live', 'demo'], 'auto'),
  };

  // DOM refs
  const overlayRoot = document.getElementById('overlay-root');
  const studioRoot = document.getElementById('studio-root');
  const stageSlot = document.getElementById('stage-overlay-slot');
  const stageFrame = document.getElementById('stage-frame');
  const nw = document.getElementById('nw');
  const coverA = nw.querySelector('.nw-cover-a');
  const coverB = nw.querySelector('.nw-cover-b');
  const miniImg = nw.querySelector('.nw-mini-img');
  const titleEl = nw.querySelector('.nw-title');
  const titleBox = nw.querySelector('.nw-title-box');
  const artistEl = nw.querySelector('.nw-artist');
  const artistBox = nw.querySelector('.nw-artist-box');
  const posEl = nw.querySelector('.nw-pos');
  const durEl = nw.querySelector('.nw-dur');
  const progFill = nw.querySelector('.nw-progress-fill');
  const miniFill = nw.querySelector('.nw-mini-fill');
  const miniRingFg = nw.querySelector('.nw-ring-fg');
  const kickerLabel = nw.querySelector('.nw-kicker-label');
  const audioBadge = nw.querySelector('.nw-audio-badge');
  const footLine = nw.querySelector('.nw-foot-line');
  const footPill = nw.querySelector('.nw-foot-pill');
  const rbTag = nw.querySelector('.nw-rb-tag');
  const miniSong = nw.querySelector('.nw-mini-song');
  const miniWhisper = nw.querySelector('.nw-mini-whisper');
  const miniTag = nw.querySelector('.nw-mini-tag');
  const peekStateChip = document.getElementById('peek-state-chip');

  // Mount overlay cleanly for OBS or inside studio preview stage
  if (isOverlay) {
    document.documentElement.classList.add('is-overlay');
    document.documentElement.dataset.dpr = String(cfg.dpr);
    document.body.classList.add('is-overlay');
    overlayRoot.hidden = false;
    studioRoot.hidden = true;
  } else {
    document.body.classList.add('is-studio');
    studioRoot.hidden = false;
    overlayRoot.hidden = true;
    stageSlot.appendChild(nw);
  }

  // Track & animation state
  let activeCoverSlot = 'a';
  let currentCoverUrl = '';
  let currentTrackKey = '';
  let lastTrackId = null;
  let lastPlaying = false;
  let demoIdx = 0;
  let isLiveConnected = false;
  let liveTrack = null;
  let lastPollTime = performance.now();
  let demoPos = 18;
  let demoPlaying = true;
  let smoothedPos = 18;
  let smoothedDur = DEMO_TRACKS[0].duration_secs;
  let smoothedPlaying = true;

  let peekExpandedUntil = 0;
  let pauseHidden = false;
  let pauseTimer = null;
  let outroPeekFiredFor = '';
  let midPeekFiredFor = '';
  let activeMoment = 'live';
  let momentUntil = 0;
  let footIdx = 0;
  let miniWhisperOn = false;
  let lastVisualState = '';
  let lastHiddenState = null;

  const accentCache = new Map();

  function formatTime(sec) {
    const s = Math.max(0, Math.floor(sec || 0));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${r < 10 ? '0' : ''}${r}`;
  }

  function hashAccent(str) {
    let h = 0;
    for (let i = 0; i < str.length; i++) h = (h * 31 + str.charCodeAt(i)) >>> 0;
    const palette = [
      [156, 199, 255],
      [188, 134, 255],
      [110, 224, 178],
      [255, 196, 118],
      [255, 136, 158],
      [122, 214, 255],
    ];
    return palette[h % palette.length];
  }

  function extractAccentFromUrl(url, fallbackRgb) {
    if (!url || url.startsWith('data:')) {
      applyAccent(fallbackRgb);
      return;
    }
    if (accentCache.has(url)) {
      applyAccent(accentCache.get(url));
      return;
    }
    applyAccent(fallbackRgb);
    const img = new Image();
    img.crossOrigin = 'anonymous';
    img.onload = () => {
      try {
        const c = document.createElement('canvas');
        c.width = 24;
        c.height = 24;
        const ctx = c.getContext('2d', { willReadFrequently: true });
        if (!ctx) return;
        ctx.drawImage(img, 0, 0, 24, 24);
        const data = ctx.getImageData(0, 0, 24, 24).data;
        let rSum = 0, gSum = 0, bSum = 0, weightSum = 0;
        for (let i = 0; i < data.length; i += 4) {
          const r = data[i], g = data[i + 1], b = data[i + 2];
          const max = Math.max(r, g, b), min = Math.min(r, g, b);
          const sat = max === 0 ? 0 : (max - min) / max;
          const lum = (r + g + b) / 765;
          if (lum < 0.1 || lum > 0.94) continue;
          const w = 0.25 + sat * sat * 2.5;
          rSum += r * w;
          gSum += g * w;
          bSum += b * w;
          weightSum += w;
        }
        if (weightSum > 0) {
          let r = rSum / weightSum, g = gSum / weightSum, b = bSum / weightSum;
          // Lift brightness subtly so accent always pops cleanly on dark glass
          const maxC = Math.max(r, g, b, 1);
          if (maxC < 190) {
            const k = 215 / maxC;
            r = Math.min(255, r * k);
            g = Math.min(255, g * k);
            b = Math.min(255, b * k);
          }
          const rgb = [Math.round(r), Math.round(g), Math.round(b)];
          accentCache.set(url, rgb);
          if (currentCoverUrl === url) applyAccent(rgb);
        }
      } catch {
        // Cross-origin tainted canvas — keep graceful fallback
      }
    };
    img.src = url;
  }

  function applyAccent(rgb) {
    if (cfg.accent !== 'cover') return;
    const [r, g, b] = rgb || [156, 199, 255];
    nw.style.setProperty('--nw-accent', `${r}, ${g}, ${b}`);
  }

  function upgradeArtworkUrl(url) {
    if (!url || !/^https?:\/\//i.test(url)) return url;
    // Upgrade small SoundCloud thumbnails so covers stay razor-sharp at 2× HiDPI
    if (/sndcdn\.com/i.test(url)) {
      return url.replace(/-(large|t200x200|badge|small|tiny)\.(jpg|jpeg|png|webp)(\?.*)?$/i, '-t500x500.$2$3');
    }
    return url;
  }

  function swapCover(rawUrl) {
    const url = upgradeArtworkUrl(rawUrl || '');
    if (url === currentCoverUrl) return;
    currentCoverUrl = url;
    const valid = url && (/^https?:\/\//i.test(url) || url.startsWith('data:image/'));
    if (!valid) {
      coverA.classList.remove('is-visible');
      coverB.classList.remove('is-visible');
      miniImg.classList.remove('is-visible');
      return;
    }
    const nextEl = activeCoverSlot === 'a' ? coverB : coverA;
    const prevEl = activeCoverSlot === 'a' ? coverA : coverB;
    activeCoverSlot = activeCoverSlot === 'a' ? 'b' : 'a';

    const tryLoad = (src, fallback) => {
      const loader = new Image();
      loader.onload = () => {
        if (currentCoverUrl !== url) return;
        nextEl.src = src;
        nextEl.classList.add('is-visible');
        prevEl.classList.remove('is-visible');
        miniImg.src = src;
        miniImg.classList.add('is-visible');
      };
      loader.onerror = () => {
        if (currentCoverUrl !== url) return;
        if (fallback && fallback !== src) {
          tryLoad(fallback, null);
        } else {
          nextEl.classList.remove('is-visible');
          miniImg.classList.remove('is-visible');
        }
      };
      loader.src = src;
    };
    tryLoad(url, rawUrl && rawUrl !== url ? rawUrl : null);
  }

  function updateMarquee(box, track) {
    requestAnimationFrame(() => {
      const overflow = track.scrollWidth - box.clientWidth;
      if (overflow > 8) {
        box.classList.add('is-overflow');
        const dist = overflow + 18;
        const dur = Math.max(8, Math.min(20, dist / 26 + 4));
        box.style.setProperty('--scroll-dist', `${dist}px`);
        box.style.setProperty('--scroll-dur', `${dur.toFixed(1)}s`);
      } else {
        box.classList.remove('is-overflow');
        box.style.removeProperty('--scroll-dist');
        box.style.removeProperty('--scroll-dur');
      }
    });
  }

  function triggerPulse() {
    nw.classList.remove('is-pulse');
    void nw.offsetWidth;
    nw.classList.add('is-pulse');
  }

  function triggerPeek(seconds = cfg.hold, moment = 'new') {
    peekExpandedUntil = performance.now() + seconds * 1000;
    activeMoment = moment;
    momentUntil = performance.now() + (moment === 'new' ? 3600 : seconds * 1000);
    pauseHidden = false;
    if (pauseTimer) { clearTimeout(pauseTimer); pauseTimer = null; }
    triggerPulse();
    syncVisualState();
  }

  function applyConfigToDom() {
    overlayRoot.dataset.pos = cfg.pos;
    stageSlot.dataset.pos = cfg.pos;
    nw.dataset.layout = cfg.layout;
    nw.dataset.theme = cfg.theme;
    nw.dataset.accent = cfg.accent;
    nw.dataset.peek = cfg.peek;
    nw.style.setProperty('--nw-scale', String(cfg.scale));
    nw.style.setProperty('--nw-opacity', String(cfg.opacity));
    if (cfg.accent === 'ice') nw.style.setProperty('--nw-accent', '156, 199, 255');
    if (cfg.accent === 'mono') {
      nw.style.setProperty('--nw-accent', cfg.theme === 'frosted' ? '28, 32, 42' : '220, 224, 234');
    }
    if (cfg.accent === 'cover') {
      const tr = getCurrentTrack();
      extractAccentFromUrl(tr.artwork_url, tr.accentRgb || hashAccent(tr.title + tr.artist));
    }

    nw.classList.toggle('no-footer', !cfg.footer);
    nw.classList.toggle('is-winter', cfg.winter);
    const tagText = cfg.tag.trim() || 't.me/nimbusclient';
    footPill.textContent = tagText;
    rbTag.textContent = tagText;
    miniTag.textContent = tagText;

    // Re-measure marquee after layout width change
    setTimeout(() => {
      updateMarquee(titleBox, titleEl);
      updateMarquee(artistBox, artistEl);
    }, 60);

    syncVisualState();
  }

  function getCurrentTrack() {
    if (cfg.source === 'live' || (cfg.source === 'auto' && isLiveConnected && liveTrack)) {
      return liveTrack || { track_id: 0, title: 'Ожидание трека…', artist: 'Запусти трек в Nimbus', duration_secs: 0, position_secs: 0, playing: false, artwork_url: '' };
    }
    const d = DEMO_TRACKS[demoIdx % DEMO_TRACKS.length];
    return {
      ...d,
      position_secs: demoPos,
      playing: demoPlaying,
    };
  }

  function syncVisualState() {
    const now = performance.now();
    const tr = getCurrentTrack();
    const playing = !!tr.playing;
    const muted = !!tr.muted;
    const isEmpty = !tr.title || (isLiveConnected && cfg.source !== 'demo' && !tr.track_id && !tr.title);

    nw.classList.toggle('is-paused', !playing);
    nw.classList.toggle('is-muted', muted);

    // Determine live kicker label & moment styling
    const curMoment = now < momentUntil ? activeMoment : 'live';
    nw.dataset.moment = curMoment;
    if (kickerLabel) {
      let label = 'СЕЙЧАС ИГРАЕТ';
      if (!playing) label = 'ПАУЗА';
      else if (muted) label = 'БЕЗ ЗВУКА';
      else if (curMoment === 'new') label = 'НОВЫЙ ТРЕК';
      else if (curMoment === 'mid') label = 'В ЭФИРЕ';
      else if (curMoment === 'outro') {
        const rem = Math.max(0, Math.ceil(smoothedDur - smoothedPos));
        label = rem > 0 ? `ФИНАЛ · -${rem}с` : 'ФИНАЛ ТРЕКА';
      }
      if (kickerLabel.textContent !== label) kickerLabel.textContent = label;
    }

    // Live audio micro-badge from Nimbus /now.json (non-flat EQ preset or repeat-one)
    if (audioBadge) {
      const eq = String(tr.eq_preset || '').trim();
      const hasEq = eq && !/^(flat|default|по умолчанию|ровный|none|off)$/i.test(eq);
      const repOne = tr.repeat === 'one';
      let badgeTxt = '';
      if (hasEq) badgeTxt = eq;
      else if (repOne) badgeTxt = '↻1';
      if (badgeTxt) {
        audioBadge.textContent = badgeTxt;
        audioBadge.hidden = false;
      } else {
        audioBadge.hidden = true;
      }
    }

    // Pause auto-hide timer
    if (cfg.pauseHide && !playing) {
      if (!pauseTimer && !pauseHidden) {
        pauseTimer = setTimeout(() => {
          pauseHidden = true;
          syncVisualState();
        }, isOverlay ? 5000 : 12000);
      }
    } else {
      if (pauseTimer) { clearTimeout(pauseTimer); pauseTimer = null; }
      pauseHidden = false;
    }

    let state = 'expanded';
    let hidden = false;

    if (isEmpty && isOverlay) {
      hidden = true;
    } else if (cfg.pauseHide && pauseHidden && !playing) {
      hidden = true;
    } else if (cfg.layout === 'compact') {
      state = 'mini';
    } else if (cfg.peek === 'always') {
      state = 'expanded';
    } else if (cfg.peek === 'mini') {
      state = 'mini';
    } else if (cfg.peek === 'smart') {
      state = now < peekExpandedUntil ? 'expanded' : 'mini';
    } else if (cfg.peek === 'flash') {
      if (now < peekExpandedUntil) {
        state = 'expanded';
        hidden = false;
      } else {
        state = 'expanded';
        hidden = true;
      }
    }

    if (nw.dataset.state !== state) {
      nw.dataset.state = state;
      if (state === 'expanded') {
        setTimeout(() => {
          updateMarquee(titleBox, titleEl);
          updateMarquee(artistBox, artistEl);
        }, 80);
      }
    }
    nw.classList.toggle('is-hidden', hidden);

    if (peekStateChip && (lastVisualState !== state || lastHiddenState !== hidden)) {
      lastVisualState = state;
      lastHiddenState = hidden;
      peekStateChip.textContent = hidden ? 'Скрыт' : state === 'mini' ? 'Мини-пилюля' : 'Открыт';
    }
  }

  function renderTrackData(tr, fromPoll) {
    const key = `${tr.track_id || 0}|${tr.title || ''}|${tr.artist || ''}`;
    const isNewTrack = key !== currentTrackKey && !!tr.title;
    const justResumed = !!tr.playing && !lastPlaying && !!tr.title;

    if (isNewTrack || justResumed) {
      if (cfg.peek === 'smart' || cfg.peek === 'flash') {
        peekExpandedUntil = performance.now() + cfg.hold * 1000;
      }
      if (isNewTrack) {
        outroPeekFiredFor = '';
        midPeekFiredFor = '';
        activeMoment = 'new';
        momentUntil = performance.now() + 3600;
        triggerPulse();
      }
    }

    currentTrackKey = key;
    lastTrackId = tr.track_id;
    lastPlaying = !!tr.playing;

    if (titleEl.textContent !== (tr.title || 'Ожидание трека…')) {
      titleEl.textContent = tr.title || 'Ожидание трека…';
      updateMarquee(titleBox, titleEl);
    }
    if (artistEl.textContent !== (tr.artist || 'Nimbus')) {
      artistEl.textContent = tr.artist || 'Nimbus';
      updateMarquee(artistBox, artistEl);
    }
    const shortLine = tr.title ? `${tr.title}${tr.artist ? ' — ' + tr.artist : ''}` : 'Nimbus';
    if (miniSong.textContent !== shortLine) miniSong.textContent = shortLine;

    swapCover(tr.artwork_url || '');
    extractAccentFromUrl(tr.artwork_url || '', tr.accentRgb || hashAccent((tr.title || '') + (tr.artist || '')));

    smoothedDur = Math.max(0, Number(tr.duration_secs) || 0);
    if (fromPoll || Math.abs(smoothedPos - (Number(tr.position_secs) || 0)) > 1.4) {
      smoothedPos = Math.max(0, Number(tr.position_secs) || 0);
    }
    smoothedPlaying = !!tr.playing;
    syncVisualState();
  }

  // Smooth 60fps progress interpolation & outro peek trigger
  let lastFrame = performance.now();
  function tickFrame(now) {
    const dt = Math.min(0.25, (now - lastFrame) / 1000);
    lastFrame = now;

    if (smoothedPlaying) {
      smoothedPos += dt;
      if (smoothedDur > 0 && smoothedPos > smoothedDur) smoothedPos = smoothedDur;
    }

    // Demo playback advance
    if (!(cfg.source === 'live' || (cfg.source === 'auto' && isLiveConnected && liveTrack))) {
      if (demoPlaying) {
        demoPos += dt;
        const cur = DEMO_TRACKS[demoIdx % DEMO_TRACKS.length];
        if (demoPos >= cur.duration_secs) {
          demoIdx = (demoIdx + 1) % DEMO_TRACKS.length;
          demoPos = 0;
          renderTrackData(getCurrentTrack(), true);
        }
      }
      smoothedPos = demoPos;
      smoothedDur = DEMO_TRACKS[demoIdx % DEMO_TRACKS.length].duration_secs;
      smoothedPlaying = demoPlaying;
    }

    const pct = smoothedDur > 0.5 ? Math.min(100, Math.max(0, (smoothedPos / smoothedDur) * 100)) : 0;
    progFill.style.width = `${pct.toFixed(2)}%`;
    miniFill.style.width = `${pct.toFixed(2)}%`;
    if (miniRingFg) {
      const offset = RING_CIRCUMFERENCE * (1 - pct / 100);
      miniRingFg.style.strokeDashoffset = offset.toFixed(2);
    }
    posEl.textContent = formatTime(smoothedPos);
    durEl.textContent = formatTime(smoothedDur);

    // Mid-track gentle reminder peek (~50%) for newly joined TikTok / Twitch viewers
    if (
      cfg.midPeek &&
      (cfg.peek === 'smart' || cfg.peek === 'flash') &&
      smoothedPlaying &&
      smoothedDur > 60 &&
      pct >= 49 &&
      pct <= 54 &&
      midPeekFiredFor !== currentTrackKey &&
      now > peekExpandedUntil
    ) {
      midPeekFiredFor = currentTrackKey;
      peekExpandedUntil = now + 4500;
      activeMoment = 'mid';
      momentUntil = now + 4500;
      triggerPulse();
    }

    // Outro peek (last 12 seconds of track in smart/flash mode)
    if (
      (cfg.peek === 'smart' || cfg.peek === 'flash') &&
      smoothedPlaying &&
      smoothedDur > 30 &&
      smoothedDur - smoothedPos <= 12 &&
      smoothedDur - smoothedPos > 1.5 &&
      outroPeekFiredFor !== currentTrackKey
    ) {
      outroPeekFiredFor = currentTrackKey;
      const dur = Math.min(cfg.hold, 10) * 1000;
      peekExpandedUntil = now + dur;
      activeMoment = 'outro';
      momentUntil = now + dur;
      triggerPulse();
    }

    syncVisualState();
    requestAnimationFrame(tickFrame);
  }

  // Poll live Nimbus HTTP backend (same-origin /now.json when embedded in Nimbus)
  async function pollNimbus() {
    if (cfg.source === 'demo') {
      isLiveConnected = false;
      updateLiveBadge();
      return;
    }
    try {
      const ctrl = new AbortController();
      const tid = setTimeout(() => ctrl.abort(), 1400);
      const isHttp = window.location.protocol === 'http:' || window.location.protocol === 'https:';
      const nowUrl = isHttp && !params.get('port')
        ? '/now.json'
        : `http://127.0.0.1:${cfg.port}/now.json`;
      const res = await fetch(nowUrl, {
        cache: 'no-store',
        signal: ctrl.signal,
      });
      clearTimeout(tid);
      if (!res.ok) throw new Error('HTTP ' + res.status);
      const d = await res.json();
      isLiveConnected = true;
      liveTrack = d;
      lastPollTime = performance.now();
      renderTrackData(d, true);
    } catch {
      isLiveConnected = false;
      if (cfg.source === 'auto' && !isOverlay) {
        renderTrackData(getCurrentTrack(), false);
      }
    }
    updateLiveBadge();
  }

  function updateLiveBadge() {
    const pill = document.getElementById('live-status');
    if (!pill) return;
    const label = pill.querySelector('span');
    if (cfg.source === 'demo') {
      pill.classList.remove('is-live');
      label.textContent = 'Демо-режим';
    } else if (isLiveConnected) {
      pill.classList.add('is-live');
      label.textContent = `Nimbus :${cfg.port} подключён`;
    } else {
      pill.classList.remove('is-live');
      label.textContent = cfg.source === 'live' ? `Ожидание :${cfg.port}` : 'Демо (Nimbus не запущен)';
    }
  }

  // Rotating Nimbus footer text
  function rotateFooter() {
    if (!cfg.footer) return;
    footLine.classList.add('is-swapping');
    setTimeout(() => {
      footIdx = (footIdx + 1) % FOOTER_LINES.length;
      footLine.innerHTML = FOOTER_LINES[footIdx]();
      footLine.classList.remove('is-swapping');
    }, 340);
  }

  // Alternate mini pill between song name and subtle Nimbus whisper
  function rotateMiniWhisper() {
    if (!cfg.footer || nw.dataset.state !== 'mini') {
      if (miniWhisperOn) {
        miniWhisperOn = false;
        miniSong.classList.add('is-active');
        miniWhisper.classList.remove('is-active');
      }
      return;
    }
    miniWhisperOn = true;
    miniSong.classList.remove('is-active');
    miniWhisper.classList.add('is-active');
    setTimeout(() => {
      miniWhisperOn = false;
      miniSong.classList.add('is-active');
      miniWhisper.classList.remove('is-active');
    }, 3600);
  }

  // ================================================================
  // STUDIO WIRING
  // ================================================================
  function buildOverlayUrl() {
    const base = window.location.href.split('?')[0].split('#')[0];
    const q = new URLSearchParams();
    q.set('view', 'overlay');
    q.set('ratio', cfg.ratio);
    q.set('layout', cfg.layout);
    q.set('peek', cfg.peek);
    q.set('pos', cfg.pos);
    q.set('theme', cfg.theme);
    q.set('accent', cfg.accent);
    if (cfg.scale !== 1) q.set('scale', cfg.scale.toFixed(2));
    if (cfg.hold !== 8) q.set('hold', String(cfg.hold));
    if (cfg.opacity !== 0.92) q.set('opacity', cfg.opacity.toFixed(2));
    if (cfg.dpr !== 1) q.set('dpr', String(cfg.dpr));
    if (!cfg.midPeek) q.set('midPeek', '0');
    if (!cfg.footer) q.set('footer', '0');
    if (!cfg.pauseHide) q.set('pauseHide', '0');
    if (cfg.winter) q.set('winter', '1');
    if (cfg.tag.trim() && cfg.tag.trim() !== 't.me/nimbusclient') q.set('tag', cfg.tag.trim());
    if (cfg.port !== 17895) q.set('port', String(cfg.port));
    return `${base}?${q.toString()}`;
  }

  function syncStudioUI() {
    if (isOverlay) return;

    // Ratio stage frame
    stageFrame.classList.toggle('ratio-16-9', cfg.ratio === '16:9');
    stageFrame.classList.toggle('ratio-9-16', cfg.ratio === '9:16');
    document.querySelectorAll('.ratio-btn').forEach((b) => {
      b.classList.toggle('is-active', b.dataset.ratio === cfg.ratio);
    });

    // Active buttons
    const syncGroup = (id, key) => {
      document.querySelectorAll(`#${id} button`).forEach((b) => {
        b.classList.toggle('is-active', b.dataset.val === cfg[key]);
      });
    };
    syncGroup('ctrl-layout', 'layout');
    syncGroup('ctrl-peek', 'peek');
    syncGroup('ctrl-pos', 'pos');
    syncGroup('ctrl-theme', 'theme');
    syncGroup('ctrl-accent', 'accent');

    document.getElementById('peek-hint').textContent = PEEK_HINTS[cfg.peek] || '';

    document.getElementById('ctrl-scale').value = String(cfg.scale);
    document.getElementById('val-scale').textContent = `${Math.round(cfg.scale * 100)}%`;

    document.getElementById('ctrl-hold').value = String(cfg.hold);
    document.getElementById('val-hold').textContent = `${cfg.hold} с`;

    document.getElementById('ctrl-opacity').value = String(cfg.opacity);
    document.getElementById('val-opacity').textContent = `${Math.round(cfg.opacity * 100)}%`;

    document.getElementById('ctrl-dpr').checked = cfg.dpr === 2;
    document.getElementById('ctrl-mid-peek').checked = cfg.midPeek;
    document.getElementById('ctrl-footer').checked = cfg.footer;
    document.getElementById('ctrl-pause-hide').checked = cfg.pauseHide;
    document.getElementById('ctrl-winter').checked = cfg.winter;
    document.getElementById('ctrl-tag').value = cfg.tag;

    document.getElementById('btn-play').textContent = demoPlaying ? 'Пауза' : 'Играть';
    document.getElementById('btn-source-mode').textContent =
      cfg.source === 'auto' ? 'Источник: Авто' : cfg.source === 'live' ? 'Источник: Live' : 'Источник: Демо';

    const [bw, bh] = OBS_DIMS[cfg.layout] || [460, 150];
    const sw = Math.round(bw * Math.max(1, cfg.scale) * cfg.dpr);
    const sh = Math.round(bh * Math.max(1, cfg.scale) * cfg.dpr);
    document.getElementById('obs-dims').textContent = `${sw} × ${sh}${cfg.dpr === 2 ? ' (2×)' : ''}`;
    document.getElementById('obs-url').textContent = buildOverlayUrl();
  }

  function wireStudio() {
    if (isOverlay) return;

    document.querySelectorAll('.ratio-btn').forEach((btn) => {
      btn.addEventListener('click', () => {
        cfg.ratio = btn.dataset.ratio;
        if (cfg.ratio === '9:16') {
          if (cfg.layout === 'ribbon' || cfg.layout === 'card') cfg.layout = 'tiktok';
          cfg.pos = 'tc';
        } else if (cfg.layout === 'tiktok') {
          cfg.layout = 'island';
          cfg.pos = 'tc';
        }
        applyConfigToDom();
        syncStudioUI();
      });
    });

    const wireGroup = (id, key, onPick) => {
      document.querySelectorAll(`#${id} button`).forEach((btn) => {
        btn.addEventListener('click', () => {
          cfg[key] = btn.dataset.val;
          if (onPick) onPick(btn.dataset.val);
          applyConfigToDom();
          syncStudioUI();
        });
      });
    };

    wireGroup('ctrl-layout', 'layout', (val) => {
      if (val === 'tiktok') {
        cfg.ratio = '9:16';
        cfg.pos = 'tc';
      } else if (val === 'ribbon') {
        cfg.ratio = '16:9';
        cfg.pos = 'bc';
      }
      if (cfg.peek === 'smart' || cfg.peek === 'flash') triggerPeek(cfg.hold);
    });
    wireGroup('ctrl-peek', 'peek', (val) => {
      if (val === 'smart' || val === 'flash') triggerPeek(cfg.hold);
    });
    wireGroup('ctrl-pos', 'pos');
    wireGroup('ctrl-theme', 'theme');
    wireGroup('ctrl-accent', 'accent');

    document.getElementById('ctrl-scale').addEventListener('input', (e) => {
      cfg.scale = parseFloat(e.target.value);
      applyConfigToDom();
      syncStudioUI();
    });
    document.getElementById('ctrl-hold').addEventListener('input', (e) => {
      cfg.hold = parseInt(e.target.value, 10);
      syncStudioUI();
    });
    document.getElementById('ctrl-opacity').addEventListener('input', (e) => {
      cfg.opacity = parseFloat(e.target.value);
      applyConfigToDom();
      syncStudioUI();
    });

    document.getElementById('ctrl-dpr').addEventListener('change', (e) => {
      cfg.dpr = e.target.checked ? 2 : 1;
      syncStudioUI();
    });
    document.getElementById('ctrl-mid-peek').addEventListener('change', (e) => {
      cfg.midPeek = e.target.checked;
      syncStudioUI();
    });
    document.getElementById('ctrl-footer').addEventListener('change', (e) => {
      cfg.footer = e.target.checked;
      applyConfigToDom();
      syncStudioUI();
    });
    document.getElementById('ctrl-pause-hide').addEventListener('change', (e) => {
      cfg.pauseHide = e.target.checked;
      pauseHidden = false;
      applyConfigToDom();
      syncStudioUI();
    });
    document.getElementById('ctrl-winter').addEventListener('change', (e) => {
      cfg.winter = e.target.checked;
      applyConfigToDom();
      syncStudioUI();
    });
    document.getElementById('ctrl-tag').addEventListener('input', (e) => {
      cfg.tag = e.target.value;
      applyConfigToDom();
      syncStudioUI();
    });

    const guideBtn = document.getElementById('btn-toggle-guides');
    guideBtn.addEventListener('click', () => {
      const on = stageFrame.classList.toggle('show-guides');
      guideBtn.classList.toggle('is-on', on);
      guideBtn.textContent = on ? 'Сейф-зоны: ВКЛ' : 'Сейф-зоны: ВЫКЛ';
    });

    document.getElementById('btn-play').addEventListener('click', () => {
      demoPlaying = !demoPlaying;
      if (demoPlaying && (cfg.peek === 'smart' || cfg.peek === 'flash')) triggerPeek(cfg.hold);
      renderTrackData(getCurrentTrack(), false);
      syncStudioUI();
    });
    document.getElementById('btn-next').addEventListener('click', () => {
      demoIdx = (demoIdx + 1) % DEMO_TRACKS.length;
      demoPos = 14;
      demoPlaying = true;
      renderTrackData(getCurrentTrack(), true);
      triggerPeek(cfg.hold);
      syncStudioUI();
    });
    document.getElementById('btn-peek').addEventListener('click', () => {
      if (cfg.peek === 'mini') {
        cfg.peek = 'smart';
        syncStudioUI();
      }
      triggerPeek(cfg.hold, 'new');
    });
    document.getElementById('btn-mid').addEventListener('click', () => {
      if (cfg.peek === 'mini') {
        cfg.peek = 'smart';
        syncStudioUI();
      }
      const cur = DEMO_TRACKS[demoIdx % DEMO_TRACKS.length];
      demoPos = Math.round(cur.duration_secs * 0.5);
      demoPlaying = true;
      midPeekFiredFor = currentTrackKey;
      triggerPeek(4.5, 'mid');
    });
    document.getElementById('btn-outro').addEventListener('click', () => {
      if (cfg.peek === 'mini') {
        cfg.peek = 'smart';
        syncStudioUI();
      }
      const cur = DEMO_TRACKS[demoIdx % DEMO_TRACKS.length];
      demoPos = Math.max(0, cur.duration_secs - 12);
      demoPlaying = true;
      outroPeekFiredFor = currentTrackKey;
      triggerPeek(9, 'outro');
    });
    document.getElementById('btn-collapse').addEventListener('click', () => {
      peekExpandedUntil = 0;
      momentUntil = 0;
      syncVisualState();
    });
    document.getElementById('btn-source-mode').addEventListener('click', () => {
      const order = ['auto', 'demo', 'live'];
      cfg.source = order[(order.indexOf(cfg.source) + 1) % order.length];
      pollNimbus();
      renderTrackData(getCurrentTrack(), true);
      syncStudioUI();
    });

    const copyBtn = document.getElementById('btn-copy-url');
    copyBtn.addEventListener('click', async () => {
      const url = buildOverlayUrl();
      try {
        await navigator.clipboard.writeText(url);
      } catch {
        const ta = document.createElement('textarea');
        ta.value = url;
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        ta.remove();
      }
      const old = copyBtn.textContent;
      copyBtn.textContent = 'Скопировано';
      setTimeout(() => { copyBtn.textContent = old; }, 1400);
    });
  }

  // Boot!
  if (cfg.peek === 'smart' || cfg.peek === 'flash') {
    peekExpandedUntil = performance.now() + cfg.hold * 1000;
  }
  applyConfigToDom();
  renderTrackData(getCurrentTrack(), true);
  wireStudio();
  syncStudioUI();

  pollNimbus();
  setInterval(pollNimbus, 750);
  setInterval(rotateFooter, 7200);
  setInterval(rotateMiniWhisper, 16000);
  requestAnimationFrame(tickFrame);
})();
