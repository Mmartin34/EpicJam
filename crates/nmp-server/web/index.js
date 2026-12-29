'use strict';
// Receives the engine state pushed over a WebSocket (/api/ws, ~10 updates/s) and drives
// the engine through the JSON API. All user-provided text
// (musician names, addresses, file names) is inserted with textContent, never as HTML.
const $ = (id) => document.getElementById(id);
async function api(method, path, body, raw) {
  const res = await fetch(path, {
    method, headers: raw ? {} : { 'Content-Type': 'application/json' },
    body: raw ?? (body === undefined ? undefined : JSON.stringify(body)),
  });
  if (res.status === 401) { location.href = '/login'; throw new Error('login required'); }
  if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `Error ${res.status}`);
  return [201, 202, 204].includes(res.status) ? null : res.json();
}
const quiet = (p) => p.catch((e) => console.warn(e));

const RECONNECT_MS = 1000;
// After a local edit, ignore server values for a moment so the control does not jump back.
const HOLD_MS = 800;
const METER_FLOOR_DB = -60;
const HOLD_PEAK_MS = 1500;
// CLIP light switched off by a click: the server repeats the same clipping for 2 s
// (`CLIP_HOLD_US`), plus the time of a snapshot. Still lit after that: a new one.
const CLIP_RESET_MS = 2300;

// ---------- dB helpers and fader taper ----------
// Cubic taper like hardware/REAPER faders: fine resolution around 0 dB.
const posToGain = (pos, max) => max * pos * pos * pos;
const gainToPos = (g, max) => Math.cbrt(Math.max(0, g) / max);
const toDb = (g) => (g <= 1e-6 ? -Infinity : 20 * Math.log10(g));
const fmtDb = (g) => { const d = toDb(g); return d === -Infinity ? '-inf' : (d > 0 ? '+' : '') + d.toFixed(1); };
const meterFrac = (db) => Math.max(0, Math.min(1, (db - METER_FLOOR_DB) / -METER_FLOOR_DB));
const hue = (id) => `hsl(${(id * 67) % 360} 70% 62%)`;
const fmtTime = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;

// ---------- GAIN knob (trim): the musician's input gain, applied by their client ----------
const TRIM_MIN = -40;
const TRIM_MAX = 24;
const fmtTrim = (db) => `${db > 0 ? '+' : ''}${db.toFixed(1)}`;

// ---------- Instruments (chosen in the musician's client, see nmp_core::instrument) ----------
// Pictures: an emoji when Unicode has one (no image file to serve, renders in every
// browser), otherwise a small inline SVG. Unicode has a single guitar (🎸, kept for the
// electric guitar): the acoustic guitar and the bass are SVGs, drawn upright then tilted
// like the emoji; so are the pieces of a drum kit, which have no emoji. Only the SVGs listed in SVG_ICONS are ever inserted as markup.
// The native client shows the same pictures (crates/nmp-client/src/instrument_pictures.rs): keep in sync.
const ICON_ACOUSTIC_GUITAR = `<svg viewBox="3 3 26 26" aria-hidden="true">
  <g transform="rotate(45 16 16)">
    <rect x="14.2" y="-2" width="3.6" height="4" rx=".8" fill="#5a3415"/>
    <rect x="15" y="1" width="2" height="14" fill="#7a4a1f"/>
    <circle cx="16" cy="15.5" r="5.2" fill="#e0a45e" stroke="#7a4a1f"/>
    <circle cx="16" cy="23" r="7" fill="#e0a45e" stroke="#7a4a1f"/>
    <circle cx="16" cy="15.5" r="4.7" fill="#e0a45e"/>
    <circle cx="16" cy="17.6" r="2.1" fill="#3a2410"/>
    <rect x="13.5" y="23.6" width="5" height="1.5" rx=".4" fill="#5a3415"/>
    <path d="M15.4 0v24.3M16.6 0v24.3" stroke="#f3e6c8" stroke-width=".3"/>
  </g>
</svg>`;
const ICON_BASS = `<svg viewBox="3 3 26 26" aria-hidden="true">
  <g transform="rotate(45 16 16)">
    <rect x="14.6" y="-3.2" width="2.8" height="5" rx=".8" fill="#3b2a1a"/>
    <circle cx="13.6" cy="-2" r=".75" fill="#c9ced6"/>
    <circle cx="13.6" cy=".4" r=".75" fill="#c9ced6"/>
    <circle cx="18.4" cy="-2" r=".75" fill="#c9ced6"/>
    <circle cx="18.4" cy=".4" r=".75" fill="#c9ced6"/>
    <rect x="15.1" y="1" width="1.8" height="15" fill="#8a5a2b"/>
    <path d="M10 22C10 18 12 17 13 15C13.5 13.5 12.5 12 13.5 11.5C14.5 11 15 13 15 14.5L17 14.5C17 12.5 18 10.5 19.3 11.2C20.5 12 19 14 19.5 16C20.3 18 22 19 22 23C22 28 18.5 30 16 30C13.5 30 10 28 10 22Z" fill="#2f6fd6" stroke="#173a75"/>
    <rect x="13" y="19.6" width="6" height="1.7" rx=".4" fill="#1a1a1a"/>
    <rect x="13.5" y="25.8" width="5" height="1.4" rx=".4" fill="#c9ced6"/>
    <path d="M15.5 -1v27M16.5 -1v27" stroke="#e8e8e8" stroke-width=".3"/>
  </g>
</svg>`;
// Pieces of a drum kit with a microphone each.
const ICON_KICK_DRUM = `<svg viewBox="3 3 26 26" fill="none" aria-hidden="true">
  <path d="M8 24l-3 4M24 24l3 4" stroke="#8b93a1" stroke-width="1.8"/>
  <circle cx="16" cy="16" r="11.5" fill="#c43c3c" stroke="#7c1f1f"/>
  <circle cx="16" cy="16" r="9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
  <circle cx="19.5" cy="19.5" r="2.7" fill="#22262e"/>
</svg>`;
const ICON_SNARE_DRUM = `<svg viewBox="3 3 26 26" fill="none" aria-hidden="true">
  <path d="M4 14v8c0 2.6 5.4 4.7 12 4.7S28 24.6 28 22v-8z" fill="#c43c3c" stroke="#7c1f1f"/>
  <path d="M8 17.5v7M16 19v7.5M24 17.5v7" stroke="#c9ced6" stroke-width="1.6"/>
  <ellipse cx="16" cy="14" rx="12" ry="4.7" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.4"/>
  <path d="M5 4.5l13 9.3M27 4.5l-13 9.3" stroke="#e0a45e" stroke-width="1.9" stroke-linecap="round"/>
</svg>`;
const ICON_TOMS = `<svg viewBox="3 3 26 26" fill="none" aria-hidden="true">
  <path d="M3.5 10v10c0 1.9 2.7 3.4 6 3.4s6-1.5 6-3.4V10z" fill="#c43c3c" stroke="#7c1f1f"/>
  <path d="M16.5 12v11c0 1.9 2.7 3.4 6 3.4s6-1.5 6-3.4V12z" fill="#c43c3c" stroke="#7c1f1f"/>
  <ellipse cx="9.5" cy="10" rx="6" ry="2.9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
  <ellipse cx="22.5" cy="12" rx="6" ry="2.9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
</svg>`;
const ICON_OVERHEADS = `<svg viewBox="3 3 26 26" fill="none" aria-hidden="true">
  <path d="M16 17v11M16 24l-5 4M16 24l5 4" stroke="#8b93a1" stroke-width="1.6" stroke-linecap="round"/>
  <g transform="rotate(-10 16 17)">
    <ellipse cx="16" cy="17" rx="12.5" ry="3.2" fill="#f2c14e" stroke="#a87a1c"/>
    <ellipse cx="16" cy="15.6" rx="3.6" ry="1.9" fill="#f8dc8c" stroke="#a87a1c" stroke-width=".7"/>
  </g>
  <rect x="13.7" y="3.5" width="4.6" height="7.5" rx="2.3" fill="#c9ced6" stroke="#5b6270"/>
  <path d="M14 7h4" stroke="#5b6270"/>
</svg>`;
// The markup this page itself defines, and nothing else: a picture is inserted as SVG
// only if it is one of these exact constants, never because its text looks like SVG
// (a value from a client, e.g. `<svg onload=…>`, then stays plain text).
const SVG_ICONS = new Set([
  ICON_ACOUSTIC_GUITAR, ICON_BASS, ICON_KICK_DRUM, ICON_SNARE_DRUM, ICON_TOMS, ICON_OVERHEADS,
]);
const INSTRUMENTS = {
  voice: ['🎤', 'Voice'],
  'electric-guitar': ['🎸', 'Electric guitar'],
  'acoustic-guitar': [ICON_ACOUSTIC_GUITAR, 'Acoustic guitar'],
  bass: [ICON_BASS, 'Bass'],
  'guitar-voice': ['🎸🎤', 'Guitar + voice'],
  drums: ['🥁', 'Drums'],
  'kick-drum': [ICON_KICK_DRUM, 'Kick drum'],
  'snare-drum': [ICON_SNARE_DRUM, 'Snare drum'],
  toms: [ICON_TOMS, 'Toms'],
  overheads: [ICON_OVERHEADS, 'Overheads'],
  percussion: ['🥁', 'Percussion'],
  piano: ['🎹', 'Piano'],
  keyboard: ['🎛️', 'Keyboard / synth'],
  saxophone: ['🎷', 'Saxophone'],
  brass: ['🎺', 'Trumpet / brass'],
  strings: ['🎻', 'Violin / strings'],
  winds: ['🎶', 'Flute / winds'],
  electronics: ['🎧', 'DJ / electronics'],
  other: ['🎵', 'Other'],
};
const NO_INSTRUMENT = ['👤', 'Not set'];

