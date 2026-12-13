/* Under Pressure (.upa) live WebAssembly player. Apache-2.0. No dependencies. */
'use strict';
const $ = (id) => document.getElementById(id);
const TRACKS = {
  wtc: { url: 'samples/wtc_studio_11ch_24_96.upa', title: 'Studio Piano Master — Open Well-Tempered Clavier',
    meta: 'Kimiko Ishizaka · Teldex Studio Berlin · Public Domain · 11 mics',
    // Level 2 fallback layout (azimuth°, + = left) used when Level 3 metadata is not read
    layout: [30, -30, 45, -45, 110, -110, 0, 150, -150, 60, -60] },
  orbit: { url: 'samples/spatial_orbit_demo.upa', title: '360° Spatial Orbit Demo',
    meta: 'Original synth piece · 7.1 bed + 4 orbiting objects · 24-bit / 48 kHz',
    layout: [30, -30, 0, 0, 90, -90, 135, -135, 60, -20, 160, -100], lfe: [3] },
  // v1.2.1 CC0 excerpts (--level default); full sources and licences: bench/tracks_cc0_10.csv
  gold: { url: 'samples/cc0_open_goldberg_var4_24_96.upa', title: 'Open Goldberg Variations — Var. 4 (excerpt)',
    meta: 'Kimiko Ishizaka · CC0 (archive.org/details/OpenGoldbergVariations) · 9 s · 24-bit / 96 kHz', layout: [30, -30] },
  taiko: { url: 'samples/cc0_tampa_taiko_16_44k1.upa', title: 'Aripeka Kanetoko — live (excerpt)',
    meta: 'Tampa Taiko · CC0 (archive.org/details/TampaTaikoInYborCityTampaFloridaApril42012) · 14 s · native 16-bit / 44.1 kHz', layout: [30, -30] },
  s51: { url: 'samples/cc0_loschoperationen_5_1_24_44k1.upa', title: 'décolorerai — 5.1 surround (excerpt)',
    meta: 'Löschoperationen · CC0 (archive.org/details/balsamowachmy_5.1) · 4.5 s · 5.1 · 24-bit / 44.1 kHz · front-pair root', layout: [30, -30, 0, 0, 110, -110], lfe: [3] },
};
const S = { X: null, track: null, info: null, mode: 1, rig: 'cabin', loop: true, cache: {}, spatial: null,
  ctx: null, src: null, graph: null, playing: false, t0: 0, offset: 0, buf: null, busy: false, file: null, fileName: '' };

/* ---------- WebAssembly ---------- */
// Tiny WebAssembly SIMD (simd128) probe: a 1-function module using v128 ops validates only where SIMD is supported.
const WASM_SIMD = (() => { try { return typeof WebAssembly === 'object' && WebAssembly.validate(new Uint8Array([0,97,115,109,1,0,0,0,1,5,1,96,0,1,123,3,2,1,0,10,10,1,8,0,65,0,253,15,253,98,11])); } catch (e) { return false; } })();
async function instantiateUrl(url) {
  try { return (await WebAssembly.instantiateStreaming(fetch(url), {})).instance; }
  catch (e) { const r = await fetch(url); if (!r.ok) throw new Error(url + ': HTTP ' + r.status); return (await WebAssembly.instantiate(await r.arrayBuffer(), {})).instance; }
}
async function loadWasm() {
  const t0 = performance.now(); let inst = null, kind = 'baseline';
  // SIMD-capable browsers get the simd128 build; everything else (or any SIMD load failure) falls back to the baseline build.
  if (WASM_SIMD) { try { inst = await instantiateUrl('underpressure-simd.wasm'); kind = 'SIMD'; } catch (e) { console.warn('SIMD wasm unavailable, using baseline:', e); } }
  if (!inst) inst = await instantiateUrl('underpressure.wasm');
  S.X = inst.exports;
  $('wasmBadge').textContent = 'WASM ' + kind + ' ready · ' + (performance.now() - t0).toFixed(0) + ' ms'; S.wasmKind = kind; $('wasmBadge').classList.add('ok');
}
const text = (n) => new TextDecoder().decode(new Uint8Array(S.X.memory.buffer, S.X.upa_text_ptr(), n));
function wasmOpen(bytes) {
  const X = S.X; const p = X.upa_alloc(bytes.length); new Uint8Array(X.memory.buffer, p, bytes.length).set(bytes);
  if (X.upa_open(p, bytes.length) !== 0) throw new Error('Not a valid .upa (UPA1 v1) file');
  return JSON.parse(text(X.upa_info()));
}
const tick = () => new Promise((r) => setTimeout(r, 0));

