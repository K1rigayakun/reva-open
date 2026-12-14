import { test, expect } from '@playwright/test';
test.use({ viewport: { width: 880, height: 64 }, hasTouch: true });
const button = (page, name) => page.getByRole('button', { name, exact: true });
async function open(page, baseURL) {
  const url = new URL('/tests/voice/bar.html', baseURL);
  if (!['localhost','127.0.0.1'].includes(url.hostname)) throw Error('fixture lokal');
  await page.route('**/*', route => new URL(route.request().url()).origin === url.origin ? route.continue() : route.abort());
  await page.goto(url.href);
  await page.waitForFunction(() => !!window.demo?.mount);
  await page.evaluate(() => window.demo.mount());
  await button(page, 'Rapat Pak Arif').click({delay:32});
}
for (const scale of [1, 1.25, 1.5, 1.75, 2]) {
  test.describe('DPR ' + scale, () => {
    test.use({ deviceScaleFactor: scale });
    test('sudut, margin dan sisi luar DOM', async ({ page, baseURL }) => {
      await open(page, baseURL);
      const misses = await page.locator('[data-region-id=main]').evaluate((node, scale) => {
        const { left, top, right, bottom } = node.getBoundingClientRect();
        const d = 0.5 / scale;
        const xs = [left-d,left+d,left+2,(left+right)/2,right-2,right-d,right+d];
        const ys = [top-d,top+d,top+2,(top+bottom)/2,bottom-2,bottom-d,bottom+d];
        const bad = [];
        if (devicePixelRatio !== scale || innerWidth !== 880 || innerHeight !== 64) bad.push('klien');
        if (scale === 1 && [left,top,right,bottom].join() !== '25,3,855,37') bad.push('batas');
        for (const x of xs) for (const y of ys) {
          const hit = node.contains(document.elementFromPoint(x, y));
          if (hit !== (x >= left && x < right && y >= top && y < bottom)) bad.push([x,y]);
        }
        return bad;
      }, scale);
      expect(misses).toEqual([]);
    });
  });
}
const click = (page, name) => button(page, name).click({delay:32});
const action = (page, kind) => page.locator('[data-action=' + kind + ']');
async function rejectSynthetic(page, kind) {
  const control = action(page, kind);
  await expect(control).toBeEnabled();
  await control.dispatchEvent('click', { bubbles: true, button: 0, detail: 1 });
  await expect(control).toBeEnabled();
}
async function schedule(page, baseURL) {
  await open(page, baseURL);
  for (const name of ['Proses','Jadwal','Arif 01','15 Des 2026']) await click(page, name);
}
async function readDraft(page) {
  const paper = page.locator('.paper');
  await expect(paper).toContainText('SIMULASI');
  let body = await paper.textContent();
  for (let n = 0; n < 20 && await button(page, 'Lanjut').count(); n++) {
    await click(page, 'Lanjut');
    body += await paper.textContent();
  }
  await expect(button(page, 'Izinkan sekali')).toBeEnabled();
  expect(body).toContain('Selamat siang, Pak Arif.');
  expect(body).toContain('Terima kasih.');
  return body;
}
async function preview(page, baseURL) {
  await schedule(page, baseURL); await click(page, 'Tinjau');
  return readDraft(page);
}
const menu = page => page.locator('.badge').click({delay:32});
const proof = page => page.getByText(/^SIM-\d+ .*ARIF-DEMO-01/);
test('R3-09 VC12 izin saja tidak membuat bukti', async ({ page, baseURL }) => {
  await preview(page, baseURL);
  await click(page, 'Izinkan sekali'); await click(page, 'Bukti');
  await expect(page.getByText('Diizinkan', { exact: true })).toBeVisible();
  await expect(proof(page)).toHaveCount(0); await expect(action(page,'undo')).toHaveCount(0);
});
test('R3-09 klik sintetis ditahan, dua klik sah, satu bukti dan satu pembatalan', async ({ page, baseURL }) => {
  await preview(page, baseURL); await rejectSynthetic(page, 'allow');
  await expect(action(page, 'commit')).toHaveCount(0);
  await click(page, 'Izinkan sekali'); await rejectSynthetic(page, 'commit');
  await click(page, 'Buat bukti SIMULASI'); await expect(proof(page)).toHaveCount(1);
  await expect(action(page, 'commit')).toHaveCount(0); await rejectSynthetic(page, 'undo');
  await action(page, 'undo').click({delay:32}); await expect(action(page, 'undo')).toHaveCount(0);
  await expect(page.getByText('Dibatalkan', { exact: true })).toHaveCount(1);
  await expect(proof(page)).toHaveCount(1);
});
test('R3-09 edit setelah izin memerlukan izin baru', async ({ page, baseURL }) => {
  await preview(page, baseURL);
  for (const name of ['Izinkan sekali','Edit','Isi contoh lain','Tinjau ulang']) await click(page, name);
  expect(await readDraft(page)).toContain('Evaluasi hasil demo.');
  await expect(action(page, 'commit')).toHaveCount(0);
  await click(page,'Bukti'); await expect(proof(page)).toHaveCount(0);
  await expect(page.getByText(/G\d+ gugur\. Draf diedit\./)).toHaveCount(1);
});
test('R3-09 izin kedaluwarsa tanpa bukti', async ({ page, baseURL }) => {
  await page.clock.install({ time: 0 });
  await preview(page, baseURL); await click(page, 'Izinkan sekali');
  await expect(action(page,'commit')).toBeEnabled();
  await page.clock.fastForward(20250);
  await expect(page.getByText('Kedaluwarsa', { exact: true })).toBeVisible();
  await expect(action(page, 'commit')).toHaveCount(0);
  await click(page,'Bukti'); await expect(proof(page)).toHaveCount(0);
});
test('R3-01/02/07 versi tetap dan koreksi ambigu menahan pratinjau', async ({ page, baseURL }) => {
  const original = await preview(page, baseURL); await click(page,'Izinkan sekali');
  const command = async text => {
    await menu(page); await page.getByLabel('Perintah sintetis').fill(text); await click(page,'Proses');
  };
  await command('<b>2</b>'); await click(page,'Tinjau');
  expect(await readDraft(page)).toBe(original);
  await command('tunda sejam'); await click(page,'Tinjau');
  await expect(page.getByText('Klarifikasi', { exact: true })).toBeVisible();
  await command('ubah ke Selasa dan ganti ke Arif 02'); await click(page,'Jadwal');
  for (const name of ['Arif 01','15 Des 2026','14.00 WIB']) await expect(button(page,name)).toHaveAttribute('aria-pressed','false');
  await click(page,'16.00 WIB'); await click(page,'Tinjau');
  await expect(page.getByText('Klarifikasi', { exact: true })).toBeVisible();
  await expect(page.locator('.paper')).toHaveCount(0);
});
test('R3-08 rujukan tunggal langsung membuka isi dan meminta izin lagi', async ({ page, baseURL }) => {
  const body = await preview(page, baseURL);
  await click(page,'Izinkan sekali'); await menu(page);
  await page.getByLabel('Perintah sintetis').fill('Yang tadi, tampilkan lagi drafnya.');
  await click(page,'Proses'); expect(await readDraft(page)).toBe(body);
  await expect(action(page,'commit')).toHaveCount(0);
});
for (const mode of ['wait','available']) {
  test('R3-03 tombol utama lepas sebelum tengah ' + mode, async ({ page, baseURL }) => {
    await open(page, baseURL);
    await page.evaluate(mode => window.demo.answer = mode, mode);
    const mic = await down(page);
    await expect(mic).toHaveAttribute('data-phase', mode === 'wait' ? 'checking' : 'recording');
    await page.mouse.down({ button: 'middle' });
    await page.mouse.up({ button: 'left' });
    await expect(mic).toHaveAttribute('data-phase','failed');
    if (mode === 'wait') await page.evaluate(() => window.demo.resolve('available'));
    const count = mode === 'wait' ? 0 : 1;
    expect(await page.evaluate(() => [window.demo.starts,window.demo.aborts])).toEqual([count,count]);
    await page.mouse.up({ button: 'middle' }); await expect(button(page,'Proses')).toBeDisabled();
  });
}
test('R3-03 kehilangan fokus tombol membatalkan rekaman', async ({ page, baseURL }) => {
  await open(page,baseURL); await button(page,'Tahan bicara').focus();
  const mic = await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await mic.evaluate(el => el.blur()); await expect(mic).toHaveAttribute('data-phase','failed');
  expect(await page.evaluate(() => window.demo.aborts)).toBe(1); await page.mouse.up();
});
async function dictated(page, text) {
  const mic = await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await page.mouse.up(); await page.evaluate(text => window.demo.end(text), text);
  await expect(mic).toHaveAttribute('data-phase','final');
  await expect(page.getByLabel('Perintah sintetis')).toHaveValue(text);
}
test('R3-04 final hanya bisa diproses sekali sebelum perubahan konteks', async ({ page, baseURL }) => {
  await schedule(page, baseURL); await menu(page);
  await dictated(page,'jam 14'); await click(page,'Jawaban'); await click(page,'Jadwal');
  await click(page,'16.00 WIB'); await menu(page);
  await expect(button(page,'Proses')).toBeDisabled(); await expect(page.getByLabel('Perintah sintetis')).toHaveValue('');
  await click(page,'Jawaban'); await click(page,'Tinjau'); expect(await readDraft(page)).toContain('16.00-16.30');
  await menu(page); await dictated(page,'batal'); await click(page,'Jawaban'); await click(page,'Draf baru');
  await menu(page); await expect(button(page,'Proses')).toBeDisabled();
  await dictated(page,'Arif 02'); await click(page,'Proses'); await click(page,'Jadwal');
  await expect(button(page,'Arif 02')).toHaveAttribute('aria-pressed','true');
  await menu(page); await expect(button(page,'Proses')).toBeDisabled();
});
test('R3-05 resize saat menahan, publikasi sah dan karantina R7 berakhir tanpa resize kedua', async ({ page, baseURL }) => {
  await open(page,baseURL);
  const rail = page.locator('[data-region-id=main]');
  const position = () => rail.evaluate(el => el.style.left);
  const old = await position();
  const mic = await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await page.setViewportSize({ width: 920, height: 64 });
  await expect.poll(position).not.toBe(old);
  await expect(rail).toHaveJSProperty('inert',false);
  await expect(mic).toHaveAttribute('data-phase','failed');
  await expect(button(page,'Proses')).toBeDisabled();
  expect(await page.evaluate(() => window.demo.aborts)).toBe(1);
  await page.mouse.move(2,55); await page.mouse.up();
  await dictated(page,'jam 16'); await expect(button(page,'Proses')).toBeEnabled();
});
test('R3-06 kegagalan audio dan listener tetap terlihat setelah unmount', async ({ page, baseURL }) => {
  await open(page,baseURL);
  const mic = await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await page.evaluate(async () => { window.demo.broken = true; await window.demo.close(); });
  await expect(mic).toHaveCount(0);
  const reports = () => page.evaluate(() => window.demo.teardownReports());
  await expect.poll(reports).toEqual([{ id: 1, audio: 'unknown', region: 'unknown', pending: false }]);
  expect(await page.evaluate(() => [window.demo.aborts,window.demo.stops])).toEqual([1,1]);
  await page.mouse.up();
  expect(await page.evaluate(() => window.demo.acknowledgeTeardown(1))).toBe(true);
  expect(await reports()).toEqual([]);
});
async function down(page) {
  const mic = button(page, 'Tahan bicara');
  await mic.hover(); await page.mouse.down();
  return mic;
}
test('gate DOM, transkrip usang, pelepasan di luar, kosong, ketik dan unmount', async ({ page, baseURL }) => {
  await open(page, baseURL);
  const input = page.getByLabel('Perintah sintetis'), process = button(page, 'Proses');
  await expect(process).toBeEnabled();
  await page.evaluate(() => window.demo.answer = 'wait');
  const mic = await down(page);
  await expect(mic).toHaveAttribute('data-phase','checking'); await expect(process).toBeDisabled();
  await expect(input).toHaveValue('');
  await page.evaluate(() => window.demo.resolve('available'));
  await expect(mic).toHaveAttribute('data-phase','recording'); await expect(process).toBeDisabled();
  await page.mouse.move(2,55); await page.mouse.up();
  await expect(mic).toHaveAttribute('data-phase','finishing'); await expect(process).toBeDisabled();
  await page.evaluate(() => window.demo.end('jam 16'));
  await expect(input).toHaveValue('jam 16'); await expect(process).toBeEnabled();
  await page.evaluate(() => window.demo.answer = 'available');
  await down(page); await page.mouse.up(); await page.evaluate(() => window.demo.end(''));
  await expect(process).toBeDisabled(); await expect(input).toHaveValue('');
  await page.evaluate(() => window.demo.answer = 'downloadable');
  await down(page); await page.mouse.up();
  await expect(mic).toHaveAttribute('data-phase','failed'); await expect(process).toBeDisabled();
  await input.fill('jam 16'); await expect(process).toBeEnabled();
  await button(page, 'Contoh').click({delay:32}); await expect(process).toBeEnabled();
  await page.evaluate(() => window.demo.answer = 'available');
  await down(page); await page.evaluate(() => window.dispatchEvent(new Event('blur'))); await page.mouse.up();
  await expect(process).toBeDisabled(); await down(page); await page.evaluate(() => window.demo.close());
  expect(await page.evaluate(() => [window.demo.starts,window.demo.stops,window.demo.aborts])).toEqual([4,2,2]);
  await page.mouse.up();
});
test('dua pointer mengarantina pemeriksaan dan rekaman serta membebaskan tahan berikutnya', async ({ page, baseURL }) => {
  await open(page, baseURL);
  const mic = button(page, 'Tahan bicara');
  const { x, y, width, height } = await mic.boundingBox();
  const a = { x: x + width/2, y: y + height/2, id: 1 };
  const b = { x: a.x + 80, y: a.y, id: 2 };
  const cdp = await page.context().newCDPSession(page);
  const touch = (type, touchPoints) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints });
  for (const answer of ['wait','available']) {
    await page.evaluate(v => window.demo.answer = v, answer);
    await touch('touchStart',[a]);
    await expect(mic).toHaveAttribute('data-phase',answer === 'wait' ? 'checking' : 'recording');
    await touch('touchStart',[a,b]); await expect(mic).toHaveAttribute('data-phase','failed');
    if (answer === 'wait') await page.evaluate(() => window.demo.resolve('available'));
    await touch('touchEnd',[]);
    await expect(button(page,'Proses')).toBeDisabled();
  }
  expect(await page.evaluate(() => [window.demo.starts,window.demo.aborts])).toEqual([1,1]);
  await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await page.mouse.up(); await page.evaluate(() => window.demo.end('jam 16'));
  await expect(button(page,'Proses')).toBeEnabled();
});
test('capture hilang tanpa pointerup lalu bisa mulai lagi', async ({ page, baseURL }) => {
  await open(page, baseURL);
  const mic = button(page,'Tahan bicara');
  await mic.evaluate(el => el.addEventListener('pointerdown', e => window.demo.id = e.pointerId, { once: true }));
  await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await mic.evaluate(el => el.releasePointerCapture(window.demo.id));
  await page.mouse.move(4,50); await expect(mic).toHaveAttribute('data-phase','failed');
  await page.mouse.up(); await expect(button(page,'Proses')).toBeDisabled();
  await down(page); await expect(mic).toHaveAttribute('data-phase','recording');
  await page.mouse.up(); await page.evaluate(() => window.demo.end('jam 16'));
  await expect(button(page,'Proses')).toBeEnabled();
});