// ---------- Reusable fader + meter strip ----------
// The mouse wheel moves a knob or fader only after a click on that control: scrolling
// the page over the console must never change a gain by accident.
let wheelArmed = null;
function armWheel(ctl) {
  if (wheelArmed && wheelArmed !== ctl) wheelArmed.classList.remove('armed');
  wheelArmed = ctl;
  ctl.classList.add('armed');
}
document.addEventListener('pointerdown', (e) => {
  if (wheelArmed && !wheelArmed.contains(e.target)) {
    wheelArmed.classList.remove('armed');
    wheelArmed = null;
  }
}, true);

// `icon`: fixed [picture, label] of a non-musician strip; `instrument`: true for a
// musician's strip, whose picture follows the instrument chosen in their client. Every
// strip has the row, so choosing an instrument never shifts the console's layout.
function makeStrip({ title, name, color, maxGain, kind, icon, instrument, onGain, onMute, onSelf, onRec, onPan, onJb, onKick, onTrim }) {
  const el = document.createElement('div');
  el.className = 'strip' + (kind ? ' ' + kind : '');
  const extra = [
    onSelf ? '<button class="self" title="Hear own signal in return mix">S</button>' : '',
    onRec ? '<button class="recsel" title="Include in the recording">R</button>' : '',
  ].filter(Boolean);
  const btns = (onMute ? '<button class="mute" title="Mute">M</button>' : '<span></span>') +
    (extra.length ? extra.join('') : '<span></span>');
  el.innerHTML = `
    <div class="top"><span class="title"></span>${onKick ? '<button class="kick admin-only" title="Kick">✕</button>' : ''}</div>
    <div class="inst"><span class="pic"></span><span class="lbl"></span></div>
    <div class="trim"${onTrim ? '' : ' style="visibility:hidden"'} title="GAIN: this musician's input gain, applied by their client before sending (their Input gain slider follows).     Admins: drag up/down, click then wheel = fine, double-click = 0 dB. A soundcheck sets it.">
      <div class="knob"><i></i></div><b class="num">0.0</b></div>
    <div class="info num"></div>
    <div class="btns${extra.length > 1 ? ' three' : ''}">${btns}</div>
    <div class="pan"${onPan ? '' : ' style="visibility:hidden"'} title="Pan (double-click: centre)">
      <input type="range" min="-100" max="100" step="1" value="0"><b class="num">C</b></div>
    <div class="jb"${onJb ? '' : ' style="visibility:hidden"'}>JB <span><button data-d="-1">−</button> <b class="num">0</b> <button data-d="1">+</button></span></div>
    <div class="pk num" title="Peak level (dBFS) held by the white mark, then falling. Click: reset."></div>
    <div class="fz"><div class="scale"></div><div class="fader"><div class="cap"></div></div>
      <div class="meter"><div class="lvl"></div><div class="hold"></div></div></div>
    <div class="readout num"></div>
    <div class="name"></div>`;
  el.querySelector('.title').textContent = title;
  const nameEl = el.querySelector('.name');
  nameEl.textContent = name; nameEl.title = name; nameEl.style.background = color;

  const scale = el.querySelector('.scale');
  for (const db of [6, 0, -6, -12, -24, -48]) {
    const g = 10 ** (db / 20);
    if (g > maxGain + 1e-6) continue;
    const s = document.createElement('span');
    s.textContent = db > 0 ? '+' + db : db;
    s.style.top = `${(1 - gainToPos(g, maxGain)) * 100}%`;
    scale.appendChild(s);
  }

  const fader = el.querySelector('.fader');
  const cap = el.querySelector('.cap');
  const readout = el.querySelector('.readout');
  const lvl = el.querySelector('.lvl');
  const hold = el.querySelector('.hold');
  const pk = el.querySelector('.pk');
  const st = { gain: 0, trim: 0, trimEditedAt: 0, trimSent: 0, editedAt: 0, dragging: false, holdDb: -Infinity, holdAt: 0, lastSent: 0, clipping: false, clipResetAt: -Infinity };
  if (onTrim) pk.title += ' CLIP: this musician arrives too loud. Lower their GAIN, or the gain of their audio interface: the fader cannot repair it.';

  // Numeric value of the held peak, coloured like the meter's top zones.
  const showPeak = () => {
    const on = st.holdDb > METER_FLOOR_DB;
    pk.classList.toggle('over', st.clipping);
    if (st.clipping) { pk.textContent = 'CLIP'; return; }
    pk.textContent = on ? `peak ${st.holdDb > -0.05 ? '0.0' : st.holdDb.toFixed(1)}` : '';
    pk.classList.toggle('hot', on && st.holdDb > -12);
    pk.classList.toggle('clip', on && st.holdDb > -1);
  };
  pk.addEventListener('click', () => {
    st.holdDb = -Infinity; st.holdAt = 0;
    if (st.clipping) { st.clipping = false; st.clipResetAt = performance.now(); }
    showPeak();
  });
  const render = () => {
    cap.style.top = `${(1 - gainToPos(st.gain, maxGain)) * 100}%`;
    readout.textContent = fmtDb(st.gain);
  };

  // GAIN knob: 270° sweep from TRIM_MIN to TRIM_MAX.
  const knob = el.querySelector('.trim .knob');
  const trimLabel = el.querySelector('.trim b');
  const renderTrim = () => {
    knob.style.transform = `rotate(${((st.trim - TRIM_MIN) / (TRIM_MAX - TRIM_MIN)) * 270 - 135}deg)`;
    trimLabel.textContent = fmtTrim(st.trim);
  };
  if (onTrim) {
    const canEdit = () => document.body.classList.contains('is-admin');
    const setTrim = (db, final) => {
      st.trim = Math.round(Math.max(TRIM_MIN, Math.min(TRIM_MAX, db)) * 10) / 10;
      st.trimEditedAt = performance.now();
      renderTrim();
      if (final || performance.now() - st.trimSent > 80) { st.trimSent = performance.now(); onTrim(st.trim); }
    };
    let drag = null; // { y, db }
    knob.addEventListener('pointerdown', (e) => {
      if (!canEdit()) return;
      armWheel(knob);
      drag = { y: e.clientY, db: st.trim };
      knob.setPointerCapture(e.pointerId);
    });
    knob.addEventListener('pointermove', (e) => { if (drag) setTrim(drag.db + (drag.y - e.clientY) * 0.25); });
    knob.addEventListener('pointerup', () => { if (drag) { drag = null; setTrim(st.trim, true); } });
    knob.addEventListener('dblclick', () => { if (canEdit()) setTrim(0, true); });
    knob.addEventListener('wheel', (e) => {
      if (!canEdit() || wheelArmed !== knob) return; // not clicked first: the page scrolls
      e.preventDefault();
      setTrim(st.trim - Math.sign(e.deltaY) * 0.5, true);
    }, { passive: false });
  }
  renderTrim();
  const setLocal = (g, final) => {
    st.gain = Math.max(0, Math.min(maxGain, g));
    st.editedAt = performance.now();
    render();
    // Throttle network updates while dragging; always send the final value.
    if (final || performance.now() - st.lastSent > 40) { st.lastSent = performance.now(); onGain(st.gain); }
  };
  const fromPointer = (e) => {
    const r = fader.getBoundingClientRect();
    return posToGain(1 - Math.max(0, Math.min(1, (e.clientY - r.top) / r.height)), maxGain);
  };
  fader.addEventListener('pointerdown', (e) => { armWheel(fader); st.dragging = true; fader.setPointerCapture(e.pointerId); setLocal(fromPointer(e)); });
  fader.addEventListener('pointermove', (e) => { if (st.dragging) setLocal(fromPointer(e)); });
  fader.addEventListener('pointerup', (e) => { st.dragging = false; setLocal(fromPointer(e), true); });
  fader.addEventListener('dblclick', () => setLocal(Math.min(1, maxGain), true));
  fader.addEventListener('wheel', (e) => {
    if (wheelArmed !== fader) return; // not clicked first: the page scrolls
    e.preventDefault();
    const pos = gainToPos(st.gain, maxGain) - Math.sign(e.deltaY) * 0.01;
    setLocal(posToGain(Math.max(0, Math.min(1, pos)), maxGain), true);
  }, { passive: false });

  const toggle = (cls, cb) => {
    const b = el.querySelector('.' + cls);
    if (b) b.addEventListener('click', () => { st.editedAt = performance.now(); b.classList.toggle('on'); cb(b.classList.contains('on')); });
    return b;
  };
  const mute = toggle('mute', onMute);
  const self = toggle('self', onSelf);
  const rec = toggle('recsel', onRec);
  const panInput = el.querySelector('.pan input');
  const panLabel = el.querySelector('.pan b');
  const showPan = (v) => { panLabel.textContent = v === 0 ? 'C' : (v < 0 ? 'L' : 'R') + Math.abs(v); };
  if (onPan) {
    const sendPan = () => { st.editedAt = performance.now(); const v = Number(panInput.value); showPan(v); onPan(v / 100); };
    panInput.addEventListener('input', sendPan);
    panInput.addEventListener('dblclick', () => { panInput.value = 0; sendPan(); });
  }
  if (onJb) el.querySelectorAll('.jb button').forEach((b) => b.addEventListener('click', () => {
    st.editedAt = performance.now();
    const v = Math.max(1, Math.min(32, Number(el.querySelector('.jb b').textContent) + Number(b.dataset.d)));
    el.querySelector('.jb b').textContent = v;
    onJb(v);
  }));
  if (onKick) el.querySelector('.kick').addEventListener('click', onKick);
  const inst = el.querySelector('.inst');
  const setIcon = ([pic, label], unset) => {
    // Markup only for our own SVG constants (see SVG_ICONS); anything else is text.
    const picEl = inst.querySelector('.pic');
    if (SVG_ICONS.has(pic)) picEl.innerHTML = pic;
    else picEl.textContent = pic;
    inst.querySelector('.lbl').textContent = label;
    inst.title = label;
    inst.classList.toggle('unset', !!unset);
  };
  setIcon(icon || NO_INSTRUMENT, !icon);
  let instKey = '';
  const showInstrument = (key) => {
    if (!instrument || key === instKey) return;
    instKey = key;
    setIcon(key ? INSTRUMENTS[key] || ['🎵', key] : NO_INSTRUMENT, !key);
  };

  return {
    el,
    // Server -> UI. Skipped while the user is touching this strip. `trim`: GAIN (dB)
    // as applied by the musician's client. `instrument`: key chosen in that client.
    // `levelDb`: level after the fader; `inputDb` (musicians): before it, the fader and
    // mute shown here are then applied, so that the meter follows them at once.
    update({ gain, muted, selfOn, recOn, pan, jb, levelDb, inputDb, clipping, info, trim, instrument: key }) {
      const now = performance.now();
      if (key !== undefined) showInstrument(key);
      // The client confirms within a ping (≤ 0.5 s): hold the local value meanwhile.
      if (trim !== undefined && now - st.trimEditedAt > 1500 && trim !== st.trim) { st.trim = trim; renderTrim(); }
      if (!st.dragging && now - st.editedAt > HOLD_MS) {
        st.gain = gain; render();
        if (mute) mute.classList.toggle('on', !!muted);
        if (self) self.classList.toggle('on', !!selfOn);
        if (rec) rec.classList.toggle('on', !!recOn);
        if (onPan && pan !== undefined) { const v = Math.round(pan * 100); panInput.value = v; showPan(v); }
        if (onJb && jb !== undefined) el.querySelector('.jb b').textContent = jb;
      }
      if (inputDb !== undefined) levelDb = mute.classList.contains('on') ? -Infinity : inputDb + 20 * Math.log10(st.gain);
      const db = levelDb ?? -Infinity;
      st.clipping = !!clipping && now - st.clipResetAt > CLIP_RESET_MS;
      lvl.style.height = `${meterFrac(db) * 100}%`;
      if (db >= st.holdDb || now - st.holdAt > HOLD_PEAK_MS) { st.holdDb = db; st.holdAt = now; }
      hold.style.bottom = `calc(${meterFrac(st.holdDb) * 100}% - 2px)`;
      hold.style.opacity = st.holdDb > METER_FLOOR_DB ? 0.85 : 0;
      showPeak();
      if (info !== undefined) el.querySelector('.info').textContent = info;
    },
  };
}

