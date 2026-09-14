// Writes a Brotli copy (`<file>.br`, level 11, text mode) next to every file in web/dist.
// ap-server embeds ONLY these `.br` files and serves them as they are (docs/ARCHITECTURE.md,
// static files). Run by `npm run build` after Vite; no dependencies beyond node's zlib.
import { brotliCompressSync, constants } from 'node:zlib';
import { readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const dist = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist');

function* walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(path);
    else yield path;
  }
}

let plain = 0;
let packed = 0;
for (const file of [...walk(dist)]) {
  if (file.endsWith('.br')) {
    rmSync(file); // stale output of an earlier run
    continue;
  }
  const data = readFileSync(file);
  const br = brotliCompressSync(data, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_MODE]: constants.BROTLI_MODE_TEXT,
      [constants.BROTLI_PARAM_SIZE_HINT]: data.length,
    },
  });
  writeFileSync(`${file}.br`, br);
  plain += data.length;
  packed += br.length;
}
console.log(`brotli: ${plain} -> ${packed} bytes in web/dist (*.br)`);
