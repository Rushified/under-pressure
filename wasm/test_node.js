// Node verification of docs/underpressure*.wasm: decodes every sample clip through the real wasm and compares bit-exact.
//   node test_node.js <module.wasm> ['[{"upa":"a.upa","wav":"a.wav","json":"a.spatial.json"}, ...]']
// Without a case list it checks the repo samples in docs/samples/. "wav" (the source PCM) and "json" (the source spatial
// JSON) are optional: a missing wav is replaced by the native 'upa decode' of all channels (the native decoder's own
// bit-exactness is covered by cargo test), a missing json only checks that the rebuilt spatial JSON parses.
// Exits 1 on any mismatched sample or spatial JSON difference. UPA_CLI overrides the native CLI path.
const fs = require('fs'); const os = require('os'); const path = require('path'); const { execFileSync } = require('child_process');
const W = process.argv[2]; const U = process.env.UPA_CLI || path.resolve(__dirname, '../target/release/upa');
const SAMPLES = path.resolve(__dirname, '../docs/samples');
const cases = process.argv[3] ? JSON.parse(process.argv[3])
  : ['wtc_studio_11ch_24_96.upa', 'spatial_orbit_demo.upa', 'cc0_open_goldberg_var4_24_96.upa', 'cc0_tampa_taiko_16_44k1.upa', 'cc0_loschoperationen_5_1_24_44k1.upa'].map(f => ({ upa: path.join(SAMPLES, f) }));
const TMP = fs.mkdtempSync(path.join(os.tmpdir(), 'upa-node-')); let failed = 0;
function wavInt24(path) { const b = fs.readFileSync(path); let i = 12, ch = 0, off = 0, len = 0, bits = 24;
  while (i < b.length - 8) { const id = b.toString('latin1', i, i + 4), sz = b.readUInt32LE(i + 4); if (id === 'fmt ') { ch = b.readUInt16LE(i + 10); bits = b.readUInt16LE(i + 22); } if (id === 'data') { off = i + 8; len = sz; break; } i += 8 + sz + (sz & 1); }
  return { ch, off, n: len / ((bits / 8) * ch), b, bps: bits / 8 }; }
// 16-bit WAVs (v1.2 FMT_INT16 sources / native decodes) compare at the decoder's 24-bit scale (x << 8)
const smp = (w, idx) => w.bps === 2 ? (w.b.readInt16LE(w.off + idx * 2) << 8) : s24(w.b, w.off + idx * 3);
const s24 = (b, o) => { let v = b[o] | (b[o + 1] << 8) | (b[o + 2] << 16); return v >= 0x800000 ? v - 0x1000000 : v; };
(async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(W), {}); const X = instance.exports; const out = [];
  const text = (n) => new TextDecoder().decode(new Uint8Array(X.memory.buffer, X.upa_text_ptr(), n));
  for (const c of cases) {
    const buf = fs.readFileSync(c.upa); const p = X.upa_alloc(buf.length); new Uint8Array(X.memory.buffer, p, buf.length).set(buf);
    if (X.upa_open(p, buf.length) !== 0) throw new Error('open failed');
    const info = JSON.parse(text(X.upa_info())); const res = { file: c.upa.split('/').pop(), bytes: buf.length, info: { sr: info.sample_rate, bits: info.bits, ch: info.channels, dur: info.duration_s, ratio_pct: info.ratio_pct, root_bytes: info.root_bytes, branch_bytes: info.branch_bytes, spatial_bytes: info.spatial_bytes, hdr: info.header_index_bytes } };
    let wav = c.wav; if (!wav) { wav = path.join(TMP, 'all_ref.wav'); execFileSync(U, ['decode', c.upa, wav], { stdio: 'ignore' }); }
    const src = wavInt24(wav); const nseg = X.upa_nseg();
    // reference stereo root from the native CLI
    execFileSync(U, ['decode', c.upa, path.join(TMP, 'root_ref.wav'), '--channels', 'root'], { stdio: 'ignore' }); const ref = wavInt24(path.join(TMP, 'root_ref.wav'));
    for (const mode of [1, 2]) {
      X.upa_begin(); let t = 0, pos = 0, mism = 0, nz = 0, peak = 0;
      for (let s = 0; s < nseg; s++) {
        const t0 = performance.now(); const n = X.upa_decode_seg(mode, s); t += performance.now() - t0; if (n < 0) throw new Error(text(-n));
        const nc = X.upa_out_channels(); const o = new Float32Array(X.memory.buffer, X.upa_out_ptr(), n * nc);
        for (let k = 0; k < nc; k++) for (let j = 0; j < n; j++) { const v = Math.round(o[k * n + j] * 8388608); if (v) nz++; peak = Math.max(peak, Math.abs(o[k*n+j]));
          const want = mode === 2 ? smp(src, (pos + j) * src.ch + k) : smp(ref, (pos + j) * 2 + k); if (v !== want) mism++; }
        pos += n; }
      const br = X.upa_bytes_read(); res['L' + mode] = { decode_ms: +t.toFixed(1), x_realtime: +(info.duration_s * 1000 / t).toFixed(1), bytes_read: br, pct_of_file: +(100 * br / buf.length).toFixed(2), samples: pos, mismatches: mism, nonzero_samples: nz, peak: +peak.toFixed(4) };
      if (mism) failed++;
    }
    X.upa_begin(); const t0 = performance.now(); const n = X.upa_spatial(); const tsp = performance.now() - t0;
    const js = n > 0 ? text(n) : ''; res.L3 = { decode_ms: +tsp.toFixed(2), spatial_bytes_read: X.upa_bytes_read() - info.header_index_bytes, json_identical: c.json ? js === fs.readFileSync(c.json, 'utf8') : null, objects: n > 0 ? (JSON.parse(js).objects || []).length : 0 };
    if (res.L3.json_identical === false) failed++;
    X.upa_close(); out.push(res);
  }
  console.log(JSON.stringify(out, null, 1));
  fs.rmSync(TMP, { recursive: true, force: true });
  if (failed) { console.error('FAIL: ' + failed + ' mismatching decode(s)'); process.exit(1); }
  console.log('PASS: ' + out.length + ' file(s), 0 mismatched samples');
})().catch(e => { console.error(e); process.exit(1); });