// ---------- Fixed strips: sequence, sequence click, metronome click, master ----------
let metro = { enabled: false, bpm: 120, beats_per_bar: 4, volume: 0.5 };
let metroEditedAt = 0;
const sendMetro = () => { metroEditedAt = performance.now(); quiet(api('PUT', '/api/metronome', metro)); renderMetro(); };
const seqMix = (body) => quiet(api('PUT', '/api/sequence/mix', body));
const recSrc = (body) => quiet(api('PUT', '/api/record/sources', body));

const seqStrip = makeStrip({
  title: 'SEQ', name: 'Sequence', color: '#56c2ff', maxGain: 2, kind: 'special', icon: ['💿', 'Backing track'],
  onGain: (g) => seqMix({ music_gain: g }), onMute: (m) => seqMix({ music_muted: m }),
  onRec: (v) => recSrc({ sequence: v }),
});
const seqClickStrip = makeStrip({
  title: 'SEQ CLICK', name: 'Seq. click', color: '#f5a623', maxGain: 2, kind: 'special', icon: ['🎧', 'Click track'],
  onGain: (g) => seqMix({ click_gain: g }), onMute: (m) => seqMix({ click_muted: m }),
  onRec: (v) => recSrc({ sequence_click: v }),
});
const drumStrip = makeStrip({
  title: 'DRUMS', name: 'Drum machine', color: '#3ecf8e', maxGain: 2, kind: 'special', icon: ['🥁', 'Drum machine'],
  onGain: (g) => sendDrums({ gain: g }), onMute: (m) => sendDrums({ muted: m }),
  onRec: (v) => recSrc({ drums: v }),
});
const clickStrip = makeStrip({
  title: 'CLICK', name: 'Metronome', color: 'var(--accent)', maxGain: 1, kind: 'special', icon: ['⏱️', 'Metronome'],
  onGain: (g) => { metro.volume = g; sendMetro(); },
  onMute: (m) => { metro.enabled = !m; sendMetro(); },
  onRec: (v) => recSrc({ click: v }),
});
const masterStrip = makeStrip({
  title: 'MASTER', name: 'Master', color: '#e8eaed', maxGain: 2, kind: 'master', icon: ['🎚️', 'Band mix'],
  onGain: (g) => quiet(api('PUT', '/api/master', { gain: g })),
});