/* ---------- v1.2.1 tree-level stepped start ----------
   Starting (or switching into) Level 2 / Level 3 playback before that level is decoded: decode ONLY the Level 1 stereo
   root of the starting segment, play it at once (native sample rate, gapless per-segment AudioBufferSourceNodes), keep
   scheduling root segments while the full level decodes, then promote with a 20 ms equal-power crossfade. */
const XFADE = 0.02;
const PV = { nodes: [], gain: null, next: 0, seg: 0, seg0: 0, inner: 0, t0: 0, off: 0, bytes: 0, firstMs: 0 };
function eqCurve(up) { const n = 64, c = new Float32Array(n); for (let i = 0; i < n; i++) { const x = i / (n - 1) * Math.PI / 2; c[i] = up ? Math.sin(x) : Math.cos(x); } return c; }
function previewSeg() {
  const X = S.X, info = S.info, sr = info.sample_rate; if (!PV.gain || PV.seg >= X.upa_nseg()) return false;
  const b0 = X.upa_bytes_read(); const n = X.upa_decode_seg(1, PV.seg); if (n < 0) throw new Error(text(-n)); PV.bytes += X.upa_bytes_read() - b0;
  const out = new Float32Array(X.memory.buffer, X.upa_out_ptr(), n * 2);
  const skip = PV.seg === PV.seg0 ? PV.inner : 0, len = n - skip; PV.seg++; if (len <= 0) return true;
  const b = new AudioBuffer({ length: len, numberOfChannels: 2, sampleRate: sr });
  for (let c = 0; c < 2; c++) b.copyToChannel(out.subarray(c * n + skip, (c + 1) * n), c);
  const src = S.ctx.createBufferSource(); src.buffer = b; src.connect(PV.gain); src.start(PV.next); PV.next += len / sr; PV.nodes.push(src); return true;
}
function previewStart(t) {
  const info = S.info, sr = info.sample_rate, segS = info.frame_size * info.frames_per_seg, smp = Math.floor(t * sr); const t0 = performance.now();
  PV.seg0 = PV.seg = Math.floor(smp / segS); PV.inner = smp % segS; PV.bytes = 0; PV.nodes = [];
  PV.gain = S.ctx.createGain(); PV.gain.connect(S.master); PV.t0 = PV.next = S.ctx.currentTime + 0.005; PV.off = t;
  previewSeg(); PV.firstMs = performance.now() - t0;
}
function previewFeed() { while (PV.gain && PV.next - S.ctx.currentTime < 1.5 && previewSeg()) {} }
function previewTime() { return PV.off + Math.max(0, S.ctx.currentTime - PV.t0); }
function previewStop(fade) {
  if (!PV.gain) return; const g = PV.gain, now = S.ctx.currentTime, ns = PV.nodes; PV.gain = null; PV.nodes = [];
  if (fade > 0) { g.gain.cancelScheduledValues(now); g.gain.setValueCurveAtTime(eqCurve(false), now, fade); }
  for (const n of ns) { try { n.stop(now + fade + 0.005); } catch (e) {} }
  setTimeout(() => g.disconnect(), (fade + 0.2) * 1000);
}
async function decodeLevel(mode) {
  if (S.cache[mode]) return S.cache[mode];
  const X = S.X, info = S.info; const nseg = X.upa_nseg(); const audioMode = mode === 1 ? 1 : 2;
  let buf = null, pos = 0, ms = 0;
  const nch = audioMode === 1 ? 2 : info.channels;
  // reuse Level 2 audio for Level 3 (Level 3 only adds the spatial leaves)
  if (mode === 3 && S.cache[2]) { buf = S.cache[2].buf; ms = S.cache[2].ms; }
  let bytes = 0;
  if (!buf) {
    buf = new AudioBuffer({ length: info.total_samples, numberOfChannels: nch, sampleRate: info.sample_rate });
    X.upa_begin(); PV.bytes = 0;
    for (let s = 0; s < nseg; s++) {
      const t = performance.now(); const n = X.upa_decode_seg(audioMode, s); ms += performance.now() - t;
      if (n < 0) throw new Error(text(-n));
      const out = new Float32Array(X.memory.buffer, X.upa_out_ptr(), n * nch);
      for (let c = 0; c < nch; c++) buf.copyToChannel(out.subarray(c * n, (c + 1) * n), c, pos);
      pos += n; setProg((s + 1) / nseg); status('Decoding Level ' + mode + ' in WebAssembly… ' + Math.round(100 * (s + 1) / nseg) + '%');
      if (PV.gain) { previewFeed(); await tick(); } else if (s % 2 === 1) await tick();
    }
    bytes = X.upa_bytes_read() - PV.bytes; // root-preview reads are not part of this level's byte count
    if (audioMode === 2 && !S.cache[2]) S.cache[2] = { buf, ms, bytes, spatial: null };
  } else bytes = S.cache[2].bytes;
  let spatial = null;
  if (mode === 3) {
    if (info.has_spatial) {
      X.upa_begin(); const t = performance.now(); const n = X.upa_spatial(); const tsp = performance.now() - t;
      if (n > 0) { spatial = prepSpatial(JSON.parse(text(n))); ms += tsp; bytes += X.upa_bytes_read() - info.header_index_bytes; }
    }
  }
  const r = { buf, ms, bytes, spatial };
  S.cache[mode] = r; return r;
}

