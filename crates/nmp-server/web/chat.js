'use strict';
// Video wall and text chat.
//
// Video (and the optional chat microphone) travels browser to browser over WebRTC
// (mesh); the server only relays small signaling and chat messages on /api/chat.
// Nothing here goes near the audio engine. What it can still affect is the
// musician's own uplink and Wi-Fi, shared with the audio client, so:
// - video is opt-in and small (240x180, 15 fps), capped per viewer and in total;
// - it pauses by itself while this user's audio link is degraded (ADPCM mode),
//   unless "Keep camera on" is ticked; a camera stopped by the system (unplugged,
//   taken by another app, sleep) is reopened while the user wants it on;
// - the chat microphone is off by default.
// User-provided text (names, messages) is inserted with textContent only.
(() => {
  const $ = (id) => document.getElementById(id);
  const MAX_KBPS = 150; // per viewer
  const TOTAL_KBPS = 600; // all viewers together: a mesh sends one copy each
  const MIN_KBPS = 50;
  const FPS = 15;
  const MESH_WARN = 5; // cameras above which a mesh gets heavy
  const RECONNECT_MS = 2000;
  const VIDEO = { width: { ideal: 240 }, height: { ideal: 180 }, frameRate: { ideal: FPS, max: FPS } };
  const AUDIO = { echoCancellation: true, noiseSuppression: true, autoGainControl: true };

  let ws = null;
  let me = null; // { id, user }
  let iceServers = [];
  const peers = new Map(); // peer id -> { user, pc, polite, cam, mic, stream, senders, ... }
  const local = new MediaStream();
  const tracks = { video: null, audio: null }; // what this browser sends
  // What the user switched on: a track that ends by itself (device unplugged, driver
  // reset, camera taken by another app, laptop sleep) is reopened while wanted.
  const wanted = { video: false, audio: false };
  const retryTimers = { video: 0, audio: 0 };
  const RETRY_MS = 3000;
  let paused = false; // my audio link is degraded: video stopped
  let audioOnly = []; // musicians playing without a browser on the wall
  let kbps = MAX_KBPS;

  const store = {
    get: (k) => { try { return localStorage.getItem(`epicjam.${k}`) || ''; } catch { return ''; } },
    set: (k, v) => { try { localStorage.setItem(`epicjam.${k}`, v); } catch { /* private mode */ } },
  };
  // Chosen devices ('' = browser default) and the "keep camera on" choice, per browser.
  const deviceIds = { video: store.get('camera'), audio: store.get('mic') };
  let keepCam = store.get('keepcam') === '1';

  const canCapture = !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia);
  // Same colour as the musician's mixer strip (index.js colours by client id) when the
  // user is playing; a colour derived from the name otherwise.
  const stripColors = new Map(); // user name -> colour
  const hue = (s) => { if (stripColors.has(s)) return stripColors.get(s); let h = 0; for (const c of s) h = (h * 31 + c.codePointAt(0)) % 360; return `hsl(${h} 70% 62%)`; };
  const send = (m) => { if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(m)); };
  const announce = () => send({ type: 'media', cam: !!tracks.video && !paused, mic: !!tracks.audio });

  // ---------- Peers (perfect negotiation: either side may add tracks at any time) ----------
  function addPeer(id, user, state) {
    // No relay (TURN) is ever configured: media goes browser to browser, never
    // through the server.
    const pc = new RTCPeerConnection({ iceServers });
    const p = {
      id, user, pc, polite: me.id > id, makingOffer: false, ignoreOffer: false,
      cam: !!(state && state.cam), mic: !!(state && state.mic), stream: new MediaStream(), senders: {},
    };
    pc.onicecandidate = ({ candidate }) => { if (candidate) send({ type: 'signal', to: id, data: { candidate } }); };
    pc.onnegotiationneeded = async () => {
      try {
        p.makingOffer = true;
        await pc.setLocalDescription();
        send({ type: 'signal', to: id, data: { description: pc.localDescription } });
      } catch (e) { console.warn(e); } finally { p.makingOffer = false; }
    };
    // Encodings exist only once negotiated: apply the caps then.
    pc.onsignalingstatechange = () => { if (pc.signalingState === 'stable') applyLimits(); };
    pc.ontrack = ({ track }) => {
      p.stream.addTrack(track);
      track.onended = () => { p.stream.removeTrack(track); renderWall(); };
      renderWall();
    };
    peers.set(id, p);
    for (const t of Object.values(tracks)) if (t) p.senders[t.kind] = pc.addTrack(t, local);
    return p;
  }

  function removePeer(id) {
    const p = peers.get(id);
    if (!p) return;
    p.pc.close();
    peers.delete(id);
  }

  async function onSignal(from, data) {
    const p = peers.get(from);
    if (!p || !data) return;
    const pc = p.pc;
    try {
      if (data.description) {
        const d = data.description;
        const collision = d.type === 'offer' && (p.makingOffer || pc.signalingState !== 'stable');
        p.ignoreOffer = !p.polite && collision;
        if (p.ignoreOffer) return;
        await pc.setRemoteDescription(d);
        if (d.type === 'offer') {
          await pc.setLocalDescription();
          send({ type: 'signal', to: from, data: { description: pc.localDescription } });
        }
      } else if (data.candidate) {
        try { await pc.addIceCandidate(data.candidate); } catch (e) { if (!p.ignoreOffer) throw e; }
      }
    } catch (e) { console.warn(e); }
  }

  // Per-viewer cap shrinks as viewers are added, so the total upload stays bounded.
  function applyLimits() {
    kbps = Math.max(MIN_KBPS, Math.min(MAX_KBPS, Math.floor(TOTAL_KBPS / Math.max(1, peers.size))));
    for (const p of peers.values()) {
      const s = p.senders.video;
      if (!s) continue;
      const params = s.getParameters();
      if (!params.encodings || !params.encodings.length) continue;
      for (const e of params.encodings) {
        e.maxBitrate = kbps * 1000;
        e.maxFramerate = FPS;
        e.active = !paused;
      }
      s.setParameters(params).catch((e) => console.warn(e));
    }
    updateHint();
  }

  // ---------- Local camera / microphone ----------
  const KIND_LABEL = { video: 'Camera', audio: 'Microphone' };
  function constraints(kind) {
    const id = deviceIds[kind];
    const base = kind === 'video' ? VIDEO : AUDIO;
    return { [kind]: id ? { ...base, deviceId: { exact: id } } : base };
  }

  // Switches a track on (or reopens it on another device) or off.
  async function setLocal(kind, on) {
    wanted[kind] = on;
    clearTimeout(retryTimers[kind]);
    const old = tracks[kind];
    if (!on) {
      if (old) { old.onended = null; old.stop(); local.removeTrack(old); }
      tracks[kind] = null;
      for (const p of peers.values()) if (p.senders[kind]) p.senders[kind].replaceTrack(null).catch(() => {});
    } else {
      let track;
      try {
        let stream;
        try { stream = await navigator.mediaDevices.getUserMedia(constraints(kind)); }
        catch (e) {
          // The saved device is gone (unplugged): fall back to the default one.
          if (!deviceIds[kind] || e.name !== 'OverconstrainedError') throw e;
          deviceIds[kind] = '';
          stream = await navigator.mediaDevices.getUserMedia(constraints(kind));
        }
        track = kind === 'video' ? stream.getVideoTracks()[0] : stream.getAudioTracks()[0];
      } catch (e) {
        $('wall-hint').textContent = `${KIND_LABEL[kind]} unavailable: ${e.message || e.name}`;
        if (old && old.readyState === 'live') { /* keep the device that still works */ }
        else if (old) scheduleRetry(kind); // it stopped by itself: keep trying while wanted
        else wanted[kind] = false;
        renderButtons();
        refreshDevices();
        return;
      }
      if (!wanted[kind]) { track.stop(); return; } // switched off while opening
      if (old) { old.onended = null; old.stop(); local.removeTrack(old); }
      track.onended = () => {
        if (tracks[kind] !== track) return;
        $('wall-hint').textContent = `${KIND_LABEL[kind]} stopped by the system: reopening…`;
        scheduleRetry(kind);
      };
      tracks[kind] = track;
      local.addTrack(track);
      for (const p of peers.values()) {
        if (p.senders[kind]) await p.senders[kind].replaceTrack(track);
        else p.senders[kind] = p.pc.addTrack(track, local);
      }
      applyLimits();
      refreshDevices();
    }
    renderButtons();
    announce();
    renderWall();
  }

  function scheduleRetry(kind) {
    clearTimeout(retryTimers[kind]);
    retryTimers[kind] = setTimeout(() => { if (wanted[kind]) setLocal(kind, true); }, RETRY_MS);
  }

  function renderButtons() {
    $('cam-btn').classList.toggle('on', wanted.video);
    $('mic-btn').classList.toggle('on', wanted.audio);
  }

  // Device lists: labels are only visible once the user allowed a capture.
  async function refreshDevices() {
    if (!canCapture || !navigator.mediaDevices.enumerateDevices) return;
    let devices = [];
    try { devices = await navigator.mediaDevices.enumerateDevices(); } catch { return; }
    for (const [kind, sel, input] of [['video', 'cam-device', 'videoinput'], ['audio', 'mic-device', 'audioinput']]) {
      const list = devices.filter((d) => d.kind === input && d.deviceId && d.deviceId !== 'default');
      const opts = [Object.assign(document.createElement('option'), { value: '', textContent: `Default ${KIND_LABEL[kind].toLowerCase()}` })];
      list.forEach((d, i) => opts.push(Object.assign(document.createElement('option'), {
        value: d.deviceId, textContent: d.label || `${KIND_LABEL[kind]} ${i + 1}`,
      })));
      $(sel).replaceChildren(...opts);
      $(sel).value = list.some((d) => d.deviceId === deviceIds[kind]) ? deviceIds[kind] : '';
    }
  }

  // ---------- Wall ----------
  const tiles = new Map(); // key -> { el, video, ph, name, badge }
  function ensureTile(key, label, isMe) {
    let t = tiles.get(key);
    if (!t) {
      const el = document.createElement('div');
      el.className = 'tile' + (isMe ? ' me' : '');
      const video = document.createElement('video');
      video.autoplay = true; video.playsInline = true; video.muted = isMe;
      const ph = document.createElement('div');
      ph.className = 'ph';
      const name = document.createElement('div');
      name.className = 'name';
      const who = document.createElement('span');
      const badge = document.createElement('span');
      badge.className = 'badge';
      name.append(who, badge);
      el.append(video, ph, name);
      $('wall').appendChild(el);
      t = { el, video, ph, who, badge };
      tiles.set(key, t);
    }
    t.who.textContent = label;
    t.who.style.color = hue(label.replace(' (you)', ''));
    t.ph.textContent = label.trim().charAt(0).toUpperCase();
    t.ph.style.color = t.who.style.color;
    return t;
  }

  function show(t, stream, video, badge) {
    if (stream && t.video.srcObject !== stream) {
      t.video.srcObject = stream;
      t.video.play().catch(() => {}); // autoplay with sound may wait for a click
    }
    t.video.hidden = !video; // a hidden <video> still plays the chat audio
    t.ph.hidden = video;
    t.el.classList.toggle('novideo', !video);
    t.badge.textContent = badge;
  }

  function renderWall() {
    const keep = new Set();
    if (me) {
      keep.add('me');
      const t = ensureTile('me', `${me.user} (you)`, true);
      const badge = [tracks.audio ? 'mic on' : '', paused && tracks.video ? 'video paused' : ''].filter(Boolean).join(' · ');
      show(t, local, !!tracks.video && !paused, badge);
    }
    for (const p of peers.values()) {
      const key = `p${p.id}`;
      keep.add(key);
      const live = p.cam && p.stream.getVideoTracks().some((tr) => tr.readyState === 'live');
      show(ensureTile(key, p.user, false), p.stream, live, p.mic ? 'mic on' : '');
    }
    for (const name of audioOnly) {
      const key = `a:${name}`;
      keep.add(key);
      show(ensureTile(key, name, false), null, false, 'audio only');
    }
    for (const [key, t] of tiles) if (!keep.has(key)) { t.el.remove(); tiles.delete(key); }
    updateHint();
  }

  function updateHint() {
    const hint = $('wall-hint');
    if (!canCapture) { hint.textContent = 'camera and mic need HTTPS'; return; }
    const cams = (tracks.video ? 1 : 0) + [...peers.values()].filter((p) => p.cam).length;
    if (wanted.video && (!tracks.video || tracks.video.readyState !== 'live')) hint.textContent = 'camera stopped by the system: reopening…';
    else if (paused && tracks.video) hint.textContent = 'video paused while your audio link is degraded (see "Keep camera on")';
    else if (cams > MESH_WARN) hint.textContent = `${cams} cameras: heavy for a peer-to-peer wall`;
    else if (tracks.video) hint.textContent = `video ≤ ${kbps} kbit/s per viewer`;
    else hint.textContent = 'peer-to-peer, never through the audio';
  }

  // ---------- Chat ----------
  let unread = 0;
  function addLine(m, fromHistory) {
    const log = $('chat-log');
    if (!fromHistory && !(me && m.user === me.user) && $('chat-side').classList.contains('collapsed')) {
      unread += 1;
      $('chat-unread').textContent = unread > 99 ? '99+' : String(unread);
      $('chat-unread').hidden = false;
    }
    const atBottom = log.scrollHeight - log.scrollTop - log.clientHeight < 30;
    const line = document.createElement('div');
    line.className = 'line';
    const time = document.createElement('span');
    time.className = 'time';
    time.textContent = new Date(m.ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
    const who = document.createElement('b');
    who.textContent = m.user; who.style.color = hue(m.user); who.dataset.user = m.user;
    const text = document.createElement('span');
    text.textContent = ` ${m.text}`;
    line.append(time, who, text);
    log.appendChild(line);
    if (atBottom) log.scrollTop = log.scrollHeight;
  }

  function say() {
    const input = $('chat-input');
    const text = input.value.trim();
    if (!text) return;
    send({ type: 'say', text });
    input.value = '';
  }

  // ---------- Connection ----------
  function stunHost(host) {
    const h = host || location.hostname;
    return h.includes(':') && !h.startsWith('[') ? `[${h}]` : h;
  }

  // Own STUN (if running) and the public ones configured on the server
  // (NMP_STUN_URLS, already validated there). Checked again here so that only plain
  // stun: URLs ever reach RTCPeerConnection: never a TURN relay or credentials.
  const STUN_URL = /^stun:(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9.-]+):\d{1,5}$/;
  function iceFrom(ice) {
    const urls = [];
    if (ice && ice.stun_port) urls.push(`stun:${stunHost(ice.stun_host)}:${ice.stun_port}`);
    for (const u of (ice && Array.isArray(ice.urls) ? ice.urls : []).slice(0, 4)) {
      if (typeof u === 'string' && STUN_URL.test(u)) urls.push(u);
    }
    return urls.length ? [{ urls }] : [];
  }

  function handle(m) {
    switch (m.type) {
      case 'welcome':
        me = { id: m.id, user: m.user };
        iceServers = iceFrom(m.ice);
        $('chat-log').replaceChildren();
        for (const h of m.history) addLine(h, true);
        for (const p of m.peers) addPeer(p.id, p.user, p);
        announce();
        applyLimits();
        renderWall();
        break;
      case 'join':
        addPeer(m.id, m.user, null);
        applyLimits();
        renderWall();
        break;
      case 'leave':
        removePeer(m.id);
        applyLimits();
        renderWall();
        break;
      case 'media': {
        const p = peers.get(m.id);
        if (p) { p.cam = !!m.cam; p.mic = !!m.mic; renderWall(); }
        break;
      }
      case 'say': addLine(m); break;
      case 'signal': onSignal(m.from, m.data); break;
      default: break;
    }
  }

  function leaveWall() {
    for (const id of [...peers.keys()]) removePeer(id);
    me = null;
    renderWall();
  }

  function connect() {
    if (ws) return;
    const sock = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/chat`);
    ws = sock;
    sock.onmessage = (e) => {
      if (ws !== sock) return;
      let m; try { m = JSON.parse(e.data); } catch { return; } handle(m);
    };
    sock.onclose = (e) => {
      if (ws !== sock) return; // already left (page hidden)
      ws = null;
      leaveWall();
      if (e.code === 4401) return; // logged out: index.js goes back to the login page
      setTimeout(connect, RECONNECT_MS);
    };
  }

  // A page kept in the back/forward cache (e.g. after opening Users) stays frozen with
  // its socket open: the server would still list it as a peer and every return to the
  // control room would add a ghost tile. Leave the wall when the page is hidden and
  // join again if it is restored.
  window.addEventListener('pagehide', () => {
    const sock = ws;
    if (!sock) return;
    ws = null;
    sock.close(1000, 'page hidden');
    leaveWall();
  });
  window.addEventListener('pageshow', (e) => { if (e.persisted) connect(); });

  // Auto-pause and audio-only tiles follow the engine state pushed to index.js.
  document.addEventListener('epicjam:state', (e) => {
    const clients = e.detail.clients || [];
    let recolor = false;
    for (const c of clients) {
      const color = `hsl(${(c.id * 67) % 360} 70% 62%)`;
      if (stripColors.get(c.name) !== color) { stripColors.set(c.name, color); recolor = true; }
    }
    if (recolor) {
      for (const b of $('chat-log').querySelectorAll('b[data-user]')) b.style.color = hue(b.dataset.user);
      renderWall();
    }
    if (me) {
      // "Keep camera on": the user prefers a steady picture to protecting a weak link.
      const degraded = !keepCam && clients.some((c) => c.name === me.user && (c.up_codec !== 'PCM' || c.down_codec !== 'PCM'));
      if (degraded !== paused) { paused = degraded; applyLimits(); announce(); renderWall(); }
    }
    const onWall = new Set([...peers.values()].map((p) => p.user));
    if (me) onWall.add(me.user);
    const names = clients.map((c) => c.name).filter((n) => !onWall.has(n));
    if (names.join('\n') !== audioOnly.join('\n')) { audioOnly = names; renderWall(); }
  });

  // ---------- Collapsible sidebars (state kept per browser) ----------
  function setCollapsed(side, collapsed) {
    const el = $(`${side}-side`);
    el.classList.toggle('collapsed', collapsed);
    $(`${side}-toggle`).setAttribute('aria-expanded', String(!collapsed));
    try { localStorage.setItem(`epicjam.${side}.collapsed`, collapsed ? '1' : ''); } catch { /* private mode */ }
    if (side === 'chat' && !collapsed) {
      unread = 0;
      $('chat-unread').hidden = true;
      const log = $('chat-log');
      log.scrollTop = log.scrollHeight;
    }
  }
  for (const side of ['video', 'chat']) {
    let saved = '';
    try { saved = localStorage.getItem(`epicjam.${side}.collapsed`) || ''; } catch { /* private mode */ }
    setCollapsed(side, saved === '1');
    $(`${side}-toggle`).addEventListener('click', () => setCollapsed(side, true));
    $(`${side}-rail`).addEventListener('click', () => setCollapsed(side, false));
  }

  $('cam-btn').disabled = !canCapture;
  $('mic-btn').disabled = !canCapture;
  $('cam-btn').addEventListener('click', () => setLocal('video', !wanted.video));
  $('mic-btn').addEventListener('click', () => setLocal('audio', !wanted.audio));
  for (const [kind, sel, key] of [['video', 'cam-device', 'camera'], ['audio', 'mic-device', 'mic']]) {
    $(sel).disabled = !canCapture;
    $(sel).addEventListener('change', () => {
      deviceIds[kind] = $(sel).value;
      store.set(key, deviceIds[kind]);
      if (wanted[kind]) setLocal(kind, true); // switch the live track to the new device
    });
  }
  $('cam-keep').checked = keepCam;
  $('cam-keep').addEventListener('change', () => {
    keepCam = $('cam-keep').checked;
    store.set('keepcam', keepCam ? '1' : '');
    if (keepCam && paused) { paused = false; applyLimits(); announce(); renderWall(); }
  });
  if (canCapture && navigator.mediaDevices.addEventListener) navigator.mediaDevices.addEventListener('devicechange', refreshDevices);
  refreshDevices();
  $('chat-send').addEventListener('click', say);
  $('chat-input').addEventListener('keydown', (e) => { if (e.key === 'Enter') say(); });
  // Browsers may block autoplay with sound until the first interaction.
  document.addEventListener('pointerdown', () => { for (const t of tiles.values()) if (t.video.paused) t.video.play().catch(() => {}); });
  updateHint();
  connect();
})();