const consoleEl = $('console');
const strips = new Map(); // client id (or "id:2" for a split uplink's track 2) -> strip
consoleEl.append(seqStrip.el, seqClickStrip.el, drumStrip.el, clickStrip.el, masterStrip.el);

function clientStrip(c) {
  let s = strips.get(c.id);
  if (s) return s;
  const put = (body) => quiet(api('PUT', `/api/clients/${c.id}`, body));
  s = makeStrip({
    title: `#${c.id}`, name: c.name, color: hue(c.id), maxGain: 2, instrument: true,
    onGain: (g) => put({ gain: g }), onMute: (m) => put({ muted: m }),
    onSelf: (v) => put({ self_monitor: v }),
    onPan: (v) => put({ pan: v }), onJb: (v) => put({ jitter_target: v }),
    onKick: () => quiet(api('DELETE', `/api/clients/${c.id}`)),
    onTrim: (db) => quiet(api('PUT', `/api/clients/${c.id}/gain`, { track: 0, db })),
  });
  strips.set(c.id, s);
  consoleEl.insertBefore(s.el, seqStrip.el); // musicians first, then sequence, drums, click, master
  return s;
}

// Track 2 of a musician sending two separate tracks: its own fader, mute and pan.
function trackStrip(c) {
  const key = `${c.id}:2`;
  let s = strips.get(key);
  if (s) return s;
  const put = (body) => quiet(api('PUT', `/api/clients/${c.id}`, body));
  s = makeStrip({
    title: `#${c.id} · 2`, name: `${c.name} · 2`, color: hue(c.id), maxGain: 2, instrument: true,
    onGain: (g) => put({ gain_2: g }), onMute: (m) => put({ muted_2: m }),
    onPan: (v) => put({ pan_2: v }),
    onTrim: (db) => quiet(api('PUT', `/api/clients/${c.id}/gain`, { track: 1, db })),
  });
  strips.set(key, s);
  clientStrip(c).el.after(s.el);
  return s;
}

// ---------- Soundcheck (admin) ----------
// Everyone plays normally for a few seconds with the return mixes muted; the server
// then sets every GAIN so the tracks arrive at the same loudness.
let soundcheckRunning = false;
$('soundcheck-btn').onclick = async () => {
  if (!soundcheckRunning && !confirm('Start a soundcheck? Every musician\'s return mix is muted for 8 s while they play normally, then their GAIN is set so everyone arrives at the same level.')) return;
  try { await api('POST', '/api/soundcheck', { start: !soundcheckRunning }); } catch (e) { alert(e.message); }
};
function renderSoundcheck(s) {
  soundcheckRunning = s != null;
  $('soundcheck-btn').classList.toggle('on', soundcheckRunning);
  $('soundcheck-btn').textContent = soundcheckRunning ? `Soundcheck ${s} s · cancel` : 'Soundcheck';
  $('soundcheck-hint').textContent = soundcheckRunning ? `everyone plays normally… ${s} s · return mixes muted` : '';
}
// Strip line with the last soundcheck result of a track.
const WARN = { 1: 'clipped', 2: 'very quiet: raise the interface gain', 4: 'no signal' };
function soundcheckLine(change, warnings) {
  const warns = Object.entries(WARN).filter(([bit]) => warnings & Number(bit)).map(([, t]) => t);
  if (change == null && !warns.length) return '';
  const head = change == null ? 'check' : `check ${change >= 0 ? '+' : ''}${change.toFixed(1)} dB`;
  return `\n${head}${warns.length ? ' ⚠ ' + warns.join(', ') : ' ✓'}`;
}

// ---------- Metronome card ----------
let metroSync = false;
let metroSyncEditedAt = 0;
$('m-enabled').addEventListener('click', () => { metro.enabled = !metro.enabled; sendMetro(); });
$('m-sync').addEventListener('click', () => {
  metroSync = !metroSync; metroSyncEditedAt = performance.now();
  renderMetro();
  quiet(api('PUT', '/api/metronome/sync', { enabled: metroSync }));
});
document.querySelectorAll('[data-bpm]').forEach((b) => b.addEventListener('click', () => {
  metro.bpm = Math.max(20, Math.min(300, Math.round(metro.bpm) + Number(b.dataset.bpm))); sendMetro();
}));
document.querySelectorAll('[data-bpb]').forEach((b) => b.addEventListener('click', () => {
  metro.beats_per_bar = Math.max(1, Math.min(16, metro.beats_per_bar + Number(b.dataset.bpb))); sendMetro();
}));
function renderMetro(beat) {
  $('m-enabled').textContent = metro.enabled ? 'On' : 'Off';
  $('m-enabled').classList.toggle('on', metro.enabled);
  $('m-sync').classList.toggle('on', metroSync);
  // Whole BPM when it is one (a detected 124.002 shows as 124), else one decimal.
  const whole = Math.abs(metro.bpm - Math.round(metro.bpm)) < 0.05;
  $('m-bpm').textContent = whole ? Math.round(metro.bpm) : metro.bpm.toFixed(1);
  $('m-bpb').textContent = metro.beats_per_bar;
  if (document.activeElement !== $('dr-bpm')) $('dr-bpm').value = whole ? Math.round(metro.bpm) : metro.bpm.toFixed(1);
  const beats = $('beats');
  if (beats.children.length !== metro.beats_per_bar) {
    beats.replaceChildren(...Array.from({ length: metro.beats_per_bar }, (_, i) =>
      Object.assign(document.createElement('div'), { className: 'beat' + (i === 0 ? ' first' : '') })));
  }
  if (beat !== undefined) [...beats.children].forEach((b, i) => b.classList.toggle('on', (metro.enabled || metroSync || drums.playing) && i === beat));
}

