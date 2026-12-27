import {defineConfig} from '@playwright/test';
import {mkdtempSync, rmSync} from 'node:fs';
import {availableParallelism, tmpdir} from 'node:os';
import {join} from 'node:path';

// Windows Chromium writes debug.log in its inherited working directory.
const cwd = process.cwd();
const scratch = mkdtempSync(join(tmpdir(), 'r4vs-ui-'));
process.chdir(scratch);
process.once('exit', () => {
  process.chdir(cwd);
  rmSync(scratch, {recursive: true, force: true, maxRetries: 5});
});

export default defineConfig({
  reporter: 'dot',
  fullyParallel: true,
  workers: process.env.CI ? 2 : Math.min(6, Math.max(2, Math.floor(availableParallelism() / 2))),
  outputDir: join(scratch, 'results'),
  snapshotPathTemplate: '{testDir}/../../../.local/ui-baselines/{platform}/{arg}{ext}',
  updateSnapshots: 'none',
  // Pixel baselines are reviewed on the owner's machine and are not tracked, so CI skips them.
  ignoreSnapshots: !!process.env.CI,
  use: {
    viewport: {width: 1024, height: 640},
    contextOptions: {reducedMotion: 'reduce'}
  }
});
