const { test, expect } = require('@playwright/test');

const repositoryURL = 'https://github.com/manuel-huez/hard-pause';
const checksURL = `${repositoryURL}/actions/workflows/checks.yml`;

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    globalThis.__cspViolations = [];
    document.addEventListener('securitypolicyviolation', (event) => {
      globalThis.__cspViolations.push(`${event.violatedDirective}: ${event.blockedURI}`);
    });
  });
});

test.afterEach(async ({ page }) => {
  expect(await page.evaluate(() => globalThis.__cspViolations || [])).toEqual([]);
});

test('production landing is honest, local, and contains no simulated controls', async ({
  page,
}) => {
  const errors = [];
  const external = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('request', (request) => {
    if (new URL(request.url()).hostname !== '127.0.0.1') external.push(request.url());
  });

  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Let the urge pass.' })).toBeVisible();
  await expect(page.getByText('Free · Source on GitHub', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Adult websites, out of reach.' })).toBeVisible();
  await page.getByRole('link', { name: 'Get Hard Pause', exact: true }).click();
  await expect(page).toHaveURL(/#availability$/);
  await expect(page.getByRole('link', { name: 'Download for Mac', exact: true })).toHaveAttribute(
    'href',
    `${repositoryURL}/releases/latest/download/HardPause-macOS.zip`,
  );
  await expect(
    page.getByRole('link', { name: 'Download for Windows', exact: true }),
  ).toHaveAttribute(
    'href',
    `${repositoryURL}/releases/latest/download/HardPause-Windows-setup.exe`,
  );
  await expect(page.getByRole('link', { name: 'Download for Linux', exact: true })).toHaveAttribute(
    'href',
    `${repositoryURL}/releases/latest/download/HardPause-Linux.deb`,
  );
  await expect(page.getByText('This is a development build.', { exact: false })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Source code' })).toHaveAttribute(
    'href',
    repositoryURL,
  );
  await expect(page.getByRole('link', { name: 'Build checks' })).toHaveAttribute('href', checksURL);

  const syncQuestion = page.locator('summary', { hasText: 'Can Screen Time settings sync' });
  await syncQuestion.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByText('turn on Share Across Devices', { exact: false })).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.getByText('turn on Share Across Devices', { exact: false })).toBeHidden();
  await expect(page.locator('form, input, select')).toHaveCount(0);
  expect((await page.locator('body').innerText()).toLowerCase()).not.toContain('skip the wait');
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(
    true,
  );
  expect(errors).toEqual([]);
  expect(external).toEqual([]);
});

test('Low Light follows browser frames and respects reduced motion', async ({ page }) => {
  await page.goto('/');
  const liveBody = page.locator('.presence .low-light-body');
  await expect(liveBody).toHaveAttribute('d', /Z$/);
  const sampleFrames = (count) =>
    liveBody.evaluate(async (shape, count) => {
      const paths = [];
      for (let index = 0; index < count; index++) {
        await new Promise((resolve) => globalThis.requestAnimationFrame(resolve));
        paths.push(shape.getAttribute('d'));
      }
      return paths;
    }, count);
  const movingPaths = await sampleFrames(24);
  expect(new Set(movingPaths).size).toBeGreaterThanOrEqual(movingPaths.length - 1);

  await page.emulateMedia({ reducedMotion: 'reduce' });
  const stillPaths = await sampleFrames(5);
  expect(new Set(stillPaths.slice(1)).size).toBe(1);
  await expect(page.locator('.presence .low-light-svg')).toHaveCSS('animation-name', 'none');
});

test('landing fits a narrow viewport and enlarged text', async ({ page }) => {
  await page.goto('/');
  await page.evaluate(() => {
    document.body.style.zoom = '2';
  });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(
    true,
  );
  await expect(page.getByRole('link', { name: 'Get the app' })).toBeVisible();
});

test('hero keeps the mascot and main content on the first screen', async ({ page }) => {
  for (const [width, height] of [
    [320, 568],
    [375, 667],
    [390, 740],
    [568, 320],
    [667, 375],
    [844, 390],
    [768, 1024],
    [1024, 768],
    [1280, 600],
    [1440, 900],
  ]) {
    await page.setViewportSize({ width, height });
    await page.goto('/');
    await page.evaluate(() => document.fonts.ready);
    for (const selector of ['.presence', '#hero-title', '.hero-intro', '.hero-actions']) {
      await expect(page.locator(selector), `${selector} at ${width}×${height}`).toBeInViewport({
        ratio: 1,
      });
    }
    const heading = await page.locator('.hero-heading').boundingBox();
    const mascot = await page.locator('.presence').boundingBox();
    expect(mascot.x).toBeGreaterThanOrEqual(heading.x + heading.width);
    expect(await page.evaluate(() => globalThis.scrollY)).toBe(0);
  }
});