// ---------- Drum machine card ----------
// Any logged-in user drives it. Only what changed is sent, so that two people can turn
// different knobs at once; the tempo is the metronome's.
let drums = { playing: false, kit: 'rock', style: 'rock', meter: '4/4', groove: 0, part: 'auto', fill_every: 8, gain: 1, muted: false };
let drumsEditedAt = 0;
async function sendDrums(body) {
  const { play, ...settings } = body;
  Object.assign(drums, settings);
  if (play !== undefined) drums.playing = play;
  drumsEditedAt = performance.now();
  renderDrums();
  try { await api('PUT', '/api/drums', body); $('dr-error').textContent = ''; } catch (e) { $('dr-error').textContent = e.message; }
}
$('dr-play').addEventListener('click', () => sendDrums({ play: !drums.playing }));
let drumStyles = []; // [{ key, name, meters: [{ key, beats, grooves: [name] }] }], from the server
const drumStyle = () => drumStyles.find((s) => s.key === drums.style);
const drumMeter = (key) => drumStyle()?.meters.find((m) => m.key === key);
const option = (value, textContent) => Object.assign(document.createElement('option'), { value, textContent });
async function loadDrumStyles() {
  drumStyles = (await api('GET', '/api/drums')).styles;
  $('dr-style').replaceChildren(...drumStyles.map((s) => option(s.key, s.name)));
  renderDrums();
}
// As on the server: a new style keeps the meter if it has it, and a new style or meter
// starts with all its grooves in turn.
$('dr-style').addEventListener('change', (e) => {
  const has = drumStyles.find((s) => s.key === e.target.value)?.meters.some((m) => m.key === drums.meter);
  sendDrums({ style: e.target.value, meter: has ? drums.meter : '4/4', groove: 0 });
});
$('dr-meter').addEventListener('change', (e) => sendDrums({ meter: e.target.value, groove: 0 }));
$('dr-groove').addEventListener('change', (e) => sendDrums({ groove: Number(e.target.value) }));
$('dr-kit').addEventListener('change', (e) => sendDrums({ kit: e.target.value }));
const DRUM_CHOICES = { 'dr-part': 'part', 'dr-fill': 'fill_every' };
for (const [id, key] of Object.entries(DRUM_CHOICES)) {
  $(id).addEventListener('click', (e) => {
    const v = e.target.dataset?.v;
    if (v !== undefined) sendDrums({ [key]: key === 'fill_every' ? Number(v) : v });
  });
}
$('dr-bpm').addEventListener('change', () => {
  const v = Number($('dr-bpm').value);
  if (v > 0) metro.bpm = Math.max(20, Math.min(300, v));
  sendMetro();
  $('dr-bpm').blur();
});
function renderDrums(state) {
  $('dr-play').textContent = drums.playing ? '■ Stop' : '▶ Play';
  for (const [id, key] of Object.entries(DRUM_CHOICES)) {
    for (const b of $(id).children) b.classList.toggle('on', b.dataset.v === String(drums[key]));
  }
  const style = drumStyle();
  const meter = drumMeter(drums.meter);
  if (style && meter) {
    const menu = $('dr-groove');
    const shown = `${style.key} ${meter.key}`;
    if (menu.dataset.shown !== shown) {
      menu.dataset.shown = shown;
      menu.replaceChildren(option(0, 'Varied (all in turn)'), ...meter.grooves.map((name, i) => option(i + 1, name)));
      $('dr-meter').replaceChildren(...style.meters.map((m) => option(m.key, m.key)));
    }
    // Set only when different: a menu someone has open must stay open.
    for (const [id, v] of [['dr-style', drums.style], ['dr-meter', drums.meter], ['dr-groove', String(drums.groove)]]) if ($(id).value !== v) $(id).value = v;
  }
  if ($('dr-kit').value !== drums.kit) $('dr-kit').value = drums.kit;
  // In 6/8 and 12/8 the tempo counts the big beats, so it is a much lower number.
  $('dr-bpm-label').textContent = drums.meter.endsWith('/8') ? `BPM of the ${meter?.beats ?? ''} big beats (often 50 to 80)` : 'BPM';
  // The metronome follows the bar of the drums.
  document.querySelectorAll('[data-bpb]').forEach((b) => {
    b.disabled = drums.playing;
    b.title = drums.playing ? `The drum machine plays in ${drums.meter}` : '';
  });
  if (state) {
    const playing = drumMeter(state.playing_meter)?.grooves[state.playing_groove - 1] ?? '';
    $('dr-now').textContent = state.playing ? `bar ${state.bar + 1} · ${state.playing_meter} · ${state.chorus ? 'chorus' : 'verse'} · ${state.filling ? 'fill' : playing}` : 'stopped';
  }
}

// ---------- Sequence card ----------
let seqState = null;
let busy = false;
// Shows the elapsed time while the server works (decoding a long file takes seconds).
async function withBusy(label, fn) {
  if (busy) return;
  busy = true;
  const start = performance.now();
  const tick = () => { $('seq-hint').textContent = `${label} ${Math.floor((performance.now() - start) / 1000)} s`; };
  tick();
  const timer = setInterval(tick, 500);
  const setLabel = (l) => { label = l; tick(); };
  try { await fn(setLabel); $('seq-hint').textContent = ''; } catch (e) { $('seq-hint').textContent = e.message; }
  clearInterval(timer);
  busy = false;
}
async function loadLibrary(select) {
  const lib = await api('GET', '/api/sequences');
  const sel = $('seq-select');
  const keep = select ?? sel.value;
  sel.replaceChildren(...lib.files.map((f) => Object.assign(document.createElement('option'), {
    value: f.name, textContent: `${f.name} (${(f.size / 1048576).toFixed(1)} MB)`,
  })));
  if (!lib.files.length) sel.append(Object.assign(document.createElement('option'), { value: '', textContent: 'No sequence: upload one' }));
  if (keep) sel.value = keep;
  if (!lib.ffmpeg) $('seq-hint').textContent = 'ffmpeg missing on the server: sequences disabled';
  for (const id of ['seq-load', 'seq-upload-btn', 'seq-delete']) $(id).disabled = !lib.ffmpeg && id !== 'seq-delete';
}
$('seq-upload-btn').onclick = () => $('seq-file').click();
// Several files at once: uploaded one after the other (each streams to disk).
$('seq-file').onchange = () => {
  const files = [...$('seq-file').files];
  if (!files.length) return;
  withBusy(`Uploading ${files.length} file(s)…`, async (setLabel) => {
    const failed = [];
    for (const [i, f] of files.entries()) {
      setLabel(`Uploading ${i + 1}/${files.length}: ${f.name}…`);
      try { await api('PUT', `/api/sequences/${encodeURIComponent(f.name)}`, undefined, f); }
      catch (e) { failed.push(`${f.name}: ${e.message}`); }
    }
    await loadLibrary(files[files.length - 1].name);
    if (failed.length) throw new Error(`Not uploaded: ${failed.join(' · ')}`);
  });
  $('seq-file').value = '';
};
$('seq-load').onclick = () => {
  const name = $('seq-select').value;
  const tempo = $('seq-tempo-detect').checked;
  if (name) withBusy(tempo ? 'Decoding + tempo…' : 'Decoding…', () => api('POST', `/api/sequences/${encodeURIComponent(name)}/load?tempo=${tempo}`));
};
try { $('seq-tempo-detect').checked = localStorage.getItem('epicjam.seq.tempo') === '1'; } catch { /* private mode */ }
$('seq-tempo-detect').onchange = () => {
  try { localStorage.setItem('epicjam.seq.tempo', $('seq-tempo-detect').checked ? '1' : ''); } catch { /* private mode */ }
};
$('seq-delete').onclick = () => {
  const name = $('seq-select').value;
  if (name && confirm(`Delete ${name} from the server?`)) withBusy('Deleting…', async () => {
    await api('DELETE', `/api/sequences/${encodeURIComponent(name)}`);
    await loadLibrary('');
  });
};
$('seq-play').onclick = () => quiet(api('POST', '/api/sequence/transport', { play: !(seqState && seqState.playing) }));
$('seq-stop').onclick = () => quiet(api('POST', '/api/sequence/transport', { play: false, seek_s: 0 }));
$('seq-unload').onclick = () => quiet(api('POST', '/api/sequence/unload'));
$('seq-progress').onclick = (e) => {
  if (!seqState) return;
  const r = e.currentTarget.getBoundingClientRect();
  quiet(api('POST', '/api/sequence/transport', { seek_s: (e.clientX - r.left) / r.width * seqState.duration_s }));
};
function renderSequence(s, rec) {
  seqState = s;
  $('seq-loaded').textContent = s ? `Loaded: ${s.name}` : 'No sequence loaded.';
  $('seq-tempo').textContent = !s ? '' : !s.tempo_analyzed ? 'tempo not detected (tick "Detect tempo" before Load to sync the metronome)'
    : s.bpm == null ? 'no click detected'
    : `click ${s.bpm.toFixed(1)} BPM · ${s.beats_per_bar}/4${s.meter_detected ? '' : ' (assumed)'}`;
  $('m-sync').disabled = !(s && s.bpm != null) && !metroSync;
  $('seq-time').textContent = s ? `${fmtTime(s.position_s)} / ${fmtTime(s.duration_s)}` : '0:00 / 0:00';
  $('seq-bar').style.width = s ? `${(s.position_s / Math.max(1, s.duration_s)) * 100}%` : '0';
  $('seq-play').textContent = s && s.playing ? '❚❚ Pause' : '▶ Play';
  for (const id of ['seq-play', 'seq-stop', 'seq-unload']) $(id).disabled = !s;
  seqStrip.el.hidden = !s;
  seqClickStrip.el.hidden = !s;
  if (s) {
    seqStrip.update({ gain: s.music_gain, muted: s.music_muted, recOn: rec.include_sequence, levelDb: s.music_level_dbfs, info: `${fmtTime(s.position_s)}\n${s.playing ? 'playing' : 'stopped'}` });
    seqClickStrip.update({ gain: s.click_gain, muted: s.click_muted, recOn: rec.include_sequence_click, levelDb: s.click_level_dbfs, info: 'monitor\nclick' });
  }
}