/* ---------- spatial ---------- */
function prepSpatial(j) {
  const sp = { rate: j.metadata_frame_rate_hz || 0, bed: [], objs: [] };
  for (const b of j.bed || []) sp.bed.push({ ch: b.channel, name: b.name || ('ch' + b.channel), az: +b.azimuth || 0, el: +b.elevation || 0, lfe: !!b.lfe });
  for (const o of j.objects || []) sp.objs.push({ ch: o.channel, name: o.name || ('obj ' + o.id), az: o.azimuth_deg || [0], el: o.elevation_deg || [0], dist: o.distance_m || [1], gain: o.gain_linear || [1], trail: [] });
  return sp;
}
function lerpSeries(a, f) { if (!a.length) return 0; const i = Math.max(0, Math.min(a.length - 1, f)); const i0 = Math.floor(i), i1 = Math.min(a.length - 1, i0 + 1), k = i - i0; return a[i0] + (a[i1] - a[i0]) * k; }
function lerpAz(a, f) { if (!a.length) return 0; const i = Math.max(0, Math.min(a.length - 1, f)); const i0 = Math.floor(i), i1 = Math.min(a.length - 1, i0 + 1), k = i - i0; let d = a[i1] - a[i0]; if (d > 180) d -= 360; if (d < -180) d += 360; return a[i0] + d * k; }

/* ---------- audio graph ---------- */
function ensureCtx() { // must run synchronously inside a tap handler (Android Chrome / Tesla Chromium autoplay policy)
  if (!S.ctx) { const AC = window.AudioContext || window.webkitAudioContext; S.ctx = new AC({ latencyHint: 'playback' });
    S.master = S.ctx.createGain(); S.master.gain.value = vol(); S.master.connect(S.ctx.destination); }
  if (S.ctx.state !== 'running') S.ctx.resume();
}
const vol = () => { const v = $('vol').value / 100; return v * v; };
function impulse(ctx, secs, decay) { const n = Math.floor(ctx.sampleRate * secs), b = ctx.createBuffer(2, n, ctx.sampleRate);
  for (let c = 0; c < 2; c++) { const d = b.getChannelData(c); for (let i = 0; i < n; i++) d[i] = (Math.random() * 2 - 1) * Math.pow(1 - i / n, decay) * (i < 40 ? i / 40 : 1); } return b; }
