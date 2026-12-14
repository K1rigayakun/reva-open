import { test, expect } from '@playwright/test';
test.use({ viewport: { width: 880, height: 64 }, hasTouch: true });
const button = (page, name) => page.getByRole('button', { name, exact: true });
const click = (page, name) => button(page, name).click({ delay: 32 });
async function load(page, baseURL) {
  const url = new URL('/tests/voice/bar.html', baseURL);
  if (url.protocol !== 'http:' || !['localhost','127.0.0.1'].includes(url.hostname)) throw Error('fixture lokal');
  await page.route('**/*', route => new URL(route.request().url()).origin === url.origin ? route.continue() : route.abort());
  await page.goto(url.href);
  await page.waitForFunction(() => !!window.demo?.mount);
  await page.evaluate(() => window.demo.mount());
  const rail = page.locator('[data-region-id=main]');
  await expect(rail).toHaveAttribute('data-layout','ready');
  await expect(rail).toHaveJSProperty('inert',false);
  await expect(rail).toHaveCSS('pointer-events','auto');
  await expect(rail).toHaveCSS('clip-path','inset(0px)');
  await click(page, 'Rapat Pak Arif');
  await expect(button(page,'Proses')).toBeEnabled();
  return rail;
}
for (const [scale, expected] of [
  [1,[25,3,855,37]], [1.25,[24.796875,3.203125,854.40625,36.796875]],
  [1.5,[24.671875,2.671875,855.328125,37.328125]],
  [1.75,[24.578125,2.859375,854.859375,37.140625]], [2,[25,3,855,37]]
]) test.describe('R4 DPR ' + scale, () => {
  test.use({ deviceScaleFactor: scale });
  test('tepi dan sisi luar setelah mount', async ({ page, baseURL }) => {
    const rail = await load(page,baseURL);
    const result = await rail.evaluate(node => {
      const { left, top, right, bottom } = node.getBoundingClientRect();
      return { edges: [left,top,right,bottom], dpr: devicePixelRatio, leak: node.contains(document.elementFromPoint(24.5,2.5)) };
    });
    expect(result.edges).toEqual(expected); expect(result.dpr).toBe(scale);
    if (scale === 1) expect(result.leak).toBe(false);
  });
});
async function down(page) {
  const mic = button(page,'Tahan bicara');
  await mic.hover(); await page.mouse.down();
  return mic;
}
for (const edited of [false,true]) test('04 kosongkan buffer saat draf berganti, edit suara ' + edited, async ({ page, baseURL }) => {
  await load(page,baseURL);
  await click(page,'Proses'); await click(page,'Jadwal');
  await click(page,'Arif 01'); await expect(button(page,'Arif 01')).toHaveAttribute('aria-pressed','true');
  await click(page,'15 Des 2026'); await expect(button(page,'15 Des 2026')).toHaveAttribute('aria-pressed','true');
  await page.locator('.badge').click({ delay: 32 });
  const input = page.getByLabel('Perintah sintetis');
  if (edited) {
    const mic = await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
    await page.mouse.up(); await page.evaluate(() => window.demo.end('batal'));
    await expect(mic).toHaveAttribute('data-phase','final');
  }
  await input.fill(edited ? 'batal.' : 'batal');
  await expect(button(page,'Proses')).toBeEnabled();
  await click(page,'Jawaban'); await click(page,'Draf baru');
  await page.locator('.badge').click({ delay: 32 });
  await expect(input).toHaveValue(''); await expect(button(page,'Proses')).toBeDisabled();
  await input.fill('Arif 02'); await click(page,'Proses'); await click(page,'Jadwal');
  await expect(button(page,'Arif 02')).toHaveAttribute('aria-pressed','true');
});
for (const mode of ['confirm','deny','release']) test('05 aktivasi ' + mode, async ({ page, baseURL }) => {
  await load(page,baseURL);
  await page.evaluate(() => { window.demo.activation = 'wait'; });
  const mic = await down(page);
  await expect(mic).toHaveAttribute('data-phase','activating');
  await expect(button(page,'Proses')).toBeDisabled();
  if (mode === 'confirm') {
    await page.evaluate(() => window.demo.confirm());
    await expect(mic).toHaveAttribute('data-phase','recording');
    await page.mouse.up(); await page.evaluate(() => window.demo.end('jam 16'));
    await expect(mic).toHaveAttribute('data-phase','final');
  } else {
    if (mode === 'deny') await page.evaluate(() => window.demo.deny());
    await page.mouse.up(); await page.evaluate(() => window.demo.confirm());
    await expect(mic).toHaveAttribute('data-phase','failed');
    await expect(button(page,'Proses')).toBeDisabled();
    await page.getByLabel('Perintah sintetis').fill('jam 16');
    await expect(button(page,'Proses')).toBeEnabled();
  }
});
test('R4 navigasi, pilihan sah dan dua klik terpisah untuk bukti', async ({ page, baseURL }) => {
  const rail = await load(page,baseURL);
  await click(page,'Proses');
  await expect(button(page,'Jadwal')).toBeVisible();
  await click(page,'Jadwal'); await expect(rail.locator('strong')).toContainText('D1 v1');
  await click(page,'Arif 01'); await expect(rail.locator('strong')).toContainText('D1 v2');
  await click(page,'15 Des 2026'); await expect(rail.locator('strong')).toContainText('D1 v3');
  await click(page,'Tinjau');
  const paper = rail.locator('.paper');
  await expect(paper).toContainText('SIMULASI');
  let body = await paper.textContent();
  for (let i = 0; i < 20 && await button(page,'Lanjut').count(); ++i) {
    await click(page,'Lanjut'); body += await paper.textContent();
  }
  expect(body).toContain('ARIF-DEMO-01'); expect(body).toContain('15 Desember 2026');
  expect(body).toContain('Terima kasih.');
  const allow = button(page,'Izinkan sekali'), commit = button(page,'Buat bukti SIMULASI');
  await allow.dispatchEvent('click', { bubbles: true, button: 0, detail: 1 });
  await expect(commit).toHaveCount(0); await click(page,'Izinkan sekali');
  await expect(commit).toBeEnabled();
  await commit.dispatchEvent('click', { bubbles: true, button: 0, detail: 1 });
  await expect(commit).toBeEnabled();
  await click(page,'Buat bukti SIMULASI');
  const undo = page.locator('[data-action=undo]');
  await expect(undo).toHaveCount(1); await undo.click({ delay: 32 });
  await expect(undo).toHaveCount(0);
  await expect(page.getByText('Dibatalkan',{ exact: true })).toHaveCount(1);
});


test('kehilangan capture tanpa gerakan dan hasil tertunda', async ({page,baseURL})=>{
  await load(page,baseURL);
  const mic=button(page,'Tahan bicara');
  await mic.evaluate(el=>el.addEventListener('pointerdown', e=>{ window.demo.id=e.pointerId; },{once:true}));
  await down(page);
  await expect(mic).toHaveAttribute('data-phase','recording');
  await mic.evaluate(el=>{window.demo.late=window.demo.current.onresult;el.releasePointerCapture(window.demo.id);});
  await expect(mic).toHaveAttribute('data-phase','failed',{timeout:1200});
  expect(await page.evaluate(()=>window.demo.aborts)).toBe(1);
  await page.evaluate(()=>window.demo.late({results:[{isFinal:true,0:{transcript:'batal'}}]}));
  await page.mouse.up();
  await expect(button(page,'Proses')).toBeDisabled();
  await expect(page.getByLabel('Perintah sintetis')).toHaveValue('');
});
