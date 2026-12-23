// 横幅、四格图、速度图、社交预览图。用法：node art.js <输出目录>（需要 Playwright）
const { chromium } = require('playwright'), path = require('path'), out = process.argv[2];
(async () => {
  const b = await chromium.launch(), p = await b.newPage({ viewport: { width: 1320, height: 900 }, deviceScaleFactor: 2 });
  const jobs = ['zh', 'en'].flatMap(l => [['banner', l], ['social', l], ['speed', l], ['board', l], ['board', l, 'dark']]);
  for (const [kind, lang, theme] of jobs) {
    await p.goto(`file://${__dirname}/art.html?kind=${kind}&lang=${lang}&theme=${theme || 'light'}`);
    await p.evaluate(() => document.fonts.ready); await p.waitForTimeout(350);
    await p.locator('.art').screenshot({ path: path.join(out, `${kind}-${lang}${theme ? '-' + theme : ''}.png`), omitBackground: true });
  }
  await p.setViewportSize({ width: 256, height: 256 });
  await p.setContent('<body style="margin:0"><img style="width:128px;display:block" src="data:image/svg+xml;base64,' + require('fs').readFileSync(path.join(__dirname, '../logo.svg')).toString('base64') + '">');
  await p.locator('img').screenshot({ path: path.join(out, 'logo.png'), omitBackground: true });
  await b.close();
})();