function posFor(az, el, r) { const a = az * Math.PI / 180, e = el * Math.PI / 180; return [-Math.sin(a) * Math.cos(e) * r, Math.sin(e) * r, -Math.cos(a) * Math.cos(e) * r]; }
function setPos(p, az, el, when) { const [x, y, z] = posFor(az, el, 1);
  if (p.positionX) { p.positionX.setTargetAtTime(x, when, 0.03); p.positionY.setTargetAtTime(y, when, 0.03); p.positionZ.setTargetAtTime(z, when, 0.03); } else p.setPosition(x, y, z); }
function buildGraph(level) {
  const ctx = S.ctx, rig = S.rig; const g = { out: ctx.createGain(), nodes: [], objs: [] };
  // rig voicing
  let tail = g.out;
  if (rig === 'cabin') { const lo = ctx.createBiquadFilter(); lo.type = 'lowshelf'; lo.frequency.value = 90; lo.gain.value = 3;
    const hi = ctx.createBiquadFilter(); hi.type = 'highshelf'; hi.frequency.value = 9000; hi.gain.value = 1.5;
    const conv = ctx.createConvolver(); conv.buffer = impulse(ctx, 0.35, 3); const wet = ctx.createGain(); wet.gain.value = 0.12;
    g.out.connect(lo); lo.connect(hi); hi.connect(S.master); hi.connect(conv); conv.connect(wet); wet.connect(S.master); }
  else g.out.connect(S.master);
  const nch = S.cur.buf.numberOfChannels;
  if (nch === 2 && level === 1) { g.input = g.out; return g; }
  const split = ctx.createChannelSplitter(nch); g.input = split;
  const sp = level === 3 ? S.cur.spatial : null; const t = S.track && TRACKS[S.track];
  const lfeSet = new Set(sp ? sp.bed.filter((b) => b.lfe).map((b) => b.ch) : (t && t.lfe) || []);
  const azOf = (c) => { if (sp) { const b = sp.bed.find((x) => x.ch === c); if (b) return [b.az, b.el]; const o = sp.objs.find((x) => x.ch === c); if (o) return [o.az[0], o.el[0]]; }
    if (t && t.layout && c < t.layout.length) return [t.layout[c], 0]; return [c % 2 ? -30 : 30, 0]; };
  const active = Math.max(1, nch - lfeSet.size); const norm = 1.6 / Math.sqrt(active);
  for (let c = 0; c < nch; c++) {
    const gain = ctx.createGain(); split.connect(gain, c);
    if (lfeSet.has(c)) { const lp = ctx.createBiquadFilter(); lp.type = 'lowpass'; lp.frequency.value = 120; gain.gain.value = 0.7 * norm; gain.connect(lp); lp.connect(g.out); continue; }
    const [az, el] = azOf(c); gain.gain.value = norm;
    let p;
    if (rig === 'stereo') { p = ctx.createStereoPanner(); p.pan.value = Math.max(-1, Math.min(1, -Math.sin(az * Math.PI / 180) * 0.9)); }
    else { p = ctx.createPanner(); p.panningModel = rig === 'binaural' ? 'HRTF' : 'equalpower'; p.distanceModel = 'linear'; p.rolloffFactor = 0; p.refDistance = 1; setPos(p, az, el, ctx.currentTime); }
    gain.connect(p); p.connect(g.out);
    if (sp) { const o = sp.objs.find((x) => x.ch === c); if (o) g.objs.push({ o, p, gain, base: norm }); }
  }
  return g;
}
function stopSrcAll() { previewStop(0); stopSrc(); }
function stopSrc() { if (S.src) { S.src.onended = null; try { S.src.stop(); } catch (e) {} S.src.disconnect(); S.src = null; } if (S.graph) { S.graph.out.disconnect(); S.graph = null; } }
function startAt(off, fadeIn) {
  stopSrc(); previewStop(fadeIn ? fadeIn : 0); if (!S.cur) return; const ctx = S.ctx; const dur = S.cur.buf.duration; off = Math.max(0, Math.min(off, dur - 0.01));
  S.graph = buildGraph(S.mode);
  if (fadeIn) S.graph.out.gain.setValueCurveAtTime(eqCurve(true), ctx.currentTime, fadeIn); const src = ctx.createBufferSource(); src.buffer = S.cur.buf; src.loop = S.loop; src.connect(S.graph.input);
  src.onended = () => { if (S.src === src) { S.playing = false; S.offset = 0; S.src = null; ui(); } };
  S.t0 = ctx.currentTime; S.offset = off; src.start(0, off); S.src = src; S.playing = true; ui();
}
function curTime() { if (PV.gain && S.ctx) return previewTime(); if (!S.cur) return 0; const d = S.cur.buf.duration; if (!S.playing || !S.ctx) return S.offset; let t = S.offset + (S.ctx.currentTime - S.t0); return S.loop ? t % d : Math.min(t, d); }

