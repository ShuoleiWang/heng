// 终端动图：运行真正的 heng，把输出逐帧画出来。用法：node cast.js <zh|en> <输出.gif>（需要 Playwright、ffmpeg，PATH 里要有 heng）
const { chromium } = require('playwright'), { execSync } = require('child_process'), fs = require('fs'), os = require('os'), path = require('path');
const [lang, out] = process.argv.slice(2), zh = lang == 'zh', T = (a, b) => zh ? a : b;
const dir = path.join(__dirname, 'cast', lang), tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'cast-'));
for (const f of fs.readdirSync(dir)) fs.copyFileSync(path.join(dir, f), path.join(tmp, f.replace('.py.txt', '.heng')));
const sh = c => { let r; try { r = execSync(`script -qec "${c}" /dev/null`, { cwd: tmp, env: { ...process.env, HENG_LANG: lang } }); } catch (e) { r = e.stdout; } return r.toString().replace(/\r/g, ''); };
const read = f => fs.readFileSync(path.join(tmp, f), 'utf8').trimEnd();
const py = read('shout.heng'), fixed = sh('heng check --fix shout.heng'), heng = read('shout.heng');
const ran = sh('heng run shout.heng'), bug = sh('heng check shop.heng'), cost = sh('heng cost names.heng');
(async () => {
  const b = await chromium.launch(), p = await b.newPage({ viewport: { width: 1280, height: 616 }, deviceScaleFactor: 2 });
  await p.goto('file://' + path.join(__dirname, 'cast.html')); await p.evaluate(() => document.fonts.ready);
  await p.evaluate(() => Promise.all(['400 20px "JetBrains Mono"', '700 20px "JetBrains Mono"', '400 20px "Noto Sans SC"', '900 30px "Noto Sans SC"'].map(f => document.fonts.load(f, '衡代价修复Heng'))));
  let list = '', n = 0;
  const frame = async (ms, scene, cap, fn, ...a) => {
    await p.evaluate(([scene, cap, fn, a]) => show({ scene, cap, html: eval(fn)(...a) }), [scene, cap, fn, a]);
    const f = path.join(tmp, `f${n++}.png`); await p.screenshot({ path: f }); list += `file '${f}'\nduration ${ms / 1000}\n`;
  };
  const type = async (text, scene, cap, fn, ...a) => { for (let i = 0; i <= text.length; i += 2) await frame(i ? 60 : 300, scene, cap, fn, ...a, text.slice(0, i)); await frame(350, scene, cap, fn, ...a, text); };
  const A = T('把一段 Python 贴进 .heng 文件', 'Paste some Python into a .heng file'), A2 = T('只有一种改法的，一条命令全改好', 'One command applies every unambiguous fix');
  const B = T('还在用的数据，不许清空', 'You cannot clear data that is still in use'), C = T('每一处分配和复制都看得见', 'Every allocation and every copy is visible');
  const rule = `'<div class="rule"></div>'`, fix = 'heng check --fix shout.heng', run = 'heng run shout.heng', chk = 'heng check shop.heng', cst = 'heng cost names.heng';
  // 每一屏最后的提示符后面接着输入下一条命令
  await frame(1400, 0, A, `c=>code(c)+${rule}+cmd('',1)`, py);
  await type(fix, 0, A, `(c,t)=>code(c)+${rule}+cmd(t,1)`, py);
  await frame(3600, 0, A2, `(c,o,t,r)=>code(c,o)+${rule}+cmd(t)+ansi(r)+cmd('',1)`, heng, py, fix, fixed);
  await type(run, 0, A2, `(c,f,r,t)=>code(c)+${rule}+cmd(f)+ansi(r)+cmd(t,1)`, heng, fix, fixed);
  const ranAll = `(c,f,r,g,s,t)=>code(c)+${rule}+cmd(f)+ansi(r)+cmd(g)+ansi(s)+cmd(t,1)`;
  await frame(2000, 0, A2, ranAll, heng, fix, fixed, run, ran, '');
  await type(chk, 0, A2, ranAll, heng, fix, fixed, run, ran);
  await frame(4800, 1, B, `(t,r)=>cmd(t)+ansi(r)+cmd('',1)`, chk, bug);
  await type(cst, 1, B, `(t,r,x)=>cmd(t)+ansi(r)+cmd(x,1)`, chk, bug);
  await frame(5600, 2, C, `(t,r)=>cmd(t)+ansi(r)+cmd('',1)`, cst, cost);
  await b.close();
  list += `file '${path.join(tmp, `f${n - 1}.png`)}'\n`;
  fs.writeFileSync(path.join(tmp, 'list'), list);
  execSync(`ffmpeg -v error -y -f concat -safe 0 -i ${tmp}/list -vf "split[a][b];[a]palettegen=max_colors=96:stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" -fps_mode vfr ${out}`);
  if (process.env.KEEP) execSync(`cp -r ${tmp} ${process.env.KEEP}`);
  fs.rmSync(tmp, { recursive: true }); console.log(n, 'frames', fs.statSync(out).size);
})();
