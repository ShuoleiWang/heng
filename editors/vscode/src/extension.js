// 衡语言的 VS Code 扩展：启动语言服务器和调试器，提供运行、测试命令。
// 分析全部由 `heng lsp` 完成，这里只负责把编辑器和它接起来。
const vscode = require('vscode');
const path = require('path');
const fs = require('fs');
const { spawn, execFile } = require('child_process');
const { LanguageClient, State } = require('vscode-languageclient/node');

const zh = () => { const l = config().get('language'); return l === 'auto' || !l ? vscode.env.language.toLowerCase().startsWith('zh') : l === 'zh'; };
const tr = (en, cn) => zh() ? cn : en;
const config = () => vscode.workspace.getConfiguration('heng');

let client, status, output;

/** `heng` 程序的位置 */
function heng() {
  let p = config().get('path') || 'heng';
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? '';
  p = p.replace('${workspaceFolder}', folder).replace(/^~(?=\/)/, process.env.HOME ?? '~');
  return p.includes('/') && !path.isAbsolute(p) && folder ? path.join(folder, p) : p;
}
function environment() { return { ...process.env, HENG_LANG: zh() ? 'zh' : 'en' }; }
/** 含有 heng.toml 的上级目录 */
function packageRoot(file) {
  for (let d = path.dirname(file); ; d = path.dirname(d)) {
    if (fs.existsSync(path.join(d, 'heng.toml'))) return d;
    if (d === path.dirname(d)) return undefined;
  }
}
/** 编译哪里：包里 src/ 下的文件 → 整个包，其余 → 文件本身 */
function targetOf(file) {
  const root = packageRoot(file);
  return root && file.startsWith(path.join(root, 'src') + path.sep) ? { target: root, root } : { target: file, root: root ?? path.dirname(file) };
}
/** 命令可以来自代码上方的按钮（带参数）、编辑器标题栏（带 Uri）或命令面板 */
function here(arg) {
  if (arg?.target) return arg;
  const file = (arg instanceof vscode.Uri ? arg : vscode.window.activeTextEditor?.document.uri)?.fsPath;
  if (file?.endsWith('.heng')) return targetOf(file);
  const folder = vscode.workspace.workspaceFolders?.map(f => f.uri.fsPath).find(f => fs.existsSync(path.join(f, 'heng.toml')));
  return folder ? { target: folder, root: folder } : undefined;
}

// ------------------------------------------------------------ 语言服务器

async function start() {
  const command = heng();
  const ok = await new Promise(r => execFile(command, ['--version'], { env: environment() }, e => r(!e)));
  if (!ok) {
    state(tr(`cannot run \`${command}\``, `无法运行 \`${command}\``), vscode.LanguageStatusSeverity.Error);
    const set = tr('Open settings', '打开设置'), again = tr('Try again', '重试');
    // 不等待回答：在此期间设置改了会自动重试
    vscode.window.showErrorMessage(tr(`Cannot run \`${command}\`. Install Heng, or set \`heng.path\` to the program.`, `无法运行 \`${command}\`。请先安装衡，或在设置 \`heng.path\` 里填写它的位置。`), set, again).then(pick => {
      if (pick === set) vscode.commands.executeCommand('workbench.action.openSettings', 'heng.path');
      if (pick === again) restart();
    });
    return;
  }
  client = new LanguageClient('heng', '衡', { command, args: ['lsp'], options: { env: environment() } }, {
    documentSelector: [{ scheme: 'file', language: 'heng' }, { scheme: 'file', pattern: '**/heng.toml' }],
    initializationOptions: options(),
    outputChannel: output,
  });
  client.onDidChangeState(e => {
    if (e.newState === State.Running) state(tr('language server is running', '语言服务器正在运行'));
    else if (e.newState === State.Starting) state(tr('language server is starting', '语言服务器正在启动'), undefined, true);
    else state(tr('language server has stopped', '语言服务器已停止'), vscode.LanguageStatusSeverity.Error);
  });
  await client.start();
}
function state(text, severity, busy) { status.text = text; status.severity = severity ?? vscode.LanguageStatusSeverity.Information; status.busy = !!busy; }
function options() { const c = config(); return { language: c.get('language'), inlayHints: c.get('inlayHints') }; }
/** 启动、停止排队执行：连续改几次设置也只有一个服务器 */
let queue = Promise.resolve(), asked = 0;
function restart() {
  const mine = ++asked;
  return queue = queue.then(async () => {
    if (mine !== asked) return; // 后面还有一次，由它来做
    const c = client;
    client = undefined;
    try { await c?.stop(); } catch { /* 已经退出 */ }
    try { await start(); } catch (e) { output.appendLine(String(e)); }
  });
}