/* ---------- loading ---------- */
async function fetchBytes(url) {
  const r = await fetch(url); if (!r.ok) throw new Error('HTTP ' + r.status + ' for ' + url);
  const total = +r.headers.get('content-length') || 0; if (!r.body || !total) return new Uint8Array(await r.arrayBuffer());
  const out = new Uint8Array(total); const rd = r.body.getReader(); let got = 0;
  for (;;) { const { done, value } = await rd.read(); if (done) break; out.set(value, got); got += value.length; setProg(got / total); status('Downloading .upa… ' + fmtB(got) + ' / ' + fmtB(total)); }
  return got === total ? out : out.subarray(0, got);
}
async function openTrack(key, bytes, name) {
  if (S.busy || !S.X) return; S.busy = true; const wasPlaying = S.playing; stopSrcAll(); S.playing = false; S.offset = 0;
  S.cache = {}; S.cur = null; S.info = null; S.track = key; ui();
  try {
    const t = TRACKS[key]; $('title').textContent = t ? t.title : name; $('meta').textContent = t ? t.meta : 'Local file';
    if (!bytes) bytes = await fetchBytes(t.url);
    S.X.upa_close(); S.info = wasmOpen(bytes); bytes = null; S.seekMs = 0; S.firstMs = rootProbe(0);
    if (S.mode === 3 && !S.info.has_spatial) S.mode = 2;
    await switchMode(S.mode, wasPlaying);
  } catch (e) { status('⚠ ' + e.message); }
  S.busy = false; ui();
}
async function switchMode(mode, autoplay) {
  if (!S.info) { S.mode = mode; ui(); return; }
  const t = curTime(); const was = autoplay !== undefined ? autoplay : S.playing; S.mode = mode; ui();
  // stepped start: Level 2/3 not decoded yet and we are (about to be) playing -> Level 1 root first
  const stepped = was && S.ctx && mode >= 2 && !S.cache[mode] && !(mode === 3 && S.cache[2]);
  try {
    if (stepped) { stopSrc(); previewStart(t); S.firstMs = PV.firstMs; S.playing = true; ui(); status('▶ Level 1 stereo root playing (first audio in ' + PV.firstMs.toFixed(0) + ' ms) · decoding Level ' + mode + '…'); }
    const r = await decodeLevel(mode); S.cur = r; if (mode === 3) resetTrails(); telemetry(); setProg(1);
    status(mode === 3 && !r.spatial ? 'This file has no Level 3 spatial leaves — playing Level 2.' : (stepped ? 'Promoted Level 1 root → Level ' + mode + ' (root first audio ' + PV.firstMs.toFixed(0) + ' ms, full level ' + r.ms.toFixed(0) + ' ms)' : 'Ready · Level ' + mode + ' decoded in ' + r.ms.toFixed(0) + ' ms'));
    if (stepped && PV.gain) startAt(previewTime(), XFADE); else if (was && S.ctx && !(stepped && !S.playing)) startAt(S.src ? curTime() : t); else { previewStop(0); S.offset = Math.min(t, r.buf.duration); }
  } catch (e) { previewStop(0); status('⚠ ' + e.message); }
  ui();
}

