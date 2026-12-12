// Renders every raster icon from the SVG masters beside it: `just icons`.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium } from '../../frontend/node_modules/playwright';

const here = import.meta.dir;
const root = path.join(here, '../..');
const pub = path.join(root, 'frontend/public');
const tauriIcons = path.join(root, 'desktop/src-tauri/icons');
const master = (name: string) => readFileSync(path.join(here, name), 'utf8');

// Apple's icon grid: an 824 px tile, corner radius 185, centered on a transparent 1024 canvas.
const appIcon = master('app-icon.svg');
const macosIcon = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
  <clipPath id="tile"><rect x="100" y="100" width="824" height="824" rx="185"/></clipPath>
  <g clip-path="url(#tile)">${appIcon.replace('<svg ', '<svg x="100" y="100" width="824" height="824" ')}</g>
</svg>`;

const browser = await chromium.launch();
// An .ico can't follow the color scheme, so renders take the light ink.
const page = await browser.newPage({ colorScheme: 'light' });

async function render(svg: string, size: number): Promise<Buffer> {
  const src = `data:image/svg+xml;base64,${Buffer.from(svg).toString('base64')}`;
  const url = await page.evaluate(
    async ({ src, size }) => {
      const img = new Image(size, size);
      img.src = src;
      await img.decode();
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = size;
      canvas.getContext('2d')!.drawImage(img, 0, 0, size, size);
      return canvas.toDataURL('image/png');
    },
    { src, size },
  );
  return Buffer.from(url.slice(url.indexOf(',') + 1), 'base64');
}

// An .ico of PNG images.
function ico(pngs: { size: number; data: Buffer }[]): Buffer {
  const header = Buffer.alloc(6 + 16 * pngs.length);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(pngs.length, 4);
  let offset = header.length;
  pngs.forEach(({ size, data }, i) => {
    const entry = 6 + 16 * i;
    header.writeUInt8(size % 256, entry);
    header.writeUInt8(size % 256, entry + 1);
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(data.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += data.length;
  });
  return Buffer.concat([header, ...pngs.map((p) => p.data)]);
}

try {
  const favicon = master('favicon.svg');
  writeFileSync(path.join(pub, 'favicon.svg'), favicon);
  writeFileSync(path.join(root, 'docs/public/favicon.svg'), favicon);
  const sizes = [16, 32, 48];
  writeFileSync(
    path.join(pub, 'favicon.ico'),
    ico(await Promise.all(sizes.map(async (size) => ({ size, data: await render(favicon, size) })))),
  );
  for (const [name, size] of [
    ['apple-touch-icon.png', 180],
    ['icon-192.png', 192],
    ['icon-512.png', 512],
  ] as const)
    writeFileSync(path.join(pub, name), await render(appIcon, size));

  // Avatars (GitHub org and the like): light on dark, as the app icon, and inverted.
  writeFileSync(path.join(here, 'avatar-dark.png'), await render(appIcon, 1024));
  const inverted = appIcon.replace('#14110b', '#ink').replace('#efebe1', '#14110b').replace('#ink', '#efebe1');
  writeFileSync(path.join(here, 'avatar-light.png'), await render(inverted, 1024));
  // The outlined mark alone on a transparent square, in each ink.
  const bare = appIcon.replace(/\s*<rect [^>]*\/>/, '');
  writeFileSync(path.join(here, 'mark-white.png'), await render(bare, 1024));
  writeFileSync(path.join(here, 'mark-black.png'), await render(bare.replace('#efebe1', '#14110b'), 1024));

  // The desktop app's icons, from one master through the Tauri CLI.
  const scratch = mkdtempSync(path.join(tmpdir(), 'oodi-icons-'));
  try {
    const png = path.join(scratch, 'app-icon.png');
    writeFileSync(png, await render(macosIcon, 1024));
    const out = path.join(scratch, 'icons');
    execFileSync('bunx', ['tauri', 'icon', png, '-o', out], { cwd: path.join(root, 'desktop'), stdio: 'inherit' });
    // The desktop set is the top-level files; subdirectories hold mobile icons.
    mkdirSync(tauriIcons, { recursive: true });
    for (const entry of readdirSync(out, { withFileTypes: true }))
      if (entry.isFile()) copyFileSync(path.join(out, entry.name), path.join(tauriIcons, entry.name));
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
} finally {
  await browser.close();
}
