'use strict';
const $ = id => document.getElementById(id);
const icons = {
  expand:'m6 9 6 6 6-6',collapsed:'m9 6 6 6-6 6',
  plus:'M12 5v14M5 12h14',check:'m4 12 5 5L20 6',
  search:'M20 20l-5-5M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0',
  save:'M5 3h11l5 5v13H3V3h2M8 3v6h8V3M7 21v-7h10v7',
  export:'M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5',
  eye:'M2 12Q12 -3 22 12Q12 27 2 12M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0',
  edit:'m14 6 4 4M4 20l5-1L21 7l-4-4L5 15Z',
  trash:'M4 6h16M10 3h4M6 6l1 15h10l1-15m-8 4v7m4-7v7',
  local:'M5 3h9l5 5v13H5ZM14 3v6h5M9 13h6M9 17h4',
  remote:'M6 18a4 4 0 1 1 0-8 6 6 0 0 1 12 1 3.5 3.5 0 0 1 0 7H6',
  folder:'M3 6V4h7l2 3h9v13H3ZM3 10h18',
  group:'m2 8 10-5 10 5-10 5ZM2 12l10 5 10-5M2 16l10 5 10-5',
  reload:'M20 10a8 8 0 1 0-1 7M20 4v6h-6'
};
function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
  svg.setAttribute('viewBox','0 0 24 24');
  svg.setAttribute('aria-hidden','true');
  const path = document.createElementNS(svg.namespaceURI,'path');
  path.setAttribute('d', icons[name] || icons.local);
  svg.append(path);
  return svg;
}
document.querySelectorAll('[data-icon]').forEach(el => el.prepend(icon(el.dataset.icon)));

const token = location.hash.slice(1) || sessionStorage.getItem('token');
if (token) sessionStorage.setItem('token', token);
history.replaceState(null, '', '/');
const names = {local:'本地方案',remote:'远程订阅',folder:'文件夹',group:'组合'};
let items = [], selected, original = '', busy = false, dirty = false, noticeTimer, mode, sudo, dialog;
const editor = $('editor');
async function request(path, action, signal) {
  const options = {headers:{Authorization:'Bearer '+token}, signal};
  if (action) {
    options.method = 'POST';
    options.headers['Content-Type'] = 'application/json';
    options.body = JSON.stringify(action);
  }
  const res = await fetch('/api/'+path,options);
  const data = await res.json();
  if (!res.ok || data.success === false) throw new Error(data.message || '请求失败');
  return data;
}
let memoryTimer, memoryRequest;
async function updateMemory() {
  clearTimeout(memoryTimer);
  memoryRequest?.abort();
  if (document.hidden || !token) return;
  const controller = new AbortController();
  memoryRequest = controller;
  const timeout = setTimeout(() => controller.abort(), 4000);
  try {
    const {rss_bytes, pid} = await request('memory', null, controller.signal);
    if (memoryRequest !== controller) return;
    $('rss').textContent = Number.isFinite(rss_bytes) ? (rss_bytes / 1048576).toFixed(1)+' MiB' : '—';
    $('memory').title = 'myhost 进程（PID '+pid+'）的常驻内存 RSS，每 5 秒刷新，不含浏览器';
  } catch {
    if (memoryRequest === controller) {
      $('rss').textContent = '—';
      $('memory').title = '暂时无法读取服务内存';
    }
  } finally {
    clearTimeout(timeout);
    if (memoryRequest === controller && !document.hidden) {
      memoryTimer = setTimeout(updateMemory, 5000);
    }
  }
}
document.addEventListener('visibilitychange',updateMemory);
updateMemory();