/* ---------- UI ---------- */
const fmtB = (b) => b >= 1048576 ? (b / 1048576).toFixed(2) + ' MB' : b >= 1024 ? (b / 1024).toFixed(1) + ' KB' : b + ' B';
const fmtT = (s) => Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0');
function status(s) { $('status').textContent = s; } function setProg(f) { $('progBar').style.width = (100 * f).toFixed(1) + '%'; }
/* v1.2.1 latency probes: time to decode ONE Level 1 root segment (what a stepped start / seek waits for). */
function rootProbe(seg) { const X = S.X; if (!X || !S.info) return 0; const t = performance.now(); const n = X.upa_decode_seg(1, Math.max(0, Math.min(seg, X.upa_nseg() - 1))); return n < 0 ? 0 : performance.now() - t; }
const kbps = (bytes, secs) => (bytes * 8 / Math.max(secs, 1e-6) / 1000);
function telemetry() {
  const i = S.info; if (!i) return; const r = S.cur;
  $('tSr').textContent = (i.sample_rate / 1000) + ' kHz'; $('tBits').textContent = i.float ? '32-bit float' : i.bits + '-bit int';
  $('tCh').textContent = i.channels + (i.root_mode === 'pair' ? ' (root = ch' + i.root_a + '+' + i.root_b + ')' : '');
  $('tPcm').textContent = fmtB(i.pcm_bytes); $('tUpa').textContent = fmtB(i.file_bytes); $('tRatio').textContent = i.ratio_pct.toFixed(2) + '%';
  $('tVer').textContent = 'UPA1 v' + i.format_version + ' · 0x0' + i.profile; $('fmtBadge').textContent = 'UPA1 · v' + i.format_version + ' · lib ' + i.lib_version;
  const tot = i.file_bytes; const l3w = Math.max(i.spatial_bytes, 0); const tb = $('treebar');
  tb.querySelector('.l1').style.width = (100 * (i.root_bytes + i.header_index_bytes) / tot) + '%'; tb.querySelector('.l2').style.width = (100 * i.branch_bytes / tot) + '%'; tb.querySelector('.l3').style.width = (100 * l3w / tot) + '%';
  if (r) { const pct = 100 * r.bytes / tot; $('tSel').textContent = fmtB(r.bytes) + ' of ' + fmtB(tot) + ' · ' + pct.toFixed(1) + '% of file read (Level ' + S.mode + ')';
    $('readMark').style.width = Math.min(100, pct) + '%'; $('tMs').textContent = r.ms.toFixed(1) + ' ms'; $('tSpd').textContent = (i.duration_s * 1000 / Math.max(r.ms, 0.01)).toFixed(0) + '×'; }
  const rb = i.root_bytes + i.header_index_bytes, d = i.duration_s;
  $('tRootRate').textContent = kbps(rb, d).toFixed(0) + ' kbps · ' + (100 * rb / i.pcm_bytes).toFixed(1) + '% of PCM';
  $('tFullRate').textContent = kbps(i.file_bytes, d).toFixed(0) + ' kbps · ' + i.ratio_pct.toFixed(1) + '% of PCM';
  $('tFirst').textContent = (S.firstMs || 0).toFixed(1) + ' ms'; $('tSeek').textContent = S.seekMs ? S.seekMs.toFixed(1) + ' ms' : '— (scrub to measure)';
  $('tSimd').textContent = (S.wasmKind || '?') + (r ? ' · ' + (i.duration_s * 1000 / Math.max(r.ms, 0.01)).toFixed(0) + '× RT' : '');
  $('tSimd').parentElement.classList.toggle('simd', S.wasmKind === 'SIMD');
}
function ui() {
  for (const b of document.querySelectorAll('[data-track]')) b.classList.toggle('sel', b.dataset.track === S.track);
  document.querySelector('label.file').classList.toggle('sel', S.track === 'local');
  for (const b of document.querySelectorAll('[data-mode]')) { b.classList.toggle('sel', +b.dataset.mode === S.mode); b.disabled = S.busy || (+b.dataset.mode === 3 && S.info && !S.info.has_spatial); }
  for (const b of document.querySelectorAll('[data-rig]')) b.classList.toggle('sel', b.dataset.rig === S.rig);
  $('play').textContent = S.playing ? '❚❚' : '▶'; $('play').classList.toggle('paused', S.playing); $('play').setAttribute('aria-label', S.playing ? 'Pause' : 'Play');
  $('loop').classList.toggle('on', S.loop); $('tDur').textContent = fmtT(S.cur ? S.cur.buf.duration : 0);
  $('radarHint').textContent = S.mode === 3 && S.cur && S.cur.spatial ? 'live · Level 3 spatial leaves · front is up' : 'switch to Level 3 for live spatial leaves';
}
function setRangeFill(el) { el.style.setProperty('--p', (100 * (el.value - el.min) / (el.max - el.min)) + '%'); }

