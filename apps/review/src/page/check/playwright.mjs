/* Playwright isn't a part of this repository: `PLAYWRIGHT=/some/folder` names one that has it in its node_modules
   (`bun add playwright && bunx playwright install webkit firefox`). Chrome is the one on this computer. */
import { createRequire } from 'node:module';
import { join } from 'node:path';
export const { chromium, webkit, firefox } = createRequire(join(process.env.PLAYWRIGHT ?? import.meta.dirname, 'x.js'))('playwright');