// ------------------------------------------------------------ 任务：运行、检查、测试

function task(command, args, name, scope, cwd) {
  const t = new vscode.Task({ type: 'heng', command, args }, scope ?? vscode.TaskScope.Workspace, name, '衡', new vscode.ProcessExecution(heng(), [command, ...args], { cwd, env: { HENG_LANG: zh() ? 'zh' : 'en' } }), '$heng');
  t.presentationOptions = { reveal: vscode.TaskRevealKind.Always, panel: vscode.TaskPanelKind.Dedicated, clear: true, focus: command === 'run', showReuseMessage: false };
  if (command === 'build' || command === 'check') t.group = vscode.TaskGroup.Build;
  if (command === 'test') t.group = vscode.TaskGroup.Test;
  return t;
}
const taskProvider = {
  provideTasks() {
    return (vscode.workspace.workspaceFolders ?? []).filter(f => fs.existsSync(path.join(f.uri.fsPath, 'heng.toml'))).flatMap(f =>
      ['run', 'build', 'check', 'test'].map(c => task(c, [], `heng ${c}`, f, f.uri.fsPath)));
  },
  resolveTask(t) {
    const d = t.definition;
    return d.command ? new vscode.Task(d, t.scope ?? vscode.TaskScope.Workspace, t.name, '衡', new vscode.ProcessExecution(heng(), [d.command, ...(d.args ?? [])], { env: { HENG_LANG: zh() ? 'zh' : 'en' } }), '$heng') : undefined;
  },
};
async function run(arg) {
  const h = here(arg);
  if (!h) return vscode.window.showInformationMessage(tr('Open a .heng file first.', '请先打开一个 .heng 文件。'));
  await vscode.workspace.saveAll(false);
  const name = path.basename(h.target);
  await vscode.tasks.executeTask(task('run', [h.target, ...(config().get('release') ? ['--release'] : [])], tr(`run ${name}`, `运行 ${name}`), undefined, h.root));
}
async function debug(arg) {
  const h = here(arg);
  if (!h) return vscode.window.showInformationMessage(tr('Open a .heng file first.', '请先打开一个 .heng 文件。'));
  await vscode.workspace.saveAll(false);
  const name = h.test ?? path.basename(h.target);
  // 测试按名字查找；库里的测试在整个包里
  await vscode.debug.startDebugging(vscode.workspace.getWorkspaceFolder(vscode.Uri.file(h.target)), { type: 'heng', request: 'launch', name: tr(`debug ${name}`, `调试 ${name}`), program: h.target, cwd: h.root, ...(h.test ? { test: h.test } : {}) });
}

// ------------------------------------------------------------ 调试

const debugConfig = {
  resolveDebugConfiguration(folder, c) {
    // 没有 launch.json 时按 F5
    if (!c.type && !c.request) {
      const h = here();
      if (!h) return undefined;
      return { type: 'heng', request: 'launch', name: tr('Debug', '调试'), program: h.target, cwd: h.root };
    }
    return c;
  },
  resolveDebugConfigurationWithSubstitutedVariables(folder, c) {
    c.program ??= here()?.target;
    if (c.program && !path.isAbsolute(c.program) && folder) c.program = path.join(folder.uri.fsPath, c.program);
    // 包里的模块：调试整个包
    if (c.program?.endsWith('.heng') && !c.test) c.program = targetOf(c.program).target;
    if (!c.program) { vscode.window.showErrorMessage(tr('Set `program` in launch.json.', '请在 launch.json 里填写 `program`。')); return undefined; }
    return c;
  },
};
const debugAdapter = { createDebugAdapterDescriptor: () => new vscode.DebugAdapterExecutable(heng(), ['dap'], { env: environment() }) };

