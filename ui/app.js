'use strict';
const $ = (id) => document.getElementById(id);
const all = (selector) => [...document.querySelectorAll(selector)];
const invoke = (name, data) => window.__TAURI__.core.invoke(name, data);
const icon = (name) => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const use = document.createElementNS(svg.namespaceURI, 'use');
  use.setAttribute('href', `#ico-${name}`);
  svg.setAttribute('aria-hidden', 'true');
  svg.append(use);
  return svg;
};
all('[data-icon]').forEach((el) => el.replaceWith(icon(el.dataset.icon)));
const scopes = { local: '本地端口', system: '系统代理', tun: 'TUN 虚拟网卡' };
const modes = {
  rule: ['规则分流', '本机和局域网 IP 直连，其余流量走所选节点。'],
  global: ['全局代理', '所有接入的请求都经过所选节点，包括内网请求。'],
  direct: ['全部直连', '所有接入的请求都直接发送，不经过代理节点。'],
};
let state = { entries: [] },
  page = 'home',
  busy = false,
  polling = false;
let index = 0,
  node = '',
  mode = 'rule',
  scope = 'local',
  source = 'url';
let lastStats,
  toastTimer,
  testing = false,
  testId = 0;
function notify(text) {
  clearTimeout(toastTimer);
  $('toast').textContent = text;
  $('toast').hidden = false;
  toastTimer = setTimeout(() => ($('toast').hidden = true), 4400);
}
function navigate(id) {
  page = id;
  all('main > section').forEach((section) => (section.hidden = section.id !== id));
  all('aside [data-page]').forEach((button) => {
    if (button.dataset.page === id) {
      button.setAttribute('aria-current', 'page');
      $('heading').textContent = button.textContent;
    } else button.removeAttribute('aria-current');
  });
  $('add').hidden = id === 'settings' || id === 'guide';
  window.scrollTo(0, 0);
}
all('[data-page]').forEach((button) => (button.onclick = () => navigate(button.dataset.page)));
function confirmAction(title, text, action, next) {
  $('confirmHeading').textContent = title;
  $('confirmText').textContent = text;
  $('proceed').textContent = action;
  $('proceed').onclick = () => {
    $('confirmDialog').close();
    next();
  };
  $('confirmDialog').showModal();
}
all('[data-close]').forEach((button) => (button.onclick = () => button.closest('dialog').close()));
function addButton(parent, name, text, click) {
  const b = document.createElement('button');
  b.className = 'outline';
  b.append(icon(name), text);
  b.onclick = click;
  b.dataset.edit = '';
  parent.append(b);
}
function renderEntries() {
  const list = $('entries');
  list.replaceChildren();
  if (!state.entries.length) {
    const empty = document.createElement('div');
    empty.className = 'panel empty';
    const title = document.createElement('h3');
    title.textContent = '还没有配置';
    const p = document.createElement('p');
    p.textContent = '导入自己的 HTTPS 订阅或 YAML 文件，即可选择节点。';
    empty.append(icon('stack-2'), title, p);
    list.append(empty);
  }
  state.entries.forEach((entry, i) => {
    const row = document.createElement('div');
    row.className = 'panel row entry';
    const label = document.createElement('div');
    label.className = 'label';
    const title = document.createElement('h3');
    title.textContent = entry.title;
    const summary = document.createElement('p');
    summary.textContent = `${entry.remote ? '在线订阅' : '本地配置'} · ${entry.names.length} 个节点 · ${entry.saved ? '已保存到本机' : '仅本次会话'}`;
    label.append(title, summary);
    row.append(icon(entry.remote ? 'link' : 'file-text'), label);
    if (entry.remote)
      addButton(row, 'refresh', '更新', () => perform({ kind: 'refresh', index: i }, '订阅已更新'));
    addButton(row, 'check', i === index ? '当前配置' : '选用', () => {
      index = i;
      node = '';
      render();
      navigate('home');
    });
    addButton(row, 'trash', '移除', () =>
      confirmAction(
        '移除配置',
        `从客户端移除「${entry.title}」及其节点？原始文件不受影响。`,
        '移除',
        () => perform({ kind: 'delete', index: i }, '配置已移除'),
      ),
    );
    list.append(row);
  });
}
function selectOptions(el, values, selected, placeholder) {
  el.replaceChildren(
    ...(values.length
      ? values.map((value, i) => new Option(value, String(i), false, i === selected))
      : [new Option(placeholder, '')]),
  );
}
function render() {
  const active = state.connection;
  if (active) ({ index, node, mode, scope } = active);
  if (!state.entries[index]) index = 0;
  const entry = state.entries[index];
  if (!entry?.names.includes(node)) node = entry?.names[0] ?? '';
  const ready = !!entry && !!state.core;
  const disabled = busy || !!active;
  $('warning').textContent = state.warning || '';
  $('warning').hidden = !state.warning;
  $('coreState').textContent = state.core ? 'Mihomo 已就绪' : '未找到 Mihomo';
  $('indicator').classList.toggle('ready', !!state.core);
  $('corePath').textContent = state.core || '请先安装 Mihomo 内核';
  $('scopeLabel').textContent = scopes[scope];
  $('modeLabel').textContent = modes[mode][0];
  $('modeNote').textContent = modes[mode][1];
  $('status').textContent = active ? (mode === 'direct' ? '直连中' : '代理运行中') : '未连接';
  document.body.classList.toggle('active', !!active);
  const hint = active
    ? scope === 'local'
      ? '请在应用中设置下方代理地址'
      : scopes[scope] + '已开启'
    : '准备就绪';
  $('subtitle').textContent = !entry
    ? '导入订阅或本地配置，选择你的首个节点。'
    : !state.core
      ? '请先安装或指定 Mihomo 内核。'
      : mode === 'direct'
        ? `${hint} · 不使用代理节点`
        : `${hint} · ${node}`;
  $('subtitle').title = $('subtitle').textContent;
  const label = active ? '断开连接' : !entry ? '添加配置' : !state.core ? '查看设置' : '启动代理';
  const btn = $('connect');
  btn.replaceChildren(
    icon(busy ? 'loader-2' : !entry ? 'plus' : !ready ? 'settings' : 'power'),
    busy ? '处理中…' : label,
  );
  btn.disabled = busy;
  selectOptions(
    $('profile'),
    state.entries.map((e) => e.title),
    index,
    '尚未导入配置',
  );
  selectOptions($('node'), entry?.names || [], entry?.names.indexOf(node), '暂无可用节点');
  all('#modes button').forEach((b) => b.setAttribute('aria-pressed', String(b.value === mode)));
  all('[name=scope]').forEach((el) => (el.checked = el.value === scope));
  $('address').textContent = '127.0.0.1:' + $('port').value;
  $('editNote').textContent = active
    ? '请断开连接后再修改设置。'
    : '更改会用于下一次启动代理。每次打开客户端时默认为本地端口。';
  renderEntries();
  all('[data-edit]').forEach((el) => (el.disabled = disabled));
  document.querySelector('[value=system]').disabled = disabled || !state.system;
  $('profile').disabled = disabled || !entry;
  $('node').disabled = disabled || !entry || mode === 'direct';
  $('test').disabled = !active || mode === 'direct' || testing || busy;
  if (!active) $('test').lastElementChild.textContent = '测延迟';
  $('submit').disabled = busy;
  all('#importDialog button').forEach((el) => (el.disabled = busy));
  $('submit').textContent = busy ? '正在导入…' : source === 'file' ? '选择文件并导入' : '导入';
  if (!active) renderStats(null);
}
function rate(id, bytes) {
  const n = Math.max(0, bytes);
  const unit = Math.min(3, Math.floor(Math.log(Math.max(1, n)) / Math.log(1024)));
  const small = document.createElement('small');
  small.textContent = ['B/s', 'KB/s', 'MB/s', 'GB/s'][unit];
  $(id).replaceChildren(
    Number.isFinite(n) ? (n / 1024 ** unit).toFixed(unit ? 1 : 0) + ' ' : '— ',
    small,
  );
}
function renderStats(stats) {
  const now = performance.now();
  const seconds = stats?.uptime || 0;
  $('time').textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
  for (const key of ['uploaded', 'downloaded']) {
    const delta =
      lastStats && stats ? ((stats[key] - lastStats[key]) * 1000) / (now - lastStats.now) : 0;
    rate(
      key === 'uploaded' ? 'up' : 'down',
      stats && (stats[key] == null || lastStats?.[key] === null) ? NaN : delta,
    );
  }
  lastStats = stats ? { ...stats, now } : null;
}
async function poll() {
  if (busy || polling) return;
  polling = true;
  try {
    const result = await invoke('request', { action: { kind: 'status' } });
    if (busy) return;
    const changed =
      !state.initialized ||
      !!state.connection !== !!result.connection ||
      state.warning !== result.warning;
    state = { ...result, initialized: true };
    if (changed) render();
    renderStats(state.stats);
  } catch (error) {
    notify(String(error));
  } finally {
    polling = false;
  }
}
async function perform(action, message) {
  if (busy) return;
  busy = true;
  render();
  try {
    const result = await invoke('request', { action });
    if (action.kind === 'import') {
      if (result.entries.length === state.entries.length) return;
      index = result.entries.length - 1;
      node = '';
      $('importDialog').close();
      navigate('home');
    }
    if (action.kind === 'delete' && action.index <= index) {
      index = Math.max(0, index - 1);
      node = '';
    }
    if (action.kind === 'stop') {
      testId++;
      testing = false;
    }
    state = { ...result, initialized: true };
    renderStats(result.stats);
    if (message) notify(message);
  } catch (error) {
    if ($('importDialog').open) {
      $('importError').hidden = false;
      $('importError').textContent = String(error);
    } else {
      notify(String(error));
      if (action.kind === 'stop') setTimeout(poll, 30);
    }
  } finally {
    busy = false;
    render();
  }
}
function switchSource(kind) {
  source = kind;
  all('#sources button').forEach((button) =>
    button.setAttribute('aria-pressed', String(button.value === kind)),
  );
  for (const id of ['url', 'file', 'text']) $(id + 'Field').hidden = id !== kind;
  $('importError').hidden = true;
  $('submit').textContent = kind === 'file' ? '选择文件并导入' : '导入';
}
function showImport() {
  $('importForm').reset();
  switchSource('url');
  $('importDialog').showModal();
  $('title').focus();
}
$('add').onclick = showImport;
$('importDialog').onclose = () => $('importForm').reset();
$('importDialog').oncancel = (e) => {
  if (busy) e.preventDefault();
};
all('#sources button').forEach((b) => (b.onclick = () => switchSource(b.value)));
$('importForm').onsubmit = (e) => {
  e.preventDefault();
  $('importError').hidden = true;
  perform(
    {
      kind: 'import',
      title: $('title').value,
      source,
      value: source === 'url' ? $('url').value : source === 'text' ? $('yaml').value : '',
      save: $('save').checked,
    },
    '配置已导入',
  );
};
$('profile').onchange = (e) => {
  index = Number(e.target.value);
  node = '';
  render();
};
$('node').onchange = (e) => {
  node = state.entries[index].names[Number(e.target.value)];
  render();
};
all('#modes button').forEach(
  (b) =>
    (b.onclick = () => {
      mode = b.value;
      render();
    }),
);
all('[name=scope]').forEach(
  (r) =>
    (r.onchange = () => {
      scope = r.value;
      render();
    }),
);
$('port').onchange = () => {
  if (!$('port').value || !$('port').checkValidity()) {
    $('port').value = '17890';
    notify('端口无效，已恢复为 17890。');
  }
  render();
};
$('connect').onclick = () => {
  if (state.connection) return perform({ kind: 'stop' });
  if (!state.entries.length) return showImport();
  if (!state.core) return navigate('settings');
  const start = () =>
    perform({
      kind: 'start',
      options: { index, node, mode, scope, port: Number($('port').value) },
    });
  if (scope === 'local') return start();
  confirmAction(
    `启动${scopes[scope]}`,
    scope === 'tun'
      ? '虚拟网卡会更改系统路由，并尝试将 DNS 查询发往 Cloudflare。请先关闭其他 VPN，确认内核具备必要权限。'
      : '将修改当前网络的 HTTP 和 HTTPS 系统代理。断开后会尝试恢复原有设置。',
    '确认启动',
    start,
  );
};
$('test').onclick = async () => {
  const id = ++testId;
  testing = true;
  $('test').disabled = true;
  const label = $('test').lastElementChild;
  label.textContent = '测试中…';
  try {
    const delay = await invoke('test_node');
    if (id === testId) label.textContent = delay + ' ms';
  } catch (error) {
    if (id === testId) {
      label.textContent = '重试';
      notify(String(error));
    }
  } finally {
    if (id === testId) {
      testing = false;
      render();
    }
  }
};
$('copy').onclick = async () => {
  const value = $('address').textContent;
  try {
    await navigator.clipboard.writeText(value);
    notify('已复制 ' + value);
  } catch {
    const range = document.createRange();
    range.selectNodeContents($('address'));
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(range);
    notify('地址已选中，请使用系统复制快捷键。');
  }
};
poll();
setInterval(() => {
  if (state.connection) poll();
}, 1200);