// ---------- Recording ----------
let recActive = false;
let recFile = null;
$('rec-btn').onclick = async () => {
  try {
    await api('POST', recActive ? '/api/record/stop' : '/api/record/start');
    if (recActive) setTimeout(loadRecordings, 300);
  } catch (e) { alert(e.message); }
};
const sendRecSettings = () => quiet(api('PUT', '/api/record/settings', {
  format: $('rec-format').value, stereo: $('rec-channels').value === 'stereo',
}));
$('rec-format').onchange = sendRecSettings;
$('rec-channels').onchange = sendRecSettings;
// Recordings ticked for a bulk delete (kept across list refreshes).
const recSelected = new Set();
function renderRecSelection() {
  const boxes = [...document.querySelectorAll('#recordings input[type=checkbox]')];
  $('rec-del-sel').disabled = !recSelected.size;
  $('rec-del-sel').textContent = recSelected.size ? `Delete ${recSelected.size} selected` : 'Delete selected';
  $('rec-all').checked = boxes.length > 0 && boxes.every((b) => b.checked);
}
$('rec-all').onchange = () => {
  for (const b of document.querySelectorAll('#recordings input[type=checkbox]')) {
    if (b.disabled) continue;
    b.checked = $('rec-all').checked;
    if (b.checked) recSelected.add(b.value); else recSelected.delete(b.value);
  }
  renderRecSelection();
};
$('rec-del-sel').onclick = async () => {
  const files = [...recSelected];
  if (!files.length || !confirm(`Delete ${files.length} recording(s)? This cannot be undone.`)) return;
  const failed = [];
  for (const f of files) {
    try { await api('DELETE', `/api/recordings/${encodeURIComponent(f)}`); recSelected.delete(f); }
    catch (e) { failed.push(`${f}: ${e.message}`); }
  }
  await loadRecordings().catch(() => {});
  if (failed.length) alert(`Not deleted:\n${failed.join('\n')}`);
};
async function loadRecordings() {
  const r = await api('GET', '/api/recordings');
  $('rec-btn').disabled = !r.ffmpeg;
  $('rec-hint').textContent = r.ffmpeg ? 'applies to the next recording' : 'ffmpeg missing on the server';
  if (document.activeElement?.tagName !== 'SELECT') {
    $('rec-format').value = r.settings.format;
    $('rec-channels').value = r.settings.stereo ? 'stereo' : 'mono';
  }
  const box = $('recordings');
  const names = new Set(r.files.map((f) => f.file));
  for (const f of [...recSelected]) if (!names.has(f) || f === recFile) recSelected.delete(f);
  if (!r.files.length) { box.innerHTML = '<span class="hint">No recording yet.</span>'; renderRecSelection(); return; }
  box.replaceChildren(...r.files.map((f) => {
    const row = document.createElement('div');
    row.className = 'item';
    const pick = Object.assign(document.createElement('input'), { type: 'checkbox', className: 'admin-only', value: f.file, title: 'Select for deletion' });
    pick.checked = recSelected.has(f.file);
    pick.disabled = f.file === recFile;
    pick.onchange = () => { if (pick.checked) recSelected.add(f.file); else recSelected.delete(f.file); renderRecSelection(); };
    const a = Object.assign(document.createElement('a'), { className: 'grow', href: `/recordings/${encodeURIComponent(f.file)}`, textContent: f.file });
    const size = Object.assign(document.createElement('span'), { className: 'hint', textContent: `${(f.size / 1048576).toFixed(1)} MB` });
    const del = Object.assign(document.createElement('button'), { className: 'danger admin-only', textContent: '✕', title: 'Delete' });
    del.disabled = f.file === recFile;
    del.onclick = () => confirm(`Delete ${f.file}?`) && api('DELETE', `/api/recordings/${encodeURIComponent(f.file)}`).then(loadRecordings, (e) => alert(e.message));
    // Plays the take to the whole band through the SEQ strip (level, mute, transport).
    const play = Object.assign(document.createElement('button'), { textContent: '▶', title: 'Play into the band mix (SEQ strip)' });
    play.disabled = f.file === recFile || !r.ffmpeg;
    play.onclick = async () => {
      play.disabled = true;
      try {
        await api('POST', `/api/recordings/${encodeURIComponent(f.file)}/load`);
        await api('POST', '/api/sequence/transport', { play: true, seek_s: 0 });
      } catch (e) { alert(e.message); }
      play.disabled = false;
    };
    row.append(pick, a, size, play, del);
    return row;
  }));
  renderRecSelection();
}
function renderRecord(r) {
  const was = recActive;
  recActive = r.active; recFile = r.file;
  $('rec-btn').classList.toggle('on', r.active);
  $('rec-text').textContent = r.active ? `REC ${fmtTime(r.elapsed_s)}` : 'REC';
  $('rec-btn').title = r.active ? `Recording ${r.file} (${r.stereo ? 'stereo' : 'mono'}) — click to stop` : 'Record the mix';
  if (r.dropped_samples) $('rec-hint').textContent = `⚠ ${r.dropped_samples} samples dropped (disk too slow)`;
  if (was !== r.active) quiet(loadRecordings());
}

// ---------- Join modal ----------
const OS_LABEL = { windows: 'Windows', macos: 'macOS', linux: 'Linux', other: 'Other' };
function visitorOs() {
  const p = (navigator.userAgentData?.platform || navigator.platform || navigator.userAgent).toLowerCase();
  return p.includes('win') ? 'windows' : p.includes('mac') ? 'macos' : p.includes('linux') ? 'linux' : '';
}
let meUser = '';
// Splits "host:port" / "[v6]:port" / "host" into its host and port.
function splitAddr(addr) {
  const m = /^(\[[^\]]+\]|[^:]+)(?::(\d+))?$/.exec(addr.trim());
  return m ? { host: m[1], port: m[2] ? Number(m[2]) : 0 } : { host: addr.trim(), port: 0 };
}
// Client URL handler (registered by the client when it starts, see its launcher module):
// opens it with the server and the user name filled in, never with a password.
const clientUrl = (addr) => `epicjam://connect?server=${encodeURIComponent(addr)}${meUser ? `&user=${encodeURIComponent(meUser)}` : ''}`;
async function loadJoin() {
  const info = await api('GET', '/api/downloads');
  // The browser reached us by this host name, so musicians usually can too.
  const pageHost = location.hostname.includes(':') ? `[${location.hostname}]` : location.hostname;
  const configured = info.public_audio_addr ? splitAddr(info.public_audio_addr) : null;
  const host = configured?.host || pageHost;
  const autoPort = configured?.port || info.audio_port;
  const addr = `${host}:${info.join_port || autoPort}`;
  $('join-addr').textContent = addr;
  $('join-copy').onclick = () => navigator.clipboard?.writeText(addr).then(() => {
    $('join-copy').textContent = 'Copied'; setTimeout(() => { $('join-copy').textContent = 'Copy'; }, 1200);
  });
  $('join-launch').onclick = () => { location.href = clientUrl(addr); };
  $('join-hint').textContent = info.public_audio_addr || info.join_port ? '' : 'address derived from this page · NMP_PUBLIC_AUDIO_ADDR overrides it';
  $('join-port').value = String(info.join_port || autoPort);
  $('join-port-hint').textContent = info.join_port
    ? `set by an admin · the server listens on ${info.audio_port}`
    : 'automatic: the port the server listens on';
  const box = $('downloads');
  if (!info.clients.length) {
    box.innerHTML = '<span class="hint">No client binaries on this server yet (see README, “Client downloads”).</span>';
    return;
  }
  const mine = visitorOs();
  box.replaceChildren(...info.clients.map((c) => {
    const a = document.createElement('a');
    a.className = 'dl' + (c.os === mine ? ' mine' : '');
    a.href = `/download/${encodeURIComponent(c.file)}`;
    const b = document.createElement('b');
    b.textContent = `${OS_LABEL[c.os] || c.os} · ${c.arch}`;
    const s = document.createElement('span');
    s.textContent = `${c.file} · ${(c.size / 1048576).toFixed(1)} MB · id ${c.fingerprint}`;
    a.title = `The client shows the same id (top right of its window, or "nmp-client version") when it is this exact build.`;
    a.append(b, s);
    return a;
  }));
}
$('join-open').onclick = () => { $('join-modal').classList.add('open'); quiet(loadJoin()); };
async function saveJoinPort(port) {
  try {
    await api('PUT', '/api/join', { port });
    await loadJoin();
  } catch (e) { alert(e.message); }
}
$('join-port-save').onclick = () => {
  const port = Number($('join-port').value);
  if (!Number.isInteger(port) || port < 1 || port > 65535) { alert('Port: a number from 1 to 65535.'); return; }
  saveJoinPort(port);
};
$('join-port-auto').onclick = () => saveJoinPort(null);
$('join-port').addEventListener('keydown', (e) => { if (e.key === 'Enter') $('join-port-save').click(); });
$('join-close').onclick = () => $('join-modal').classList.remove('open');
$('join-modal').onclick = (e) => { if (e.target === e.currentTarget) e.currentTarget.classList.remove('open'); };
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') $('join-modal').classList.remove('open'); });