// ------------------------------------------------------------ 测试面板

/** 运行 `heng test --json`，每得到一行就处理一行 */
function testProcess(args, cwd, line, token) {
  return new Promise(done => {
    const p = spawn(heng(), ['test', ...args, '--json'], { cwd, env: environment() });
    let rest = '', err = '';
    token?.onCancellationRequested(() => p.kill());
    p.stdout.setEncoding('utf8').on('data', d => { const v = (rest + d).split('\n'); rest = v.pop(); for (const l of v) if (l) line(JSON.parse(l)); });
    p.stderr.setEncoding('utf8').on('data', d => { err += d; });
    p.on('error', e => done(e.message));
    p.on('close', () => done(err));
  });
}
function testing(context) {
  const tests = vscode.tests.createTestController('heng', '衡');
  const data = new WeakMap(); // TestItem → { root, target, name? }
  const files = new Map();
  /** 从大纲里找出 `test "…":` */
  function update(doc) {
    if (doc.languageId !== 'heng' || doc.uri.scheme !== 'file') return;
    const found = [...doc.getText().matchAll(/^test[ \t]+"((?:[^"\\\n]|\\.)*)"/gm)];
    const id = doc.uri.toString();
    if (!found.length) { tests.items.delete(id); files.delete(id); return; }
    let item = files.get(id);
    if (!item) { item = tests.createTestItem(id, vscode.workspace.asRelativePath(doc.uri), doc.uri); files.set(id, item); tests.items.add(item); }
    data.set(item, { ...targetOf(doc.uri.fsPath), file: doc.uri.fsPath });
    item.children.replace(found.map(m => {
      const name = m[1].replace(/\\(.)/g, '$1');
      const t = tests.createTestItem(`${id}#${name}`, name, doc.uri);
      const at = doc.positionAt(m.index);
      t.range = new vscode.Range(at, doc.lineAt(at).range.end);
      data.set(t, { ...targetOf(doc.uri.fsPath), file: doc.uri.fsPath, name });
      return t;
    }));
  }
  async function scan() { for (const f of await vscode.workspace.findFiles('**/*.heng', '**/{target,node_modules,.*}/**', 2000)) { try { update(await vscode.workspace.openTextDocument(f)); } catch { /* 读不了的文件 */ } } }
  tests.resolveHandler = item => item ? undefined : scan();
  tests.refreshHandler = scan;

  async function execute(request, token) {
    await vscode.workspace.saveAll(false);
    const run = tests.createTestRun(request);
    const skip = new Set(request.exclude ?? []);
    const leaves = [];
    const walk = i => { if (skip.has(i)) return; if (i.children.size) i.children.forEach(walk); else if (data.get(i)?.name) leaves.push(i); };
    if (request.include) request.include.forEach(walk); else tests.items.forEach(walk);
    leaves.forEach(i => run.enqueued(i));
    // 同一个编译目标只编译一次
    const groups = new Map();
    for (const i of leaves) { const d = data.get(i); if (!groups.has(d.target)) groups.set(d.target, []); groups.get(d.target).push(i); }
    for (const [target, items] of groups) {
      if (token.isCancellationRequested) break;
      items.forEach(i => run.started(i));
      const left = new Set(items);
      const key = (f, n) => `${f}#${n}`;
      const byName = new Map(items.map(i => [key(data.get(i).file, data.get(i).name), i]));
      const args = items.length === 1 ? [target, '--exact', '--filter', data.get(items[0]).name] : [target];
      const err = await testProcess(args, data.get(items[0]).root, m => {
        if (m.event === 'error') { const text = new vscode.TestMessage(m.message); left.forEach(i => run.errored(i, text)); left.clear(); return; }
        const i = byName.get(key(m.file, m.name));
        if (m.event !== 'result' || !i || !left.delete(i)) return;
        if (m.output) run.appendOutput(m.output.replace(/\r?\n/g, '\r\n'), undefined, i);
        if (m.ok) return run.passed(i, m.ms);
        // `  文件:行:列` 形式的位置
        const text = new vscode.TestMessage(m.output.trim() || tr('failed', '失败'));
        const at = m.output.match(/([^\s:：]+\.heng):(\d+)(?::(\d+))?/);
        const file = at && (path.isAbsolute(at[1]) ? at[1] : path.join(data.get(i).root, at[1]));
        text.location = new vscode.Location(vscode.Uri.file(file && fs.existsSync(file) ? file : m.file), new vscode.Position((at && fs.existsSync(file) ? +at[2] : m.line) - 1, at && at[3] ? +at[3] - 1 : 0));
        run.failed(i, text, m.ms);
      }, token);
      left.forEach(i => err ? run.errored(i, new vscode.TestMessage(err)) : run.skipped(i));
    }
    run.end();
  }
  const runProfile = tests.createRunProfile(tr('Run', '运行'), vscode.TestRunProfileKind.Run, execute, true);
  tests.createRunProfile(tr('Debug', '调试'), vscode.TestRunProfileKind.Debug, async request => {
    const i = request.include?.[0];
    const d = i && data.get(i);
    if (!d?.name) return vscode.window.showInformationMessage(tr('Pick a single test to debug.', '请选择一个测试来调试。'));
    await debug({ target: d.target, root: d.root, test: d.name });
  }, true);
  context.subscriptions.push(tests,
    vscode.workspace.onDidOpenTextDocument(update), vscode.workspace.onDidSaveTextDocument(update),
    vscode.workspace.onDidDeleteFiles(e => e.files.forEach(f => { tests.items.delete(f.toString()); files.delete(f.toString()); })));
  vscode.workspace.textDocuments.forEach(update);
  /** 代码上方的“运行测试”、命令面板的“运行全部测试” */
  return async arg => {
    if (!files.size) await scan();
    let include;
    if (arg?.test) { files.forEach(f => f.children.forEach(t => { const d = data.get(t); if (d.name === arg.test && d.target === arg.target) include = [t]; })); }
    await execute(new vscode.TestRunRequest(include, undefined, runProfile), new vscode.CancellationTokenSource().token);
  };
}