function toast(text) {
  clearTimeout(noticeTimer);
  $('notice').textContent = text;
  $('notice').hidden = false;
  noticeTimer = setTimeout(() => $('notice').hidden = true, 5500);
}
$('notice').onclick = () => $('notice').hidden = true;
async function perform(fn, discard = true) {
  if (busy) return toast($('status').textContent);
  if (discard && dirty && !confirm('放弃未保存的修改？')) return;
  busy = true;
  editor.readOnly = true;
  const previous = $('status').textContent;
  $('status').textContent = '处理中…';
  const hint = setTimeout(() => {
    if (!sudo) return;
    const message = dialog ? '如需写入 hosts，请在 macOS 弹窗中授权或取消，60 秒后超时' : '如需授权，请查看启动服务的终端';
    $('status').textContent = message;
    toast(message);
  }, 500);
  try {
    await fn();
  } catch (e) {
    toast(e.message);
    $('status').textContent = previous === '加载中…' ? '加载失败' : previous;
  } finally {
    clearTimeout(hint);
    busy = false;
    editor.readOnly = selected?.type !== 'local';
  }
}
const folded = new Set();
function renderList() {
  const q = $('search').value.trim().toLowerCase();
  const list = $('list');
  list.replaceChildren();
  let foldDepth = Infinity;
  for (const item of items) {
    if (!q && item.depth > foldDepth) continue;
    foldDepth = folded.has(item.id) ? item.depth : Infinity;
    if (!item.title.toLowerCase().includes(q)) continue;
    const row = document.createElement('div');
    row.className = item.id === selected?.id ? 'row selected' : 'row';
    row.style.paddingLeft = (5 + Math.min(5,item.depth)*16)+'px';
    const choose = document.createElement('button');
    choose.className = 'choose';
    const label = document.createElement('span');
    label.textContent = item.title || '未命名';
    choose.append(icon(item.type),label);
    choose.title = item.title;
    choose.onclick = () => perform(() => show(item));
    const toggle = document.createElement('button');
    toggle.className = 'switch';
    toggle.setAttribute('role','switch');
    toggle.setAttribute('aria-label',item.title);
    toggle.setAttribute('aria-checked',item.on);
    toggle.onclick = () => mutate({action:item.on?'disable':'enable',id:item.id});
    row.append(choose);
    if (item.type === 'folder') {
      const fold = document.createElement('button');
      fold.className = 'icon';
      fold.setAttribute('aria-label',folded.has(item.id)?'展开':'收起');
      fold.setAttribute('aria-expanded',!folded.has(item.id));
      fold.append(icon(folded.has(item.id)?'collapsed':'expand'));
      fold.onclick = () => {
        if (folded.has(item.id)) folded.delete(item.id);
        else folded.add(item.id);
        renderList();
      };
      row.append(fold);
    }
    if (item.switchable) row.append(toggle);
    list.append(row);
  }
  if (!list.children.length) {
    const msg = document.createElement('div');
    msg.className = 'empty';
    msg.textContent = items.length ? '没有匹配的方案' : '点击 + 添加第一个方案';
    list.append(msg);
  }
  const switches = items.filter(n => n.switchable);
  $('count').textContent = '已启用 '+switches.filter(n => n.on).length+' / '+switches.length;
}

