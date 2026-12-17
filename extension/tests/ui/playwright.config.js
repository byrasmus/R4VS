const {defineConfig} = require('@playwright/test');
const {mkdtempSync, rmSync} = require('node:fs');
const {tmpdir} = require('node:os');
const {join} = require('node:path');

// Windows Chromium writes debug.log in its inherited working directory.
const cwd = process.cwd();
const scratch = mkdtempSync(join(tmpdir(), 'r4vs-ui-'));
process.chdir(scratch);
process.once('exit', () => {
  process.chdir(cwd);
  rmSync(scratch, {recursive: true, force: true});
});

module.exports = defineConfig({
  reporter: 'dot',
  workers: 1,
  outputDir: join(scratch, 'results'),
  snapshotPathTemplate: '{testDir}/../../../.local/ui-baselines/{platform}/{arg}{ext}',
  updateSnapshots: 'none',
  use: {
    viewport: {width: 1024, height: 640}, reducedMotion: 'reduce'
  }
});