async function newPackage() {
  const parent = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, openLabel: tr('Create here', '建在这里') });
  if (!parent) return;
  const name = await vscode.window.showInputBox({ prompt: tr('Package name', '包名'), validateInput: s => /^[a-z][a-z0-9_]*$/.test(s) ? undefined : tr('lower-case letters, digits and _', '小写字母、数字和 _') });
  if (!name) return;
  execFile(heng(), ['new', name], { cwd: parent[0].fsPath, env: environment() }, (e, out, err) => {
    if (e) return vscode.window.showErrorMessage(err || e.message);
    vscode.commands.executeCommand('vscode.openFolder', vscode.Uri.joinPath(parent[0], name));
  });
}

exports.activate = async context => {
  output = vscode.window.createOutputChannel('衡');
  status = vscode.languages.createLanguageStatusItem('heng', { language: 'heng' });
  status.name = '衡';
  status.command = { command: 'heng.restart', title: tr('Restart', '重新启动') };
  const test = testing(context);
  context.subscriptions.push(output, status,
    vscode.commands.registerCommand('heng.run', run),
    vscode.commands.registerCommand('heng.debug', debug),
    vscode.commands.registerCommand('heng.test', test),
    vscode.commands.registerCommand('heng.new', newPackage),
    vscode.commands.registerCommand('heng.restart', restart),
    vscode.tasks.registerTaskProvider('heng', taskProvider),
    vscode.debug.registerDebugConfigurationProvider('heng', debugConfig),
    vscode.debug.registerDebugAdapterDescriptorFactory('heng', debugAdapter),
    vscode.workspace.onDidChangeConfiguration(e => { if (e.affectsConfiguration('heng.path') || e.affectsConfiguration('heng.language')) restart();
      else if (e.affectsConfiguration('heng') && client?.state === State.Running) client.sendNotification('workspace/didChangeConfiguration', { settings: { heng: options() } }).catch(() => {});
    }));
  await restart();
};
exports.deactivate = () => client?.stop();
