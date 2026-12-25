// float-aware WASM check: decode all channels of a .upa through the wasm module, compare f32 bits with the native decode (WAV f32).
const fs = require('fs'); const { execFileSync } = require('child_process');
const [W, UPA, CLI] = process.argv.slice(2);
(async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(W), {}); const X = instance.exports;
  const buf = fs.readFileSync(UPA); const p = X.upa_alloc(buf.length); new Uint8Array(X.memory.buffer, p, buf.length).set(buf);
  if (X.upa_open(p, buf.length) !== 0) throw new Error('open failed');
  const ref = '/tmp/wasm_ref_f32.wav'; execFileSync(CLI, ['decode', UPA, ref], { stdio: 'ignore' });
  const b = fs.readFileSync(ref); let i = 12, ch = 0, off = 0;
  while (i < b.length - 8) { const id = b.toString('latin1', i, i + 4), sz = b.readUInt32LE(i + 4); if (id === 'fmt ') ch = b.readUInt16LE(i + 10); if (id === 'data') { off = i + 8; break; } i += 8 + sz + (sz & 1); }
  X.upa_begin(); let pos = 0, mism = 0, tot = 0; const nseg = X.upa_nseg();
  for (let s = 0; s < nseg; s++) { const n = X.upa_decode_seg(2, s); if (n < 0) throw new Error('decode error');
    const nc = X.upa_out_channels(); const o = new Uint32Array(X.memory.buffer, X.upa_out_ptr(), n * nc);
    for (let k = 0; k < nc; k++) for (let j = 0; j < n; j++) { tot++; if (o[k * n + j] !== b.readUInt32LE(off + ((pos + j) * ch + k) * 4)) mism++; }
    pos += n; }
  console.log((mism ? 'FAIL' : 'PASS') + ': float wasm vs native, ' + tot + ' samples, ' + mism + ' mismatched bits');
  process.exit(mism ? 1 : 0);
})();