// ---------- Session ----------
$('logout').onclick = () => api('POST', '/api/logout').finally(() => { location.href = '/login'; });
$('pw-btn').onclick = async () => {
  const current = prompt('Current password:');
  if (!current) return;
  const next = prompt('New password (10+ characters):');
  if (!next) return;
  try { await api('PUT', '/api/me/password', { current, new: next }); alert('Password changed. Your other browsers are logged out, and your audio client must use the new password from now on.'); }
  catch (e) { alert(e.message); }
};

// ---------- Rendering ----------
const cls = (v, warn, bad) => (v >= bad ? 'bad' : v >= warn ? 'warn' : 'ok');
const fmtUptime = (s) => { const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60; return h ? `${h}h ${m}m` : m ? `${m}m ${Math.floor(s % 60)}s` : `${Math.floor(s)}s`; };

function renderLinks(clients) {
  const tbody = $('links');
  if (!clients.length) {
    tbody.innerHTML = '<tr><td colspan="11" class="empty">No musician connected.</td></tr>';
    return;
  }
  tbody.replaceChildren(...clients.map((c) => {
    const tr = document.createElement('tr');
    const degraded = c.up_codec !== 'PCM' || c.down_codec !== 'PCM';
    const cells = [
      [c.name, ''], [c.addr, ''],
      [c.rtt_ms == null ? '—' : `${c.rtt_ms.toFixed(1)} ms`, cls(c.rtt_ms ?? 0, 40, 80)],
      [`${c.jitter_ms.toFixed(2)} ms`, cls(c.jitter_ms, 1, 3)],
      [`${c.jb_depth}/${c.jb_target}`, ''],
      [`${c.up_codec} / ${c.down_codec}`, degraded ? 'warn' : ''],
      [c.stereo ? 'Stereo' : 'Mono', ''],
      [c.lost, cls(c.lost, 1, 50)], [c.late, cls(c.late, 1, 50)], [c.underruns, cls(c.underruns, 1, 50)],
      [c.recovered, c.recovered ? 'warn' : ''],
    ];
    for (const [text, k] of cells) {
      const td = document.createElement('td');
      td.textContent = text; td.className = 'num ' + k;
      tr.appendChild(td);
    }
    tr.cells[0].style.color = hue(c.id);
    if (c.up_reason) tr.cells[5].title = `uplink degraded: ${c.up_reason}`;
    return tr;
  }));
}

// ---------- Latency diagnosis (sent by the clients) ----------
const fmtMs = (us) => (us == null ? '—' : `${(us / 1000).toFixed(1)} ms`);
const fmtAge = (s) => (s < 60 ? `${Math.floor(s)} s ago` : `${Math.floor(s / 60)} min ago`);
// Rebuilt only when a report changes (ages are patched in place), so text stays selectable.
let diagKey = '';

// One diagnosis: `who` = { name, id } (colour of the strip), `when` = element shown at the right.
function diagView(who, a, when) {
  const box = document.createElement('div');
  box.className = 'diag';
  const head = document.createElement('div');
  head.className = 'diag-head';
  const name = document.createElement('b');
  name.textContent = who.name; name.style.color = hue(who.id);
  const total = document.createElement('span');
  total.className = 'total num'; total.textContent = fmtMs(a.total_us);
  total.title = 'Estimated mouth-to-ear latency through the server';
  const info = document.createElement('span');
  info.className = 'hint';
  info.textContent = `${a.up_codec} ↑ / ${a.down_codec} ↓ · loss ${a.up_loss_pct.toFixed(1)} % ↑ ${a.down_loss_pct.toFixed(1)} % ↓`;
  head.append(name, total, info, when);

  const max = Math.max(1, ...a.stages.map((s) => s.us ?? 0));
  const table = document.createElement('table');
  for (const s of a.stages) {
    const tr = table.insertRow();
    tr.className = s.warn ? 'warn' : '';
    const dir = tr.insertCell(); dir.textContent = s.path === 'up' ? '↑' : '↓';
    dir.title = s.path === 'up' ? 'musician → server' : 'server → musician';
    tr.insertCell().textContent = s.name;
    const bar = document.createElement('div');
    bar.className = 'hbar'; bar.style.width = `${((s.us ?? 0) / max) * 100}%`;
    const meter = tr.insertCell(); meter.className = 'meter'; meter.appendChild(bar);
    const v = tr.insertCell(); v.className = 'num'; v.textContent = fmtMs(s.us);
  }
  const list = document.createElement('ul');
  for (const f of a.findings) {
    const li = document.createElement('li'); li.textContent = f; list.appendChild(li);
  }
  box.append(head, table, list);
  return box;
}

function diagBlock(c) {
  const age = document.createElement('span');
  age.className = 'hint'; age.dataset.age = c.id; age.textContent = fmtAge(c.diag.age_s);
  return diagView(c, c.diag.analysis, age);
}

// ---------- Saved diagnoses (kept by the server, removable by admins) ----------
// Fetched at load and after each new live report: the server saves it within ~1 s.
const DIAG_SAVE_DELAY_MS = 1500;
const fmtDate = (unix) => new Date(unix * 1000).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' });
const diagOpen = new Set();
let diagHistory = [];

function historyRow(e) {
  const a = e.analysis || {};
  const item = document.createElement('div');
  item.className = 'item diag-item';
  const pick = document.createElement('input');
  pick.type = 'checkbox'; pick.className = 'admin-only'; pick.dataset.id = e.id;
  pick.addEventListener('change', updateDiagBulk);
  const when = document.createElement('span');
  when.className = 'hint num'; when.textContent = fmtDate(e.at);
  const who = document.createElement('b');
  who.className = 'grow'; who.textContent = e.user;
  const total = document.createElement('span');
  total.className = 'num'; total.textContent = fmtMs(a.total_us);
  const warns = (a.stages || []).filter((st) => st.warn).length;
  const verdict = document.createElement('span');
  verdict.className = warns ? 'warn' : 'ok';
  verdict.textContent = warns ? `${warns} to check` : 'ok';
  const del = document.createElement('button');
  del.className = 'danger admin-only'; del.textContent = '✕'; del.title = 'Remove this diagnosis';
  del.addEventListener('click', (ev) => { ev.stopPropagation(); quiet(removeDiagnoses({ ids: [e.id] })); });
  item.append(pick, when, who, total, verdict, del);
  item.title = 'Click to show or hide the details';
  const wrap = document.createElement('div');
  wrap.append(item);
  const toggle = () => {
    if (diagOpen.has(e.id)) diagOpen.delete(e.id); else diagOpen.add(e.id);
    renderHistory();
  };
  item.addEventListener('click', (ev) => { if (ev.target !== pick) toggle(); });
  if (diagOpen.has(e.id) && a.stages) {
    const meta = document.createElement('span');
    meta.className = 'hint'; meta.textContent = `session #${e.client_id} · server ${e.server_version}`;
    wrap.append(diagView({ name: e.user, id: e.client_id }, a, meta));
  }
  return wrap;
}

