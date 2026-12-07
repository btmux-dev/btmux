import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { launchBrowser } from './browser-test-utils';

const browser = await launchBrowser(chromium, { args: ['--enable-unsafe-webgpu'] });
try {
  const page = await browser.newPage();
  await page.goto(process.env.BTMUX_TEST_URL ?? 'http://localhost:5173');
  const available = await page.evaluate(async () => !!(await (navigator as any).gpu?.requestAdapter()));
  if (available) {
    const results = await page.evaluate(async () => {
      const { createWallpaperRenderer } = await import('/src/lib/wallpaperRenderer.ts' as string);
      const { createShaderLayer } = await import('/src/lib/wallpaperCatalog.ts' as string);
      const { WALLPAPER_SHADER_LOADERS } = await import('/src/generated/wallpaperShaderLoaders.ts' as string);
      await Promise.all([WALLPAPER_SHADER_LOADERS.checkerboard(), WALLPAPER_SHADER_LOADERS.invert()]);
      const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
      /** Waits up to 10 s, frame by frame, for the canvas to show something other than `than`. */
      const changed = async (than: string) => {
        for (const deadline = performance.now() + 10_000; performance.now() < deadline; ) {
          await frame();
          if (canvas.toDataURL() !== than) return true;
        }
        return false;
      };
      const canvas = document.createElement('canvas');
      canvas.style.cssText = 'position:fixed;left:0;top:0;width:300px;height:200px';
      document.body.append(canvas);
      const options = {
        layers: [createShaderLayer('checkerboard')],
        speed: 1,
        fps: 20,
        resolution: 0.5,
        animated: false,
        paused: false,
        followsMouseCursor: false,
        followsKeyboardInput: false,
      };
      let unavailable = false;
      const renderer = createWallpaperRenderer(canvas, options, () => (unavailable = true));
      const gpu = (navigator as any).gpu;
      const requestAdapter = gpu.requestAdapter.bind(gpu);
      let release!: () => void;
      let started!: () => void;
      const gate = new Promise<void>((resolve) => (release = resolve));
      const adapterStarted = new Promise<void>((resolve) => (started = resolve));
      gpu.requestAdapter = async (...args: unknown[]) => {
        started();
        await gate;
        return requestAdapter(...args);
      };
      let startupAlpha = 0;
      try {
        const initialization = renderer.initialize();
        await adapterStarted;
        renderer.update({ ...options, layers: [createShaderLayer('invert')] });
        // Delay: let the update run while core registrations are still queued.
        await new Promise((resolve) => setTimeout(resolve, 100));
        release();
        await initialization;
        // absence: the removed Checkerboard never draws beneath Invert.
        await new Promise((resolve) => setTimeout(resolve, 200));
        const image = new Image();
        image.src = canvas.toDataURL();
        await image.decode();
        const copy = document.createElement('canvas');
        copy.width = image.width;
        copy.height = image.height;
        const context = copy.getContext('2d')!;
        context.drawImage(image, 0, 0);
        const pixels = context.getImageData(0, 0, copy.width, copy.height).data;
        for (let i = 3; i < pixels.length; i += 4) startupAlpha += pixels[i];
      } finally {
        release();
        gpu.requestAdapter = requestAdapter;
        renderer.dispose();
      }

      const weave = createWallpaperRenderer(
        canvas,
        {
          ...options,
          animated: true,
          layers: [createShaderLayer('checkerboard'), { ...createShaderLayer('film-stock'), params: { weave: 1 } }],
        },
        () => (unavailable = true),
      );
      let weaveChanged = false;
      try {
        const blank = canvas.toDataURL();
        await weave.initialize();
        await changed(blank);
        weaveChanged = await changed(canvas.toDataURL());
      } finally {
        weave.dispose();
        canvas.remove();
      }
      return { unavailable, startupAlpha, weaveChanged };
    });
    assert(!results.unavailable, 'the lifecycle test renderers must initialize');
    assert.equal(results.startupAlpha, 0, 'the removed Checkerboard must not remain beneath Invert after startup');
    assert(results.weaveChanged, 'Film Stock Gate Weave must animate over a static generator');
    console.log('PASS shader changes during GPU initialization and callback-driven animation');

    // Aquarium's pixel size is in CSS pixels at any device pixel ratio and resolution.
    for (const [deviceScaleFactor, resolution] of [
      [1, 1],
      [2, 1],
      [2, 0.5],
    ]) {
      const context = await browser.newContext({ deviceScaleFactor });
      try {
        const page = await context.newPage();
        await page.goto(process.env.BTMUX_TEST_URL ?? 'http://localhost:5173');
        const cell = await page.evaluate(async (resolution) => {
          const { createWallpaperRenderer } = await import('/src/lib/wallpaperRenderer.ts' as string);
          const { createShaderLayer } = await import('/src/lib/wallpaperCatalog.ts' as string);
          const canvas = document.createElement('canvas');
          canvas.style.cssText = 'position:fixed;left:0;top:0;width:400px;height:300px';
          document.body.append(canvas);
          const params = { 'pixel-size': 6, fish: 0, plants: 0, bubbles: 0, seahorses: 0, starfish: 0, jellyfish: 0, 'water-top': '#ffffff', 'water-bottom': '#000000' };
          const renderer = createWallpaperRenderer(
            canvas,
            {
              image: null,
              layers: [{ ...createShaderLayer('aquarium'), params }],
              speed: 1,
              fps: 20,
              resolution,
              animated: false,
              paused: false,
              followsMouseCursor: false,
              followsKeyboardInput: false,
            },
            () => {},
          );
          try {
            const blank = canvas.toDataURL();
            await renderer.initialize();
            // The first frame.
            for (const deadline = performance.now() + 10_000; performance.now() < deadline; ) {
              await new Promise((resolve) => requestAnimationFrame(resolve));
              if (canvas.toDataURL() !== blank) break;
            }
            const image = new Image();
            image.src = canvas.toDataURL();
            await image.decode();
            const copy = document.createElement('canvas');
            copy.width = image.width;
            copy.height = image.height;
            const context = copy.getContext('2d')!;
            context.drawImage(image, 0, 0);
            const pixels = new Uint32Array(context.getImageData(0, 0, copy.width, copy.height).data.buffer);
            // The narrowest run of one color, ignoring each row's partial last column.
            let narrowest = Infinity;
            for (let y = 0; y < copy.height; y++) {
              let start = 0;
              for (let x = 1; x < copy.width; x++) {
                if (pixels[y * copy.width + x] === pixels[y * copy.width + x - 1]) continue;
                narrowest = Math.min(narrowest, x - start);
                start = x;
              }
            }
            return { narrowest, width: copy.width };
          } finally {
            renderer.dispose();
            canvas.remove();
          }
        }, resolution);
        assert.equal(cell.width, 400 * deviceScaleFactor * resolution, 'the canvas must use the requested pixel ratio');
        assert.equal(
          cell.narrowest,
          6 * deviceScaleFactor * resolution,
          `Aquarium cells must be 6 CSS pixels at DPR ${deviceScaleFactor} and resolution ${resolution}`,
        );
      } finally {
        await context.close();
      }
    }
    console.log('PASS Aquarium pixel size in CSS pixels across device pixel ratios');

    // A starfish never moves, so it must fit whole on a narrow (32-column) canvas.
    const spans = await page.evaluate(async () => {
      const { createWallpaperRenderer } = await import('/src/lib/wallpaperRenderer.ts' as string);
      const { createShaderLayer } = await import('/src/lib/wallpaperCatalog.ts' as string);
      const render = async (params: Record<string, number>) => {
        const canvas = document.createElement('canvas');
        canvas.style.cssText = 'position:fixed;left:0;top:0;width:384px;height:384px';
        document.body.append(canvas);
        const renderer = createWallpaperRenderer(
          canvas,
          {
            image: null,
            layers: [
              {
                ...createShaderLayer('aquarium'),
                params: { speed: 0, 'pixel-size': 16, fish: 0, plants: 0, bubbles: 0, seahorses: 0, jellyfish: 0, ...params },
              },
            ],
            speed: 1,
            fps: 20,
            resolution: 1,
            animated: false,
            paused: false,
            followsMouseCursor: false,
            followsKeyboardInput: false,
          },
          () => {},
        );
        try {
          const blank = canvas.toDataURL();
          await renderer.initialize();
          // The first frame.
          for (const deadline = performance.now() + 10_000; performance.now() < deadline; ) {
            await new Promise((resolve) => requestAnimationFrame(resolve));
            if (canvas.toDataURL() !== blank) break;
          }
          const image = new Image();
          image.src = canvas.toDataURL();
          await image.decode();
          const copy = document.createElement('canvas');
          copy.width = image.width;
          copy.height = image.height;
          const context = copy.getContext('2d')!;
          context.drawImage(image, 0, 0);
          return { width: copy.width, pixels: new Uint32Array(context.getImageData(0, 0, copy.width, copy.height).data.buffer) };
        } finally {
          renderer.dispose();
          canvas.remove();
        }
      };
      const spans = [];
      for (let seed = 0; seed < 6; seed++) {
        const without = await render({ seed, starfish: 0 });
        const withStar = await render({ seed, starfish: 1 });
        let min = Infinity;
        let max = -Infinity;
        for (let i = 0; i < without.pixels.length; i++) {
          if (without.pixels[i] === withStar.pixels[i]) continue;
          const x = i % without.width;
          min = Math.min(min, x);
          max = Math.max(max, x);
        }
        spans.push({ seed, width: without.width, min, max });
      }
      return spans;
    });
    for (const { seed, width, min, max } of spans) {
      assert.equal(width, 384, 'the narrow canvas must render at DPR 1');
      // Pixel size is capped at 384 / 32 = 12 CSS pixels; the starfish is 15 cells wide.
      assert.equal(max - min + 1, 15 * 12, `the starfish must be whole on a 32-column canvas with seed ${seed}`);
    }
    console.log('PASS Aquarium starfish fits on a narrow canvas');
  } else console.log('SKIP shader lifecycle checks: the test browser has no usable WebGPU adapter');
} finally {
  await browser.close();
}
