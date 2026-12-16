/*!
 * LinkSave Web 管理页
 * 纯原生 ES2020，无框架、无构建步骤。
 * 页面受 CSP 限制：不使用内联脚本、内联样式或内联事件。
 */
(function () {
  'use strict';

  /* =========================================================================
   * 常量与状态
   * ========================================================================= */

  const API = Object.freeze({
    session: '/v1/web/session',
    login: '/v1/web/login',
    logout: '/v1/web/logout',
    users: '/v1/web/users',
    webdav: '/v1/web/webdav',
    s3: '/v1/web/s3',
    libraries: '/v1/web/libraries',
    backends: '/v1/web/backends',
    overview: '/v1/web/overview',
    games: '/v1/web/games',
    game: '/v1/web/game',
    sav: '/v1/web/sav',
    state: '/v1/web/state',
    trash: '/v1/web/trash',
    trashDownload: '/v1/web/trash/download',
    unit: '/v1/web/unit',
    download: '/v1/web/download',
    preview: '/v1/web/preview',
    objects: '/v1/objects'
  });

  const ROUTE_META = Object.freeze({
    libraries: {
      title: '存储库',
      subtitle: '管理本地 HTTP、WebDAV 与 S3 兼容对象存储存档库；进入某个库后再浏览和修改存档。',
      nav: 'libraries'
    },
    users: {
      title: '用户',
      subtitle: '管理员创建、停用用户，重置密码并查看各自的本地存档库。',
      nav: 'users'
    },
    webdav: {
      title: 'WebDAV',
      subtitle: '管理员添加、编辑或删除 WebDAV 存储库连接；普通用户不可见。',
      nav: 'webdav'
    },
    s3: {
      title: 'S3',
      subtitle: '管理员添加、编辑或删除 S3 兼容对象存储库连接（AWS S3、R2、B2、MinIO 等）；普通用户不可见。',
      nav: 's3'
    },
    login: {
      title: '登录',
      subtitle: '登录后管理存档库。',
      nav: ''
    },
    overview: {
      title: '概览',
      subtitle: '查看云端存档规模、平台分布与最近同步活动。',
      nav: 'libraries'
    },
    saves: {
      title: '存档库',
      subtitle: '按游戏浏览当前存储库的存档，查看详情、上传/替换或删除到回收站。',
      nav: 'libraries'
    },
    files: {
      title: '文件',
      subtitle: '只读浏览本地 HTTP 库目录，下载存档文件。',
      nav: 'files'
    },
    trash: {
      title: '回收站',
      subtitle: '当前存储库的回收站；网页删除的存档不参与 LinkSave 同步。',
      nav: 'libraries'
    },
    about: {
      title: '关于',
      subtitle: '服务信息、接口参考与项目链接。',
      nav: 'about'
    },
    notfound: {
      title: '页面不存在',
      subtitle: '这个地址没有对应的管理页面。',
      nav: ''
    }
  });

  const UNIT_LABELS = Object.freeze({
    state: '即时存档',
    sav: '电池存档'
  });

  const ERROR_LABELS = Object.freeze({
    auth: '需要登录',
    bad_path: '路径无效',
    not_found: '未找到资源',
    body_too_large: '数据超过服务器上限',
    bad_request: '请求无效',
    method_not_allowed: '请求方法不受支持',
    conflict: '操作冲突',
    read_only: '当前存储库只读',
    library_not_found: '存储库不存在',
    library_offline: '存储库离线',
    invalid_response: '服务端返回了无法识别的数据',
    offline: '无法连接服务器'
  });

  const CONNECTION_META = Object.freeze({
    checking: '检测中',
    online: '在线',
    offline: '离线',
    auth: '需要登录'
  });

  const REPO_URL = 'https://github.com/luguiyi/LinkSave';
  const WEB_GUARD_HEADER = 'X-LinkSave-Web';
  const BOOLEAN_ATTRIBUTES = new Set([
    'disabled',
    'hidden',
    'checked',
    'selected',
    'readonly',
    'required',
    'autofocus',
    'multiple'
  ]);

  const API_REFERENCE = Object.freeze([
    {
      method: 'GET',
      path: '/v1/web/session',
      desc: '读取当前会话/认证模式；未登录时返回 authenticated=false。'
    },
    {
      method: 'POST',
      path: '/v1/web/login',
      desc: '用户名密码登录；成功后在浏览器设置 HttpOnly 会话 cookie。'
    },
    {
      method: 'POST',
      path: '/v1/web/logout',
      desc: '退出并销毁当前 Web 会话。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries',
      desc: '列出当前用户可见的本地 HTTP / WebDAV 存储库、统计和在线状态。'
    },
    {
      method: 'GET',
      path: '/v1/web/users',
      desc: '管理员列出用户；普通用户返回 403。'
    },
    {
      method: 'POST',
      path: '/v1/web/users',
      desc: '管理员创建普通用户并自动分配本地 HTTP 库。'
    },
    {
      method: 'PATCH',
      path: '/v1/web/users/{username}',
      desc: '管理员重置密码、停用或启用用户。'
    },
    {
      method: 'GET',
      path: '/v1/web/webdav',
      desc: '管理员列出 WebDAV 连接配置；响应不包含密码。'
    },
    {
      method: 'POST',
      path: '/v1/web/webdav',
      desc: '管理员添加 WebDAV 连接并持久化到服务端配置。'
    },
    {
      method: 'PATCH',
      path: '/v1/web/webdav/{id}',
      desc: '管理员编辑 WebDAV 连接；密码留空保留原密码。'
    },
    {
      method: 'DELETE',
      path: '/v1/web/webdav/{id}',
      desc: '管理员删除连接配置；远端数据不受影响。'
    },
    {
      method: 'POST',
      path: '/v1/web/webdav/{id}/test',
      desc: '管理员测试现有 WebDAV 连接：只探测远端根目录，不扫描整库。'
    },
    {
      method: 'GET',
      path: '/v1/web/s3',
      desc: '管理员列出 S3 连接配置；响应不包含 secret_key。'
    },
    {
      method: 'POST',
      path: '/v1/web/s3',
      desc: '管理员添加 S3 兼容对象存储库连接并持久化到服务端配置。'
    },
    {
      method: 'PATCH',
      path: '/v1/web/s3/{id}',
      desc: '管理员编辑 S3 连接；secret_key 留空保留原密钥。'
    },
    {
      method: 'DELETE',
      path: '/v1/web/s3/{id}',
      desc: '管理员删除 S3 连接配置；桶内数据不受影响。'
    },
    {
      method: 'POST',
      path: '/v1/web/s3/{id}/test',
      desc: '管理员测试现有 S3 连接：只做轻量桶探测，不扫描整库。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/overview',
      desc: '读取指定库的统计、平台分布、最近更新和运行提示。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/sync',
      desc: '列出可同步的目标库和源库存档；已有目标存档会标记为跳过。'
    },
    {
      method: 'POST',
      path: '/v1/web/libraries/{id}/sync',
      desc: '把选中的存档复制到另一个库；目标已有项跳过。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/games',
      desc: '列出指定库的全部游戏、存档单元和文件摘要。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/game?platform=…&sha=…',
      desc: '读取指定库单个游戏的单元、文件列表和 meta.json。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/download?path=…',
      desc: '下载指定库的云端文件，返回二进制内容。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/preview?path=…',
      desc: '以内联图片返回缩略图；只接受 png/jpeg/webp/gif。'
    },
    {
      method: 'POST',
      path: '/v1/web/libraries/{id}/sav?platform=…&sha=…',
      desc: '上传/替换电池存档；请求体为 .sav 原始字节。'
    },
    {
      method: 'POST',
      path: '/v1/web/libraries/{id}/state?platform=…&sha=…&scope=…&template=…',
      desc: '上传/替换即时存档；单文件用 .state，环状用 zip。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/trash',
      desc: '列出指定库的回收站条目。'
    },
    {
      method: 'GET',
      path: '/v1/web/libraries/{id}/trash/download?name=…',
      desc: '把指定库回收站条目打包成 zip 下载。'
    },
    {
      method: 'DELETE',
      path: '/v1/web/libraries/{id}/trash?name=…',
      desc: '永久删除回收站条目；请求头必须包含 X-LinkSave-Web: 1。'
    },
    {
      method: 'DELETE',
      path: '/v1/web/libraries/{id}/unit?platform=…&sha=…&unit=…&scope=…',
      desc: '将指定存档单元移入回收站；请求头必须包含 X-LinkSave-Web: 1。'
    },
    {
      method: 'DELETE',
      path: '/v1/web/libraries/{id}/game?platform=…&sha=…',
      desc: '删除整游戏存档；请求头必须包含 X-LinkSave-Web: 1。'
    },
    {
      method: 'GET',
      path: '/v1/objects?path=…&list=1',
      desc: '只读列出本地 HTTP 库的目录内容，用于文件浏览。'
    }
  ]);

  const state = {
    booted: false,
    auth: {
      mode: 'checking',
      authenticated: false,
      user: null
    },
    backends: [],
    backend: '',
    trash: {
      entries: [],
      loaded: false
    },
    route: {
      name: 'libraries',
      library: '',
      filePath: '',
      filesPathError: ''
    },
    routeToken: 0,
    refreshing: false,
    connection: 'checking',
    overview: null,
    saves: {
      games: [],
      loaded: false
    },
    files: {
      path: '',
      entries: []
    },
    users: {
      items: [],
      loaded: false
    },
    webdav: {
      items: [],
      loaded: false,
      editingId: '',
      configPath: ''
    },
    s3: {
      items: [],
      loaded: false,
      editingId: '',
      configPath: ''
    },
    filters: {
      query: '',
      platform: 'all'
    },
    detail: {
      open: false,
      token: 0,
      loading: false,
      error: null,
      platform: '',
      sha: '',
      game: null,
      overlay: null,
      refs: null,
      returnFocus: null
    },
    recovery: {
      open: false,
      loading: false,
      busy: false,
      platform: '',
      sha: '',
      unit: '',
      scope: '',
      gameName: '',
      revision: '',
      version: 0,
      snapshots: [],
      conflicts: [],
      localPackFile: null,
      localPackName: '',
      localPackEntries: [],
      overlay: null,
      refs: null,
      returnFocus: null
    },
    confirm: {
      open: false,
      busy: false,
      game: null,
      unit: null,
      expected: '',
      kind: 'name',
      overlay: null,
      refs: null,
      returnFocus: null
    },
    sync: {
      open: false,
      busy: false,
      loading: false,
      sourceId: '',
      sourceName: '',
      targetId: '',
      targets: [],
      games: [],
      units: [],
      selected: {},
      targetReady: false,
      warnings: [],
      error: null,
      lastResult: null,
      overlay: null,
      refs: null,
      returnFocus: null,
      token: 0
    },
    toastSeq: 0
  };

  let dom = {};

  const numberFormatter = new Intl.NumberFormat('zh-CN');
  const dateFormatter = new Intl.DateTimeFormat('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false
  });
  const nameCollator = new Intl.Collator('zh-CN', {
    numeric: true,
    sensitivity: 'base'
  });

  /* =========================================================================
   * 基础工具
   * ========================================================================= */

  function isBlank(value) {
    return value === null || value === undefined || value === '';
  }

  function blankDash(value) {
    if (isBlank(value)) {
      return '—';
    }
    return String(value);
  }

  function formatNumber(value) {
    if (isBlank(value)) {
      return '—';
    }
    const number = Number(value);
    if (!Number.isFinite(number)) {
      return '—';
    }
    return numberFormatter.format(number);
  }

  function formatBytes(value) {
    if (isBlank(value)) {
      return '—';
    }
    let number = Number(value);
    if (!Number.isFinite(number) || number < 0) {
      return '—';
    }
    const units = ['B', 'KiB', 'MiB', 'GiB'];
    let index = 0;
    while (number >= 1024 && index < units.length - 1) {
      number /= 1024;
      index += 1;
    }
    const maximumFractionDigits = index === 0 ? 0 : (number < 10 ? 1 : 0);
    const formatted = new Intl.NumberFormat('zh-CN', {
      maximumFractionDigits
    }).format(number);
    return `${formatted} ${units[index]}`;
  }

  function formatDateTime(value) {
    if (isBlank(value)) {
      return '—';
    }
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) {
      return '—';
    }
    return dateFormatter.format(date);
  }

  function dateTimeAttribute(value) {
    if (isBlank(value)) {
      return null;
    }
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) {
      return null;
    }
    return date.toISOString();
  }

  function formatVersion(value) {
    if (isBlank(value)) {
      return '—';
    }
    const number = Number(value);
    if (!Number.isFinite(number) || number < 0) {
      return '—';
    }
    return `v${numberFormatter.format(number)}`;
  }

  function asArray(value) {
    return Array.isArray(value) ? value : [];
  }

  function rawPlatform(game) {
    if (!game || typeof game !== 'object') {
      return '';
    }
    return typeof game.platform === 'string' ? game.platform : '';
  }

  function displayPlatform(value) {
    return typeof value === 'string' && value.trim() !== '' ? value : '未知平台';
  }

  function rawGameName(game) {
    if (!game || typeof game !== 'object') {
      return '';
    }
    return typeof game.game === 'string' ? game.game : '';
  }

  function displayGameName(game) {
    const name = rawGameName(game);
    return name.trim() === '' ? '未知游戏' : name;
  }

  function rawSha(game) {
    if (!game || typeof game !== 'object') {
      return '';
    }
    return typeof game.rom_sha256 === 'string' ? game.rom_sha256 : '';
  }

  function shortSha(value, length) {
    if (typeof value !== 'string' || value === '') {
      return '—';
    }
    return value.slice(0, length || 8);
  }

  function unitLabel(value) {
    if (typeof value === 'string' && UNIT_LABELS[value]) {
      return UNIT_LABELS[value];
    }
    return typeof value === 'string' && value !== '' ? value : '未知单元';
  }

  function gameUnits(game) {
    return game && Array.isArray(game.units) ? game.units : [];
  }

  function gameFilesCount(game) {
    return gameUnits(game).reduce((total, unit) => {
      return total + (unit && Array.isArray(unit.files) ? unit.files.length : 0);
    }, 0);
  }

  function gameBytes(game) {
    if (!game || typeof game !== 'object') {
      return null;
    }
    if (!isBlank(game.bytes) && Number.isFinite(Number(game.bytes))) {
      return Number(game.bytes);
    }
    const units = gameUnits(game);
    if (!units.length) {
      return null;
    }
    return units.reduce((total, unit) => {
      const size = Number(unit && unit.bytes);
      return total + (Number.isFinite(size) && size >= 0 ? size : 0);
    }, 0);
  }

  function gameUpdatedAt(game) {
    if (game && !isBlank(game.updated_at)) {
      return game.updated_at;
    }
    const units = gameUnits(game);
    for (let index = 0; index < units.length; index += 1) {
      if (units[index] && !isBlank(units[index].updated_at)) {
        return units[index].updated_at;
      }
    }
    return '';
  }

  function scopeText(value) {
    return typeof value === 'string' && value !== '' ? value : '—';
  }

  function deviceText(value) {
    return typeof value === 'string' && value !== '' ? value : '—';
  }

  function normalizeCloudPathInput(value) {
    if (value === null || value === undefined) {
      return { ok: true, path: '' };
    }
    if (typeof value !== 'string') {
      return { ok: false, error: '路径参数必须是文本。' };
    }
    if (value.includes('\0')) {
      return { ok: false, error: '路径中包含无效字符。' };
    }
    if (value.includes('\\')) {
      return { ok: false, error: '路径不能包含反斜杠。' };
    }
    const trimmed = value.replace(/^\/+/, '').replace(/\/+$/, '');
    if (trimmed === '') {
      return { ok: true, path: '' };
    }
    const parts = trimmed.split('/').filter((part) => part !== '');
    if (!parts.length) {
      return { ok: true, path: '' };
    }
    if (parts.some((part) => part === '.' || part === '..')) {
      return { ok: false, error: '路径不能包含 . 或 .. 片段。' };
    }
    return { ok: true, path: parts.join('/') };
  }

  function joinCloudPath(base, name) {
    const left = typeof base === 'string' ? base.replace(/\/+$/, '') : '';
    const right = typeof name === 'string' ? name.replace(/^\/+/, '') : '';
    if (left === '') {
      return right;
    }
    if (right === '') {
      return left;
    }
    return `${left}/${right}`;
  }

  function parentCloudPath(path) {
    if (typeof path !== 'string' || path === '') {
      return '';
    }
    const index = path.lastIndexOf('/');
    return index < 0 ? '' : path.slice(0, index);
  }

  function filesHash(path) {
    if (!path) {
      return '#/files';
    }
    return `#/files?${new URLSearchParams({ path }).toString()}`;
  }

  function currentLibraryId() {
    if (typeof state.backend === 'string' && state.backend !== '') {
      return state.backend;
    }
    const fallback = asArray(state.backends)[0];
    return fallback && typeof fallback.id === 'string' ? fallback.id : '';
  }

  function libraryBase() {
    const id = currentLibraryId();
    return id ? `${API.libraries}/${encodeURIComponent(id)}` : API.libraries;
  }

  function downloadHref(path) {
    return `${libraryBase()}/download?${new URLSearchParams({ path }).toString()}`;
  }

  function previewHref(path) {
    return `${libraryBase()}/preview?${new URLSearchParams({ path }).toString()}`;
  }

  function trashDownloadHref(name) {
    return `${libraryBase()}/trash/download?${new URLSearchParams({ name }).toString()}`;
  }

  function formatMetaValue(value) {
    if (value === null || value === undefined) {
      return '—';
    }
    if (typeof value === 'string') {
      return value === '' ? '—' : value;
    }
    if (typeof value === 'number' || typeof value === 'boolean') {
      return String(value);
    }
    if (Array.isArray(value)) {
      return `[${value.length} 项]`;
    }
    if (typeof value === 'object') {
      return `{${Object.keys(value).length} 个字段}`;
    }
    return String(value);
  }

  function metaJSON(value) {
    if (!value || typeof value !== 'object') {
      return null;
    }
    try {
      return JSON.stringify(value, null, 2);
    } catch (error) {
      return null;
    }
  }

  function createElement(tag, attributes) {
    const node = document.createElement(tag);
    if (!attributes) {
      return node;
    }
    Object.keys(attributes).forEach((key) => {
      const value = attributes[key];
      if (value === null || value === undefined) {
        return;
      }
      if (key === 'class') {
        node.className = String(value);
        return;
      }
      if (key === 'text') {
        node.textContent = String(value);
        return;
      }
      if (key === 'dataset') {
        Object.keys(value).forEach((datasetKey) => {
          if (value[datasetKey] !== null && value[datasetKey] !== undefined) {
            node.dataset[datasetKey] = String(value[datasetKey]);
          }
        });
        return;
      }
      if (key === 'value') {
        node.value = value;
        return;
      }
      if (key === 'style' || /^on/i.test(key)) {
        throw new Error('管理页不允许内联样式或内联事件属性。');
      }
      if (BOOLEAN_ATTRIBUTES.has(key)) {
        if (value) {
          node.setAttribute(key, '');
        } else {
          node.removeAttribute(key);
        }
        return;
      }
      node.setAttribute(key, value === true ? '' : String(value));
    });
    return node;
  }

  function appendChildren(parent) {
    const children = Array.prototype.slice.call(arguments, 1);
    children.forEach((child) => {
      if (child === null || child === undefined || child === false) {
        return;
      }
      if (Array.isArray(child)) {
        appendChildren.apply(null, [parent].concat(child));
        return;
      }
      if (child instanceof Node) {
        parent.appendChild(child);
        return;
      }
      parent.appendChild(document.createTextNode(String(child)));
    });
  }

  function h(tag, attributes) {
    const node = createElement(tag, attributes);
    appendChildren.apply(null, [node].concat(Array.prototype.slice.call(arguments, 2)));
    return node;
  }

  function fragment() {
    const node = document.createDocumentFragment();
    appendChildren.apply(null, [node].concat(Array.prototype.slice.call(arguments)));
    return node;
  }

  function textNode(tag, className, text) {
    return h(tag, { class: className, text });
  }

  function platformBadge(value) {
    return h('span', { class: 'badge badge-platform', text: displayPlatform(value) });
  }

  function versionBadge(value) {
    return h('span', { class: 'badge badge-version', text: formatVersion(value) });
  }

  function statusPill(text, kind) {
    const className = kind ? `status-pill ${kind}` : 'status-pill';
    return h('span', { class: className, text });
  }

  function pageHead(title, subtitle, actions) {
    const heading = h('div', { class: 'page-heading' },
      h('h1', { class: 'page-title', text: title }),
      h('p', { class: 'page-subtitle', text: subtitle })
    );
    return h('header', { class: 'page-head' },
      heading,
      actions ? h('div', { class: 'page-actions' }, actions) : null
    );
  }

  function libraryBreadcrumb(section) {
    const library = currentLibrary();
    const items = [
      h('a', { class: 'breadcrumb-link', href: '#/libraries', text: '存储库' }),
      h('span', { class: 'breadcrumb-separator', 'aria-hidden': 'true', text: '/' }),
      h('span', { class: 'breadcrumb-current', text: libraryDisplayName(library) })
    ];
    if (section) {
      items.push(h('span', { class: 'breadcrumb-separator', 'aria-hidden': 'true', text: '/' }));
      items.push(h('span', { class: 'breadcrumb-current', text: section }));
    }
    return h('nav', { class: 'breadcrumb', 'aria-label': '存储库位置' }, items);
  }

  function skeletonLine(widthClass, extraClass) {
    const className = `skeleton skeleton-line ${widthClass}${extraClass ? ` ${extraClass}` : ''}`;
    return h('div', { class: className, 'aria-hidden': 'true' });
  }

  function loadingLabel(text) {
    return h('p', { class: 'sr-only', role: 'status', text });
  }

  function buildEmptyState(options) {
    const actions = asArray(options.actions);
    return h('div', { class: 'empty-state' },
      h('div', { class: 'empty-mark', 'aria-hidden': 'true', text: options.mark || '◇' }),
      h('h2', { class: 'empty-title', text: options.title || '暂无内容' }),
      h('p', { class: 'empty-text', text: options.text || '' }),
      actions.length ? h('div', { class: 'empty-actions' }, actions) : null
    );
  }

  function buildInfoRow(label, valueNode) {
    return h('div', { class: 'info-row' },
      h('dt', { class: 'info-label', text: label }),
      h('dd', { class: 'info-value' },
        valueNode instanceof Node ? valueNode : String(valueNode)
      )
    );
  }

  function apiError(message, options) {
    const error = new Error(message);
    const settings = options || {};
    error.name = 'ApiError';
    error.code = settings.code || '';
    error.detail = settings.detail || '';
    error.status = settings.status || 0;
    error.auth = Boolean(settings.auth);
    error.offline = Boolean(settings.offline);
    return error;
  }

  function describeError(error) {
    if (error && (error.auth || error.status === 401)) {
      return {
        kind: 'auth',
        icon: '锁',
        title: '需要登录',
        message: '此服务要求 HTTP Basic 认证。请在浏览器弹出的登录框中输入用户名和密码，然后重新加载页面。',
        code: 'HTTP 401'
      };
    }
    if (error && (error.offline || error.code === 'offline')) {
      return {
        kind: 'offline',
        icon: '!',
        title: '无法连接服务器',
        message: '请确认 linksave-server 正在运行，并检查当前网络能否访问该服务。',
        code: error.code || 'offline'
      };
    }
    const code = error && error.code ? String(error.code) : '';
    const label = ERROR_LABELS[code] || '';
    const detail = error && error.detail ? String(error.detail) : '';
    let message = detail || (error && error.message ? String(error.message) : '请稍后重试。');
    if (label && message.indexOf(label) !== 0) {
      message = `${label}：${message}`;
    }
    if (!message) {
      message = '请稍后重试。';
    }
    return {
      kind: 'error',
      icon: '!',
      title: '加载失败',
      message,
      code: code || (error && error.status ? `HTTP ${error.status}` : '')
    };
  }

  /* =========================================================================
   * 网络层
   * ========================================================================= */

  function buildURL(path, query) {
    if (!query) {
      return path;
    }
    const params = new URLSearchParams();
    Object.keys(query).forEach((key) => {
      const value = query[key];
      if (value !== null && value !== undefined) {
        params.set(key, String(value));
      }
    });
    const encoded = params.toString();
    return encoded === '' ? path : `${path}?${encoded}`;
  }

  async function requestJSON(path, options) {
    const settings = options || {};
    const method = settings.method || 'GET';
    const headers = { Accept: 'application/json' };
    if (method !== 'GET' && method !== 'HEAD') {
      headers[WEB_GUARD_HEADER] = '1';
    }
    if (settings.headers) {
      Object.assign(headers, settings.headers);
    }
    const fetchOptions = {
      method,
      credentials: 'same-origin',
      cache: 'no-store',
      headers
    };
    if (settings.body !== undefined) {
      fetchOptions.body = settings.body;
    }
    let response;
    try {
      response = await fetch(buildURL(path, settings.query), fetchOptions);
    } catch (error) {
      if (error && error.name === 'AbortError') {
        throw error;
      }
      setConnection('offline');
      throw apiError('无法连接服务器。', {
        code: 'offline',
        offline: true
      });
    }

    if (response.status === 401) {
      setConnection('auth');
      throw apiError('需要登录。', {
        status: 401,
        code: 'auth',
        auth: true,
        detail: '需要登录'
      });
    }

    setConnection('online');
    let raw = '';
    try {
      raw = await response.text();
    } catch (error) {
      throw apiError('读取服务端响应失败。', {
        status: response.status,
        code: 'invalid_response'
      });
    }

    let payload = null;
    if (raw.trim() !== '') {
      try {
        payload = JSON.parse(raw);
      } catch (error) {
        if (response.ok) {
          throw apiError('服务端返回了无法解析的 JSON 数据。', {
            status: response.status,
            code: 'invalid_response'
          });
        }
      }
    }

    if (!response.ok) {
      const code = payload && typeof payload.error === 'string' ? payload.error : '';
      const detail = payload && typeof payload.detail === 'string' ? payload.detail : '';
      throw apiError(detail || `请求失败（HTTP ${response.status}）。`, {
        status: response.status,
        code,
        detail
      });
    }

    if (response.status === 204 || raw.trim() === '') {
      return { ok: true };
    }
    if (!payload || typeof payload !== 'object') {
      throw apiError('服务端返回的数据为空或格式不正确。', {
        status: response.status,
        code: 'invalid_response'
      });
    }
    if (payload.ok === false) {
      const code = typeof payload.error === 'string' ? payload.error : '';
      const detail = typeof payload.detail === 'string' ? payload.detail : '';
      throw apiError(detail || '请求没有完成。', { code, detail });
    }
    return payload;
  }

  const api = Object.freeze({
    async getSession() {
      return requestJSON(API.session);
    },
    async login(username, password) {
      return requestJSON(API.login, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ username, password })
      });
    },
    async logout() {
      return requestJSON(API.logout, { method: 'POST' });
    },
    async getUsers() {
      const payload = await requestJSON(API.users);
      if (!Array.isArray(payload.users)) {
        throw apiError('用户列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async createUser(username, displayName, password) {
      return requestJSON(API.users, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          username,
          display_name: displayName,
          password
        })
      });
    },
    async updateUser(username, patch) {
      return requestJSON(`${API.users}/${encodeURIComponent(username)}`, {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(patch)
      });
    },
    async getWebDAV() {
      const payload = await requestJSON(API.webdav);
      if (!Array.isArray(payload.libraries)) {
        throw apiError('WebDAV 列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async createWebDAV(payload) {
      return requestJSON(API.webdav, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async updateWebDAV(id, payload) {
      return requestJSON(`${API.webdav}/${encodeURIComponent(id)}`, {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async deleteWebDAV(id) {
      return requestJSON(`${API.webdav}/${encodeURIComponent(id)}`, {
        method: 'DELETE'
      });
    },
    async testWebDAV(id) {
      return requestJSON(`${API.webdav}/${encodeURIComponent(id)}/test`, {
        method: 'POST'
      });
    },
    async getS3() {
      const payload = await requestJSON(API.s3);
      if (!Array.isArray(payload.libraries)) {
        throw apiError('S3 列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async createS3(payload) {
      return requestJSON(API.s3, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async updateS3(id, payload) {
      return requestJSON(`${API.s3}/${encodeURIComponent(id)}`, {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async deleteS3(id) {
      return requestJSON(`${API.s3}/${encodeURIComponent(id)}`, {
        method: 'DELETE'
      });
    },
    async testS3(id) {
      return requestJSON(`${API.s3}/${encodeURIComponent(id)}/test`, {
        method: 'POST'
      });
    },
    async getLibraries() {
      const payload = await requestJSON(API.libraries);
      if (!Array.isArray(payload.libraries)) {
        throw apiError('存储库列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async verifyLibrary(id) {
      return requestJSON(`/v1/web/libraries/${encodeURIComponent(id)}/verify`);
    },
    async importLibrary(id, file) {
      return requestJSON(`/v1/web/libraries/${encodeURIComponent(id)}/import`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/zip' },
        body: file
      });
    },
    async getLibrarySync(sourceId, targetId) {
      const query = targetId ? { target: targetId } : {};
      return requestJSON(`/v1/web/libraries/${encodeURIComponent(sourceId)}/sync`, { query });
    },
    async syncLibrary(sourceId, payload) {
      return requestJSON(`/v1/web/libraries/${encodeURIComponent(sourceId)}/sync`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async getOverview() {
      return requestJSON(`${libraryBase()}/overview`);
    },
    async getGames() {
      const payload = await requestJSON(`${libraryBase()}/games`);
      if (!Array.isArray(payload.games)) {
        throw apiError('游戏列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async getGame(platform, sha) {
      const payload = await requestJSON(`${libraryBase()}/game`, {
        query: { platform, sha }
      });
      if (!payload.game || typeof payload.game !== 'object') {
        throw apiError('游戏详情格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async deleteGame(platform, sha) {
      return requestJSON(`${libraryBase()}/game`, {
        method: 'DELETE',
        query: { platform, sha }
      });
    },
    async deleteUnit(platform, sha, unit, scope) {
      const query = { platform, sha, unit };
      if (typeof scope === 'string' && scope !== '') {
        query.scope = scope;
      }
      return requestJSON(`${libraryBase()}/unit`, {
        method: 'DELETE',
        query
      });
    },
    async uploadSav(platform, sha, file) {
      return requestJSON(`${libraryBase()}/sav`, {
        method: 'POST',
        query: { platform, sha },
        headers: { 'Content-Type': 'application/octet-stream' },
        body: file
      });
    },
    async uploadState(platform, sha, scope, template, file) {
      const query = { platform, sha };
      if (typeof scope === 'string' && scope !== '') {
        query.scope = scope;
      }
      if (typeof template === 'string' && template !== '') {
        query.template = template;
      }
      return requestJSON(`${libraryBase()}/state`, {
        method: 'POST',
        query,
        headers: { 'Content-Type': 'application/octet-stream' },
        body: file
      });
    },
    async getTrash() {
      const payload = await requestJSON(`${libraryBase()}/trash`);
      if (!Array.isArray(payload.entries)) {
        throw apiError('回收站列表格式不正确。', { code: 'invalid_response' });
      }
      return payload;
    },
    async restoreTrash(name, expectedTargetRevision) {
      return requestJSON(`${libraryBase()}/trash/restore`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          name,
          expected_target_revision: expectedTargetRevision || ''
        })
      });
    },
    async getHistory(platform, sha, unit, scope) {
      const query = { platform, sha, unit };
      if (typeof scope === 'string' && scope !== '') {
        query.scope = scope;
      }
      return requestJSON(`${libraryBase()}/history`, { query });
    },
    async restoreHistory(payload) {
      return requestJSON(`${libraryBase()}/history/restore`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async pinHistory(payload) {
      return requestJSON(`${libraryBase()}/history/pin`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async pruneHistory(payload) {
      return requestJSON(`${libraryBase()}/history/prune`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async getConflicts() {
      const payload = await requestJSON(`${libraryBase()}/conflicts`);
      if (!Array.isArray(payload.entries)) {
        throw apiError('冲突备份列表格式不正确。', { code: 'invalid_response' });
      }
      return payload.entries;
    },
    async restoreConflict(payload) {
      return requestJSON(`${libraryBase()}/conflicts/restore`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
    },
    async inspectLocalConflicts(file) {
      return requestJSON(`${libraryBase()}/local-conflicts/inspect`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-tar' },
        body: file
      });
    },
    async restoreLocalConflict(file, payload) {
      return requestJSON(`${libraryBase()}/local-conflicts/restore`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-tar' },
        query: payload,
        body: file
      });
    },
    async purgeTrash(name) {
      return requestJSON(`${libraryBase()}/trash`, {
        method: 'DELETE',
        query: { name }
      });
    },
    async listObjects(path) {
      const payload = await requestJSON(API.objects, {
        query: { path, list: 1 }
      });
      if (!Array.isArray(payload.entries)) {
        throw apiError('目录列表格式不正确。', { code: 'invalid_response' });
      }
      return payload.entries;
    }
  });

  /* =========================================================================
   * 页头、提示、连接状态
   * ========================================================================= */

  function currentLibrary() {
    return asArray(state.backends).find((library) => library.id === state.backend) || null;
  }

  function backendReadOnly() {
    const library = currentLibrary();
    return Boolean(library && library.read_only);
  }

  function libraryDisplayName(library) {
    if (!library) {
      return '存储库';
    }
    return typeof library.name === 'string' && library.name !== '' ? library.name : library.id;
  }

  function libraryKindLabel(kind) {
    if (kind === 'local') {
      return '本地 HTTP';
    }
    if (kind === 'webdav') {
      return 'WebDAV';
    }
    if (kind === 's3') {
      return 'S3 对象存储';
    }
    return typeof kind === 'string' && kind !== '' ? kind : '存储库';
  }

  async function loadLibraries() {
    const payload = await api.getLibraries();
    state.backends = payload.libraries;
    const ids = state.backends.map((library) => library.id);
    if (!state.backend || !ids.includes(state.backend)) {
      const preferred = typeof payload.default === 'string' && ids.includes(payload.default)
        ? payload.default
        : (ids[0] || '');
      state.backend = preferred;
    }
  }

  function isAdmin() {
    return Boolean(state.auth.user && state.auth.user.role === 'admin');
  }

  function canManageUsers() {
    return state.auth.mode === 'session' && isAdmin();
  }

  function authDisplayName() {
    const user = state.auth.user;
    if (!user) {
      return '';
    }
    const name = typeof user.display_name === 'string' && user.display_name !== ''
      ? user.display_name
      : user.username;
    return state.auth.mode === 'legacy' ? `${name} · 管理员` : `${name} · ${user.role === 'admin' ? '管理员' : '用户'}`;
  }

  function applyAuthChrome() {
    document.body.classList.toggle('auth-login', !state.auth.authenticated);
    asArray(dom.navLinks).forEach((link) => {
      if (link.getAttribute('data-nav') === 'users') {
        link.hidden = !state.auth.authenticated || !canManageUsers();
      } else if (link.getAttribute('data-nav') === 'webdav' || link.getAttribute('data-nav') === 's3') {
        link.hidden = !state.auth.authenticated || !isAdmin();
      } else {
        link.hidden = !state.auth.authenticated;
      }
    });
    if (dom.userMenu) {
      dom.userMenu.hidden = !state.auth.authenticated;
    }
    if (dom.userLabel) {
      dom.userLabel.textContent = authDisplayName();
    }
    if (dom.logoutButton) {
      dom.logoutButton.hidden = state.auth.mode !== 'session';
    }
  }

  function renderLoginPage(message) {
    const error = typeof message === 'string' && message !== ''
      ? h('p', { class: 'login-error', role: 'alert', text: message })
      : null;
    const form = h('form', { class: 'card login-card', id: 'login-form', novalidate: 'novalidate' },
      h('label', { class: 'login-field' },
        h('span', { text: '用户名' }),
        h('input', {
          id: 'login-username',
          name: 'username',
          type: 'text',
          autocomplete: 'username',
          required: 'required',
          autofocus: 'autofocus'
        })
      ),
      h('label', { class: 'login-field' },
        h('span', { text: '密码' }),
        h('input', {
          id: 'login-password',
          name: 'password',
          type: 'password',
          autocomplete: 'current-password',
          required: 'required'
        })
      ),
      error,
      h('button', { class: 'btn btn-primary login-submit', type: 'submit', text: '登录' })
    );
    return h('div', { class: 'route-page login-page' },
      pageHead('登录', '登录后可管理你自己的本地 HTTP 存档库。'),
      form
    );
  }

  async function showLoginScreen(message) {
    state.auth.authenticated = false;
    state.auth.user = null;
    applyAuthChrome();
    setDocumentTitle('登录');
    dom.view.setAttribute('aria-busy', 'false');
    dom.view.replaceChildren(renderLoginPage(message || ''));
    setRefreshing(false);
  }

  async function loadSession() {
    const payload = await api.getSession();
    state.auth.mode = payload.mode === 'legacy' ? 'legacy' : 'session';
    state.auth.authenticated = Boolean(payload.authenticated);
    state.auth.user = payload.user || null;
    applyAuthChrome();
    return payload;
  }

  async function completeLogin() {
    await loadLibraries();
    applyAuthChrome();
    if (window.location.hash === '' || window.location.hash === '#' || window.location.hash === '#/login') {
      window.location.hash = '#/libraries';
    }
    await router.show({});
  }

  async function handleLoginSubmit(event) {
    event.preventDefault();
    const form = event.target instanceof HTMLFormElement ? event.target : null;
    if (!form) {
      return;
    }
    const username = form.elements.username.value.trim();
    const password = form.elements.password.value;
    if (username === '' || password === '') {
      await showLoginScreen('请输入用户名和密码。');
      return;
    }
    const submit = form.querySelector('button[type="submit"]');
    if (submit) {
      submit.disabled = true;
    }
    try {
      const payload = await api.login(username, password);
      state.auth.mode = 'session';
      state.auth.authenticated = true;
      state.auth.user = payload.user || null;
      await completeLogin();
    } catch (error) {
      const info = describeError(error);
      await showLoginScreen(info.code === 'auth' ? '用户名或密码不正确。' : info.message);
    }
  }

  async function handleLogout() {
    try {
      await api.logout();
    } catch (error) {
      // The cookie may already be invalid; still show the login page.
    }
    state.auth.mode = 'session';
    state.auth.authenticated = false;
    state.auth.user = null;
    state.backends = [];
    state.backend = '';
    window.location.hash = '#/login';
    await showLoginScreen('');
  }

  function setConnection(status) {
    if (!CONNECTION_META[status] || state.connection === status) {
      return;
    }
    state.connection = status;
    if (!dom.connectionStatus) {
      return;
    }
    dom.connectionStatus.dataset.state = status;
    dom.connectionStatus.setAttribute('title', `连接状态：${CONNECTION_META[status]}`);
    if (dom.connectionLabel) {
      dom.connectionLabel.textContent = CONNECTION_META[status];
    }
  }

  function setRefreshing(value) {
    state.refreshing = Boolean(value);
    if (!dom.refreshButton) {
      return;
    }
    dom.refreshButton.disabled = state.refreshing;
    dom.refreshButton.classList.toggle('is-spinning', state.refreshing);
    if (state.refreshing) {
      dom.refreshButton.setAttribute('aria-busy', 'true');
    } else {
      dom.refreshButton.removeAttribute('aria-busy');
    }
  }

  function setActiveNav(navName) {
    asArray(dom.navLinks).forEach((link) => {
      if (link.dataset.nav === navName && navName !== '') {
        link.setAttribute('aria-current', 'page');
      } else {
        link.removeAttribute('aria-current');
      }
    });
  }

  function routeTitle() {
    const meta = ROUTE_META[state.route.name] || ROUTE_META.notfound;
    return meta.title;
  }

  function setDocumentTitle(title) {
    document.title = title ? `${title} · LinkSave` : 'LinkSave';
  }

  function announce(message) {
    if (!dom.routeAnnouncer) {
      return;
    }
    dom.routeAnnouncer.textContent = message;
  }

  function removeToast(toast) {
    if (toast && toast.parentNode) {
      toast.parentNode.removeChild(toast);
    }
  }

  function showToast(message, type) {
    if (!dom.toastRegion) {
      return;
    }
    const kind = type === 'error' || type === 'info' ? type : 'success';
    const icons = { success: '✓', error: '!', info: 'i' };
    const toast = h('div', {
      class: `toast is-${kind}`,
      role: kind === 'error' ? 'alert' : 'status'
    },
      h('span', { class: 'toast-icon', 'aria-hidden': 'true', text: icons[kind] }),
      h('p', { class: 'toast-body', text: String(message || '') }),
      h('button', {
        class: 'toast-close',
        type: 'button',
        'aria-label': '关闭提示',
        text: '×'
      })
    );
    const closeButton = toast.querySelector('.toast-close');
    const timer = window.setTimeout(() => removeToast(toast), 4800);
    closeButton.addEventListener('click', () => {
      window.clearTimeout(timer);
      removeToast(toast);
    });
    dom.toastRegion.appendChild(toast);
    state.toastSeq += 1;
    const toasts = dom.toastRegion.querySelectorAll('.toast');
    if (toasts.length > 4) {
      removeToast(toasts[0]);
    }
  }

  async function copyText(text) {
    if (!text) {
      showToast('没有可复制的内容。', 'error');
      return;
    }
    let copied = false;
    if (navigator.clipboard && window.isSecureContext) {
      try {
        await navigator.clipboard.writeText(text);
        copied = true;
      } catch (error) {
        copied = false;
      }
    }
    if (!copied) {
      const previousFocus = document.activeElement;
      const helper = h('textarea', {
        class: 'clipboard-helper',
        readonly: true,
        tabindex: '-1',
        'aria-hidden': 'true'
      });
      helper.value = text;
      document.body.appendChild(helper);
      try {
        helper.focus();
        helper.select();
        copied = document.execCommand('copy');
      } catch (error) {
        copied = false;
      }
      helper.remove();
      if (previousFocus && typeof previousFocus.focus === 'function') {
        previousFocus.focus();
      }
    }
    if (copied) {
      showToast('SHA-256 已复制。', 'success');
    } else {
      showToast('复制失败，请手动选择 SHA-256 文本。', 'error');
    }
  }

  /* =========================================================================
   * 通用骨架与错误页
   * ========================================================================= */

  function skeletonPageHead(title, subtitle) {
    return pageHead(title, subtitle);
  }

  function buildOverviewSkeleton() {
    const stats = h('div', { class: 'skeleton-stats' });
    for (let index = 0; index < 4; index += 1) {
      stats.appendChild(h('div', { class: 'skeleton-stat' },
        skeletonLine('sk-30'),
        h('div', { class: 'skeleton skeleton-title sk-70' }),
        skeletonLine('sk-45', 'is-sm')
      ));
    }
    const main = h('div', { class: 'overview-main' },
      h('div', { class: 'skeleton-panel' },
        h('div', { class: 'skeleton skeleton-title sk-30' }),
        skeletonLine('sk-100'),
        skeletonLine('sk-90'),
        skeletonLine('sk-75')
      ),
      h('div', { class: 'skeleton-panel' },
        h('div', { class: 'skeleton skeleton-title sk-35' }),
        skeletonLine('sk-100'),
        skeletonLine('sk-85'),
        skeletonLine('sk-65')
      )
    );
    const side = h('div', { class: 'overview-side' },
      h('div', { class: 'skeleton-panel' },
        h('div', { class: 'skeleton skeleton-title sk-40' }),
        skeletonLine('sk-100'),
        skeletonLine('sk-100'),
        skeletonLine('sk-60')
      )
    );
    return h('div', { class: 'route-page' },
      skeletonPageHead('概览', ROUTE_META.overview.subtitle),
      loadingLabel('正在加载概览…'),
      stats,
      h('div', { class: 'overview-layout' }, main, side)
    );
  }

  function buildLibrariesSkeleton() {
    const cards = h('div', { class: 'libraries-grid' });
    for (let index = 0; index < 2; index += 1) {
      cards.appendChild(h('div', { class: 'skeleton-panel library-skeleton' },
        skeletonLine('sk-30'),
        h('div', { class: 'skeleton skeleton-title sk-60' }),
        skeletonLine('sk-90'),
        skeletonLine('sk-45', 'is-sm')
      ));
    }
    return h('div', { class: 'route-page' },
      skeletonPageHead('存储库', ROUTE_META.libraries.subtitle),
      loadingLabel('正在加载存储库…'),
      cards
    );
  }

  function renderLibrariesPage() {
    const libraries = asArray(state.backends);
    const root = h('div', { class: 'route-page' },
      pageHead(
        '存储库',
        ROUTE_META.libraries.subtitle,
        [h('button', {
          class: 'btn btn-ghost btn-sm',
          type: 'button',
          'data-action': 'refresh-libraries',
          text: '刷新列表'
        })]
      )
    );
    if (!libraries.length) {
      root.appendChild(buildEmptyState({
        title: '没有可用的存储库',
        text: '本地 HTTP 库应该始终存在；如果页面为空，请检查服务端日志。',
        actions: [h('button', {
          class: 'btn',
          type: 'button',
          'data-action': 'refresh-libraries',
          text: '重试'
        })]
      }));
      return root;
    }
    const cards = libraries.map((library) => {
      const stats = library.stats && typeof library.stats === 'object' ? library.stats : {};
      const id = typeof library.id === 'string' ? library.id : '';
      const encoded = encodeURIComponent(id);
      const online = library.status !== 'error';
      const warnings = asArray(library.warnings);
      const base = `#/libraries/${encoded}`;
      return h('article', { class: 'card library-card', 'data-library': id },
        h('div', { class: 'library-card-head' },
          h('div', { class: 'library-title-row' },
            h('span', { class: 'badge badge-neutral', text: libraryKindLabel(library.kind) }),
            library.read_only
              ? h('span', { class: 'badge badge-warn', text: '只读' })
              : null
          ),
          h('h2', { class: 'library-name', text: libraryDisplayName(library) }),
          h('code', { class: 'library-root', text: library.root || '—' })
        ),
        h('div', { class: 'library-status-row' },
          h('span', {
            class: `status-pill ${online ? 'is-ok' : 'is-error'}`,
            text: online ? '在线' : '连接异常'
          }),
          h('span', {
            class: 'library-count-hint',
            text: warnings.length ? `${warnings.length} 条提示` : ''
          })
        ),
        h('div', { class: 'library-stats' },
          h('div', { class: 'library-stat' },
            h('span', { class: 'library-stat-label', text: '游戏' }),
            h('strong', { class: 'library-stat-value', text: formatNumber(stats.games) })
          ),
          h('div', { class: 'library-stat' },
            h('span', { class: 'library-stat-label', text: '单元' }),
            h('strong', { class: 'library-stat-value', text: formatNumber(stats.units) })
          ),
          h('div', { class: 'library-stat' },
            h('span', { class: 'library-stat-label', text: '文件' }),
            h('strong', { class: 'library-stat-value', text: formatNumber(stats.files) })
          ),
          h('div', { class: 'library-stat' },
            h('span', { class: 'library-stat-label', text: '占用' }),
            h('strong', { class: 'library-stat-value', text: formatBytes(stats.bytes) })
          )
        ),
        !online && library.last_error
          ? h('p', { class: 'library-error', text: String(library.last_error) })
          : null,
        h('div', { class: 'library-actions' },
          h('a', { class: 'btn btn-primary', href: `${base}/saves`, text: '管理存档库' }),
          libraries.length > 1
            ? h('button', {
              class: 'btn btn-ghost',
              type: 'button',
              'data-action': 'sync-library',
              'data-id': id,
              text: '同步存档'
            })
            : null,
          h('a', { class: 'btn btn-ghost', href: `${base}/trash`, text: '回收站' }),
          h('button', {
            class: 'btn btn-ghost',
            type: 'button',
            'data-action': 'verify-library',
            'data-id': id,
            text: '校验完整性'
          }),
          h('a', {
            class: 'btn btn-ghost',
            href: `/v1/web/libraries/${encodeURIComponent(id)}/export`,
            text: '导出备份'
          }),
          h('button', {
            class: 'btn btn-ghost',
            type: 'button',
            'data-action': 'import-library',
            'data-id': id,
            text: '导入备份'
          })
        )
      );
    });
    root.appendChild(h('div', { class: 'libraries-grid' }, cards));
    return root;
  }

  function renderWebDAVSkeleton() {
    return h('div', { class: 'route-page' },
      skeletonPageHead('WebDAV', ROUTE_META.webdav.subtitle),
      loadingLabel('正在加载 WebDAV 连接…'),
      h('div', { class: 'skeleton-panel' },
        skeletonLine('sk-30'),
        skeletonLine('sk-90'),
        skeletonLine('sk-70')
      )
    );
  }

  function webDAVFormItem() {
    const items = asArray(state.webdav.items);
    const id = state.webdav.editingId;
    return items.find((item) => item.id === id) || null;
  }

  function renderWebDAVPage() {
    const editing = webDAVFormItem();
    const items = asArray(state.webdav.items);
    const root = h('div', { class: 'route-page' },
      pageHead(
        'WebDAV',
        ROUTE_META.webdav.subtitle,
        [h('button', {
          class: 'btn btn-ghost btn-sm',
          type: 'button',
          'data-action': 'refresh-webdav',
          text: '刷新列表'
        })]
      )
    );
    root.appendChild(h('section', { class: 'card webdav-form-card' },
      h('h2', { class: 'section-title', text: editing ? `编辑 ${editing.name || editing.id}` : '添加 WebDAV' }),
      h('p', { class: 'section-hint', text: '连接配置保存在服务端；密码不会返回浏览器。编辑时留空密码表示保留原密码。' }),
      h('div', { class: 'webdav-form-grid' },
        h('label', { class: 'login-field' },
          h('span', { text: '名称' }),
          h('input', { id: 'webdav-name', type: 'text', value: editing ? (editing.name || '') : '', autocomplete: 'off' })
        ),
        h('label', { class: 'login-field webdav-url-field' },
          h('span', { text: 'WebDAV URL（包含 layout.json 的 collection）' }),
          h('input', { id: 'webdav-url', type: 'url', value: editing ? (editing.url || '') : '', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '用户名' }),
          h('input', { id: 'webdav-username', type: 'text', value: editing ? (editing.username || '') : '', autocomplete: 'off' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: editing ? '新密码（留空保留）' : '密码' }),
          h('input', { id: 'webdav-password', type: 'password', value: '', autocomplete: 'new-password' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '超时秒数' }),
          h('input', { id: 'webdav-timeout', type: 'number', min: '1', max: '300', value: editing ? String(editing.timeout_seconds || 30) : '30' })
        ),
        h('label', { class: 'webdav-check' },
          h('input', { id: 'webdav-read-only', type: 'checkbox', checked: editing ? Boolean(editing.read_only) : false }),
          h('span', { text: '只读（禁止网页写入）' })
        )
      ),
      h('div', { class: 'webdav-form-actions' },
        h('button', {
          class: 'btn btn-primary',
          type: 'button',
          'data-action': 'save-webdav',
          text: editing ? '保存修改' : '添加连接'
        }),
        editing
          ? h('button', {
            class: 'btn btn-ghost',
            type: 'button',
            'data-action': 'cancel-webdav-edit',
            text: '取消编辑'
          })
          : null
      )
    ));

    if (state.webdav.configPath) {
      root.appendChild(h('p', { class: 'webdav-config-path', text: `配置文件：${state.webdav.configPath}` }));
    }
    if (!items.length) {
      root.appendChild(buildEmptyState({
        title: '还没有 WebDAV 连接',
        text: '使用上方表单添加一个 WebDAV 存储库。'
      }));
      return root;
    }
    const rows = items.map((item) => {
      const statusLabel = item.status === 'error' ? '连接异常' : (item.status === 'configured' ? '已配置' : '在线');
      const statusClass = item.status === 'error' ? 'is-error' : 'is-ok';
      const source = item.password_source === 'env'
        ? '环境变量'
        : (item.password_source === 'config' ? '配置文件' : '无密码');
      return h('article', { class: 'card webdav-card' },
        h('div', { class: 'webdav-card-head' },
          h('div', {},
            h('h3', { class: 'webdav-name', text: item.name || item.id }),
            h('code', { class: 'webdav-url', text: item.url || '—' })
          ),
          h('span', { class: `status-pill ${statusClass}`, text: statusLabel })
        ),
        h('p', { class: 'webdav-meta', text: `${item.id} · 用户 ${item.username || '—'} · 密码来源 ${source}${item.read_only ? ' · 只读' : ''}` }),
        h('div', { class: 'webdav-card-actions' },
          h('button', {
            class: 'btn btn-sm',
            type: 'button',
            'data-action': 'test-webdav',
            'data-id': item.id,
            text: '测试连接'
          }),
          h('button', {
            class: 'btn btn-sm',
            type: 'button',
            'data-action': 'edit-webdav',
            'data-id': item.id,
            text: '编辑'
          }),
          h('button', {
            class: 'btn btn-danger btn-sm',
            type: 'button',
            'data-action': 'delete-webdav',
            'data-id': item.id,
            text: '删除连接'
          })
        )
      );
    });
    root.appendChild(h('div', { class: 'webdav-list' }, rows));
    return root;
  }

  async function loadWebDAVRoute(token) {
    if (!isAdmin()) {
      dom.view.replaceChildren(renderNotFoundPage());
      return true;
    }
    dom.view.replaceChildren(renderWebDAVSkeleton());
    try {
      const payload = await api.getWebDAV();
      if (token !== state.routeToken || state.route.name !== 'webdav') {
        return false;
      }
      state.webdav.items = payload.libraries;
      state.webdav.configPath = typeof payload.config_path === 'string' ? payload.config_path : '';
      if (state.webdav.editingId && !state.webdav.items.some((item) => item.id === state.webdav.editingId)) {
        state.webdav.editingId = '';
      }
      state.webdav.loaded = true;
      dom.view.replaceChildren(renderWebDAVPage());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'webdav') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('webdav', error));
      return false;
    }
  }

  function webDAVFormPayload() {
    const name = document.getElementById('webdav-name');
    const url = document.getElementById('webdav-url');
    const username = document.getElementById('webdav-username');
    const password = document.getElementById('webdav-password');
    const timeout = document.getElementById('webdav-timeout');
    const readOnly = document.getElementById('webdav-read-only');
    return {
      name: name ? name.value.trim() : '',
      url: url ? url.value.trim() : '',
      username: username ? username.value.trim() : '',
      password: password ? password.value : '',
      read_only: Boolean(readOnly && readOnly.checked),
      timeout_seconds: timeout ? Number(timeout.value) || 30 : 30
    };
  }

  async function saveWebDAV(button) {
    const payload = webDAVFormPayload();
    if (payload.url === '') {
      showToast('WebDAV URL 不能为空。', 'error');
      return;
    }
    if (button) {
      button.disabled = true;
    }
    try {
      if (state.webdav.editingId) {
        await api.updateWebDAV(state.webdav.editingId, payload);
        showToast('WebDAV 连接已更新。', 'success');
      } else {
        await api.createWebDAV(payload);
        showToast('WebDAV 连接已添加。', 'success');
      }
      state.webdav.editingId = '';
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`保存失败：${describeError(error).message}`, 'error');
      if (button) {
        button.disabled = false;
      }
    }
  }

  async function testWebDAVConnection(button) {
    const id = button.getAttribute('data-id') || '';
    if (!id) {
      return;
    }
    const label = button.textContent;
    button.disabled = true;
    button.textContent = '测试中…';
    try {
      const result = await api.testWebDAV(id);
      if (result && result.ok) {
        const count = Number(result.entries) || 0;
        showToast(`连接成功：远端根目录可访问（${count} 项）。`, 'success');
      } else {
        const detail = result && result.detail ? String(result.detail) : '无法访问 WebDAV 根目录';
        showToast(`连接失败：${detail}`, 'error');
      }
    } catch (error) {
      showToast(`连接测试失败：${describeError(error).message}`, 'error');
    } finally {
      button.disabled = false;
      button.textContent = label;
    }
  }

  async function editWebDAV(button) {
    const id = button.getAttribute('data-id') || '';
    if (!id) {
      return;
    }
    state.webdav.editingId = id;
    await router.show({ scroll: false });
    const form = document.querySelector('.webdav-form-card');
    if (form) {
      form.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
  }

  async function cancelWebDAVEdit() {
    state.webdav.editingId = '';
    await router.show({ scroll: false });
  }

  async function deleteWebDAV(button) {
    const id = button.getAttribute('data-id') || '';
    const item = asArray(state.webdav.items).find((entry) => entry.id === id);
    if (!id || !window.confirm(`删除 WebDAV 连接“${item ? item.name || item.id : id}”？\n只删除服务端连接配置，不删除远端存档数据。`)) {
      return;
    }
    button.disabled = true;
    try {
      await api.deleteWebDAV(id);
      showToast('WebDAV 连接已删除，远端数据未受影响。', 'success');
      if (state.webdav.editingId === id) {
        state.webdav.editingId = '';
      }
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`删除失败：${describeError(error).message}`, 'error');
      button.disabled = false;
    }
  }

  function renderS3Skeleton() {
    return h('div', { class: 'route-page' },
      skeletonPageHead('S3', ROUTE_META.s3.subtitle),
      loadingLabel('正在加载 S3 连接…'),
      h('div', { class: 'skeleton-panel' },
        skeletonLine('sk-30'),
        skeletonLine('sk-90'),
        skeletonLine('sk-70')
      )
    );
  }

  function s3FormItem() {
    const items = asArray(state.s3.items);
    const id = state.s3.editingId;
    return items.find((item) => item.id === id) || null;
  }

  function renderS3Page() {
    const editing = s3FormItem();
    const items = asArray(state.s3.items);
    const pathStyle = editing && editing.path_style ? editing.path_style : 'auto';
    const root = h('div', { class: 'route-page' },
      pageHead(
        'S3',
        ROUTE_META.s3.subtitle,
        [h('button', {
          class: 'btn btn-ghost btn-sm',
          type: 'button',
          'data-action': 'refresh-s3',
          text: '刷新列表'
        })]
      )
    );
    root.appendChild(h('section', { class: 'card webdav-form-card' },
      h('h2', { class: 'section-title', text: editing ? `编辑 ${editing.name || editing.id}` : '添加 S3 兼容对象存储' }),
      h('p', { class: 'section-hint', text: '连接配置保存在服务端；Access Key 与 Secret Key 不会返回浏览器。编辑时 Secret Key 留空表示保留原密钥。Prefix 是桶内 key 前缀（layout.json 所在位置），可留空表示桶根。' }),
      h('div', { class: 'webdav-form-grid' },
        h('label', { class: 'login-field' },
          h('span', { text: '名称' }),
          h('input', { id: 's3-name', type: 'text', value: editing ? (editing.name || '') : '', autocomplete: 'off' })
        ),
        h('label', { class: 'login-field webdav-url-field' },
          h('span', { text: 'Endpoint（scheme://host[:port]，不含路径）' }),
          h('input', { id: 's3-endpoint', type: 'url', value: editing ? (editing.endpoint || '') : '', placeholder: 'https://<account>.r2.cloudflarestorage.com', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Region' }),
          h('input', { id: 's3-region', type: 'text', value: editing ? (editing.region || '') : 'auto', placeholder: 'auto / us-east-1 / …', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Bucket' }),
          h('input', { id: 's3-bucket', type: 'text', value: editing ? (editing.bucket || '') : '', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Prefix（桶内前缀，可留空）' }),
          h('input', { id: 's3-prefix', type: 'text', value: editing ? (editing.prefix || '') : '/linksave', placeholder: '/linksave', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Access Key ID' }),
          h('input', { id: 's3-access-key', type: 'text', value: editing ? (editing.access_key || '') : '', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: editing ? 'Secret Access Key（留空保留）' : 'Secret Access Key' }),
          h('input', { id: 's3-secret-key', type: 'password', value: '', autocomplete: 'new-password' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Secret 环境变量名（可选，优先于上面的密钥）' }),
          h('input', { id: 's3-secret-env', type: 'text', value: editing ? (editing.secret_key_env || '') : '', placeholder: '例如 LINKSAVE_R2_SECRET', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: 'Path-style 寻址' }),
          h('select', { id: 's3-path-style' },
            h('option', { value: 'auto', selected: pathStyle === 'auto', text: 'auto（自动判断）' }),
            h('option', { value: 'on', selected: pathStyle === 'on', text: 'on（强制路径风格，MinIO 常用）' }),
            h('option', { value: 'off', selected: pathStyle === 'off', text: 'off（强制虚拟主机风格）' })
          )
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '超时秒数' }),
          h('input', { id: 's3-timeout', type: 'number', min: '1', max: '300', value: editing ? String(editing.timeout_seconds || 30) : '30' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '索引（可留空使用默认，off 关闭）' }),
          h('input', { id: 's3-index', type: 'text', value: editing ? (editing.index || '') : '', autocomplete: 'off', spellcheck: 'false' })
        ),
        h('label', { class: 'webdav-check' },
          h('input', { id: 's3-read-only', type: 'checkbox', checked: editing ? Boolean(editing.read_only) : false }),
          h('span', { text: '只读（禁止网页写入）' })
        )
      ),
      h('div', { class: 'webdav-form-actions' },
        h('button', {
          class: 'btn btn-primary',
          type: 'button',
          'data-action': 'save-s3',
          text: editing ? '保存修改' : '添加连接'
        }),
        editing
          ? h('button', {
            class: 'btn btn-ghost',
            type: 'button',
            'data-action': 'cancel-s3-edit',
            text: '取消编辑'
          })
          : null
      )
    ));

    if (state.s3.configPath) {
      root.appendChild(h('p', { class: 'webdav-config-path', text: `配置文件：${state.s3.configPath}` }));
    }
    if (!items.length) {
      root.appendChild(buildEmptyState({
        title: '还没有 S3 连接',
        text: '使用上方表单添加一个 S3 兼容对象存储库。'
      }));
      return root;
    }
    const rows = items.map((item) => {
      const statusLabel = item.status === 'error' ? '连接异常' : (item.status === 'configured' ? '已配置' : '在线');
      const statusClass = item.status === 'error' ? 'is-error' : 'is-ok';
      const source = item.secret_key_source === 'env'
        ? '环境变量'
        : (item.secret_key_source === 'config' ? '配置文件' : '未设置');
      return h('article', { class: 'card webdav-card' },
        h('div', { class: 'webdav-card-head' },
          h('div', {},
            h('h3', { class: 'webdav-name', text: item.name || item.id }),
            h('code', { class: 'webdav-url', text: `${item.bucket || '—'} · ${item.endpoint || '—'}` })
          ),
          h('span', { class: `status-pill ${statusClass}`, text: statusLabel })
        ),
        h('p', { class: 'webdav-meta', text: `${item.id} · Region ${item.region || '—'} · Prefix ${item.prefix || '（桶根）'} · Path-style ${item.path_style || 'auto'} · 密钥来源 ${source}${item.read_only ? ' · 只读' : ''}` }),
        h('div', { class: 'webdav-card-actions' },
          h('button', {
            class: 'btn btn-sm',
            type: 'button',
            'data-action': 'test-s3',
            'data-id': item.id,
            text: '测试连接'
          }),
          h('button', {
            class: 'btn btn-sm',
            type: 'button',
            'data-action': 'edit-s3',
            'data-id': item.id,
            text: '编辑'
          }),
          h('button', {
            class: 'btn btn-danger btn-sm',
            type: 'button',
            'data-action': 'delete-s3',
            'data-id': item.id,
            text: '删除连接'
          })
        )
      );
    });
    root.appendChild(h('div', { class: 'webdav-list' }, rows));
    return root;
  }

  async function loadS3Route(token) {
    if (!isAdmin()) {
      dom.view.replaceChildren(renderNotFoundPage());
      return true;
    }
    dom.view.replaceChildren(renderS3Skeleton());
    try {
      const payload = await api.getS3();
      if (token !== state.routeToken || state.route.name !== 's3') {
        return false;
      }
      state.s3.items = payload.libraries;
      state.s3.configPath = typeof payload.config_path === 'string' ? payload.config_path : '';
      if (state.s3.editingId && !state.s3.items.some((item) => item.id === state.s3.editingId)) {
        state.s3.editingId = '';
      }
      state.s3.loaded = true;
      dom.view.replaceChildren(renderS3Page());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 's3') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('s3', error));
      return false;
    }
  }

  function s3FormPayload() {
    const get = (id) => document.getElementById(id);
    const name = get('s3-name');
    const endpoint = get('s3-endpoint');
    const region = get('s3-region');
    const bucket = get('s3-bucket');
    const prefix = get('s3-prefix');
    const accessKey = get('s3-access-key');
    const secretKey = get('s3-secret-key');
    const secretEnv = get('s3-secret-env');
    const pathStyle = get('s3-path-style');
    const timeout = get('s3-timeout');
    const index = get('s3-index');
    const readOnly = get('s3-read-only');
    return {
      name: name ? name.value.trim() : '',
      endpoint: endpoint ? endpoint.value.trim() : '',
      region: region ? region.value.trim() : '',
      bucket: bucket ? bucket.value.trim() : '',
      prefix: prefix ? prefix.value.trim() : '',
      access_key: accessKey ? accessKey.value.trim() : '',
      secret_key: secretKey ? secretKey.value : '',
      secret_key_env: secretEnv ? secretEnv.value.trim() : '',
      path_style: pathStyle ? pathStyle.value : 'auto',
      timeout_seconds: timeout ? Number(timeout.value) || 30 : 30,
      index: index ? index.value.trim() : '',
      read_only: Boolean(readOnly && readOnly.checked)
    };
  }

  async function saveS3(button) {
    const payload = s3FormPayload();
    if (payload.endpoint === '') {
      showToast('S3 Endpoint 不能为空。', 'error');
      return;
    }
    if (payload.bucket === '') {
      showToast('S3 Bucket 不能为空。', 'error');
      return;
    }
    if (!state.s3.editingId && payload.secret_key === '' && payload.secret_key_env === '') {
      showToast('请填写 Secret Access Key，或填写 Secret 环境变量名。', 'error');
      return;
    }
    if (button) {
      button.disabled = true;
    }
    try {
      if (state.s3.editingId) {
        await api.updateS3(state.s3.editingId, payload);
        showToast('S3 连接已更新。', 'success');
      } else {
        await api.createS3(payload);
        showToast('S3 连接已添加。', 'success');
      }
      state.s3.editingId = '';
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`保存失败：${describeError(error).message}`, 'error');
      if (button) {
        button.disabled = false;
      }
    }
  }

  async function testS3Connection(button) {
    const id = button.getAttribute('data-id') || '';
    if (!id) {
      return;
    }
    const label = button.textContent;
    button.disabled = true;
    button.textContent = '测试中…';
    try {
      const result = await api.testS3(id);
      if (result && result.ok) {
        showToast('连接成功：S3 桶可访问。', 'success');
      } else {
        const detail = result && result.detail ? String(result.detail) : '无法访问 S3 桶';
        showToast(`连接失败：${detail}`, 'error');
      }
    } catch (error) {
      showToast(`连接测试失败：${describeError(error).message}`, 'error');
    } finally {
      button.disabled = false;
      button.textContent = label;
    }
  }

  async function editS3(button) {
    const id = button.getAttribute('data-id') || '';
    if (!id) {
      return;
    }
    state.s3.editingId = id;
    await router.show({ scroll: false });
    const form = document.querySelector('.webdav-form-card');
    if (form) {
      form.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
  }

  async function cancelS3Edit() {
    state.s3.editingId = '';
    await router.show({ scroll: false });
  }

  async function deleteS3(button) {
    const id = button.getAttribute('data-id') || '';
    const item = asArray(state.s3.items).find((entry) => entry.id === id);
    if (!id || !window.confirm(`删除 S3 连接“${item ? item.name || item.id : id}”？\n只删除服务端连接配置，不删除桶内存档数据。`)) {
      return;
    }
    button.disabled = true;
    try {
      await api.deleteS3(id);
      showToast('S3 连接已删除，桶内数据未受影响。', 'success');
      if (state.s3.editingId === id) {
        state.s3.editingId = '';
      }
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`删除失败：${describeError(error).message}`, 'error');
      button.disabled = false;
    }
  }

  function renderUsersSkeleton() {
    return h('div', { class: 'route-page' },
      skeletonPageHead('用户', ROUTE_META.users.subtitle),
      loadingLabel('正在加载用户…'),
      h('div', { class: 'skeleton-panel' },
        skeletonLine('sk-30'),
        skeletonLine('sk-90'),
        skeletonLine('sk-70')
      )
    );
  }

  function renderUsersPage() {
    const users = asArray(state.users.items);
    const currentUsername = state.auth.user ? state.auth.user.username : '';
    const root = h('div', { class: 'route-page' },
      pageHead(
        '用户',
        ROUTE_META.users.subtitle,
        [h('button', {
          class: 'btn btn-ghost btn-sm',
          type: 'button',
          'data-action': 'refresh-users',
          text: '刷新列表'
        })]
      )
    );
    root.appendChild(h('section', { class: 'card user-create-card' },
      h('h2', { class: 'section-title', text: '创建用户' }),
      h('p', { class: 'section-hint', text: '普通用户会自动获得一个独立的本地 HTTP 存档库。' }),
      h('div', { class: 'user-create-grid' },
        h('label', { class: 'login-field' },
          h('span', { text: '用户名' }),
          h('input', { id: 'new-username', type: 'text', autocomplete: 'off' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '显示名' }),
          h('input', { id: 'new-display-name', type: 'text', autocomplete: 'off' })
        ),
        h('label', { class: 'login-field' },
          h('span', { text: '初始密码（至少 8 位）' }),
          h('input', { id: 'new-password', type: 'password', autocomplete: 'new-password' })
        ),
        h('button', {
          class: 'btn btn-primary user-create-submit',
          type: 'button',
          'data-action': 'create-user',
          text: '创建用户'
        })
      )
    ));

    if (!users.length) {
      root.appendChild(buildEmptyState({
        title: '还没有普通用户',
        text: '使用上方表单创建第一个普通用户。'
      }));
      return root;
    }
    const rows = users.map((user) => {
      const username = typeof user.username === 'string' ? user.username : '';
      const role = user.role === 'admin' ? '管理员' : '普通用户';
      const own = username === currentUsername;
      const enabled = Boolean(user.enabled);
      return h('article', { class: `user-card${enabled ? '' : ' is-disabled'}` },
        h('div', { class: 'user-card-head' },
          h('div', { class: 'user-card-name' },
            h('strong', { text: user.display_name || username }),
            h('code', { class: 'user-card-username', text: username })
          ),
          h('div', { class: 'user-card-badges' },
            h('span', { class: 'badge badge-neutral', text: role }),
            h('span', { class: `badge ${enabled ? 'badge-success' : 'badge-warn'}`, text: enabled ? '启用' : '已停用' })
          )
        ),
        h('p', { class: 'user-card-meta', text: `${user.library_id || '—'} · ${user.root || '—'}` }),
        h('div', { class: 'user-card-actions' },
          h('button', {
            class: 'btn btn-sm',
            type: 'button',
            'data-action': 'reset-user-password',
            'data-username': username,
            text: '重置密码'
          }),
          own
            ? h('span', { class: 'badge badge-neutral', text: '当前账号' })
            : h('button', {
              class: 'btn btn-sm',
              type: 'button',
              'data-action': 'toggle-user',
              'data-username': username,
              'data-enabled': enabled ? 'true' : 'false',
              text: enabled ? '停用' : '启用'
            })
        )
      );
    });
    root.appendChild(h('div', { class: 'users-list' }, rows));
    return root;
  }

  async function loadUsersRoute(token) {
    if (!canManageUsers()) {
      dom.view.replaceChildren(renderNotFoundPage());
      return true;
    }
    dom.view.replaceChildren(renderUsersSkeleton());
    try {
      const payload = await api.getUsers();
      if (token !== state.routeToken || state.route.name !== 'users') {
        return false;
      }
      state.users.items = payload.users;
      state.users.loaded = true;
      dom.view.replaceChildren(renderUsersPage());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'users') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('users', error));
      return false;
    }
  }

  async function loadLibrariesRoute(token) {
    dom.view.replaceChildren(buildLibrariesSkeleton());
    try {
      await loadLibraries();
      if (token !== state.routeToken || state.route.name !== 'libraries') {
        return false;
      }
      dom.view.replaceChildren(renderLibrariesPage());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'libraries') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('libraries', error));
      return false;
    }
  }

  function buildRouteErrorPage(routeName, error, extraActions) {
    const meta = ROUTE_META[routeName] || ROUTE_META.notfound;
    const info = describeError(error);
    const actions = [];
    if (info.kind === 'auth') {
      actions.push(h('button', {
        class: 'btn btn-primary',
        type: 'button',
        'data-action': 'reload-page',
        text: '重新加载'
      }));
      actions.push(h('button', {
        class: 'btn',
        type: 'button',
        'data-action': 'retry-route',
        text: '重试'
      }));
    } else {
      actions.push(h('button', {
        class: 'btn btn-primary',
        type: 'button',
        'data-action': 'retry-route',
        text: '重试'
      }));
    }
    asArray(extraActions).forEach((action) => actions.push(action));
    const panelClass = info.kind === 'auth' ? 'state-panel is-auth' : 'state-panel is-danger';
    return h('div', { class: 'route-page' },
      pageHead(meta.title, meta.subtitle),
      h('div', { class: panelClass },
        h('div', { class: 'state-icon', 'aria-hidden': 'true', text: info.icon }),
        h('h2', { class: 'state-title', text: info.title }),
        h('p', { class: 'state-message', text: info.message }),
        info.code ? h('p', { class: 'state-code', text: `错误代码：${info.code}` }) : null,
        h('div', { class: 'state-actions' }, actions)
      )
    );
  }

  function buildFilesPathErrorPage(message) {
    return buildRouteErrorPage('files', apiError(message, { code: 'bad_path' }), [
      h('a', { class: 'btn', href: '#/files', text: '返回根目录' })
    ]);
  }

  /* =========================================================================
   * 概览页
   * ========================================================================= */

  function buildStatCard(options) {
    return h('article', { class: `stat-card${options.tone ? ` ${options.tone}` : ''}` },
      h('div', { class: 'stat-top' },
        h('span', { class: 'stat-label', text: options.label }),
        h('span', {
          class: 'stat-symbol',
          'aria-hidden': 'true',
          text: options.symbol
        })
      ),
      h('p', { class: 'stat-value', text: options.value }),
      h('p', { class: 'stat-hint', text: options.hint })
    );
  }

  function buildWarnings(warnings) {
    const items = asArray(warnings)
      .filter((warning) => typeof warning === 'string' && warning.trim() !== '')
      .map((warning) => h('li', { text: warning }));
    if (!items.length) {
      return null;
    }
    return h('section', { class: 'warnings-banner', 'aria-label': '运行提示' },
      h('span', { class: 'warnings-icon', 'aria-hidden': 'true', text: '!' }),
      h('div', { class: 'warnings-content' },
        h('p', { class: 'warnings-title', text: `运行提示（${items.length}）` }),
        h('ul', { class: 'warnings-list' }, items)
      )
    );
  }

  function buildPlatformPanel(platforms) {
    const list = h('ul', { class: 'platform-list' });
    if (!platforms.length) {
      return h('section', { class: 'card section-card' },
        h('div', { class: 'card-head' },
          h('div', { class: 'card-heading' },
            h('h2', { class: 'card-title', text: '平台分布' }),
            h('p', { class: 'card-subtitle', text: '按平台统计云端存档规模。' })
          )
        ),
        h('div', { class: 'inline-empty', text: '暂无平台数据。' })
      );
    }
    const maxUnits = platforms.reduce((max, item) => {
      const units = Number(item && item.units);
      return Number.isFinite(units) && units > max ? units : max;
    }, 1);
    platforms.forEach((platform) => {
      const item = platform && typeof platform === 'object' ? platform : {};
      const name = displayPlatform(item.name);
      const units = Number.isFinite(Number(item.units)) ? Number(item.units) : 0;
      list.appendChild(h('li', { class: 'platform-item' },
        h('div', { class: 'platform-line' },
          h('span', { class: 'platform-name', text: name }),
          h('span', {
            class: 'platform-numbers',
            text: `${formatNumber(item.games)} 个游戏 · ${formatNumber(item.units)} 个单元`
              + ` · ${formatNumber(item.files)} 个文件`
          }),
          h('span', { class: 'platform-size', text: formatBytes(item.bytes) })
        ),
        h('progress', {
          class: 'platform-progress',
          value: Math.min(Math.max(units, 0), maxUnits || 1),
          max: maxUnits || 1,
          'aria-label': `${name} 平台的存档单元数量`
        })
      ));
    });
    return h('section', { class: 'card section-card' },
      h('div', { class: 'card-head' },
        h('div', { class: 'card-heading' },
          h('h2', { class: 'card-title', text: '平台分布' }),
          h('p', { class: 'card-subtitle', text: '按平台统计云端存档规模。' })
        )
      ),
      list
    );
  }

  function buildRecentPanel(recent) {
    const items = asArray(recent).filter((item) => item && typeof item === 'object');
    let content;
    if (!items.length) {
      content = h('div', { class: 'inline-empty', text: '还没有最近更新记录。' });
    } else {
      const list = h('ul', { class: 'recent-list' });
      items.forEach((entry) => {
        const updatedAt = dateTimeAttribute(entry.updated_at);
        const gameName = displayGameName({ game: entry.game });
        list.appendChild(h('li', { class: 'recent-item' },
          h('div', { class: 'recent-main' },
            platformBadge(entry.platform),
            h('span', { class: 'recent-game', text: gameName }),
            h('span', { class: 'recent-unit', text: unitLabel(entry.unit) }),
            versionBadge(entry.version)
          ),
          h('div', { class: 'recent-detail' },
            h('span', { class: 'recent-device', text: `设备：${deviceText(entry.device_id)}` }),
            h('time', {
              class: 'recent-time',
              text: formatDateTime(entry.updated_at),
              datetime: updatedAt
            })
          )
        ));
      });
      content = list;
    }
    return h('section', { class: 'card section-card' },
      h('div', { class: 'card-head' },
        h('div', { class: 'card-heading' },
          h('h2', { class: 'card-title', text: '最近更新' }),
          h('p', { class: 'card-subtitle', text: '最近同步的云端存档单元。' })
        ),
        h('a', {
          class: 'text-link',
          href: '#/libraries',
          text: '查看存档库 →'
        })
      ),
      content
    );
  }

  function buildServicePanel(overview) {
    const data = overview && typeof overview === 'object' ? overview : {};
    const layout = data.layout && typeof data.layout === 'object' ? data.layout : null;
    const layoutUnits = layout && Array.isArray(layout.units) ? layout.units : [];
    const authValue = data.auth
      ? statusPill('已启用 HTTP Basic', 'is-ok')
      : statusPill('未启用认证', 'is-muted');
    const rootNode = h('code', { class: 'mono break-anywhere', text: blankDash(data.root) });
    const layoutValue = layout
      ? h('div', {},
        h('span', { text: `${displayPlatform(layout.app)} · 版本 ${layout.layout ?? '—'}` }),
        layoutUnits.length
          ? h('div', { class: 'layout-units' },
            layoutUnits.map((unit) => h('span', {
              class: 'badge badge-neutral',
              text: String(unit)
            })))
          : null
      )
      : statusPill('未找到 layout.json', 'is-warn');
    return h('section', { class: 'card section-card' },
      h('div', { class: 'card-head' },
        h('div', { class: 'card-heading' },
          h('h2', { class: 'card-title', text: '服务信息' }),
          h('p', { class: 'card-subtitle', text: '来自当前连接的 linksave-server。' })
        )
      ),
      h('dl', { class: 'info-list' },
        buildInfoRow('根目录', rootNode),
        buildInfoRow('服务版本', blankDash(data.version)),
        buildInfoRow('认证状态', authValue),
        buildInfoRow('单文件上限', formatBytes(data.max_body)),
        buildInfoRow('云端布局', layoutValue)
      ),
      h('p', {
        class: 'service-note',
        text: '页面只读取服务端公开的 Web API；删除操作需要二次输入确认。'
      })
    );
  }

  function renderOverviewPage(data) {
    const overview = data && typeof data === 'object' ? data : {};
    const stats = overview.stats && typeof overview.stats === 'object' ? overview.stats : {};
    const platforms = asArray(overview.platforms)
      .filter((platform) => platform && typeof platform === 'object');
    const recent = asArray(overview.recent)
      .filter((entry) => entry && typeof entry === 'object');
    const root = h('div', { class: 'route-page' });
    root.appendChild(pageHead(
      '概览',
      ROUTE_META.overview.subtitle,
      [h('a', { class: 'btn btn-ghost btn-sm', href: '#/libraries', text: '打开存档库' })]
    ));
    const warnings = buildWarnings(overview.warnings);
    if (warnings) {
      root.appendChild(warnings);
    }
    root.appendChild(h('div', { class: 'stats-grid' },
      buildStatCard({
        label: '游戏',
        value: formatNumber(stats.games),
        hint: '云端已收录的游戏',
        symbol: '游',
        tone: ''
      }),
      buildStatCard({
        label: '单元',
        value: formatNumber(stats.units),
        hint: '即时存档与电池存档',
        symbol: '存',
        tone: 'tone-blue'
      }),
      buildStatCard({
        label: '文件',
        value: formatNumber(stats.files),
        hint: '可下载的云端文件',
        symbol: '件',
        tone: 'tone-gold'
      }),
      buildStatCard({
        label: '占用',
        value: formatBytes(stats.bytes),
        hint: '云端存档总大小',
        symbol: '占',
        tone: 'tone-slate'
      })
    ));
    root.appendChild(h('div', { class: 'overview-layout' },
      h('div', { class: 'overview-main' },
        buildPlatformPanel(platforms),
        buildRecentPanel(recent)
      ),
      h('div', { class: 'overview-side' },
        buildServicePanel(overview)
      )
    ));
    return root;
  }

  /* =========================================================================
   * 存档库
   * ========================================================================= */

  function platformsFromGames(games) {
    const counts = new Map();
    games.forEach((game) => {
      const platform = rawPlatform(game);
      if (platform === '') {
        return;
      }
      counts.set(platform, (counts.get(platform) || 0) + 1);
    });
    return Array.from(counts.keys()).sort((left, right) => nameCollator.compare(left, right));
  }

  function normalizeFilters(games) {
    const platforms = platformsFromGames(games);
    if (state.filters.platform !== 'all' && !platforms.includes(state.filters.platform)) {
      state.filters.platform = 'all';
    }
  }

  function visibleGames() {
    const query = state.filters.query.trim().toLowerCase();
    const platform = state.filters.platform;
    return asArray(state.saves.games).filter((game) => {
      if (platform !== 'all' && rawPlatform(game) !== platform) {
        return false;
      }
      if (query === '') {
        return true;
      }
      const name = rawGameName(game).toLowerCase();
      const gamePlatform = rawPlatform(game).toLowerCase();
      const sha = rawSha(game).toLowerCase();
      return name.includes(query) || gamePlatform.includes(query) || sha.startsWith(query);
    });
  }

  function buildPlatformChips(games) {
    const platforms = platformsFromGames(games);
    const list = h('div', {
      class: 'chip-list',
      'data-role': 'platform-chips',
      role: 'group',
      'aria-label': '按平台筛选'
    });
    const allActive = state.filters.platform === 'all';
    list.appendChild(h('button', {
      class: 'chip',
      type: 'button',
      'data-filter-platform': 'all',
      'aria-pressed': allActive ? 'true' : 'false'
    },
      h('span', { text: '全部' }),
      h('span', { class: 'chip-count', text: formatNumber(games.length) })
    ));
    platforms.forEach((platform) => {
      const count = games.filter((game) => rawPlatform(game) === platform).length;
      list.appendChild(h('button', {
        class: 'chip',
        type: 'button',
        'data-filter-platform': platform,
        'aria-pressed': state.filters.platform === platform ? 'true' : 'false'
      },
        h('span', { text: platform }),
        h('span', { class: 'chip-count', text: formatNumber(count) })
      ));
    });
    return list;
  }

  function buildUnitSummary(unit) {
    const data = unit && typeof unit === 'object' ? unit : {};
    const rawUnit = typeof data.unit === 'string' ? data.unit : '';
    const scope = typeof data.scope === 'string' ? data.scope : '';
    const errorText = typeof data.error === 'string' ? data.error : '';
    const item = h('li', { class: 'unit-summary' },
      h('div', { class: 'unit-summary-top' },
        h('span', { class: 'unit-label', text: unitLabel(rawUnit) }),
        rawUnit ? h('code', { class: 'unit-raw', text: rawUnit }) : null,
        h('span', {
          class: 'unit-scope',
          title: '作用域',
          text: `作用域 ${scopeText(scope)}`
        }),
        errorText ? h('span', { class: 'badge badge-danger', text: '异常' }) : null
      ),
      h('div', { class: 'unit-summary-meta' },
        h('span', { class: 'unit-fact' },
          h('span', { text: `版本 ${formatVersion(data.version)}` })
        ),
        h('span', { class: 'unit-fact' },
          h('span', { text: '设备 ' }),
          h('span', { class: 'mono', text: deviceText(data.device_id) })
        ),
        h('span', { class: 'unit-fact' },
          h('span', { text: formatBytes(data.bytes) })
        )
      )
    );
    if (errorText) {
      appendChildren(item,
        h('div', { class: 'unit-error' },
          h('span', { class: 'unit-error-mark', 'aria-hidden': 'true', text: '!' }),
          h('span', { text: `单元异常：${errorText}` })
        )
      );
    }
    return item;
  }

  function buildGameCard(game) {
    const platform = rawPlatform(game);
    const sha = rawSha(game);
    const units = gameUnits(game);
    const displayName = displayGameName(game);
    const nameMissing = rawGameName(game).trim() === '';
    const updatedAt = gameUpdatedAt(game);
    const updatedAttr = dateTimeAttribute(updatedAt);
    const unitList = h('ul', { class: 'unit-summary-list' });
    if (units.length) {
      units.forEach((unit) => unitList.appendChild(buildUnitSummary(unit)));
    } else {
      unitList.appendChild(h('li', { class: 'no-units', text: '没有单元信息。' }));
    }
    return h('article', {
      class: 'game-card',
      'aria-label': `${displayName} 的云端存档`
    },
      h('div', { class: 'game-card-main' },
        h('div', { class: 'game-platform-line' },
          h('div', { class: 'game-platform-tags' },
            platformBadge(platform),
            h('span', { class: 'badge badge-neutral', text: `${formatNumber(units.length)} 个单元` })
          ),
          h('span', { class: 'game-updated' },
            '更新于 ',
            updatedAttr
              ? h('time', { datetime: updatedAttr, text: formatDateTime(updatedAt) })
              : formatDateTime(updatedAt)
          )
        ),
        h('h3', {
          class: `game-title${nameMissing ? ' is-unknown' : ''}`,
          text: displayName
        }),
        h('div', { class: 'game-sha' },
          h('span', { text: 'SHA-256' }),
          h('code', { text: shortSha(sha) })
        ),
        h('div', { class: 'game-meta' },
          h('span', { class: 'game-meta-item', text: `总大小 ${formatBytes(gameBytes(game))}` }),
          h('span', { class: 'meta-dot', 'aria-hidden': 'true' }),
          h('span', {
            class: 'game-meta-item',
            text: `${formatNumber(gameFilesCount(game))} 个文件`
          })
        ),
        unitList
      ),
      h('footer', { class: 'game-card-footer' },
        h('div', { class: 'game-card-foot-meta' },
          h('span', { text: `共 ${formatNumber(units.length)} 个单元` })
        ),
        h('div', { class: 'game-card-actions' },
          h('button', {
            class: 'btn btn-ghost btn-sm',
            type: 'button',
            'data-action': 'open-detail',
            'data-platform': platform,
            'data-sha': sha,
            'aria-label': `查看「${displayName}」的详情`,
            text: '详情'
          }),
          backendReadOnly()
            ? null
            : h('button', {
              class: 'btn btn-danger btn-sm',
              type: 'button',
              'data-action': 'open-delete',
              'data-platform': platform,
              'data-sha': sha,
              'aria-label': `删除「${displayName}」的云端存档`,
              text: '删除'
            })
        )
      )
    );
  }

  function resultCountText(games, filtered) {
    const total = games.length;
    if (total === 0) {
      return '云端暂无游戏';
    }
    const filteredNow = state.filters.query.trim() !== ''
      || state.filters.platform !== 'all';
    if (filteredNow) {
      return `显示 ${formatNumber(filtered)} / 共 ${formatNumber(total)} 个游戏`;
    }
    return `共 ${formatNumber(total)} 个游戏`;
  }

  function buildGameGrid(games, filtered) {
    if (!asArray(games).length) {
      return buildEmptyState({
        mark: '◇',
        title: '存档库还是空的',
        text: '使用 LinkSave 完成一次同步后，云端游戏存档会显示在这里。'
      });
    }
    if (!filtered.length) {
      return buildEmptyState({
        mark: '◇',
        title: '没有符合条件的游戏',
        text: '试试清除搜索词，或切换到其他平台筛选。',
        actions: [
          h('button', {
            class: 'btn btn-primary btn-sm',
            type: 'button',
            'data-action': 'clear-filters',
            text: '清除筛选'
          })
        ]
      });
    }
    return h('div', { class: 'games-grid' }, filtered.map((game) => buildGameCard(game)));
  }

  function updateSavesResults() {
    if (!dom.view) {
      return;
    }
    const games = asArray(state.saves.games);
    normalizeFilters(games);
    const filtered = visibleGames();
    const count = dom.view.querySelector('[data-role="saves-count"]');
    if (count) {
      count.textContent = resultCountText(games, filtered.length);
    }
    const grid = dom.view.querySelector('[data-role="game-grid"]');
    if (grid) {
      grid.replaceChildren(buildGameGrid(games, filtered));
    }
    const clearButton = dom.view.querySelector('[data-action="clear-search"]');
    if (clearButton) {
      clearButton.hidden = state.filters.query.length === 0;
    }
    const chips = dom.view.querySelectorAll('[data-filter-platform]');
    chips.forEach((chip) => {
      const active = chip.getAttribute('data-filter-platform') === state.filters.platform;
      chip.setAttribute('aria-pressed', active ? 'true' : 'false');
    });
  }

  function renderSavesSkeleton() {
    const toolbar = h('section', { class: 'card library-toolbar' },
      h('div', { class: 'search-field' },
        h('span', { class: 'search-icon', 'aria-hidden': 'true' }),
        h('div', { class: 'skeleton sk-50' }),
        h('div', { class: 'skeleton skeleton-line sk-30' })
      ),
      h('div', { class: 'filter-row' },
        h('span', { class: 'filter-label', text: '平台' }),
        h('div', { class: 'chip-list' },
          h('span', { class: 'skeleton skeleton-chip' }),
          h('span', { class: 'skeleton skeleton-chip' }),
          h('span', { class: 'skeleton skeleton-chip' })
        )
      )
    );
    const cards = h('div', { class: 'skeleton-grid' });
    for (let index = 0; index < 4; index += 1) {
      cards.appendChild(h('div', { class: 'skeleton-card' },
        skeletonLine('sk-20'),
        h('div', { class: 'skeleton skeleton-title sk-65' }),
        skeletonLine('sk-35', 'is-sm'),
        h('div', { class: 'skeleton-panel sk-100' })
      ));
    }
    return h('div', { class: 'route-page' },
      libraryBreadcrumb('存档库'),
      skeletonPageHead('存档库', ROUTE_META.saves.subtitle),
      loadingLabel('正在加载存档库…'),
      toolbar,
      cards
    );
  }

  function renderSavesPage() {
    const games = asArray(state.saves.games);
    normalizeFilters(games);
    const filtered = visibleGames();
    const searchInput = h('input', {
      id: 'game-search',
      class: 'search-input',
      type: 'search',
      placeholder: '搜索游戏名、平台或 SHA 前缀…',
      autocomplete: 'off',
      spellcheck: 'false',
      'aria-label': '搜索游戏',
      'aria-controls': 'game-grid',
      'data-role': 'game-search',
      value: state.filters.query
    });
    const clearButton = h('button', {
      class: 'search-clear',
      type: 'button',
      'data-action': 'clear-search',
      text: '清除',
      hidden: state.filters.query.length === 0
    });
    const toolbar = h('section', {
      class: 'card library-toolbar',
      'aria-label': '筛选存档'
    },
      h('div', { class: 'search-field' },
        h('span', { class: 'search-icon', 'aria-hidden': 'true' }),
        searchInput,
        clearButton
      ),
      h('div', { class: 'filter-row' },
        h('span', { class: 'filter-label', text: '平台' }),
        buildPlatformChips(games)
      )
    );
    const count = h('p', {
      class: 'result-count',
      'data-role': 'saves-count',
      'aria-live': 'polite',
      text: resultCountText(games, filtered.length)
    });
    const hint = h('p', {
      class: 'result-hint',
      text: '筛选在本地完成，按游戏名、平台或 SHA-256 前缀匹配。'
    });
    const grid = h('div', {
      class: 'games-grid',
      id: 'game-grid',
      'data-role': 'game-grid'
    });
    grid.replaceChildren(buildGameGrid(games, filtered));
    return h('div', { class: 'route-page' },
      libraryBreadcrumb('存档库'),
      pageHead('存档库', ROUTE_META.saves.subtitle),
      toolbar,
      h('div', { class: 'result-bar' }, count, hint),
      grid
    );
  }

  /* =========================================================================
   * 文件浏览
   * ========================================================================= */

  function buildBreadcrumbs(path) {
    const crumbs = h('nav', { class: 'breadcrumbs', 'aria-label': '当前路径' });
    if (!path) {
      crumbs.appendChild(h('span', { class: 'crumb is-current', 'aria-current': 'page', text: '根目录' }));
      return crumbs;
    }
    crumbs.appendChild(h('a', { class: 'crumb', href: filesHash(''), text: '根目录' }));
    const segments = path.split('/');
    segments.forEach((segment, index) => {
      crumbs.appendChild(h('span', { class: 'crumb-sep', 'aria-hidden': 'true', text: '/' }));
      const target = segments.slice(0, index + 1).join('/');
      if (index === segments.length - 1) {
        crumbs.appendChild(h('span', {
          class: 'crumb is-current',
          'aria-current': 'page',
          text: segment
        }));
      } else {
        crumbs.appendChild(h('a', {
          class: 'crumb',
          href: filesHash(target),
          text: segment
        }));
      }
    });
    return crumbs;
  }

  function buildFilesToolbar(path, note) {
    const parentButton = h('button', {
      class: 'btn btn-ghost btn-sm',
      type: 'button',
      'data-action': 'go-parent',
      text: '← 上一级',
      disabled: path === ''
    });
    return h('section', { class: 'card files-toolbar' },
      parentButton,
      buildBreadcrumbs(path),
      h('span', { class: 'files-note', text: note })
    );
  }

  function sortEntries(entries) {
    return asArray(entries).slice().sort((left, right) => {
      const leftDir = Boolean(left && left.is_dir);
      const rightDir = Boolean(right && right.is_dir);
      if (leftDir !== rightDir) {
        return leftDir ? -1 : 1;
      }
      return nameCollator.compare(
        left && typeof left.name === 'string' ? left.name : '',
        right && typeof right.name === 'string' ? right.name : ''
      );
    });
  }

  function buildFilesTable(path, entries) {
    const table = h('table', { class: 'data-table' },
      h('caption', { class: 'sr-only', text: '目录内容' }),
      h('thead', {},
        h('tr', {},
          h('th', { scope: 'col', text: '名称' }),
          h('th', { scope: 'col', text: '大小' }),
          h('th', { scope: 'col', text: '修改时间' }),
          h('th', { class: 'cell-actions', scope: 'col', text: '操作' })
        )
      )
    );
    const tbody = h('tbody');
    sortEntries(entries).forEach((entry) => {
      const name = entry && typeof entry.name === 'string' ? entry.name : '未命名';
      const childPath = joinCloudPath(path, name);
      if (entry.is_dir) {
        tbody.appendChild(h('tr', {
          class: 'file-row-dir',
          tabindex: '0',
          title: '点击进入目录',
          dataset: { dirPath: childPath }
        },
          h('td', { class: 'cell-name' },
            h('div', { class: 'name-wrap' },
              h('span', { class: 'file-kind is-dir', 'aria-hidden': 'true' }),
              h('a', { class: 'file-dir-link', href: filesHash(childPath) },
                h('span', { class: 'file-name', text: name }),
                h('span', { class: 'dir-chevron', 'aria-hidden': 'true', text: '›' })
              ),
              h('span', { class: 'sr-only', text: '目录' })
            )
          ),
          h('td', { class: 'cell-size', text: '—' }),
          h('td', { class: 'cell-time', text: formatDateTime(entry.modified) }),
          h('td', { class: 'cell-actions' },
            h('span', { class: 'file-type-label', text: '目录' })
          )
        ));
        return;
      }
      tbody.appendChild(h('tr', {},
        h('td', { class: 'cell-name' },
          h('div', { class: 'name-wrap' },
            h('span', { class: 'file-kind is-file', 'aria-hidden': 'true' }),
            h('span', { class: 'file-name', text: name }),
            h('span', { class: 'sr-only', text: '文件' })
          )
        ),
        h('td', { class: 'cell-size', text: formatBytes(entry.size) }),
        h('td', { class: 'cell-time', text: formatDateTime(entry.modified) }),
        h('td', { class: 'cell-actions' },
          h('a', {
            class: 'btn btn-sm download-link',
            href: downloadHref(childPath),
            'aria-label': `下载 ${name}`,
            text: '下载'
          })
        )
      ));
    });
    table.appendChild(tbody);
    return table;
  }

  function renderFilesSkeleton(path) {
    const card = h('div', { class: 'card files-card' },
      h('div', { class: 'card files-card' },
        h('div', { class: 'section-card' },
          loadingLabel('正在加载目录…'),
          skeletonLine('sk-25'),
          skeletonLine('sk-80'),
          skeletonLine('sk-60'),
          skeletonLine('sk-70'),
          skeletonLine('sk-45')
        )
      )
    );
    return h('div', { class: 'route-page' },
      pageHead('文件', ROUTE_META.files.subtitle),
      buildFilesToolbar(path, '只读浏览，不提供上传或文件删除'),
      card
    );
  }

  function renderFilesPage(path, entries) {
    let content;
    if (!entries.length) {
      content = h('div', { class: 'table-empty', text: '当前目录没有文件或子目录。' });
    } else {
      content = h('div', { class: 'table-wrap' }, buildFilesTable(path, entries));
    }
    return h('div', { class: 'route-page' },
      pageHead('文件', ROUTE_META.files.subtitle),
      buildFilesToolbar(path, '只读浏览，不提供上传或文件删除'),
      h('section', { class: 'card files-card' }, content)
    );
  }

  /* =========================================================================
   * 关于页
   * ========================================================================= */

  function buildAboutInfo(overview, options) {
    const settings = options || {};
    if (settings.loading) {
      return h('div', { class: 'about-info' },
        loadingLabel('正在加载服务信息…'),
        skeletonLine('sk-25'),
        skeletonLine('sk-80'),
        skeletonLine('sk-55'),
        skeletonLine('sk-40')
      );
    }
    if (settings.error) {
      const info = describeError(settings.error);
      const actions = [
        h('button', {
          class: 'btn btn-sm',
          type: 'button',
          'data-action': 'retry-route',
          text: '重试'
        })
      ];
      if (info.kind === 'auth') {
        actions.unshift(h('button', {
          class: 'btn btn-primary btn-sm',
          type: 'button',
          'data-action': 'reload-page',
          text: '重新加载'
        }));
      }
      return h('div', { class: 'about-info' },
        h('div', { class: 'state-panel is-inline' },
          h('div', { class: 'state-icon', 'aria-hidden': 'true', text: info.icon }),
          h('h3', { class: 'state-title', text: info.title }),
          h('p', { class: 'state-message', text: info.message }),
          info.code ? h('p', { class: 'state-code', text: `错误代码：${info.code}` }) : null,
          h('div', { class: 'state-actions' }, actions)
        )
      );
    }
    const data = overview && typeof overview === 'object' ? overview : {};
    const layout = data.layout && typeof data.layout === 'object' ? data.layout : null;
    return h('div', { class: 'about-info' },
      h('dl', { class: 'info-list' },
        buildInfoRow('服务端版本', blankDash(data.version)),
        buildInfoRow('根目录', h('code', { class: 'mono break-anywhere', text: blankDash(data.root) })),
        buildInfoRow('认证状态', data.auth
          ? statusPill('已启用 HTTP Basic', 'is-ok')
          : statusPill('未启用认证', 'is-muted')),
        buildInfoRow('单文件上限', formatBytes(data.max_body)),
        buildInfoRow('云端布局', layout
          ? `${displayPlatform(layout.app)} · 版本 ${layout.layout ?? '—'}`
          : '未找到 layout.json')
      )
    );
  }

  function resetRecoveryState() {
    state.recovery.open = false;
    state.recovery.loading = false;
    state.recovery.busy = false;
    state.recovery.platform = '';
    state.recovery.sha = '';
    state.recovery.unit = '';
    state.recovery.scope = '';
    state.recovery.gameName = '';
    state.recovery.revision = '';
    state.recovery.version = 0;
    state.recovery.snapshots = [];
    state.recovery.conflicts = [];
    state.recovery.localPackFile = null;
    state.recovery.localPackName = '';
    state.recovery.localPackEntries = [];
    state.recovery.overlay = null;
    state.recovery.refs = null;
    state.recovery.returnFocus = null;
  }

  function closeRecovery() {
    if (!state.recovery.open) {
      return;
    }
    const returnFocus = state.recovery.returnFocus;
    if (state.recovery.overlay) {
      removeOverlay(state.recovery.overlay);
    }
    resetRecoveryState();
    syncModalRoot();
    if (returnFocus && returnFocus.isConnected) {
      returnFocus.focus();
    }
  }

  function openRecoveryModal(actionTarget) {
    const game = state.detail.game;
    const units = gameUnits(game);
    const index = Number(actionTarget.getAttribute('data-unit-index'));
    const unit = Number.isInteger(index) && index >= 0 && index < units.length ? units[index] : null;
    if (!game || !unit) {
      return;
    }
    if (state.recovery.open) {
      closeRecovery();
    }
    const scope = unit.scope || '';
    const scopeSuffix = scope ? `（${scopeText(scope)}）` : '';
    const closeButton = h('button', {
      class: 'modal-close',
      type: 'button',
      'data-modal-action': 'close-recovery',
      'aria-label': '关闭历史与恢复',
      text: '×'
    });
    const body = h('div', { class: 'modal-body' });
    const panel = h('div', {
      class: 'modal-panel recovery-panel',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-labelledby': 'recovery-title',
      tabindex: '-1'
    },
      h('div', { class: 'modal-header' },
        h('div', { class: 'modal-heading' },
          h('h2', { class: 'modal-title', id: 'recovery-title', text: '历史版本与冲突备份' }),
          h('p', { class: 'modal-subtitle', text: `${displayGameName(game)} · ${unitLabel(unit.unit)}${scopeSuffix}` })
        ),
        closeButton
      ),
      body,
      h('div', { class: 'modal-footer' },
        h('p', { class: 'modal-footer-note', text: '恢复会发布为新的当前版本并保留当前版本；固定版本不会被清理；不完整备份不能恢复。' })
      )
    );
    const overlay = h('div', {
      class: 'modal-backdrop recovery-backdrop',
      'data-modal-layer': 'recovery'
    }, panel);
    state.recovery.open = true;
    state.recovery.loading = true;
    state.recovery.platform = rawPlatform(game);
    state.recovery.sha = rawSha(game) || state.detail.sha || '';
    state.recovery.unit = unit.unit || '';
    state.recovery.scope = scope;
    state.recovery.gameName = displayGameName(game);
    state.recovery.overlay = overlay;
    state.recovery.refs = { overlay, panel, body, closeButton };
    state.recovery.returnFocus = actionTarget;
    dom.modalRoot.hidden = false;
    dom.modalRoot.appendChild(overlay);
    syncModalRoot();
    closeButton.focus();
    loadRecoveryData();
  }

  function renderRecoveryBody() {
    const refs = state.recovery.refs;
    if (!refs || !state.recovery.open) {
      return;
    }
    if (state.recovery.loading) {
      refs.body.replaceChildren(h('p', { class: 'boot-state', role: 'status', text: '正在读取历史版本与冲突备份…' }));
      return;
    }
    const readOnly = backendReadOnly();
    const historyRows = state.recovery.snapshots.map((snapshot) => {
      const id = snapshot.id || '';
      const pinned = Boolean(snapshot.pinned);
      return h('div', { class: 'trash-item' },
        h('div', { class: 'trash-item-main' },
          h('code', { class: 'trash-path', text: `v${snapshot.version || '?'}${snapshot.reason ? ` · ${snapshot.reason}` : ''}` }),
          h('p', {
            class: 'trash-meta',
            text: `${formatDateTime(snapshot.created_at || '')} · ${formatBytes(snapshot.total_bytes || 0)}${snapshot.device_id ? ` · ${snapshot.device_id}` : ''}${pinned ? ' · 已固定' : ''}${snapshot.compatibility === 'incompatible' ? ' · 不兼容当前核心/格式' : (snapshot.compatibility === 'unknown' ? ' · 兼容性未知' : (snapshot.compatibility === 'compatible' ? ' · 兼容' : ''))}`
          })
        ),
        h('div', { class: 'trash-item-actions' },
          !readOnly ? h('button', {
            class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'pin-history',
            'data-snapshot': id, 'data-pinned': String(pinned),
            text: pinned ? '取消固定' : '固定'
          }) : null,
          h('button', {
            class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'restore-history',
            'data-snapshot': id, 'data-version': String(snapshot.version || ''),
            disabled: readOnly || !snapshot.verified || snapshot.compatibility === 'incompatible',
            text: '恢复为新版本'
          })
        )
      );
    });
    const conflictRows = state.recovery.conflicts.map((entry) => h('div', { class: 'trash-item' },
      h('div', { class: 'trash-item-main' },
        h('code', { class: 'trash-path', text: entry.backup_name || '冲突备份' }),
        h('p', {
          class: 'trash-meta',
          text: `${formatDateTime(entry.created_at || '')} · ${entry.complete && entry.recoverable ? '完整且校验通过' : `不可恢复：${entry.verification || '不完整'}`}${entry.unit_version ? ` · 旧 v${entry.unit_version}` : ''}`
        })
      ),
      h('div', { class: 'trash-item-actions' },
        h('button', {
          class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'restore-conflict',
          'data-backup': entry.backup_name || '',
          disabled: readOnly || !entry.recoverable,
          text: '恢复为新版本'
        })
      )
    ));
    const localEntries = asArray(state.recovery.localPackEntries).filter((entry) => entry
      && entry.unit === state.recovery.unit);
    const localPackRows = localEntries.map((entry) => h('div', { class: 'trash-item' },
      h('div', { class: 'trash-item-main' },
        h('code', { class: 'trash-path', text: entry.name || '本机冲突副本' }),
        h('p', {
          class: 'trash-meta',
          text: `${formatDateTime(entry.created_at || '')} · ${asArray(entry.files).length} 个文件 · 来源：本机恢复包 ${state.recovery.localPackName || ''}`
        })
      ),
      h('div', { class: 'trash-item-actions' },
        h('button', {
          class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'restore-local-pack',
          'data-entry': entry.id || '',
          disabled: readOnly || !entry.id,
          text: '恢复为云端新版本'
        })
      )
    ));
    const children = [
      h('h3', { class: 'subhead', text: `历史版本（当前 v${state.recovery.version || '?'}）` }),
      historyRows.length
        ? h('div', { class: 'trash-list' }, historyRows)
        : h('p', { class: 'detail-empty', text: '还没有可恢复的历史快照。' }),
      state.recovery.snapshots.length && !readOnly
        ? h('div', { class: 'modal-actions sync-footer-actions' },
          h('button', {
            class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'prune-history',
            text: '清理未固定的旧快照（仅保留最新）'
          }))
        : null,
      h('h3', { class: 'subhead', text: '云端冲突备份' }),
      conflictRows.length
        ? h('div', { class: 'trash-list' }, conflictRows)
        : h('p', { class: 'detail-empty', text: '该单元没有云端冲突备份。' }),
      h('h3', { class: 'subhead', text: '本机冲突恢复包（可选导入）' }),
      h('p', {
        class: 'trash-meta',
        text: 'Web 无法直接读取设备本地磁盘；请先在设备运行 linksave conflicts export --out 恢复包.tar，再在此上传查看。恢复只发布为云端新版本，设备随后通过正常同步拉回。'
      }),
      h('div', { class: 'modal-actions sync-footer-actions' },
        h('button', {
          class: 'btn btn-sm', type: 'button', 'data-recovery-action': 'pick-local-pack',
          disabled: readOnly,
          text: state.recovery.localPackName ? `更换恢复包（当前：${state.recovery.localPackName}）` : '选择本机恢复包（.tar）'
        })
      ),
      localEntries.length
        ? h('div', { class: 'trash-list' }, localPackRows)
        : (state.recovery.localPackName
          ? h('p', { class: 'detail-empty', text: '该恢复包中没有当前单元（sav/state）的冲突副本。' })
          : null)
    ];
    refs.body.replaceChildren(fragment(...children));
  }

  async function loadRecoveryData() {
    if (!state.recovery.open) {
      return;
    }
    state.recovery.loading = true;
    renderRecoveryBody();
    try {
      const [history, conflicts] = await Promise.all([
        api.getHistory(state.recovery.platform, state.recovery.sha, state.recovery.unit, state.recovery.scope),
        api.getConflicts()
      ]);
      if (!state.recovery.open) {
        return;
      }
      state.recovery.revision = history.revision || '';
      state.recovery.version = history.version || 0;
      state.recovery.snapshots = asArray(history.snapshots);
      state.recovery.conflicts = asArray(conflicts).filter((entry) => entry
        && entry.platform === state.recovery.platform
        && String(entry.rom_sha256 || '').toLowerCase() === state.recovery.sha.toLowerCase()
        && entry.unit === state.recovery.unit && (entry.scope || '') === state.recovery.scope);
      state.recovery.loading = false;
      renderRecoveryBody();
    } catch (error) {
      if (!state.recovery.open) {
        return;
      }
      state.recovery.loading = false;
      const info = describeError(error);
      state.recovery.refs.body.replaceChildren(h('p', { class: 'unit-error-box', text: info.message }));
    }
  }

  async function handleRecoveryAction(actionTarget) {
    if (!state.recovery.open || state.recovery.busy) {
      return;
    }
    if (backendReadOnly()) {
      showToast('当前存储库为只读模式。', 'info');
      return;
    }
    const action = actionTarget.getAttribute('data-recovery-action') || '';
    const base = {
      platform: state.recovery.platform,
      sha: state.recovery.sha,
      unit: state.recovery.unit,
      scope: state.recovery.scope
    };
    try {
      if (action === 'restore-history') {
        const snapshotId = actionTarget.getAttribute('data-snapshot') || '';
        const version = actionTarget.getAttribute('data-version') || '?';
        if (!snapshotId || !window.confirm(`将 v${version} 恢复为新的当前版本？当前 v${state.recovery.version} 会保留。`)) {
          return;
        }
        state.recovery.busy = true;
        await api.restoreHistory({
          ...base, snapshot_id: snapshotId, expected_target_revision: state.recovery.revision
        });
        showToast(`已恢复为新的当前版本，旧当前版本已保留。`, 'success');
      } else if (action === 'pin-history') {
        const snapshotId = actionTarget.getAttribute('data-snapshot') || '';
        const pinned = actionTarget.getAttribute('data-pinned') === 'true';
        state.recovery.busy = true;
        await api.pinHistory({ ...base, snapshot_id: snapshotId, pinned: !pinned });
        showToast(pinned ? '已取消固定。' : '已固定该历史版本。', 'success');
      } else if (action === 'prune-history') {
        if (!window.confirm('清理未固定的旧快照？最新已验证版本和固定版本会保留。')) {
          return;
        }
        state.recovery.busy = true;
        const result = await api.pruneHistory({
          ...base, keep_last: 1, max_age_days: 0, max_bytes: 0, dry_run: false
        });
        showToast(`已清理 ${asArray(result.removed).length} 个历史快照。`, 'success');
      } else if (action === 'restore-conflict') {
        const backupName = actionTarget.getAttribute('data-backup') || '';
        if (!backupName || !window.confirm(`从冲突备份 ${backupName} 恢复为新的当前版本？当前版本会保留。`)) {
          return;
        }
        state.recovery.busy = true;
        await api.restoreConflict({
          ...base, backup_name: backupName, expected_target_revision: state.recovery.revision
        });
        showToast('已从冲突备份恢复为新的当前版本。', 'success');
      } else if (action === 'pick-local-pack') {
        const input = document.createElement('input');
        input.type = 'file';
        input.accept = '.tar,application/x-tar';
        input.hidden = true;
        input.addEventListener('change', async () => {
          const file = input.files && input.files[0];
          input.remove();
          if (!file || !state.recovery.open) {
            return;
          }
          state.recovery.busy = true;
          showToast('正在校验本机冲突恢复包…', 'info');
          try {
            const result = await api.inspectLocalConflicts(file);
            if (!state.recovery.open) {
              return;
            }
            state.recovery.localPackFile = file;
            state.recovery.localPackName = file.name || 'local-conflicts.tar';
            state.recovery.localPackEntries = asArray(result.entries);
            showToast('恢复包校验通过，请选择要恢复为本机来源的云端新版本。', 'success');
            renderRecoveryBody();
          } catch (error) {
            const info = describeError(error);
            showToast(`恢复包校验失败：${info.message}`, 'error');
          } finally {
            state.recovery.busy = false;
          }
        });
        document.body.appendChild(input);
        input.click();
        return;
      } else if (action === 'restore-local-pack') {
        const entryId = actionTarget.getAttribute('data-entry') || '';
        const file = state.recovery.localPackFile;
        const entry = asArray(state.recovery.localPackEntries).find((item) => item && item.id === entryId);
        if (!file || !entry) {
          showToast('请先选择并校验本机冲突恢复包。', 'info');
          return;
        }
        if (!window.confirm(`从本机恢复包条目 ${entry.name || entryId} 恢复为云端新版本？当前版本会保留，设备之后通过正常同步拉取。`)) {
          return;
        }
        state.recovery.busy = true;
        await api.restoreLocalConflict(file, {
          ...base, entry_id: entryId, expected_target_revision: state.recovery.revision
        });
        state.recovery.localPackFile = null;
        state.recovery.localPackName = '';
        state.recovery.localPackEntries = [];
        showToast('已从本机恢复包恢复为云端新版本。', 'success');
      } else {
        return;
      }
      state.recovery.busy = false;
      await loadDetailContent({ manual: false });
      await loadRecoveryData();
    } catch (error) {
      state.recovery.busy = false;
      const info = describeError(error);
      showToast(`操作失败：${info.message}`, 'error');
      await loadRecoveryData();
    }
  }

  function renderTrashPage() {
    const entries = asArray(state.trash.entries);
    const readOnly = backendReadOnly();
    const head = pageHead('回收站', ROUTE_META.trash.subtitle);
    if (!entries.length) {
      return fragment(
        libraryBreadcrumb('回收站'),
        head,
        h('section', { class: 'card section-card' },
          h('p', { class: 'detail-empty', text: '回收站是空的。' })
        )
      );
    }
    const rows = entries.map((entry) => {
      const original = typeof entry.original === 'string' && entry.original !== ''
        ? entry.original
        : '未知路径';
      const deletedAt = entry.deleted_at || entry.modified || '';
      const restorable = Boolean(entry.verified) && Boolean(entry.unit || (Array.isArray(entry.children) && entry.children.length));
      const details = [
        entry.game_name ? entry.game_name : '',
        entry.unit ? unitLabel(entry.unit) : (Array.isArray(entry.children) && entry.children.length ? `${entry.children.length} 个单元` : ''),
        entry.version ? `v${entry.version}` : '',
        deletedAt ? `删除于 ${formatDateTime(deletedAt)}` : '删除时间未知'
      ].filter(Boolean).join(' · ');
      return h('div', { class: 'trash-item' },
        h('div', { class: 'trash-item-main' },
          h('code', { class: 'trash-path', text: original }),
          h('p', {
            class: 'trash-meta',
            text: details
          })
        ),
        h('div', { class: 'trash-item-actions' },
          h('a', {
            class: 'btn btn-sm',
            href: trashDownloadHref(entry.id),
            text: '下载'
          }),
          !readOnly && restorable
            ? h('button', {
              class: 'btn btn-sm',
              type: 'button',
              'data-action': 'restore-trash',
              'data-name': entry.id,
              text: '恢复为新版本'
            })
            : null,
          readOnly
            ? h('span', { class: 'badge badge-neutral', text: '只读' })
            : h('button', {
              class: 'btn btn-danger btn-sm',
              type: 'button',
              'data-action': 'purge-trash',
              'data-name': entry.id,
              text: '永久删除'
            })
        )
      );
    });
    return fragment(
      libraryBreadcrumb('回收站'),
      head,
      h('p', {
        class: 'result-hint',
        text: '回收站不参与 LinkSave 同步；清理后不可恢复。'
      }),
      h('section', { class: 'card section-card trash-card' },
        h('div', { class: 'trash-list' }, rows)
      )
    );
  }

  function renderTrashSkeleton() {
    return fragment(
      libraryBreadcrumb('回收站'),
      pageHead('回收站', ROUTE_META.trash.subtitle),
      h('section', { class: 'card section-card' },
        h('p', { class: 'boot-state', role: 'status', text: '正在加载回收站…' })
      )
    );
  }

  async function restoreTrashEntry(actionTarget) {
    if (backendReadOnly()) {
      showToast('当前存储库为只读模式。', 'info');
      return;
    }
    const name = actionTarget.getAttribute('data-name') || '';
    const entry = asArray(state.trash.entries).find((item) => item && item.id === name);
    if (!entry) {
      return;
    }
    let expected = '';
    if (entry.unit && entry.platform && entry.rom_sha256) {
      try {
        const history = await api.getHistory(entry.platform, entry.rom_sha256, entry.unit, entry.scope || '');
        expected = history.revision || '';
      } catch (error) {
        if (!error || error.status !== 404) {
          const info = describeError(error);
          showToast(`读取当前版本失败：${info.message}`, 'error');
          return;
        }
      }
    }
    const label = entry.game_name || entry.original || '该条目';
    const message = entry.unit
      ? `将“${label}”的${unitLabel(entry.unit)}恢复为新的存档版本？当前版本会保留。`
      : `将整款游戏“${label}”恢复到原路径？`;
    if (!window.confirm(message)) {
      return;
    }
    try {
      await api.restoreTrash(name, expected);
      showToast(entry.unit ? '已恢复为新的存档版本，旧当前版本已保留。' : '整款游戏已恢复。', 'success');
      await router.show({ scroll: false });
    } catch (error) {
      const info = describeError(error);
      showToast(`恢复失败：${info.message}`, 'error');
      if (error && error.code === 'stale_confirmation') {
        await router.show({ scroll: false });
      }
    }
  }

  function renderAboutPage(overview, options) {
    const settings = options || {};
    const repoLink = h('a', {
      class: 'btn',
      href: REPO_URL,
      target: '_blank',
      rel: 'noopener noreferrer',
      'aria-label': '在新窗口打开 LinkSave GitHub 仓库'
    },
      h('span', { text: 'GitHub 仓库' }),
      h('span', { class: 'external-mark', 'aria-hidden': 'true', text: '↗' })
    );
    const hero = h('section', { class: 'card about-hero' },
      h('div', { class: 'about-mark', 'aria-hidden': 'true', text: 'L' }),
      h('div', { class: 'about-copy' },
        h('h2', { class: 'about-title', text: 'LinkSave 云端存档服务' }),
        h('p', {
          class: 'about-text',
          text: 'LinkSave 用于在设备与云端之间同步游戏存档。本页面提供一个轻量的管理界面，'
            + '可以浏览、下载存档，并在严格二次确认后删除指定存档单元或整游戏存档。'
        }),
        h('div', { class: 'about-actions' },
          repoLink,
          h('a', { class: 'btn btn-ghost', href: '#/libraries', text: '打开存档库' })
        )
      )
    );
    const apiList = h('ul', { class: 'api-list' },
      API_REFERENCE.map((item) => h('li', { class: 'api-item' },
        h('span', {
          class: `method-badge${item.method === 'DELETE' ? ' is-delete' : ' is-get'}`,
          text: item.method
        }),
        h('div', { class: 'api-info' },
          h('code', { class: 'api-path', text: item.path }),
          h('p', { class: 'api-desc', text: item.desc })
        )
      ))
    );
    const infoCard = h('section', { class: 'card section-card' },
      h('div', { class: 'card-head' },
        h('div', { class: 'card-heading' },
          h('h2', { class: 'card-title', text: '服务信息' }),
          h('p', { class: 'card-subtitle', text: '当前服务端与云端布局信息。' })
        )
      ),
      buildAboutInfo(overview, { loading: settings.loading, error: settings.error })
    );
    const apiCard = h('section', { class: 'card section-card' },
      h('div', { class: 'card-head' },
        h('div', { class: 'card-heading' },
          h('h2', { class: 'card-title', text: 'API 一览' }),
          h('p', {
            class: 'card-subtitle',
            text: '所有接口均为同源请求；删除操作额外要求 X-LinkSave-Web: 1。'
          })
        )
      ),
      apiList
    );
    const embedNote = h('section', { class: 'embed-note', 'aria-label': '内嵌资源说明' },
      h('span', { class: 'embed-note-icon', 'aria-hidden': 'true', text: '{}' }),
      h('div', {},
        h('h2', { class: 'embed-note-title', text: '页面资源已内嵌到服务端' }),
        h('p', {
          class: 'embed-note-text',
          text: 'HTML/CSS/JS 在编译时嵌入 go 二进制，运行时不依赖外部文件。'
            + '页面不引用 CDN、外部字体或外部图片。'
        })
      )
    );
    return h('div', { class: 'route-page' },
      pageHead('关于', ROUTE_META.about.subtitle),
      hero,
      h('div', { class: 'about-grid' }, infoCard, apiCard),
      embedNote,
      h('p', {
        class: 'about-footnote',
        text: '仓库地址：https://github.com/luguiyi/LinkSave'
      })
    );
  }

  function renderNotFoundPage() {
    return h('div', { class: 'route-page' },
      pageHead(ROUTE_META.notfound.title, ROUTE_META.notfound.subtitle),
      h('div', { class: 'state-panel' },
        h('div', { class: 'state-icon', 'aria-hidden': 'true', text: '?' }),
        h('h2', { class: 'state-title', text: '找不到这个页面' }),
        h('p', {
          class: 'state-message',
          text: '请检查地址是否正确，或从下方返回概览。'
        }),
        h('div', { class: 'state-actions' },
          h('a', { class: 'btn btn-primary', href: '#/libraries', text: '返回存储库' })
        )
      )
    );
  }

  /* =========================================================================
   * 详情与删除确认
   * ========================================================================= */

  function buildUnitMetaTable(unit) {
    return h('table', { class: 'meta-table' },
      h('caption', { class: 'sr-only', text: '单元信息' }),
      h('tbody', {},
        h('tr', {},
          h('th', { scope: 'row', text: '单元' }),
          h('td', {}, h('code', { text: blankDash(unit.unit) }))
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '作用域' }),
          h('td', {}, h('code', { text: scopeText(unit.scope) }))
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '版本' }),
          h('td', { text: formatVersion(unit.version) })
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '上一版本' }),
          h('td', { text: formatVersion(unit.previous_version) })
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '设备' }),
          h('td', {}, h('code', { text: deviceText(unit.device_id) }))
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '更新时间' }),
          h('td', { text: formatDateTime(unit.updated_at) })
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '大小' }),
          h('td', { text: formatBytes(unit.bytes) })
        ),
        h('tr', {},
          h('th', { scope: 'row', text: '云端路径' }),
          h('td', {}, h('code', { class: 'break-anywhere', text: blankDash(unit.path) }))
        )
      )
    );
  }

  function buildMetaFieldsTable(meta) {
    if (!meta || typeof meta !== 'object' || Array.isArray(meta)) {
      return h('p', { class: 'meta-muted', text: '没有可展示的 meta.json 字段。' });
    }
    const entries = Object.keys(meta);
    if (!entries.length) {
      return h('p', { class: 'meta-muted', text: 'meta.json 为空。' });
    }
    return h('table', { class: 'meta-table meta-fields-table' },
      h('caption', { class: 'sr-only', text: 'meta.json 元数据' }),
      h('tbody', {},
        entries.map((key) => h('tr', {},
          h('th', { scope: 'row', text: key }),
          h('td', { text: formatMetaValue(meta[key]) })
        ))
      )
    );
  }

  function buildUnitFiles(unit) {
    const files = asArray(unit.files);
    if (!files.length) {
      return h('p', { class: 'detail-empty', text: '该单元没有文件记录。' });
    }
    const rows = files.map((file) => {
      const name = file && typeof file.name === 'string' ? file.name : '未命名';
      const canDownload = typeof unit.path === 'string' && unit.path !== '';
      const downloadPath = joinCloudPath(unit.path, name);
      return h('tr', {},
        h('td', { class: 'cell-name' },
          h('div', { class: 'name-wrap' },
            h('span', { class: 'file-kind is-file', 'aria-hidden': 'true' }),
            h('span', { class: 'file-name', text: name })
          )
        ),
        h('td', { class: 'cell-size', text: formatBytes(file.size) }),
        h('td', { class: 'cell-time', text: formatDateTime(file.modified) }),
        h('td', { class: 'cell-actions' },
          canDownload
            ? h('a', {
              class: 'btn btn-sm download-link',
              href: downloadHref(downloadPath),
              'aria-label': `下载 ${name}`,
              text: '下载'
            })
            : h('button', {
              class: 'btn btn-sm download-link',
              type: 'button',
              disabled: true,
              text: '下载'
            })
        )
      );
    });
    return h('div', { class: 'table-wrap' },
      h('table', { class: 'data-table detail-files-table' },
        h('caption', { class: 'sr-only', text: '单元文件列表' }),
        h('thead', {},
          h('tr', {},
            h('th', { scope: 'col', text: '名称' }),
            h('th', { scope: 'col', text: '大小' }),
            h('th', { scope: 'col', text: '修改时间' }),
            h('th', { class: 'cell-actions', scope: 'col', text: '操作' })
          )
        ),
        h('tbody', {}, rows)
      )
    );
  }

  function stateUploadSupported(unit) {
    const files = asArray(unit && unit.files);
    if (!files.length) {
      return false;
    }
    return files.every((file) => {
      const name = file && typeof file.name === 'string' ? file.name : '';
      return name === 'resume.state'
        || /^\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2}\.(state|png)$/.test(name);
    });
  }

  function previewFile(unit) {
    const files = asArray(unit && unit.files).filter((file) => {
      return file && typeof file.name === 'string' && /\.(png|jpe?g|webp|gif)$/i.test(file.name);
    });
    if (!files.length) {
      return null;
    }
    // Prefer a resume screenshot when the frontend writes one; otherwise use
    // the newest ring thumbnail (its name is the save stamp).
    const resume = files.find((file) => /^resume\.(png|jpe?g|webp|gif)$/i.test(file.name));
    if (resume) {
      return resume;
    }
    return files.slice().sort((left, right) => {
      const leftKey = `${left.modified || ''}\u0000${left.name || ''}`;
      const rightKey = `${right.modified || ''}\u0000${right.name || ''}`;
      return rightKey.localeCompare(leftKey);
    })[0];
  }

  function buildUnitPreview(unit) {
    if (!unit || unit.unit !== 'state' || typeof unit.path !== 'string' || unit.path === '') {
      return null;
    }
    const file = previewFile(unit);
    if (!file) {
      return null;
    }
    const source = previewHref(joinCloudPath(unit.path, file.name));
    const image = h('img', {
      class: 'unit-preview-image',
      src: source,
      alt: `${unitLabel(unit.unit)}预览（${file.name}）`,
      loading: 'lazy',
      decoding: 'async'
    });
    const section = h('div', { class: 'subsection unit-preview-section' },
      h('h5', { class: 'subsection-title', text: '存档预览' }),
      h('div', { class: 'unit-preview' },
        h('a', {
          class: 'unit-preview-link',
          href: source,
          target: '_blank',
          rel: 'noopener',
          'aria-label': '在新标签页查看原图'
        }, image),
        h('p', { class: 'unit-preview-caption', text: file.name })
      )
    );
    image.addEventListener('error', () => {
      section.hidden = true;
    });
    return section;
  }

  function buildUnitPanel(unit, index, displayName, allUnits) {
    const data = unit && typeof unit === 'object' ? unit : {};
    const rawUnit = typeof data.unit === 'string' ? data.unit : '';
    const errorText = typeof data.error === 'string' ? data.error : '';
    const metaText = metaJSON(data.meta);
    const metaDetails = metaText !== null
      ? h('details', { class: 'raw-meta' },
        h('summary', { text: '查看原始 meta.json' }),
        (() => {
          const pre = h('pre', { class: 'meta-json' });
          pre.textContent = metaText;
          return pre;
        })()
      )
      : null;
    const titleId = `unit-title-${index}`;
    const preview = buildUnitPreview(data);
    const nested = asArray(allUnits).some((other) => {
      if (!other || other === data || typeof other.path !== 'string'
        || typeof data.path !== 'string' || data.path === '') {
        return false;
      }
      return other.path.startsWith(`${data.path}/`);
    });
    const canDelete = typeof data.unit === 'string' && data.unit !== ''
      && typeof data.path === 'string' && data.path !== '' && !nested && !backendReadOnly();
    const scopeSuffix = data.scope ? `（${scopeText(data.scope)}）` : '';
    const deleteButton = canDelete
      ? h('button', {
        class: 'btn btn-sm btn-danger',
        type: 'button',
        'data-modal-action': 'ask-delete-unit',
        'data-unit-index': String(index),
        'aria-label': `删除「${displayName || '该游戏'}」的${unitLabel(data.unit)}${scopeSuffix}`,
        text: '删除此存档'
      })
      : (typeof data.unit === 'string' && data.unit !== '' && nested
        ? h('button', {
          class: 'btn btn-sm btn-danger',
          type: 'button',
          disabled: true,
          title: '该单元包含其它单元，请先删除子单元',
          text: '删除此存档'
        })
        : null);
    const uploadButton = (rawUnit === 'sav' || (rawUnit === 'state' && stateUploadSupported(data)))
      && !backendReadOnly()
      ? h('button', {
        class: 'btn btn-sm',
        type: 'button',
        'data-modal-action': rawUnit === 'sav' ? 'upload-sav' : 'upload-state',
        'data-unit-index': String(index),
        'aria-label': `上传并替换「${displayName || '该游戏'}」的${unitLabel(rawUnit)}`,
        text: '上传/替换'
      })
      : null;
    const historyButton = rawUnit !== '' && typeof data.path === 'string' && data.path !== ''
      ? h('button', {
        class: 'btn btn-sm',
        type: 'button',
        'data-modal-action': 'open-recovery',
        'data-unit-index': String(index),
        'aria-label': `查看「${displayName || '该游戏'}」${unitLabel(rawUnit)}的历史版本与冲突备份`,
        text: '历史与恢复'
      })
      : null;
    return h('section', { class: 'unit-panel', 'aria-labelledby': titleId },
      h('div', { class: 'unit-panel-header' },
        h('h4', { class: 'unit-title', id: titleId },
          h('span', { text: unitLabel(rawUnit) }),
          rawUnit ? h('code', { class: 'unit-raw', text: rawUnit }) : null
        ),
        h('div', { class: 'unit-panel-side' },
          h('div', { class: 'unit-badges' },
            versionBadge(data.version),
            h('span', { class: 'badge badge-neutral', text: `作用域 ${scopeText(data.scope)}` })
          ),
          historyButton,
          uploadButton,
          deleteButton
        )
      ),
      errorText
        ? h('p', { class: 'unit-error-box' },
          h('strong', { text: '单元异常' }),
          h('span', { text: errorText })
        )
        : null,
      preview,
      h('div', { class: 'subsection' },
        h('h5', { class: 'subsection-title', text: '单元信息' }),
        buildUnitMetaTable(data)
      ),
      h('div', { class: 'subsection' },
        h('h5', { class: 'subsection-title', text: 'meta.json 元数据' }),
        buildMetaFieldsTable(data.meta)
      ),
      h('div', { class: 'subsection' },
        h('h5', { class: 'subsection-title', text: `文件（${formatNumber(asArray(data.files).length)}）` }),
        buildUnitFiles(data)
      ),
      metaDetails
    );
  }

  function renderDetailLoadingBody() {
    return h('div', { class: 'detail-skeleton' },
      loadingLabel('正在加载游戏详情…'),
      skeletonLine('sk-25'),
      h('div', { class: 'skeleton skeleton-title sk-55' }),
      skeletonLine('sk-70'),
      h('div', { class: 'skeleton-card' },
        skeletonLine('sk-20'),
        skeletonLine('sk-45'),
        skeletonLine('sk-35')
      )
    );
  }

  function renderDetailGame(game, platform, sha) {
    const units = gameUnits(game);
    const displayName = displayGameName(game);
    const actualSha = rawSha(game) || sha || '';
    const shaCopyButton = h('button', {
      class: 'btn btn-sm sha-copy',
      type: 'button',
      'data-modal-action': 'copy-sha',
      text: '复制'
    });
    if (!actualSha) {
      shaCopyButton.disabled = true;
    }
    const header = h('div', { class: 'detail-identity' },
      h('div', { class: 'detail-badge-row' },
        platformBadge(rawPlatform(game) || platform),
        h('span', {
          class: 'badge badge-neutral',
          text: `更新于 ${formatDateTime(gameUpdatedAt(game))}`
        })
      ),
      h('h3', { class: 'detail-game-name', text: displayName }),
      h('div', { class: 'detail-meta-row' },
        h('span', { text: `${formatNumber(units.length)} 个单元` }),
        h('span', { text: `${formatNumber(gameFilesCount(game))} 个文件` }),
        h('span', { text: `总大小 ${formatBytes(gameBytes(game))}` })
      )
    );
    const shaPanel = h('div', { class: 'sha-panel' },
      h('div', { class: 'sha-info' },
        h('span', { class: 'sha-label', text: 'ROM SHA-256（完整）' }),
        h('code', { class: 'sha-value', text: actualSha || '—' })
      ),
      shaCopyButton
    );
    const section = h('section', { class: 'detail-section' },
      h('div', { class: 'section-heading' },
        h('h3', { text: '单元与文件' }),
        h('span', { class: 'section-hint', text: '文件可从云端直接下载' })
      )
    );
    if (!units.length) {
      section.appendChild(h('p', { class: 'detail-empty', text: '这个游戏没有可展示的存档单元。' }));
    } else {
      units.forEach((unit, index) => section.appendChild(buildUnitPanel(unit, index, displayName, units)));
    }
    return fragment(header, shaPanel, section);
  }

  function renderDetailErrorBody(error) {
    const info = describeError(error);
    const actions = [
      h('button', {
        class: 'btn btn-sm',
        type: 'button',
        'data-modal-action': 'retry-detail',
        text: '重试'
      })
    ];
    if (info.kind === 'auth') {
      actions.unshift(h('button', {
        class: 'btn btn-primary btn-sm',
        type: 'button',
        'data-modal-action': 'reload-page',
        text: '重新加载'
      }));
    }
    return h('div', { class: 'state-panel is-inline' },
      h('div', { class: 'state-icon', 'aria-hidden': 'true', text: info.icon }),
      h('h3', { class: 'state-title', text: info.title }),
      h('p', { class: 'state-message', text: info.message }),
      info.code ? h('p', { class: 'state-code', text: `错误代码：${info.code}` }) : null,
      h('div', { class: 'state-actions' }, actions)
    );
  }

  function findGameByKey(platform, sha) {
    return asArray(state.saves.games).find((game) => {
      return rawPlatform(game) === platform && rawSha(game) === sha;
    });
  }

  function buildDeleteConfirmModal(game, unit) {
    const rawName = rawGameName(game);
    const hasName = rawName.trim() !== '';
    const expected = hasName ? rawName : rawSha(game).slice(0, 8);
    const expectedKind = hasName ? '游戏名' : 'SHA 前 8 位';
    const isUnit = Boolean(unit) && typeof unit === 'object' && typeof unit.unit === 'string';
    const unitName = isUnit ? unitLabel(unit.unit) : '';
    const unitScope = isUnit ? scopeText(unit.scope) : '';
    const unitScopeValue = isUnit && typeof unit.scope === 'string' ? unit.scope.trim() : '';
    const targetLabel = isUnit
      ? `${unitName}${unitScopeValue ? `（${unitScopeValue}）` : ''}`
      : '全部存档';
    const expectedId = 'delete-expected';
    const inputId = 'delete-confirm-input';
    const input = h('input', {
      id: inputId,
      class: 'text-input',
      type: 'text',
      autocomplete: 'off',
      autocapitalize: 'off',
      spellcheck: 'false',
      placeholder: '输入确认内容',
      'data-role': 'delete-input',
      'aria-describedby': expectedId
    });
    const errorBox = h('p', {
      class: 'confirm-error',
      role: 'alert',
      hidden: true
    });
    const confirmButton = h('button', {
      class: 'btn btn-danger-solid',
      type: 'button',
      'data-modal-action': 'confirm-delete',
      text: '确认删除',
      disabled: true
    });
    const cancelButton = h('button', {
      class: 'btn',
      type: 'button',
      'data-modal-action': 'close-confirm',
      text: '取消'
    });
    const closeButton = h('button', {
      class: 'modal-close',
      type: 'button',
      'data-modal-action': 'close-confirm',
      'aria-label': '关闭删除确认',
      text: '×'
    });
    const summary = h('dl', { class: 'confirm-summary' },
      h('div', { class: 'confirm-summary-row' },
        h('dt', { text: '游戏' }),
        h('dd', { text: displayGameName(game) })
      ),
      h('div', { class: 'confirm-summary-row' },
        h('dt', { text: '平台' }),
        h('dd', { text: displayPlatform(rawPlatform(game)) })
      ),
      h('div', { class: 'confirm-summary-row' },
        h('dt', { text: 'SHA-256' }),
        h('dd', {}, h('code', { class: 'break-anywhere', text: rawSha(game) || '—' }))
      ),
      isUnit
        ? [
          h('div', { class: 'confirm-summary-row' },
            h('dt', { text: '单元' }),
            h('dd', {}, h('code', { text: unit.unit }))
          ),
          h('div', { class: 'confirm-summary-row' },
            h('dt', { text: '作用域' }),
            h('dd', {}, h('code', { text: unitScope }))
          ),
          h('div', { class: 'confirm-summary-row' },
            h('dt', { text: '版本' }),
            h('dd', { text: formatVersion(unit.version) })
          )
        ]
        : h('div', { class: 'confirm-summary-row' },
          h('dt', { text: '单元' }),
          h('dd', { text: `${formatNumber(gameUnits(game).length)} 个 · ${formatBytes(gameBytes(game))}` })
        )
    );
    const panel = h('div', {
      class: 'modal-panel confirm-panel',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-labelledby': 'delete-dialog-title',
      tabindex: '-1'
    },
      h('div', { class: 'modal-header' },
        h('div', { class: 'modal-heading' },
          h('h2', {
            class: 'modal-title',
            id: 'delete-dialog-title',
            text: isUnit ? '删除指定存档' : '删除整游戏存档'
          }),
          h('p', {
            class: 'modal-subtitle',
            text: isUnit
              ? '只移除这个存档单元，其它单元会保留'
              : '此操作会移除该游戏在云端的全部存档'
          })
        ),
        closeButton
      ),
      h('div', { class: 'modal-body' },
        h('p', { class: 'confirm-lead' },
          '即将删除 ',
          h('strong', { text: displayGameName(game) }),
          isUnit ? ' 的 ' : ' 在云端的全部存档。',
          isUnit ? h('strong', { text: targetLabel }) : null,
          isUnit ? '。' : null
        ),
        h('div', { class: 'danger-note' },
          h('span', { class: 'danger-note-icon', 'aria-hidden': 'true', text: '!' }),
          h('span', {
            text: isUnit
              ? '只删除云端这个存档单元，其它单元会保留；删除后先进入回收站。其它设备上的本地存档不会被删除，仍保留该存档的设备下次普通同步时可能再次上传它。'
              : '会删除云端该游戏的全部存档；删除后先进入回收站。请确认这确实是你要删除的游戏。其它设备上的本地存档不会被删除，仍保留该存档的设备下次普通同步时可能再次上传它。'
          })
        ),
        summary,
        h('div', { class: 'confirm-field' },
          h('label', { class: 'confirm-label', for: inputId, text: '输入确认内容' }),
          h('p', { class: 'confirm-help', text: hasName
            ? '请输入该游戏的完整名称，输入必须与下方内容逐字一致。'
            : '该游戏没有名称，请输入该游戏 SHA-256 的前 8 位以确认。' }),
          h('code', { class: 'confirm-expected', id: expectedId, text: expected || '—' }),
          input,
          errorBox
        )
      ),
      h('div', { class: 'modal-footer' },
        h('p', { class: 'modal-footer-note', text: '这里只删除云端副本；删除后先进入回收站，可在回收站恢复为新版本。如需所有设备都删除，请同时清理各设备的本地存档。' }),
        h('div', { class: 'modal-actions' }, cancelButton, confirmButton)
      )
    );
    const overlay = h('div', {
      class: 'modal-backdrop confirm-backdrop',
      'data-modal-layer': 'confirm'
    }, panel);
    return {
      overlay,
      panel,
      refs: {
        input,
        confirmButton,
        cancelButton,
        closeButton,
        error: errorBox,
        expected
      },
      expected,
      expectedKind
    };
  }

  function buildDetailShell(platform, sha) {
    const closeButton = h('button', {
      class: 'modal-close',
      type: 'button',
      'data-modal-action': 'close-detail',
      'aria-label': '关闭游戏详情',
      text: '×'
    });
    const body = h('div', { class: 'modal-body', id: 'detail-body' });
    const footer = h('div', { class: 'modal-footer', hidden: true });
    const subtitle = h('p', {
      class: 'modal-subtitle',
      text: `${displayPlatform(platform)} · SHA ${shortSha(sha, 12)}`
    });
    const panel = h('div', {
      class: 'modal-panel',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-labelledby': 'detail-title',
      tabindex: '-1'
    },
      h('div', { class: 'modal-header' },
        h('div', { class: 'modal-heading' },
          h('h2', { class: 'modal-title', id: 'detail-title', text: '游戏存档详情' }),
          subtitle
        ),
        closeButton
      ),
      body,
      footer
    );
    const overlay = h('div', {
      class: 'modal-backdrop',
      'data-modal-layer': 'detail'
    }, panel);
    return { overlay, panel, body, footer, subtitle, closeButton };
  }

  function pickLocalFile(accept, callback) {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = accept;
    input.hidden = true;
    input.addEventListener('change', () => {
      const file = input.files && input.files[0] ? input.files[0] : null;
      input.remove();
      if (file) {
        callback(file);
      }
    }, { once: true });
    document.body.appendChild(input);
    input.click();
  }

  async function uploadSav(game, file) {
    if (!game || !file || backendReadOnly()) {
      return;
    }
    const units = gameUnits(game);
    const hasSav = units.some((unit) => unit && unit.unit === 'sav');
    const message = hasSav
      ? `上传 ${file.name} 并替换「${displayGameName(game)}」的云端电池存档？旧版本会进入回收站。`
      : `上传 ${file.name}，为「${displayGameName(game)}」补一个电池存档？`;
    if (!window.confirm(message)) {
      return;
    }
    try {
      const result = await api.uploadSav(rawPlatform(game), rawSha(game), file);
      showToast(
        `${hasSav ? '已替换' : '已补建'}「${displayGameName(game)}」的电池存档（v${result.version}）。`,
        'success'
      );
      if (state.detail.open) {
        await loadDetailContent({ manual: false });
      } else {
        await router.show({ scroll: false });
      }
    } catch (error) {
      const info = describeError(error);
      showToast(`上传失败：${info.message}`, 'error');
    }
  }

  async function uploadState(game, scope, file, template) {
    if (!game || !file || backendReadOnly()) {
      return;
    }
    const target = scope ? `（${scope}）` : '';
    const message = template
      ? `用 ${file.name} 为「${displayGameName(game)}」补即时存档${target}？身份将复制自所选模板。`
      : `上传 ${file.name}，替换「${displayGameName(game)}」的云端即时存档${target}？旧版本会进入回收站。`;
    if (!window.confirm(message)) {
      return;
    }
    try {
      const result = await api.uploadState(rawPlatform(game), rawSha(game), scope, template, file);
      showToast(
        `已${result.action === 'created' ? '补建' : '替换'}「${displayGameName(game)}」的即时存档（v${result.version}）。`,
        'success'
      );
      if (state.detail.open) {
        await loadDetailContent({ manual: false });
      } else {
        await router.show({ scroll: false });
      }
    } catch (error) {
      const info = describeError(error);
      showToast(`上传失败：${info.message}`, 'error');
    }
  }

  function handleSavUploadAction() {
    const game = state.detail.game;
    if (!game || backendReadOnly()) {
      return;
    }
    pickLocalFile('.sav', (file) => uploadSav(game, file));
  }

  function handleStateUploadAction(actionTarget) {
    const game = state.detail.game;
    if (!game || backendReadOnly()) {
      return;
    }
    const index = Number(actionTarget.getAttribute('data-unit-index'));
    const units = gameUnits(game);
    const unit = Number.isInteger(index) && index >= 0 && index < units.length ? units[index] : null;
    if (!unit || unit.unit !== 'state') {
      return;
    }
    pickLocalFile('.state,.zip', (file) => uploadState(game, unit.scope || '', file, ''));
  }

  async function handleCreateStateAction() {
    const game = state.detail.game;
    if (!game || backendReadOnly()) {
      return;
    }
    let games = [];
    try {
      const payload = await api.getGames();
      games = asArray(payload.games);
    } catch (error) {
      const info = describeError(error);
      showToast(`读取即时存档模板失败：${info.message}`, 'error');
      return;
    }
    const templates = [];
    const targetPlatform = rawPlatform(game);
    games.forEach((item) => {
      if (rawPlatform(item) !== targetPlatform) {
        return;
      }
      gameUnits(item).forEach((unit) => {
        if (unit && unit.unit === 'state' && typeof unit.path === 'string' && unit.path !== ''
          && stateUploadSupported(unit)) {
          templates.push({ game: item, unit });
        }
      });
    });
    if (!templates.length) {
      showToast('没有可用的即时存档模板；请先在客户端同步一个即时存档。', 'info');
      return;
    }
    const lines = templates.map((item, index) => {
      const scope = item.unit.scope ? ` / ${item.unit.scope}` : ' / 默认';
      return `${index + 1}. ${displayGameName(item.game)}${scope}`;
    });
    const answer = window.prompt(
      `选择要复制身份的即时存档模板（输入编号）：\n${lines.join('\n')}`,
      '1'
    );
    if (answer === null) {
      return;
    }
    const index = Number(answer) - 1;
    if (!Number.isInteger(index) || index < 0 || index >= templates.length) {
      showToast('模板编号无效。', 'error');
      return;
    }
    const template = templates[index];
    pickLocalFile('.state,.zip', (file) => {
      uploadState(game, '', file, template.unit.path);
    });
  }

  function buildDetailFooter() {
    const readOnly = backendReadOnly();
    const units = gameUnits(state.detail.game);
    const hasSav = units.some((unit) => unit && unit.unit === 'sav');
    const hasState = units.some((unit) => unit && unit.unit === 'state');
    const createSav = !readOnly && !hasSav
      ? h('button', {
        class: 'btn',
        type: 'button',
        'data-modal-action': 'create-sav',
        text: '补电池存档'
      })
      : null;
    const createState = !readOnly && !hasState
      ? h('button', {
        class: 'btn',
        type: 'button',
        'data-modal-action': 'create-state',
        text: '补即时存档'
      })
      : null;
    return fragment(
      h('p', {
        class: 'modal-footer-note',
        text: readOnly ? '当前存储库为只读模式。' : '删除会先移入云端回收站，可在回收站永久删除。'
      }),
      h('div', { class: 'modal-actions' },
        h('button', {
          class: 'btn',
          type: 'button',
          'data-modal-action': 'close-detail',
          text: '关闭'
        }),
        createSav,
        createState,
        readOnly ? null : h('button', {
          class: 'btn btn-danger',
          type: 'button',
          'data-modal-action': 'ask-delete',
          text: '删除整游戏存档'
        })
      )
    );
  }

  function syncModalRoot() {
    if (!dom.modalRoot) {
      return;
    }
    const hasChildren = dom.modalRoot.childElementCount > 0;
    dom.modalRoot.hidden = !hasChildren;
    document.body.classList.toggle('has-modal', hasChildren);
  }

  function resetDetailState() {
    state.detail.open = false;
    state.detail.loading = false;
    state.detail.error = null;
    state.detail.game = null;
    state.detail.platform = '';
    state.detail.sha = '';
    state.detail.overlay = null;
    state.detail.refs = null;
  }

  function resetConfirmState() {
    state.confirm.open = false;
    state.confirm.busy = false;
    state.confirm.game = null;
    state.confirm.unit = null;
    state.confirm.expected = '';
    state.confirm.kind = 'name';
    state.confirm.overlay = null;
    state.confirm.refs = null;
  }

  function removeOverlay(overlay) {
    if (overlay && overlay.parentNode) {
      overlay.parentNode.removeChild(overlay);
    }
  }

  function closeConfirm(options) {
    const settings = options || {};
    if (!state.confirm.open) {
      return;
    }
    if (state.confirm.busy) {
      return;
    }
    const returnFocus = state.confirm.returnFocus;
    removeOverlay(state.confirm.overlay);
    resetConfirmState();
    syncModalRoot();
    if (settings.restoreFocus !== false && returnFocus && returnFocus.isConnected) {
      returnFocus.focus();
    }
    if (state.detail.open) {
      setDocumentTitle('游戏存档详情');
    } else {
      setDocumentTitle(routeTitle());
    }
  }

  function closeDetail(options) {
    const settings = options || {};
    if (!state.detail.open) {
      return;
    }
    const returnFocus = state.detail.returnFocus;
    state.detail.token += 1;
    removeOverlay(state.detail.overlay);
    resetDetailState();
    syncModalRoot();
    setDocumentTitle(routeTitle());
    if (settings.restoreFocus !== false && returnFocus && returnFocus.isConnected) {
      returnFocus.focus();
    }
  }

  function closeAllModals(options) {
    const settings = options || {};
    state.detail.token += 1;
    state.sync.token += 1;
    removeOverlay(state.detail.overlay);
    removeOverlay(state.confirm.overlay);
    removeOverlay(state.sync.overlay);
    resetDetailState();
    resetConfirmState();
    resetSyncState();
    syncModalRoot();
    setDocumentTitle(routeTitle());
    if (settings.restoreFocus && settings.restoreFocus.isConnected) {
      settings.restoreFocus.focus();
    }
  }

  async function loadDetailContent(options) {
    const settings = options || {};
    if (!state.detail.open) {
      return false;
    }
    const token = state.detail.token + 1;
    state.detail.token = token;
    state.detail.loading = true;
    state.detail.error = null;
    if (state.detail.refs && state.detail.refs.body) {
      state.detail.refs.body.replaceChildren(renderDetailLoadingBody());
    }
    if (state.detail.refs && state.detail.refs.footer) {
      state.detail.refs.footer.hidden = true;
    }
    setRefreshing(true);
    try {
      const payload = await api.getGame(state.detail.platform, state.detail.sha);
      if (!state.detail.open || state.detail.token !== token) {
        return false;
      }
      state.detail.game = payload.game;
      state.detail.loading = false;
      state.detail.error = null;
      if (state.detail.refs && state.detail.refs.body) {
        state.detail.refs.body.replaceChildren(
          renderDetailGame(payload.game, state.detail.platform, state.detail.sha)
        );
      }
      if (state.detail.refs && state.detail.refs.footer) {
        state.detail.refs.footer.replaceChildren(buildDetailFooter());
        state.detail.refs.footer.hidden = false;
      }
      setDocumentTitle('游戏存档详情');
      if (settings.manual) {
        showToast('游戏详情已刷新。', 'success');
      }
      return true;
    } catch (error) {
      if (!state.detail.open || state.detail.token !== token) {
        return false;
      }
      state.detail.loading = false;
      state.detail.error = error;
      if (state.detail.refs && state.detail.refs.body) {
        state.detail.refs.body.replaceChildren(renderDetailErrorBody(error));
      }
      if (state.detail.refs && state.detail.refs.footer) {
        state.detail.refs.footer.hidden = true;
      }
      if (settings.manual) {
        showToast('刷新游戏详情失败。', 'error');
      }
      return false;
    } finally {
      if (state.detail.token === token) {
        setRefreshing(false);
      }
    }
  }

  function openGameDetail(platform, sha, trigger) {
    if (state.confirm.open) {
      closeConfirm({ restoreFocus: false });
    }
    if (state.detail.open) {
      closeDetail({ restoreFocus: false });
    }
    const shell = buildDetailShell(platform, sha);
    const previousFocus = trigger || document.activeElement;
    state.detail = {
      open: true,
      token: state.detail.token + 1,
      loading: true,
      error: null,
      platform,
      sha,
      game: null,
      overlay: shell.overlay,
      refs: shell,
      returnFocus: previousFocus
    };
    dom.modalRoot.hidden = false;
    dom.modalRoot.appendChild(shell.overlay);
    syncModalRoot();
    setDocumentTitle('游戏存档详情');
    shell.closeButton.focus();
    loadDetailContent({ manual: false });
  }

  function updateDeleteConfirmState() {
    if (!state.confirm.open || !state.confirm.refs) {
      return;
    }
    const refs = state.confirm.refs;
    const matches = refs.input.value === state.confirm.expected;
    refs.confirmButton.disabled = !matches || state.confirm.busy;
  }

  function openDeleteConfirm(game, unit, trigger) {
    if (!game || state.confirm.busy || backendReadOnly()) {
      return;
    }
    if (state.confirm.open) {
      closeConfirm({ restoreFocus: false });
    }
    const built = buildDeleteConfirmModal(game, unit);
    const previousFocus = trigger || document.activeElement;
    const overlay = built.overlay;
    state.confirm.open = true;
    state.confirm.busy = false;
    state.confirm.game = game;
    state.confirm.unit = unit || null;
    state.confirm.expected = built.expected;
    state.confirm.kind = built.expectedKind;
    state.confirm.overlay = overlay;
    state.confirm.refs = built.refs;
    state.confirm.returnFocus = previousFocus;
    dom.modalRoot.hidden = false;
    dom.modalRoot.appendChild(overlay);
    syncModalRoot();
    setDocumentTitle('删除确认');
    built.refs.input.focus();
  }

  function resetSyncState() {
    state.sync.open = false;
    state.sync.busy = false;
    state.sync.loading = false;
    state.sync.sourceId = '';
    state.sync.sourceName = '';
    state.sync.targetId = '';
    state.sync.targets = [];
    state.sync.games = [];
    state.sync.units = [];
    state.sync.selected = {};
    state.sync.targetReady = false;
    state.sync.warnings = [];
    state.sync.error = null;
    state.sync.lastResult = null;
    state.sync.overlay = null;
    state.sync.refs = null;
    state.sync.returnFocus = null;
  }

  function closeSync(options) {
    const settings = options || {};
    if (!state.sync.open || state.sync.busy) {
      return;
    }
    const returnFocus = state.sync.returnFocus;
    state.sync.token += 1;
    removeOverlay(state.sync.overlay);
    resetSyncState();
    syncModalRoot();
    setDocumentTitle(routeTitle());
    if (settings.restoreFocus !== false && returnFocus && returnFocus.isConnected) {
      returnFocus.focus();
    }
  }

  function buildSyncShell() {
    const closeButton = h('button', {
      class: 'modal-close',
      type: 'button',
      'data-modal-action': 'close-sync',
      'aria-label': '关闭同步存档',
      text: '×'
    });
    const body = h('div', { class: 'modal-body sync-body' });
    const footer = h('div', { class: 'modal-footer' });
    const subtitle = h('p', { class: 'modal-subtitle', text: '从当前存储库复制到另一个存储库' });
    const panel = h('div', {
      class: 'modal-panel sync-panel',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-labelledby': 'sync-title',
      tabindex: '-1'
    },
      h('div', { class: 'modal-header' },
        h('div', { class: 'modal-heading' },
          h('h2', { class: 'modal-title', id: 'sync-title', text: '同步存档' }),
          subtitle
        ),
        closeButton
      ),
      body,
      footer
    );
    const overlay = h('div', {
      class: 'modal-backdrop sync-backdrop',
      'data-modal-layer': 'sync'
    }, panel);
    return { overlay, panel, body, footer, closeButton, subtitle };
  }

  async function openSyncModal(trigger) {
    const sourceId = trigger ? trigger.getAttribute('data-id') || '' : '';
    const source = asArray(state.backends).find((library) => library.id === sourceId);
    if (!sourceId || !source) {
      return;
    }
    if (state.confirm.open) {
      closeConfirm({ restoreFocus: false });
    }
    if (state.detail.open) {
      closeDetail({ restoreFocus: false });
    }
    const shell = buildSyncShell();
    const previousFocus = trigger || document.activeElement;
    resetSyncState();
    state.sync.open = true;
    state.sync.sourceId = sourceId;
    state.sync.sourceName = libraryDisplayName(source);
    shell.subtitle.textContent = `从“${state.sync.sourceName}”复制到另一个存储库`;
    state.sync.overlay = shell.overlay;
    state.sync.refs = shell;
    state.sync.returnFocus = previousFocus;
    state.sync.token = 1;
    dom.modalRoot.hidden = false;
    dom.modalRoot.appendChild(shell.overlay);
    syncModalRoot();
    setDocumentTitle('同步存档');
    shell.closeButton.focus();
    await loadSyncOptions();
  }

  function syncUnitRows(games) {
    const rows = [];
    asArray(games).forEach((game) => {
      asArray(game.units).forEach((unit) => {
        rows.push({
          platform: game.platform || '',
          sha: game.sha || '',
          game: game.game || '',
          unit: unit.unit || '',
          scope: unit.scope || '',
          version: unit.version,
          sourceRevision: unit.source_revision || '',
          bytes: unit.bytes,
          files: unit.files,
          conflict: Boolean(unit.conflict),
          targetExists: Boolean(unit.target_exists),
          targetVersion: unit.target_version,
          targetRevision: unit.target_revision || '',
          targetUpdatedAt: unit.target_updated_at || '',
          targetBytes: unit.target_bytes,
          targetFiles: unit.target_files,
          identical: Boolean(unit.identical),
          different: Boolean(unit.different),
          overwrite: Boolean(unit.overwrite),
          selectable: Boolean(unit.selectable),
          reason: unit.reason || '',
          error: unit.error || '',
          diffs: asArray(unit.diffs)
        });
      });
    });
    return rows;
  }

  function syncUnitTitle(unit) {
    const scope = unit.scope ? `（${scopeText(unit.scope)}）` : '';
    return `${unitLabel(unit.unit)}${scope}`;
  }

  function syncDiffText(diff) {
    const name = diff.name || '文件';
    switch (diff.status) {
      case 'source_only':
        return `目标缺少 ${name}`;
      case 'target_only':
        return `目标多出 ${name}`;
      case 'size':
        return `大小不同 ${name}（源 ${formatBytes(diff.source_size || 0)} / 目标 ${formatBytes(diff.target_size || 0)}）`;
      case 'sha256':
        return `SHA 不同 ${name}`;
      default:
        return `${name} 内容不同`;
    }
  }

  function renderSyncLoading() {
    const refs = state.sync.refs;
    if (!refs) {
      return;
    }
    const target = asArray(state.sync.targets).find((entry) => entry.id === state.sync.targetId);
    const targetName = target ? (target.name || target.id) : '目标库';
    refs.body.replaceChildren(h('div', { class: 'sync-loading', role: 'status', 'aria-live': 'polite' },
      h('div', { class: 'sync-progress', 'aria-hidden': 'true' }, h('span', { class: 'sync-progress-bar' })),
      h('p', { class: 'sync-loading-title', text: `正在读取“${targetName}”的存档索引…` }),
      h('p', {
        class: 'sync-loading-note',
        text: '首次读取 WebDAV 目标可能需要一些时间；完成后会显示可勾选的存档。'
      })
    ));
    refs.footer.replaceChildren(h('div', { class: 'modal-actions' },
      h('button', {
        class: 'btn btn-ghost',
        type: 'button',
        'data-modal-action': 'close-sync',
        text: '取消'
      })
    ));
  }

  function renderSyncError(error) {
    const refs = state.sync.refs;
    if (!refs) {
      return;
    }
    const info = describeError(error);
    refs.body.replaceChildren(h('div', { class: 'empty-state compact' },
      h('p', { class: 'empty-title', text: '读取同步选项失败' }),
      h('p', { class: 'empty-text', text: info.message }),
      h('button', {
        class: 'btn btn-primary',
        type: 'button',
        'data-modal-action': 'retry-sync',
        text: '重试'
      })
    ));
    refs.footer.replaceChildren(h('div', { class: 'modal-actions' },
      h('button', {
        class: 'btn btn-ghost',
        type: 'button',
        'data-modal-action': 'close-sync',
        text: '关闭'
      })
    ));
  }

  function renderSyncTargetSelect() {
    const targets = asArray(state.sync.targets);
    const select = h('select', {
      id: 'sync-target',
      'data-role': 'sync-target',
      disabled: state.sync.busy || state.sync.loading || targets.length === 0
    }, targets.map((target) => h('option', {
      value: target.id,
      selected: target.id === state.sync.targetId
    }, `${target.name || target.id}${target.read_only ? '（只读）' : ''}`)));
    return h('label', { class: 'sync-target-field' },
      h('span', { text: '目标存储库' }),
      select
    );
  }

  function renderSyncBody() {
    const refs = state.sync.refs;
    if (!refs) {
      return;
    }
    if (state.sync.error) {
      renderSyncError(state.sync.error);
      return;
    }
    const body = fragment();
    const targets = asArray(state.sync.targets);
    if (!targets.length) {
      body.appendChild(h('div', { class: 'empty-state compact' },
        h('p', { class: 'empty-title', text: '没有可同步的目标库' }),
        h('p', { class: 'empty-text', text: '至少需要两个你当前可访问的存储库。' })
      ));
      refs.body.replaceChildren(body);
      refs.footer.replaceChildren(h('div', { class: 'modal-actions' },
        h('button', { class: 'btn btn-ghost', type: 'button', 'data-modal-action': 'close-sync', text: '关闭' })
      ));
      return;
    }
    body.appendChild(renderSyncTargetSelect());
    if (!state.sync.targetReady) {
      body.appendChild(h('p', { class: 'sync-warning', text: '目标库当前不可写或缺少 layout.json，暂时不能同步。' }));
    }
    if (state.sync.lastResult) {
      const result = state.sync.lastResult;
      body.appendChild(h('div', { class: 'sync-result' },
        h('strong', {
          text: `上次同步：新增 ${result.copied || 0}，覆盖 ${result.overwritten || 0}，跳过 ${result.skipped || 0}，失败 ${result.failed || 0}`
        }),
        result.warning ? h('p', { class: 'sync-warning', text: String(result.warning) }) : null,
        asArray(result.items).filter((item) => item.status === 'failed').slice(0, 8).map((item) =>
          h('p', { class: 'sync-failure', text: `${item.platform || ''}/${shortSha(item.sha || '', 8)} ${syncUnitTitle(item)}：${item.detail || '失败'}` })
        )
      ));
    }
    const games = asArray(state.sync.games);
    if (!state.sync.units.length) {
      body.appendChild(h('div', { class: 'empty-state compact' },
        h('p', { class: 'empty-title', text: '源库没有可同步的存档' })
      ));
    } else {
      const list = h('div', { class: 'sync-game-list' });
      let unitIndex = 0;
      games.forEach((game) => {
        const units = asArray(game.units);
        if (!units.length) {
          return;
        }
        const gameBlock = h('section', { class: 'sync-game' },
          h('div', { class: 'sync-game-head' },
            h('h3', { class: 'sync-game-name', text: game.game || '未知游戏' }),
            h('span', { class: 'sync-game-meta', text: `${displayPlatform(game.platform)} · ${shortSha(game.sha, 10)}` })
          )
        );
        units.forEach((unit) => {
          const index = unitIndex;
          unitIndex += 1;
          const selectable = Boolean(unit.selectable) && state.sync.targetReady && !state.sync.busy;
          const targetMeta = unit.targetExists
            ? `目标 v${unit.targetVersion || 0} · ${formatDateTime(unit.targetUpdatedAt)} · ${formatNumber(unit.targetFiles)} 个文件 · ${formatBytes(unit.targetBytes || 0)}`
            : '';
          const diffs = unit.different ? asArray(unit.diffs) : [];
          const shownDiffs = diffs.slice(0, 6);
          const checkbox = h('input', {
            type: 'checkbox',
            'data-role': 'sync-item',
            'data-unit-index': String(index),
            checked: Boolean(state.sync.selected[index]),
            disabled: !selectable
          });
          gameBlock.appendChild(h('label', { class: `sync-unit ${selectable ? '' : 'is-disabled'}` },
            checkbox,
            h('span', { class: 'sync-unit-main' },
              h('span', { class: 'sync-unit-title', text: syncUnitTitle(unit) }),
              h('span', {
                class: 'sync-unit-meta',
                text: `v${unit.version || 0} · ${unit.files || 0} 个文件 · ${formatBytes(unit.bytes || 0)}`
              }),
              unit.different
                ? h('span', { class: 'badge badge-warn', text: '可覆盖旧版本' })
                : (unit.identical ? h('span', { class: 'badge badge-neutral', text: '内容相同' }) : null),
              unit.different
                ? h('span', { class: 'sync-target-meta', text: targetMeta })
                : null,
              unit.different && shownDiffs.length
                ? h('span', { class: 'sync-diffs' },
                  shownDiffs.map((diff) => h('span', { class: 'sync-diff-item', text: syncDiffText(diff) })),
                  diffs.length > shownDiffs.length
                    ? h('span', { class: 'sync-diff-item', text: `还有 ${diffs.length - shownDiffs.length} 处差异` })
                    : null
                )
                : null,
              unit.identical
                ? h('span', { class: 'sync-target-meta', text: targetMeta })
                : null,
              !selectable && unit.reason
                ? h('span', { class: 'sync-unit-reason', text: unit.reason })
                : null
            )
          ));
        });
        list.appendChild(gameBlock);
      });
      body.appendChild(list);
    }
    if (state.sync.warnings.length) {
      body.appendChild(h('p', { class: 'sync-warning', text: state.sync.warnings[0] }));
    }
    refs.body.replaceChildren(body);
    renderSyncFooter();
  }

  function selectedSyncUnits() {
    return Object.keys(state.sync.selected)
      .filter((key) => state.sync.selected[key])
      .map((key) => state.sync.units[Number(key)])
      .filter(Boolean);
  }

  function renderSyncFooter() {
    const refs = state.sync.refs;
    if (!refs) {
      return;
    }
    const selected = selectedSyncUnits();
    const selectable = state.sync.units.filter((unit) => unit.selectable);
    const allSelected = selectable.length > 0 && selected.length === selectable.length;
    const syncButton = h('button', {
      class: 'btn btn-primary',
      type: 'button',
      'data-modal-action': 'sync-start',
      disabled: state.sync.busy || state.sync.loading || !state.sync.targetReady || selected.length === 0,
      text: state.sync.busy ? '正在同步…' : '开始同步'
    });
    const selectAllButton = h('button', {
      class: 'btn btn-ghost btn-sm',
      type: 'button',
      'data-modal-action': 'sync-select-all',
      disabled: state.sync.busy || state.sync.loading || selectable.length === 0,
      text: allSelected ? '取消全选' : '全选可同步'
    });
    refs.footer.replaceChildren(
      h('p', {
        class: 'modal-footer-note',
        text: `已选择 ${selected.length} 个存档；内容相同自动跳过，内容不同会覆盖并先进入目标库回收站。`
      }),
      h('div', { class: 'modal-actions' }, selectAllButton,
        h('button', {
          class: 'btn btn-ghost',
          type: 'button',
          'data-modal-action': 'close-sync',
          disabled: state.sync.busy,
          text: '取消'
        }),
        syncButton
      )
    );
  }

  async function loadSyncOptions() {
    if (!state.sync.open) {
      return;
    }
    const token = state.sync.token + 1;
    state.sync.token = token;
    state.sync.loading = true;
    state.sync.error = null;
    state.sync.lastResult = null;
    renderSyncLoading();
    try {
      const payload = await api.getLibrarySync(state.sync.sourceId, state.sync.targetId);
      if (!state.sync.open || state.sync.token !== token) {
        return;
      }
      state.sync.targets = asArray(payload.targets);
      state.sync.targetId = payload.selected_target && payload.selected_target.id
        ? payload.selected_target.id
        : '';
      state.sync.targetReady = Boolean(payload.target_ready);
      state.sync.games = asArray(payload.games);
      state.sync.units = syncUnitRows(state.sync.games);
      state.sync.warnings = asArray(payload.warnings);
      state.sync.selected = {};
      state.sync.loading = false;
      renderSyncBody();
    } catch (error) {
      if (!state.sync.open || state.sync.token !== token) {
        return;
      }
      state.sync.loading = false;
      state.sync.error = error;
      renderSyncError(error);
    }
  }

  function handleSyncTargetChange(select) {
    if (!state.sync.open || state.sync.busy || !select) {
      return;
    }
    state.sync.targetId = select.value;
    state.sync.selected = {};
    loadSyncOptions();
  }

  function handleSyncSelectionChange(checkbox) {
    if (!state.sync.open || state.sync.busy || !checkbox) {
      return;
    }
    const index = Number(checkbox.getAttribute('data-unit-index'));
    if (!Number.isInteger(index) || !state.sync.units[index]) {
      return;
    }
    if (checkbox.checked) {
      state.sync.selected[index] = true;
    } else {
      delete state.sync.selected[index];
    }
    renderSyncFooter();
  }

  function selectAllSync() {
    if (!state.sync.open || state.sync.busy) {
      return;
    }
    const selectable = state.sync.units
      .map((unit, index) => ({ unit, index }))
      .filter((entry) => entry.unit.selectable);
    const selected = selectedSyncUnits();
    const allSelected = selectable.length > 0 && selected.length === selectable.length;
    state.sync.selected = {};
    if (!allSelected) {
      selectable.forEach((entry) => {
        state.sync.selected[entry.index] = true;
      });
    }
    const checkboxes = state.sync.refs && state.sync.refs.body
      ? state.sync.refs.body.querySelectorAll('[data-role="sync-item"]')
      : [];
    checkboxes.forEach((checkbox) => {
      const index = Number(checkbox.getAttribute('data-unit-index'));
      checkbox.checked = Boolean(state.sync.selected[index]);
    });
    renderSyncFooter();
  }

  async function startSync() {
    if (!state.sync.open || state.sync.busy || state.sync.loading || !state.sync.targetReady) {
      return;
    }
    const units = selectedSyncUnits();
    if (!units.length) {
      showToast('请先选择要同步的存档。', 'info');
      return;
    }
    state.sync.busy = true;
    state.sync.lastResult = null;
    const token = state.sync.token;
    renderSyncBody();
    try {
      const payload = await api.syncLibrary(state.sync.sourceId, {
        target: state.sync.targetId,
        items: units.map((unit) => ({
          platform: unit.platform,
          sha: unit.sha,
          unit: unit.unit,
          scope: unit.scope,
          overwrite: Boolean(unit.overwrite),
          source_revision: unit.sourceRevision,
          target_revision: unit.targetRevision
        }))
      });
      if (!state.sync.open || state.sync.token !== token) {
        return;
      }
      state.sync.busy = false;
      const result = payload.result || { copied: 0, skipped: 0, failed: 0, items: [] };
      if (Number(result.failed) > 0) {
        state.sync.lastResult = result;
        renderSyncBody();
        showToast(`同步未完成：新增 ${result.copied || 0}，覆盖 ${result.overwritten || 0}，跳过 ${result.skipped || 0}，失败 ${result.failed || 0}。`, 'error');
        return;
      }
      closeSync({ restoreFocus: false });
      showToast(
        `同步完成：新增 ${result.copied || 0}，覆盖 ${result.overwritten || 0}，跳过 ${result.skipped || 0}。`,
        'success'
      );
      await router.show({ scroll: false });
    } catch (error) {
      if (!state.sync.open || state.sync.token !== token) {
        return;
      }
      state.sync.busy = false;
      state.sync.lastResult = null;
      if (error && error.code === 'stale_confirmation') {
        showToast('源存档或目标存档已变化，正在刷新差异，请重新确认。', 'error');
        await loadSyncOptions();
        return;
      }
      renderSyncBody();
      showToast(`同步失败：${describeError(error).message}`, 'error');
    }
  }

  function setDeleteBusy(busy) {
    if (!state.confirm.refs) {
      return;
    }
    const refs = state.confirm.refs;
    state.confirm.busy = busy;
    refs.input.disabled = busy;
    refs.closeButton.disabled = busy;
    refs.cancelButton.disabled = busy;
    refs.confirmButton.textContent = busy ? '正在删除…' : '确认删除';
    refs.confirmButton.setAttribute('aria-busy', busy ? 'true' : 'false');
    updateDeleteConfirmState();
  }

  function showDeleteError(error) {
    if (!state.confirm.refs) {
      return;
    }
    const info = describeError(error);
    state.confirm.refs.error.textContent = info.message;
    state.confirm.refs.error.hidden = false;
  }

  async function performDelete() {
    if (!state.confirm.open || state.confirm.busy) {
      return;
    }
    const refs = state.confirm.refs;
    if (!refs || refs.input.value !== state.confirm.expected) {
      return;
    }
    const game = state.confirm.game;
    const unit = state.confirm.unit;
    const displayName = displayGameName(game);
    const platform = rawPlatform(game);
    const sha = rawSha(game);
    refs.error.hidden = true;
    setDeleteBusy(true);
    try {
      if (unit) {
        await api.deleteUnit(platform, sha, unit.unit, unit.scope || '');
        setDeleteBusy(false);
        closeConfirm({ restoreFocus: false });
        const scope = unit.scope ? `（${scopeText(unit.scope)}）` : '';
        showToast(`已把「${displayName}」的${unitLabel(unit.unit)}${scope}移入回收站。`, 'success');
        await loadDetailContent({ manual: false });
        return;
      }
      await api.deleteGame(platform, sha);
      setDeleteBusy(false);
      closeAllModals({ restoreFocus: false });
      showToast(`已把「${displayName}」的云端存档移入回收站。`, 'success');
      await router.show({ scroll: false });
    } catch (error) {
      if (state.confirm.open && state.confirm.refs) {
        setDeleteBusy(false);
        showDeleteError(error);
      } else {
        const info = describeError(error);
        showToast(`删除失败：${info.message}`, 'error');
      }
    }
  }

  async function refreshDetail() {
    if (!state.detail.open || state.detail.loading) {
      return;
    }
    await loadDetailContent({ manual: true });
  }

  function getTopModalOverlay() {
    if (state.confirm.open) {
      return state.confirm.overlay;
    }
    if (state.detail.open) {
      return state.detail.overlay;
    }
    return null;
  }

  function trapFocus(event) {
    const overlay = getTopModalOverlay();
    if (!overlay) {
      return;
    }
    const focusableSelector = [
      'a[href]',
      'button:not([disabled])',
      'input:not([disabled])',
      'select:not([disabled])',
      'textarea:not([disabled])',
      'summary',
      '[tabindex]:not([tabindex="-1"])'
    ].join(',');
    const all = Array.from(overlay.querySelectorAll(focusableSelector));
    const focusable = all.filter((node) => {
      return node.getClientRects().length > 0 || node === document.activeElement;
    });
    if (!focusable.length) {
      event.preventDefault();
      const panel = overlay.querySelector('.modal-panel');
      if (panel) {
        panel.focus();
      }
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const active = document.activeElement;
    if (event.shiftKey) {
      if (active === first || !overlay.contains(active)) {
        event.preventDefault();
        last.focus();
      }
      return;
    }
    if (active === last || !overlay.contains(active)) {
      event.preventDefault();
      first.focus();
    }
  }

  /* =========================================================================
   * 路由
   * ========================================================================= */

  function parseRoute(hashValue) {
    let raw = typeof hashValue === 'string' ? hashValue : window.location.hash;
    if (raw.charAt(0) === '#') {
      raw = raw.slice(1);
    }
    if (raw === '' || raw === '/') {
      raw = '/libraries';
    }
    const queryIndex = raw.indexOf('?');
    let pathname = queryIndex >= 0 ? raw.slice(0, queryIndex) : raw;
    const query = queryIndex >= 0 ? raw.slice(queryIndex + 1) : '';
    if (pathname === '') {
      pathname = '/libraries';
    }
    pathname = pathname.replace(/\/+$/, '') || '/libraries';

    if (pathname === '/libraries' || pathname === '/overview') {
      return { name: 'libraries', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/login') {
      return { name: 'login', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/users') {
      return { name: 'users', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/webdav') {
      return { name: 'webdav', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/s3') {
      return { name: 's3', library: '', filePath: '', filesPathError: '' };
    }
    const libraryMatch = pathname.match(/^\/libraries\/([^/]+)(?:\/(saves|trash))?$/);
    if (libraryMatch) {
      let library = '';
      try {
        library = decodeURIComponent(libraryMatch[1]);
      } catch (error) {
        return { name: 'notfound', library: '', filePath: '', filesPathError: '' };
      }
      return {
        name: libraryMatch[2] || 'saves',
        library,
        filePath: '',
        filesPathError: ''
      };
    }
    if (pathname === '/saves') {
      return { name: 'saves', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/trash') {
      return { name: 'trash', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/about') {
      return { name: 'about', library: '', filePath: '', filesPathError: '' };
    }
    if (pathname === '/files') {
      let params;
      try {
        params = new URLSearchParams(query);
      } catch (error) {
        return {
          name: 'files',
          library: '',
          filePath: '',
          filesPathError: '无法解析路径参数。'
        };
      }
      const normalized = normalizeCloudPathInput(params.get('path') || '');
      return {
        name: 'files',
        library: '',
        filePath: normalized.ok ? normalized.path : '',
        filesPathError: normalized.ok ? '' : normalized.error
      };
    }
    return { name: 'notfound', library: '', filePath: '', filesPathError: '' };
  }

  function resolveLibraryForRoute() {
    const libraries = asArray(state.backends);
    if (!libraries.length) {
      return false;
    }
    const requested = typeof state.route.library === 'string' ? state.route.library : '';
    if (requested) {
      if (libraries.some((library) => library.id === requested)) {
        state.backend = requested;
        return true;
      }
      return false;
    }
    const fallback = libraries.find((library) => library.id === state.backend) || libraries[0];
    if (!fallback || typeof fallback.id !== 'string' || fallback.id === '') {
      return false;
    }
    state.backend = fallback.id;
    state.route.library = fallback.id;
    if (state.route.name === 'saves' || state.route.name === 'trash') {
      window.history.replaceState(null, '', `#/libraries/${encodeURIComponent(fallback.id)}/${state.route.name}`);
    }
    return true;
  }

  async function loadOverviewRoute(token) {
    dom.view.replaceChildren(buildOverviewSkeleton());
    try {
      const overview = await api.getOverview();
      if (token !== state.routeToken || state.route.name !== 'overview') {
        return false;
      }
      state.overview = overview;
      dom.view.replaceChildren(renderOverviewPage(overview));
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'overview') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('overview', error));
      return false;
    }
  }

  async function loadSavesRoute(token) {
    dom.view.replaceChildren(renderSavesSkeleton());
    try {
      const payload = await api.getGames();
      if (token !== state.routeToken || state.route.name !== 'saves') {
        return false;
      }
      state.saves.games = payload.games;
      state.saves.loaded = true;
      normalizeFilters(state.saves.games);
      dom.view.replaceChildren(renderSavesPage());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'saves') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('saves', error));
      return false;
    }
  }

  async function loadFilesRoute(token) {
    if (state.route.filesPathError) {
      dom.view.replaceChildren(buildFilesPathErrorPage(state.route.filesPathError));
      return true;
    }
    const path = state.route.filePath;
    dom.view.replaceChildren(renderFilesSkeleton(path));
    try {
      const entries = await api.listObjects(path);
      if (token !== state.routeToken || state.route.name !== 'files') {
        return false;
      }
      state.files.path = path;
      state.files.entries = entries;
      dom.view.replaceChildren(renderFilesPage(path, entries));
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'files') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('files', error, [
        h('a', { class: 'btn', href: '#/files', text: '返回根目录' })
      ]));
      return false;
    }
  }

  async function loadTrashRoute(token) {
    dom.view.replaceChildren(renderTrashSkeleton());
    try {
      const payload = await api.getTrash();
      if (token !== state.routeToken || state.route.name !== 'trash') {
        return false;
      }
      state.trash.entries = payload.entries;
      state.trash.loaded = true;
      dom.view.replaceChildren(renderTrashPage());
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'trash') {
        return false;
      }
      dom.view.replaceChildren(buildRouteErrorPage('trash', error));
      return false;
    }
  }

  async function loadAboutRoute(token) {
    dom.view.replaceChildren(renderAboutPage(state.overview, { loading: true }));
    try {
      const overview = await api.getOverview();
      if (token !== state.routeToken || state.route.name !== 'about') {
        return false;
      }
      state.overview = overview;
      dom.view.replaceChildren(renderAboutPage(overview, { loading: false }));
      return true;
    } catch (error) {
      if (token !== state.routeToken || state.route.name !== 'about') {
        return false;
      }
      dom.view.replaceChildren(renderAboutPage(null, {
        loading: false,
        error
      }));
      return false;
    }
  }

  const router = {
    async show(options) {
      const settings = options || {};
      const token = state.routeToken + 1;
      state.routeToken = token;
      state.route = parseRoute(window.location.hash);
      if (!state.auth.authenticated) {
        await showLoginScreen('');
        return false;
      }
      if (state.route.name === 'login') {
        window.location.hash = '#/libraries';
        return this.show(settings);
      }
      if (state.route.name === 'libraries'
        && (window.location.hash === '#/overview' || window.location.hash === '#/overview/')) {
        window.history.replaceState(null, '', '#/libraries');
      }
      const meta = ROUTE_META[state.route.name] || ROUTE_META.notfound;
      setActiveNav(meta.nav);
      setDocumentTitle(meta.title);
      closeAllModals({ restoreFocus: false });
      if (settings.scroll !== false) {
        window.scrollTo(0, 0);
      }
      dom.view.setAttribute('aria-busy', 'true');
      setRefreshing(true);
      let ok = false;
      try {
        if (state.route.name === 'libraries') {
          ok = await loadLibrariesRoute(token);
        } else if (state.route.name === 'users') {
          ok = await loadUsersRoute(token);
        } else if (state.route.name === 'webdav') {
          ok = await loadWebDAVRoute(token);
        } else if (state.route.name === 's3') {
          ok = await loadS3Route(token);
        } else if (state.route.name === 'saves' || state.route.name === 'trash') {
          if (!resolveLibraryForRoute()) {
            if (token === state.routeToken) {
              dom.view.replaceChildren(renderNotFoundPage());
            }
            ok = true;
          } else if (state.route.name === 'saves') {
            ok = await loadSavesRoute(token);
          } else {
            ok = await loadTrashRoute(token);
          }
        } else if (state.route.name === 'files') {
          ok = await loadFilesRoute(token);
        } else if (state.route.name === 'about') {
          if (state.backend === '') {
            const first = asArray(state.backends)[0];
            state.backend = first && typeof first.id === 'string' ? first.id : '';
          }
          ok = await loadAboutRoute(token);
        } else {
          dom.view.replaceChildren(renderNotFoundPage());
          ok = true;
        }
      } catch (error) {
        if (token === state.routeToken) {
          dom.view.replaceChildren(buildRouteErrorPage(state.route.name, error));
        }
        ok = false;
      } finally {
        if (token === state.routeToken) {
          dom.view.setAttribute('aria-busy', 'false');
          setRefreshing(false);
        }
      }
      if (token !== state.routeToken) {
        return false;
      }
      announce(ok ? `${meta.title}页面已加载` : '页面加载失败');
      if (settings.manual) {
        showToast(ok ? '当前页面已刷新。' : '刷新失败，请查看页面提示。', ok ? 'success' : 'error');
      }
      return ok;
    },

    goFiles(path) {
      const normalized = normalizeCloudPathInput(path || '');
      if (!normalized.ok) {
        showToast(normalized.error, 'error');
        return;
      }
      const hash = filesHash(normalized.path);
      if (window.location.hash === hash) {
        this.show({ scroll: false });
        return;
      }
      window.location.hash = hash;
    }
  };

  /* =========================================================================
   * 事件绑定
   * ========================================================================= */

  function handleSearchInput(target) {
    state.filters.query = target.value;
    updateSavesResults();
  }

  function clearSearch() {
    state.filters.query = '';
    const input = dom.view.querySelector('[data-role="game-search"]');
    if (input) {
      input.value = '';
      input.focus();
    }
    updateSavesResults();
  }

  function clearFilters() {
    state.filters.query = '';
    state.filters.platform = 'all';
    const input = dom.view.querySelector('[data-role="game-search"]');
    if (input) {
      input.value = '';
    }
    updateSavesResults();
    if (input) {
      input.focus();
    }
  }

  async function createUserFromForm(button) {
    const usernameInput = document.getElementById('new-username');
    const displayInput = document.getElementById('new-display-name');
    const passwordInput = document.getElementById('new-password');
    if (!usernameInput || !passwordInput) {
      return;
    }
    const username = usernameInput.value.trim();
    const displayName = displayInput ? displayInput.value.trim() : '';
    const password = passwordInput.value;
    if (username === '' || password.length < 8) {
      showToast('用户名不能为空，密码至少 8 位。', 'error');
      return;
    }
    if (button) {
      button.disabled = true;
    }
    try {
      await api.createUser(username, displayName, password);
      showToast(`用户 ${username} 已创建。`, 'success');
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`创建失败：${describeError(error).message}`, 'error');
      if (button) {
        button.disabled = false;
      }
    }
  }

  async function toggleUser(button) {
    const username = button.getAttribute('data-username') || '';
    const enabled = button.getAttribute('data-enabled') === 'true';
    if (!username) {
      return;
    }
    if (!window.confirm(enabled ? `停用用户 ${username}？其会话会立即失效。` : `启用用户 ${username}？`)) {
      return;
    }
    button.disabled = true;
    try {
      await api.updateUser(username, { enabled: !enabled });
      showToast(enabled ? '用户已停用。' : '用户已启用。', 'success');
      await router.show({ scroll: false });
    } catch (error) {
      showToast(`更新失败：${describeError(error).message}`, 'error');
      button.disabled = false;
    }
  }

  async function resetUserPassword(button) {
    const username = button.getAttribute('data-username') || '';
    if (!username) {
      return;
    }
    const password = window.prompt(`为 ${username} 设置新密码（至少 8 位）`);
    if (password === null) {
      return;
    }
    if (password.length < 8) {
      showToast('密码至少 8 位。', 'error');
      return;
    }
    button.disabled = true;
    try {
      await api.updateUser(username, { password });
      showToast('密码已重置，旧会话已失效。', 'success');
    } catch (error) {
      showToast(`重置失败：${describeError(error).message}`, 'error');
    } finally {
      button.disabled = false;
    }
  }

  function handleViewSubmit(event) {
    if (!(event.target instanceof HTMLFormElement) || event.target.id !== 'login-form') {
      return;
    }
    handleLoginSubmit(event);
  }

  async function handleViewClick(event) {
    const target = event.target;
    if (!(target instanceof Element)) {
      return;
    }
    const filterChip = target.closest('[data-filter-platform]');
    if (filterChip && dom.view.contains(filterChip)) {
      state.filters.platform = filterChip.getAttribute('data-filter-platform') || 'all';
      updateSavesResults();
      return;
    }
    const actionTarget = target.closest('[data-action]');
    if (actionTarget && dom.view.contains(actionTarget)) {
      const action = actionTarget.getAttribute('data-action');
      if (action === 'refresh-libraries') {
        router.show({ scroll: false });
        return;
      }
      if (action === 'sync-library') {
        await openSyncModal(actionTarget);
        return;
      }
      if (action === 'retry-route') {
        router.show({ scroll: false });
        return;
      }
      if (action === 'reload-page') {
        window.location.reload();
        return;
      }
      if (action === 'clear-search') {
        clearSearch();
        return;
      }
      if (action === 'clear-filters') {
        clearFilters();
        return;
      }
      if (action === 'refresh-users') {
        router.show({ scroll: false });
        return;
      }
      if (action === 'refresh-webdav') {
        router.show({ scroll: false });
        return;
      }
      if (action === 'save-webdav') {
        await saveWebDAV(actionTarget);
        return;
      }
      if (action === 'edit-webdav') {
        await editWebDAV(actionTarget);
        return;
      }
      if (action === 'test-webdav') {
        await testWebDAVConnection(actionTarget);
        return;
      }
      if (action === 'cancel-webdav-edit') {
        await cancelWebDAVEdit();
        return;
      }
      if (action === 'delete-webdav') {
        await deleteWebDAV(actionTarget);
        return;
      }
      if (action === 'refresh-s3') {
        router.show({ scroll: false });
        return;
      }
      if (action === 'save-s3') {
        await saveS3(actionTarget);
        return;
      }
      if (action === 'edit-s3') {
        await editS3(actionTarget);
        return;
      }
      if (action === 'test-s3') {
        await testS3Connection(actionTarget);
        return;
      }
      if (action === 'cancel-s3-edit') {
        await cancelS3Edit();
        return;
      }
      if (action === 'delete-s3') {
        await deleteS3(actionTarget);
        return;
      }
      if (action === 'create-user') {
        await createUserFromForm(actionTarget);
        return;
      }
      if (action === 'toggle-user') {
        await toggleUser(actionTarget);
        return;
      }
      if (action === 'reset-user-password') {
        await resetUserPassword(actionTarget);
        return;
      }
      if (action === 'open-detail') {
        const platform = actionTarget.getAttribute('data-platform') || '';
        const sha = actionTarget.getAttribute('data-sha') || '';
        openGameDetail(platform, sha, actionTarget);
        return;
      }
      if (action === 'verify-library') {
        const id = actionTarget.getAttribute('data-id') || '';
        if (!id) {
          return;
        }
        showToast('正在按实际字节校验该存储库…', 'info');
        try {
          const result = await api.verifyLibrary(id);
          if (result.healthy) {
            showToast(`校验通过：${result.active_units} 个活动单元、${result.history_snapshots} 个历史快照。`, 'success');
          } else {
            showToast(`发现 ${result.issue_count} 个完整性问题，请在游戏详情的“历史与恢复”中查看并修复。`, 'error');
          }
        } catch (error) {
          const info = describeError(error);
          showToast(`校验失败：${info.message}`, 'error');
        }
        return;
      }
      if (action === 'import-library') {
        const id = actionTarget.getAttribute('data-id') || '';
        if (!id) {
          return;
        }
        const input = document.createElement('input');
        input.type = 'file';
        input.accept = '.zip,application/zip';
        input.hidden = true;
        input.addEventListener('change', async () => {
          const file = input.files && input.files[0];
          input.remove();
          if (!file) {
            return;
          }
          if (!window.confirm(`将备份归档“${file.name}”导入该存储库？目标库必须为空，导入会校验活动单元并在失败时回滚。`)) {
            return;
          }
          showToast('正在导入并校验备份归档…', 'info');
          try {
            const result = await api.importLibrary(id, file);
            showToast(`导入完成：${result.games} 款游戏、${result.units} 个单元、${result.files} 个文件。`, 'success');
            await router.show({ scroll: false });
          } catch (error) {
            const info = describeError(error);
            showToast(`导入失败：${info.message}`, 'error');
          }
        });
        document.body.appendChild(input);
        input.click();
        return;
      }
      if (action === 'purge-trash') {
        if (backendReadOnly()) {
          showToast('当前存储库为只读模式。', 'info');
          return;
        }
        const name = actionTarget.getAttribute('data-name') || '';
        if (!name) {
          return;
        }
        if (!window.confirm('永久删除这个回收站条目？此操作不可恢复。')) {
          return;
        }
        try {
          await api.purgeTrash(name);
          showToast('回收站条目已永久删除。', 'success');
          await router.show({ scroll: false });
        } catch (error) {
          const info = describeError(error);
          showToast(`清理失败：${info.message}`, 'error');
        }
        return;
      }
      if (action === 'restore-trash') {
        await restoreTrashEntry(actionTarget);
        return;
      }
      if (action === 'open-delete') {
        if (backendReadOnly()) {
          showToast('当前存储库为只读模式。', 'info');
          return;
        }
        const platform = actionTarget.getAttribute('data-platform') || '';
        const sha = actionTarget.getAttribute('data-sha') || '';
        const game = findGameByKey(platform, sha);
        if (!game) {
          showToast('没有找到该游戏，请刷新存档库后重试。', 'error');
          return;
        }
        openDeleteConfirm(game, null, actionTarget);
        return;
      }
      if (action === 'go-parent') {
        if (state.route.name === 'files') {
          router.goFiles(parentCloudPath(state.route.filePath));
        }
        return;
      }
    }
    if (event.defaultPrevented) {
      return;
    }
    const dirRow = target.closest('tr[data-dir-path]');
    if (dirRow && !target.closest('a, button')) {
      router.goFiles(dirRow.getAttribute('data-dir-path') || '');
    }
  }

  function handleViewInput(event) {
    const target = event.target;
    if (target instanceof Element && target.matches('[data-role="game-search"]')) {
      handleSearchInput(target);
    }
  }

  function handleViewKeydown(event) {
    const target = event.target;
    if (!(target instanceof Element)) {
      return;
    }
    if ((event.key === 'Enter' || event.key === ' ') && target.matches('tr[data-dir-path]')) {
      event.preventDefault();
      router.goFiles(target.getAttribute('data-dir-path') || '');
    }
  }

  function findModalAction(target) {
    if (!(target instanceof Element)) {
      return null;
    }
    const actionTarget = target.closest('[data-modal-action]');
    return actionTarget && dom.modalRoot.contains(actionTarget) ? actionTarget : null;
  }

  function handleModalClick(event) {
    const target = event.target;
    if (!(target instanceof Element)) {
      return;
    }
    if (target.classList.contains('modal-backdrop')) {
      if (state.confirm.open && target === state.confirm.overlay) {
        closeConfirm();
      } else if (state.recovery.open && target === state.recovery.overlay) {
        closeRecovery();
      } else if (state.detail.open && target === state.detail.overlay) {
        closeDetail();
      } else if (state.sync.open && target === state.sync.overlay) {
        closeSync();
      }
      return;
    }
    const recoveryTarget = target.closest('[data-recovery-action]');
    if (recoveryTarget && dom.modalRoot.contains(recoveryTarget)) {
      handleRecoveryAction(recoveryTarget);
      return;
    }
    const actionTarget = findModalAction(target);
    if (!actionTarget) {
      return;
    }
    const action = actionTarget.getAttribute('data-modal-action');
    if (action === 'close-detail') {
      closeDetail();
      return;
    }
    if (action === 'close-recovery') {
      closeRecovery();
      return;
    }
    if (action === 'open-recovery') {
      openRecoveryModal(actionTarget);
      return;
    }
    if (action === 'close-confirm') {
      closeConfirm();
      return;
    }
    if (action === 'close-sync') {
      closeSync();
      return;
    }
    if (action === 'retry-sync') {
      loadSyncOptions();
      return;
    }
    if (action === 'sync-start') {
      startSync();
      return;
    }
    if (action === 'sync-select-all') {
      selectAllSync();
      return;
    }
    if (action === 'upload-sav' || action === 'create-sav') {
      handleSavUploadAction();
      return;
    }
    if (action === 'upload-state') {
      handleStateUploadAction(actionTarget);
      return;
    }
    if (action === 'create-state') {
      handleCreateStateAction();
      return;
    }
    if (action === 'ask-delete') {
      if (backendReadOnly()) {
        showToast('当前存储库为只读模式。', 'info');
        return;
      }
      if (state.detail.game) {
        openDeleteConfirm(state.detail.game, null, actionTarget);
      }
      return;
    }
    if (action === 'ask-delete-unit') {
      if (backendReadOnly()) {
        showToast('当前存储库为只读模式。', 'info');
        return;
      }
      const game = state.detail.game;
      const units = gameUnits(game);
      const index = Number(actionTarget.getAttribute('data-unit-index'));
      const unit = Number.isInteger(index) && index >= 0 && index < units.length
        ? units[index]
        : null;
      if (game && unit) {
        openDeleteConfirm(game, unit, actionTarget);
      }
      return;
    }
    if (action === 'copy-sha') {
      const game = state.detail.game;
      copyText(game ? rawSha(game) : state.detail.sha);
      return;
    }
    if (action === 'retry-detail') {
      loadDetailContent({ manual: false });
      return;
    }
    if (action === 'confirm-delete') {
      performDelete();
      return;
    }
    if (action === 'reload-page') {
      window.location.reload();
    }
  }

  function handleModalInput(event) {
    const target = event.target;
    if (target instanceof Element && target.matches('[data-role="delete-input"]')) {
      updateDeleteConfirmState();
    }
  }

  function handleModalChange(event) {
    const target = event.target;
    if (!(target instanceof Element) || !state.sync.open) {
      return;
    }
    if (target.matches('[data-role="sync-target"]')) {
      handleSyncTargetChange(target);
    } else if (target.matches('[data-role="sync-item"]')) {
      handleSyncSelectionChange(target);
    }
  }

  function handleModalKeydown(event) {
    const target = event.target;
    if (!(target instanceof Element)) {
      return;
    }
    if (event.key === 'Enter' && target.matches('[data-role="delete-input"]')) {
      if (state.confirm.refs && !state.confirm.refs.confirmButton.disabled) {
        event.preventDefault();
        performDelete();
      }
    }
  }

  function handleGlobalKeydown(event) {
    if (event.key === 'Escape') {
      if (state.recovery.open) {
        event.preventDefault();
        closeRecovery();
        return;
      }
      if (state.confirm.open) {
        if (!state.confirm.busy) {
          event.preventDefault();
          closeConfirm();
        }
        return;
      }
      if (state.detail.open) {
        event.preventDefault();
        closeDetail();
        return;
      }
      if (state.sync.open) {
        event.preventDefault();
        closeSync();
      }
      return;
    }
    if (event.key === 'Tab') {
      trapFocus(event);
    }
  }

  async function handleRefreshClick() {
    if (state.refreshing) {
      return;
    }
    if (state.confirm.open) {
      showToast('请先完成或取消删除确认。', 'info');
      return;
    }
    if (state.detail.open) {
      await refreshDetail();
      return;
    }
    if (state.sync.open) {
      showToast('请先完成或取消同步。', 'info');
      return;
    }
    await router.show({ manual: true, scroll: false });
  }

  function handleHashChange() {
    router.show({});
  }

  function handleSkipLink(event) {
    event.preventDefault();
    if (dom.main) {
      dom.main.focus({ preventScroll: true });
    }
    window.scrollTo(0, 0);
  }

  function bindEvents() {
    dom.refreshButton.addEventListener('click', handleRefreshClick);
    dom.view.addEventListener('submit', handleViewSubmit);
    if (dom.logoutButton) {
      dom.logoutButton.addEventListener('click', handleLogout);
    }
    dom.view.addEventListener('click', handleViewClick);
    dom.view.addEventListener('input', handleViewInput);
    dom.view.addEventListener('keydown', handleViewKeydown);
    dom.modalRoot.addEventListener('click', handleModalClick);
    dom.modalRoot.addEventListener('input', handleModalInput);
    dom.modalRoot.addEventListener('change', handleModalChange);
    dom.modalRoot.addEventListener('keydown', handleModalKeydown);
    document.addEventListener('keydown', handleGlobalKeydown);
    window.addEventListener('hashchange', handleHashChange);
    window.addEventListener('offline', () => setConnection('offline'));
    const skipLink = document.querySelector('.skip-link');
    if (skipLink) {
      skipLink.addEventListener('click', handleSkipLink);
    }
  }

  /* =========================================================================
   * 渲染器导出与初始化
   * ========================================================================= */

  const render = Object.freeze({
    overview: renderOverviewPage,
    saves: renderSavesPage,
    files: renderFilesPage,
    trash: renderTrashPage,
    about: renderAboutPage,
    overviewSkeleton: buildOverviewSkeleton,
    savesSkeleton: renderSavesSkeleton,
    filesSkeleton: renderFilesSkeleton,
    trashSkeleton: renderTrashSkeleton,
    notFound: renderNotFoundPage,
    routeError: buildRouteErrorPage,
    detailLoading: renderDetailLoadingBody,
    detailGame: renderDetailGame,
    detailError: renderDetailErrorBody
  });

  function cacheDom() {
    dom = {
      view: document.getElementById('view'),
      connectionStatus: document.getElementById('connection-status'),
      connectionLabel: document.getElementById('connection-label'),
      refreshButton: document.getElementById('refresh-button'),
      refreshGlyph: document.querySelector('.refresh-glyph'),
      navLinks: Array.from(document.querySelectorAll('.nav-tab')),
      userMenu: document.getElementById('user-menu'),
      userLabel: document.getElementById('user-label'),
      logoutButton: document.getElementById('logout-button'),
      modalRoot: document.getElementById('modal-root'),
      toastRegion: document.getElementById('toast-region'),
      routeAnnouncer: document.getElementById('route-announcer'),
      main: document.getElementById('main-content')
    };
  }

  async function init() {
    if (state.booted) {
      return;
    }
    state.booted = true;
    cacheDom();
    if (!dom.view || !dom.refreshButton || !dom.modalRoot) {
      return;
    }
    bindEvents();
    const currentHash = window.location.hash;
    if (currentHash === '' || currentHash === '#/' || currentHash === '#') {
      window.history.replaceState(null, '', '#/libraries');
    }
    setConnection(state.connection);
    try {
      const session = await loadSession();
      applyAuthChrome();
      if (!session.authenticated) {
        await showLoginScreen('');
        return;
      }
      await loadLibraries();
    } catch (error) {
      state.backends = [];
      state.backend = '';
      await showLoginScreen('无法读取登录状态，请检查服务端连接。');
      return;
    }
    applyAuthChrome();
    router.show({});
  }

  window.LinkSaveWeb = Object.freeze({
    version: '1.0.0',
    state,
    api,
    router,
    render,
    format: Object.freeze({
      number: formatNumber,
      bytes: formatBytes,
      dateTime: formatDateTime,
      version: formatVersion
    }),
    toast: showToast,
    init
  });

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  } else {
    init();
  }
})();