$('play').addEventListener('click', () => {
  ensureCtx(); // synchronous, inside the gesture
  if (!S.cur) { if (!S.track && !S.busy) openTrack('wtc').then(() => { if (S.cur && !S.playing) startAt(0); }); return; }
  if (S.playing) { S.offset = curTime(); stopSrcAll(); S.playing = false; ui(); } else startAt(S.offset);
});
for (const b of document.querySelectorAll('[data-track]')) b.addEventListener('click', () => { ensureCtx(); if (S.track !== b.dataset.track) openTrack(b.dataset.track); });
$('fileIn').addEventListener('change', async (e) => { const f = e.target.files[0]; if (!f) return; ensureCtx(); $('localName').textContent = f.name;
  const bytes = new Uint8Array(await f.arrayBuffer()); S.track = null; await openTrack('local', bytes, f.name); e.target.value = ''; });
for (const b of document.querySelectorAll('[data-mode]')) b.addEventListener('click', () => { ensureCtx(); if (!S.busy && +b.dataset.mode !== S.mode) { S.busy = true; ui(); switchMode(+b.dataset.mode).finally(() => { S.busy = false; ui(); }); } });
for (const b of document.querySelectorAll('[data-rig]')) b.addEventListener('click', () => { ensureCtx(); S.rig = b.dataset.rig; ui(); if (S.playing) startAt(curTime()); });
$('loop').addEventListener('click', () => { S.loop = !S.loop; if (S.src) S.src.loop = S.loop; ui(); });
const seek = $('seek'); let seeking = false;
seek.addEventListener('input', () => { seeking = true; setRangeFill(seek); if (S.cur) $('tCur').textContent = fmtT(seek.value / 1000 * S.cur.buf.duration); });
seek.addEventListener('change', () => { seeking = false; if (!S.cur) return; const t = seek.value / 1000 * S.cur.buf.duration;
  if (S.info) { S.seekMs = rootProbe(Math.floor(t * S.info.sample_rate / (S.info.frame_size * S.info.frames_per_seg))); telemetry(); } resetTrails(); if (S.playing) startAt(t); else S.offset = t; });
$('vol').addEventListener('input', (e) => { setRangeFill(e.target); if (S.master) S.master.gain.setTargetAtTime(vol(), S.ctx.currentTime, 0.02); });
setRangeFill($('vol'));