function updateDiagBulk() {
  const picks = [...document.querySelectorAll('#diag-history input[data-id]')];
  const n = picks.filter((p) => p.checked).length;
  $('diag-del-sel').disabled = !n;
  $('diag-all').checked = n > 0 && n === picks.length;
}

function renderHistory() {
  const box = $('diag-history');
  $('diag-count').textContent = diagHistory.length ? `${diagHistory.length} saved` : '';
  $('diag-del-all').disabled = !diagHistory.length;
  if (!diagHistory.length) {
    box.innerHTML = '<span class="hint">No saved diagnosis.</span>';
  } else {
    box.replaceChildren(...diagHistory.map(historyRow));
  }
  updateDiagBulk();
}

async function loadHistory() {
  diagHistory = await api('GET', '/api/diagnoses');
  const ids = new Set(diagHistory.map((e) => e.id));
  for (const id of diagOpen) if (!ids.has(id)) diagOpen.delete(id);
  renderHistory();
}

async function removeDiagnoses(body) {
  try { await api('DELETE', '/api/diagnoses', body); } catch (e) { alert(e.message); }
  await loadHistory();
}

$('diag-all').addEventListener('change', () => {
  for (const p of document.querySelectorAll('#diag-history input[data-id]')) p.checked = $('diag-all').checked;
  updateDiagBulk();
});
$('diag-del-sel').addEventListener('click', () => {
  const ids = [...document.querySelectorAll('#diag-history input[data-id]:checked')].map((p) => Number(p.dataset.id));
  if (ids.length && confirm(`Remove ${ids.length} saved diagnosis(es)?`)) quiet(removeDiagnoses({ ids }));
});
$('diag-del-all').addEventListener('click', () => {
  if (confirm('Remove every saved diagnosis?')) quiet(removeDiagnoses({ all: true }));
});

function renderDiag(clients) {
  const done = clients.filter((c) => c.diag);
  const key = JSON.stringify(done.map((c) => [c.id, c.name, c.diag.report]));
  const box = $('diag');
  if (key === diagKey) {
    for (const c of done) {
      const el = box.querySelector(`[data-age="${c.id}"]`);
      if (el) el.textContent = fmtAge(c.diag.age_s);
    }
    return;
  }
  if (diagKey) setTimeout(() => quiet(loadHistory()), DIAG_SAVE_DELAY_MS);
  diagKey = key;
  if (!done.length) {
    box.innerHTML = '<div class="empty">No diagnosis yet.</div>';
    return;
  }
  box.replaceChildren(...done.map(diagBlock));
}

function render(state) {
  $('engine-dot').className = 'dot ok';
  $('engine-text').textContent = 'engine running';
  $('fmt').textContent = `${state.sample_rate / 1000} kHz · ${state.frame_size} samples · ${state.frame_ms.toFixed(2)} ms/frame`;

  const n = state.clients.length;
  $('t-clients').textContent = n;
  $('t-clients-sub').textContent = n ? state.clients.map((c) => c.name).join(', ') : 'waiting for players';
  const budget = state.frame_ms * 1000;
  $('t-mix').firstChild.nodeValue = state.mix_time_us.toFixed(0);
  $('t-mix-bar').style.width = `${Math.min(100, (state.mix_time_us / budget) * 100)}%`;
  $('t-late').textContent = state.late_ticks;
  $('t-late').className = 'big num ' + (state.late_ticks ? 'warn' : 'ok');
  $('t-up').textContent = fmtUptime(state.uptime_s);
  $('t-up-sub').textContent = `${state.uptime_s.toFixed(0)} s`;

  if (performance.now() - metroEditedAt > HOLD_MS) metro = { ...state.metronome };
  if (performance.now() - metroSyncEditedAt > HOLD_MS) metroSync = state.metronome_sync;
  renderSoundcheck(state.soundcheck_s);
  $('version').textContent = `v${state.version}`;
  if (performance.now() - drumsEditedAt > HOLD_MS) drums = { ...state.drums };
  renderDrums(state.drums);
  renderMetro(state.metronome_beat);
  const rec = state.record;
  clickStrip.update({ gain: state.metronome.volume, muted: !state.metronome.enabled, recOn: rec.include_click, levelDb: state.click_level_dbfs, info: `${Math.round(state.metronome.bpm)} BPM\n${state.metronome.beats_per_bar} beats/bar\n${state.metronome.enabled ? 'on' : 'off'}` });
  const dr = state.drums;
  drumStrip.update({ gain: dr.gain, muted: dr.muted, recOn: rec.include_drums, levelDb: dr.level_dbfs, info: `${drumStyle()?.name ?? dr.style}\n${dr.kit} kit · ${dr.meter}\n${dr.playing ? 'playing' : 'stopped'}` });
  masterStrip.update({ gain: state.master_gain, levelDb: state.master_level_dbfs, info: 'N−1 mixes\nsoft clip' });
  renderSequence(state.sequence, rec);
  renderRecord(rec);

  const alive = new Set(state.clients.flatMap((c) => (c.split ? [c.id, `${c.id}:2`] : [c.id])));
  for (const [id, s] of strips) if (!alive.has(id)) { s.el.remove(); strips.delete(id); }
  for (const c of state.clients) {
    const rtt = c.rtt_ms == null ? '—' : c.rtt_ms.toFixed(1);
    const input = c.split ? ' · track 1' : c.stereo_input ? ' · stereo in' : '';
    const click = c.local_click ? '\nlocal click' : '';
    clientStrip(c).update({
      gain: c.gain, muted: c.muted, selfOn: c.self_monitor, pan: c.pan,
      jb: c.jb_target, inputDb: c.level_dbfs, clipping: c.clipping[0], trim: c.input_gain_db[0], instrument: c.instruments[0],
      info: `RTT ${rtt} ms\njit ${c.jitter_ms.toFixed(1)} ms\nloss ${c.lost}${input}${click}${soundcheckLine(c.soundcheck_change_db[0], c.soundcheck_warnings[0])}`,
    });
    if (c.split) {
      trackStrip(c).update({
        gain: c.gain_2, muted: c.muted_2, pan: c.pan_2, inputDb: c.level_dbfs_2, clipping: c.clipping[1],
        trim: c.input_gain_db[1], instrument: c.instruments[1],
        info: `track 2\nsame link as #${c.id}${soundcheckLine(c.soundcheck_change_db[1], c.soundcheck_warnings[1])}`,
      });
    }
  }
  $('console-empty').style.display = n ? 'none' : '';
  renderLinks(state.clients);
  renderDiag(state.clients);
  // The video wall (chat.js) uses the state too: audio-only musicians, auto-pause.
  document.dispatchEvent(new CustomEvent('epicjam:state', { detail: state }));
}

// Server push instead of polling: one long-lived connection, no request per update.
let stateWs = null;
function connectState() {
  if (stateWs) return;
  const ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/ws`);
  stateWs = ws;
  ws.onmessage = (e) => { try { render(JSON.parse(e.data)); } catch (err) { console.warn(err); } };
  ws.onclose = (e) => {
    if (stateWs !== ws) return; // closed on purpose (page hidden)
    stateWs = null;
    $('engine-dot').className = 'dot bad';
    $('engine-text').textContent = 'server unreachable';
    if (e.code === 4401) { location.href = '/login'; return; }
    // A refused upgrade (expired session) is only visible as a close: /api/me redirects on 401.
    quiet(api('GET', '/api/me'));
    setTimeout(connectState, RECONNECT_MS);
  };
}
// A page frozen in the back/forward cache must not keep a state push running.
window.addEventListener('pagehide', () => {
  const ws = stateWs;
  stateWs = null;
  if (ws) ws.close(1000, 'page hidden');
});
window.addEventListener('pageshow', (e) => { if (e.persisted) connectState(); });

api('GET', '/api/me').then((me) => {
  $('who').textContent = me.username;
  meUser = me.username;
  $('admin-link').hidden = !me.admin;
  // Kick, upload and delete are admin-only on the server; hide them for the others.
  document.body.classList.toggle('is-admin', me.admin);
}, () => {});
renderMetro();
renderDrums();
quiet(loadDrumStyles());
quiet(loadLibrary());
quiet(loadRecordings());
quiet(loadHistory());
connectState();