function paint() {
  const text = editor.value;
  const lines = text.split('\n');
  $('lines').textContent = lines.length+' 行';
  const simple = text.length > 160000 || lines.length > 4000;
  editor.classList.toggle('plain',simple);
  $('numbers').hidden = simple;
  $('highlight').replaceChildren();
  if (!simple) {
    $('numbers').textContent = lines.map((_,i) => i+1).join('\n');
    const frag = document.createDocumentFragment();
    for (const line of lines) {
      const [,space,address,rest,comment] = line.match(/^(\s*)([^\s#]*)([^#]*)(.*)$/);
      frag.append(space);
      if (address) {
        const ip = document.createElement('span');
        ip.className = 'ip';
        ip.textContent = address;
        frag.append(ip);
      }
      frag.append(rest);
      if (comment) {
        const span = document.createElement('span');
        span.className = 'comment';
        span.textContent = comment;
        frag.append(span);
      }
      frag.append('\n');
    }
    $('highlight').append(frag);
  }
  syncScroll();
}
function syncScroll() {
  $('highlight').scrollTop = $('numbers').scrollTop = editor.scrollTop;
  $('highlight').scrollLeft = editor.scrollLeft;
}
editor.onscroll = syncScroll;
editor.oninput = () => {
  dirty = editor.value !== original.replace(/\r\n?/g,'\n');
  $('save').disabled = !dirty;
  $('status').textContent = dirty ? '有未保存的修改' : '已保存';
  paint();
};
async function show(item, preview = false) {
  let content = '', meta = '', state = '';
  if (preview) {
    const data = await request('preview');
    content = data.content;
    meta = $('path').textContent;
    state = data.changed ? '应用后将更新 hosts 文件' : '与当前 hosts 一致';
  } else if (item) {
    const data = await request('show?id='+encodeURIComponent(item.id));
    content = data.content;
    meta = names[item.type]+' · '+(item.on ? '已启用' : '未启用');
    if (item.url) meta += ' · '+item.url;
    if (item.type === 'folder') content = '# 文件夹内的方案可从左侧列表单独选择';
    state = item.type === 'local' ? '已保存' : '只读';
  }
  selected = item;
  dirty = false;
  original = content;
  editor.value = content;
  editor.scrollTop = editor.scrollLeft = 0;
  $('findBar').hidden = true;
  $('title').textContent = preview ? '写入预览' : item?.title || '选择方案';
  $('meta').textContent = meta;
  $('save').hidden = $('shortcut').hidden = item?.type !== 'local';
  $('save').disabled = true;
  $('refresh').hidden = item?.type !== 'remote';
  $('remove').hidden = $('rename').hidden = !item;
  $('status').textContent = state;
  renderList();
  paint();
}
async function load(id,preview=false) {
  const result = await request('list');
  items = result.data;
  sudo = result.sudo;
  dialog = result.dialog;
  mode = result.mode;
  $('path').textContent = result.hosts;
  $('path').title = result.hosts;
  $('mode').textContent = mode === 'overwrite' ? '覆盖模式' : '追加模式';
  renderList();
  await show(preview ? null : items.find(n => n.id===id) || items[0],preview);
}
function mutate(data) {
  if (mode === 'overwrite' && !confirm('当前使用覆盖模式，应用时会替换整个 hosts 文件。继续？')) return;
  perform(async () => {
    const result = await request('action',data);
    const id = data.action === 'add' ? result.id : selected?.id;
    await load(id,!selected && data.action!=='add');
    toast(result.hosts_changed ? '已保存并更新 hosts' : '已保存');
  },data.action !== 'set');
}
$('preview').onclick = () => perform(() => show(null,true));
$('reload').onclick = () => perform(() => load(selected?.id));
$('search').oninput = renderList;
$('apply').onclick = () => mutate({action:'apply'});
$('save').onclick = () => mutate({action:'set',id:selected.id,content:editor.value,expected:original});
$('refresh').onclick = () => mutate({action:'refresh',id:selected.id});
$('rename').onclick = () => {
  const title = prompt('方案名称',selected.title)?.trim();
  if (title && title !== selected.title) mutate({action:'rename',id:selected.id,title});
};
$('remove').onclick = () => {
  if (confirm('将「'+selected.title+'」移至回收站？')) mutate({action:'remove',id:selected.id});
};
$('export').onclick = async () => {
  try {
    const data = await request('export');
    const link = document.createElement('a');
    link.download = 'swh_data.json';
    link.href = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:'application/json'}));
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href),5000);
  } catch(e) { toast(e.message); }
};
$('kind').onchange = () => {
  const remote = $('kind').value === 'remote';
  $('urlBox').hidden = $('intervalBox').hidden = !remote;
  $('url').required = remote;
  $('url').disabled = $('interval').disabled = !remote;
  $('members').hidden = $('kind').value !== 'group';
};
$('add').onclick = () => {
  $('create').reset();
  $('parent').replaceChildren(new Option('顶层',''));
  $('members').replaceChildren(Object.assign(document.createElement('legend'),{textContent:'组合成员'}));
  for (const item of items) {
    if (item.type === 'folder') {
      $('parent').add(new Option(item.title,item.id,false,item.id===selected?.id));
    } else {
      const label = document.createElement('label');
      label.append(Object.assign(document.createElement('input'),{type:'checkbox',value:item.id}),item.title);
      $('members').append(label);
    }
  }
  $('parentBox').hidden = $('parent').length<2;
  $('kind').onchange();
  $('dialog').showModal();
};
$('cancel').onclick = () => $('dialog').close();
$('create').onsubmit = e => {
  e.preventDefault();
  const kind = $('kind').value;
  const data = {action:'add',kind,title:$('newtitle').value,parent:$('parent').value||null};
  if (kind==='remote') Object.assign(data,{url:$('url').value,interval:Number($('interval').value)});
  if (kind==='group') data.include = [...$('members').querySelectorAll(':checked')].map(el => el.value);
  $('dialog').close();
  folded.delete(data.parent);
  $('search').value = '';
  mutate(data);
};
$('find').onclick = () => {
  $('findBar').hidden = false;
  $('replacement').hidden = $('replace').hidden = editor.readOnly;
  const query = editor.value.slice(editor.selectionStart,editor.selectionEnd);
  if (query) $('term').value = query;
  $('term').focus();
  $('term').select();
};
$('closeFind').onclick = () => {
  $('findBar').hidden = true;
  editor.focus();
};
$('next').onclick = () => {
  const term = $('term').value;
  if (!term) return;
  const text = editor.value;
  let i = text.indexOf(term,editor.selectionEnd);
  if (i < 0) i = text.indexOf(term);
  if (i < 0) return toast('没有匹配的内容');
  editor.focus();
  editor.setSelectionRange(i,i+term.length);
  const line = text.slice(0,i).split('\n').length-1;
  editor.scrollTop = line*parseFloat(getComputedStyle(editor).lineHeight) - editor.clientHeight/2;
};
$('term').onkeydown = e => { if (e.key==='Enter') $('next').click(); };
$('replace').onclick = () => {
  const term = $('term').value;
  if (!term || editor.readOnly) return;
  const parts = editor.value.split(term);
  if (parts.length===1) return toast('没有匹配的内容');
  editor.value = parts.join($('replacement').value);
  editor.oninput();
  toast('已替换 '+(parts.length-1)+' 处，保存后生效');
};
window.addEventListener('keydown',e => {
  if (e.key==='Escape' && !$('findBar').hidden) $('closeFind').click();
  if ($('dialog').open || !(e.ctrlKey || e.metaKey)) return;
  if (e.key.toLowerCase()==='f') {
    e.preventDefault();
    $('find').click();
  }
  if (e.key==='/' && e.target===editor && !editor.readOnly) {
    e.preventDefault();
    const from=editor.value.lastIndexOf('\n',editor.selectionStart-1)+1;
    let to=editor.value.indexOf('\n',editor.selectionEnd);
    if (to<0) to=editor.value.length;
    const lines=editor.value.slice(from,to).split('\n');
    const unset=lines.every(s=>/^\s*#/.test(s));
    const text=lines.map(s=>unset ? s.replace(/^(\s*)# ?/,'$1') : '# '+s).join('\n');
    editor.setRangeText(text,from,to,'select');
    editor.oninput();
  }
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase()==='s') {
    e.preventDefault();
    if (dirty) $('save').click();
  }
});
window.onbeforeunload = e => { if (dirty) { e.preventDefault(); e.returnValue = true; } };
perform(() => load());