/* ---------- radar + spatial automation ---------- */
const cv = $('radar'), g2 = cv.getContext('2d'); const COLORS = ['#2ee6ff', '#ffb020', '#ff5ca8', '#7cff6b', '#b18cff', '#ff7a45'];
function resetTrails() { if (S.cur && S.cur.spatial) for (const o of S.cur.spatial.objs) o.trail = []; }
function fitCanvas() { const r = cv.getBoundingClientRect(); const d = Math.min(2, window.devicePixelRatio || 1); const w = Math.round(r.width * d); if (w > 0 && cv.width !== w) { cv.width = w; cv.height = w; } }
function frame() {
  fitCanvas(); const W = cv.width, c = W / 2, R = W * 0.43; const t = curTime();
  if (S.cur && !seeking) { const d = S.cur.buf.duration; seek.value = Math.round(1000 * t / d); setRangeFill(seek); $('tCur').textContent = fmtT(t); }
  g2.clearRect(0, 0, W, W);
  g2.strokeStyle = '#1d3a44'; g2.lineWidth = Math.max(1, W / 400);
  for (const k of [0.33, 0.66, 1]) { g2.beginPath(); g2.arc(c, c, R * k, 0, 7); g2.stroke(); }
  for (let a = 0; a < 360; a += 30) { const r = a * Math.PI / 180; g2.beginPath(); g2.moveTo(c, c); g2.lineTo(c - Math.sin(r) * R, c - Math.cos(r) * R); g2.stroke(); }
  g2.fillStyle = '#5d7380'; g2.font = (W / 34) + 'px system-ui'; g2.textAlign = 'center'; g2.textBaseline = 'middle';
  g2.fillText('FRONT', c, c - R - W * 0.03); g2.fillText('REAR', c, c + R + W * 0.03);
  // listener (head)
  g2.fillStyle = '#e9eef4'; g2.beginPath(); g2.arc(c, c, W * 0.025, 0, 7); g2.fill(); g2.beginPath(); g2.moveTo(c - W * 0.012, c - W * 0.022); g2.lineTo(c, c - W * 0.045); g2.lineTo(c + W * 0.012, c - W * 0.022); g2.fill();
  const pt = (az, r) => { const a = az * Math.PI / 180; return [c - Math.sin(a) * R * r, c - Math.cos(a) * R * r]; };
  const sp = S.cur && S.cur.spatial && S.mode === 3 ? S.cur.spatial : null; const tr = S.track && TRACKS[S.track];
  // speakers / bed
  const bed = sp ? sp.bed.filter((b) => !b.lfe) : (tr && S.info ? tr.layout.slice(0, S.mode === 1 ? 2 : S.info.channels).map((az, i) => ({ az, name: S.mode === 1 ? (i ? 'R' : 'L') : 'ch' + i })).filter((b, i) => !(tr.lfe || []).includes(i)) : []);
  for (const b of bed) { const [x, y] = pt(b.az, 1); const s = W * 0.022; g2.fillStyle = sp ? '#2a3a46' : '#203039'; g2.fillRect(x - s, y - s, 2 * s, 2 * s); g2.fillStyle = '#7f95a3'; g2.font = (W / 44) + 'px system-ui'; g2.fillText(b.name.split(' (')[0].slice(0, 10), x, y + s * 2.1); }
  if (sp && sp.rate) {
    const f = t * sp.rate; const now = S.ctx ? S.ctx.currentTime : 0;
    sp.objs.forEach((o, k) => {
      const az = lerpAz(o.az, f), el = lerpSeries(o.el, f), dist = lerpSeries(o.dist, f), gn = lerpSeries(o.gain, f);
      const r = Math.max(0.15, Math.min(1, dist / 1.6)) * Math.cos(el * Math.PI / 180) * 0.95 + 0.05; const [x, y] = pt(az, r); const col = COLORS[k % COLORS.length];
      o.trail.push([x, y]); if (o.trail.length > 40) o.trail.shift();
      g2.strokeStyle = col; g2.globalAlpha = 0.35; g2.lineWidth = W / 160; g2.beginPath(); o.trail.forEach(([a, b], i) => i ? g2.lineTo(a, b) : g2.moveTo(a, b)); g2.stroke(); g2.globalAlpha = 1;
      g2.shadowColor = col; g2.shadowBlur = W / 30; g2.fillStyle = col; g2.beginPath(); g2.arc(x, y, W * (0.018 + 0.014 * gn), 0, 7); g2.fill(); g2.shadowBlur = 0;
      g2.fillStyle = '#e9eef4'; g2.font = (W / 40) + 'px system-ui'; g2.fillText(o.name, x, y - W * 0.045);
      if (S.playing && S.graph) { const m = S.graph.objs.find((q) => q.o === o); if (m) { if (m.p.positionX) setPos(m.p, az, el, now); else if (m.p.pan) m.p.pan.setTargetAtTime(Math.max(-1, Math.min(1, -Math.sin(az * Math.PI / 180) * 0.9)), now, 0.03); m.gain.gain.setTargetAtTime(m.base * gn, now, 0.03); } }
    });
  } else if (!sp) { g2.fillStyle = '#4c5f6b'; g2.font = (W / 30) + 'px system-ui'; g2.fillText(S.info ? 'Level ' + S.mode + ' · static layout' : 'No track loaded', c, c + R * 0.45); }
  requestAnimationFrame(frame);
}

/* ---------- boot ---------- */
ui(); requestAnimationFrame(frame);
loadWasm().then(() => { status('Decoder ready. Loading studio master…'); return openTrack('wtc'); })
  .then(() => { if (S.info) status('Ready · tap ▶ to play (Level ' + S.mode + ').'); })
  .catch((e) => { status('⚠ Could not start WebAssembly: ' + e.message); $('wasmBadge').textContent = 'WASM failed'; });
