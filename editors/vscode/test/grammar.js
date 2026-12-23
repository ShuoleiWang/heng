// 语法着色的测试：逐个核对记号的分类；再把仓库里全部 .heng 文件过一遍，确认字符串和括号没有配错。
const fs = require('fs'), path = require('path'), assert = require('assert');
const vsctm = require('vscode-textmate'), oniguruma = require('vscode-oniguruma');

const root = path.join(__dirname, '../../..');
const wasm = fs.readFileSync(path.join(path.dirname(require.resolve('vscode-oniguruma')), 'onig.wasm'));
const cases = [
  ['let x: int = 0x1F_u8 + 1_000.5e3 # 注', { let: 'storage.type', x: 'variable', int: 'support.type', '0x1F_u8': 'numeric', '1_000.5e3': 'numeric', 注: 'comment.line.number-sign' }],
  ['## 文档', { 文档: 'comment.line.documentation' }],
  ['fn 面积[T: Show](mut 甲: List[T]) -> str?:', { fn: 'storage.type.function', 面积: 'entity.name.function', mut: 'storage.modifier', List: 'entity.name.type', '->': 'arrow', str: 'support.type', '?': 'operator.error' }],
  ['    let s = f"和 {a + b[0]:>8.2} {{x}} {d["k"]} {f"{y}"}\\n"', { 和: 'string.interpolated', a: 'meta.interpolation', '>8.2': 'constant.other.format', '{{': 'escape', k: 'string.quoted.double', y: 'meta.interpolation', '\\n': 'escape' }],
  ['x.map(v => v +% 1).go()', { map: 'function.call', '=>': 'arrow', '+%': 'keyword.operator', go: 'function.call' }],
  ['let c = \'\\u{4f60}\'; r"\\d+"', { '\\u{4f60}': 'escape', '\\d+': 'string.quoted.raw' }],
  ['r"""a "b" \\d""" + x', { 'a "b" \\d': 'string.quoted.raw', x: 'variable.other' }],
  ['@track_caller', { track_caller: 'decorator' }],
  ['from std.fs import read as r', { from: 'keyword.control.import', 'std.fs': 'namespace', import: 'keyword.control.import', as: 'operator.word' }],
  ['test "说明":', { test: 'storage.type.test', 说明: 'string.quoted' }],
  ['from_x(test, type)', { from_x: 'function.call', test: 'variable.other', type: 'variable.other' }],
  ['let (a, b) = if x not in y: 1 else: None', { if: 'keyword.control', not: 'operator.word', None: 'constant.language' }],
];

(async () => {
  await oniguruma.loadWASM(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));
  const reg = new vsctm.Registry({
    onigLib: Promise.resolve({ createOnigScanner: p => new oniguruma.OnigScanner(p), createOnigString: s => new oniguruma.OnigString(s) }),
    loadGrammar: async s => s === 'source.heng' ? vsctm.parseRawGrammar(fs.readFileSync(path.join(__dirname, '../syntaxes/heng.tmLanguage.json'), 'utf8'), 'heng.json') : null,
  });
  const g = await reg.loadGrammar('source.heng');
  for (const [line, want] of cases) {
    const toks = g.tokenizeLine(line, vsctm.INITIAL).tokens.map(t => [line.slice(t.startIndex, t.endIndex), t.scopes.join(' ')]);
    for (const [text, scope] of Object.entries(want)) {
      const hit = toks.find(t => t[0].trim() === text && t[1].includes(scope));
      assert(hit, `${line}\n  「${text}」应为 ${scope}，实际：\n${toks.map(t => `    ${JSON.stringify(t[0])} ${t[1]}`).join('\n')}`);
    }
  }
  let n = 0, lines = 0;
  const walk = d => { for (const e of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, e.name); if (e.isDirectory()) walk(p); else if (p.endsWith('.heng') && !p.includes(`${path.sep}fail${path.sep}`)) file(p); } };
  const file = p => {
    let st = vsctm.INITIAL;
    const src = fs.readFileSync(p, 'utf8').split('\n');
    src.forEach((l, i) => { const r = g.tokenizeLine(l, st); st = r.ruleStack; assert(!r.tokens.some(t => t.scopes.some(s => s.startsWith('invalid'))), `${p}:${i + 1} 有不认识的转义：${l}`); });
    assert.equal(st.depth, 1, `${p}：文件结束时还有没闭合的字符串或括号`);
    n++; lines += src.length;
  };
  for (const d of ['std', 'tests', 'bench', 'examples']) if (fs.existsSync(path.join(root, d))) walk(path.join(root, d));
  console.log(`通过：${cases.length} 组记号，${n} 个文件共 ${lines} 行`);
})().catch(e => { console.error(e.message ?? e); process.exit(1); });
