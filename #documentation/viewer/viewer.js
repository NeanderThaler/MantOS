'use strict';

const $ = selector => document.querySelector(selector);
const bundled = document.documentElement.hasAttribute('data-bundled');
const website = location.pathname === '/docs/';
if (website) {
  const home = document.createElement('a');
  home.href = '/';
  home.textContent = '← Website';
  home.className = 'website';
  $('.brand').after(home);
}
const content = $('#content');
const nav = $('#docs-nav');
const toc = $('#toc');
const jump = $('#jump');
const searchDialog = $('#search-dialog');
const search = $('#search');
const results = $('#search-results');
const diagramModal = $('#diagram-modal');
const modalCanvas = diagramModal.querySelector('.diagram-canvas');
let pages = [];
let current;
let version;
let loading = 0;
let checking = false;
let sections = [];

function element(tag, text) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
}

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const use = document.createElementNS(svg.namespaceURI, 'use');
  use.setAttribute('href', '#' + name);
  svg.setAttribute('aria-hidden', 'true');
  svg.append(use);
  return svg;
}

function link(label, id, anchor = '') {
  const a = element('a', label);
  a.href = '#' + id + (anchor ? '#' + anchor : '');
  return a;
}

async function request(path) {
  const response = await fetch(path, {cache: 'no-store'});
  if (!response.ok) throw new Error(`HTTP ${response.status} ${response.statusText}`);
  return response.json();
}

function preference(key, value) {
  try {
    if (value === undefined) return localStorage.getItem(key);
    localStorage.setItem(key, value);
  } catch (error) {
    console.warn('Viewer preferences unavailable:', error);
  }
}

function theme(value) {
  document.documentElement.dataset.theme = value;
  const label = value === 'dark' ? 'Light theme' : 'Dark theme';
  $('#theme').title = label;
  $('#theme').setAttribute('aria-label', label);
}
theme(preference('mantos-docs-theme') === 'light' ? 'light' : 'dark');
$('#theme').onclick = () => {
  const value = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
  theme(value);
  preference('mantos-docs-theme', value);
  renderDiagrams();
};
$('#print').onclick = () => window.print();

const art = $('.mantis pre');
art.innerHTML = art.textContent.replace(/@+/g, '<b>$&</b>').replace(/[=+*#]+/g, '<i>$&</i>');

function menu(open) {
  document.body.classList.toggle('open', open);
  $('#menu').setAttribute('aria-expanded', String(open));
}
$('#menu').onclick = () => menu(!document.body.classList.contains('open'));
$('#shade').onclick = () => menu(false);

function buildTree() {
  nav.replaceChildren();
  const folders = new Map();
  for (const page of pages) {
    let parent = nav;
    let path = '';
    for (const name of page.folders) {
      path += '/' + name;
      if (!folders.has(path)) {
        const folder = element('details');
        const summary = element('summary');
        const children = element('div');
        const count = element('small', 0);
        summary.append(icon('folder'), name, count, icon('chevron'));
        folder.append(summary, children);
        parent.append(folder);
        const key = 'mantos-folder:' + path;
        const saved = preference(key);
        folder.open = saved === 'open' || (!saved && path === '/System');
        folder.ontoggle = () => preference(key, folder.open ? 'open' : 'closed');
        folders.set(path, {children, count});
      }
      const folder = folders.get(path);
      folder.count.textContent = Number(folder.count.textContent) + 1;
      parent = folder.children;
    }
    const a = link(page.title, page.id);
    a.title = page.file;
    if (page.id === 'index') a.prepend(icon('home'));
    parent.append(a);
  }
}

$('#fold').onclick = () => {
  for (const folder of nav.querySelectorAll('details')) folder.open = false;
};

function selectPage(page) {
  nav.querySelector('[aria-current]')?.removeAttribute('aria-current');
  const active = nav.querySelector(`[href="#${page.id}"]`);
  active.setAttribute('aria-current', 'page');
  for (let folder = active.closest('details'); folder; folder = folder.parentElement.closest('details')) {
    folder.open = true;
  }
  const sidebar = $('#sidebar');
  const rect = active.getBoundingClientRect();
  if (rect.bottom > innerHeight || rect.top < sidebar.getBoundingClientRect().top) {
    sidebar.scrollTop += rect.top - innerHeight / 2;
  }
  document.title = `${page.title} · MantOS documentation`;
  $('#source-link').href = '/docs/' + page.file.split('/').map(encodeURIComponent).join('/');
  $('#crumbs').replaceChildren(link('Docs', 'index'));
  for (const part of [...page.folders, page.title]) {
    $('#crumbs').append(icon('chevron'), element('span', part));
  }
  const index = pages.indexOf(page);
  $('#pager').replaceChildren();
  for (const [rel, label, target] of [['prev', '← Previous', pages[index - 1]], ['next', 'Next →', pages[index + 1]]]) {
    if (!target) continue;
    const a = link(target.title, target.id);
    a.rel = rel;
    a.prepend(element('small', label));
    $('#pager').append(a);
  }
}

function buildOutline(page) {
  sections = [...content.querySelectorAll('h2, h3')];
  $('#outline').hidden = jump.hidden = !sections.length;
  $('#top').href = '#' + page.id;
  toc.replaceChildren();
  jump.replaceChildren(new Option('On this page', ''));
  for (const heading of sections) {
    const anchor = heading.id.slice(page.id.length + 1);
    const a = link(heading.textContent, page.id, anchor);
    const sub = heading.tagName === 'H3';
    if (sub) a.className = 'sub';
    toc.append(a);
    jump.add(new Option((sub ? '   — ' : '') + a.textContent, a.hash));
  }
}

function highlightSection() {
  $('#location').classList.toggle('pinned', window.scrollY > 18);
  if (!sections.length || $('#outline').offsetWidth === 0) return;
  const atEnd = window.scrollY > 0 && window.scrollY + innerHeight >= document.documentElement.scrollHeight - 1;
  const index = atEnd ? sections.length - 1 :
    sections.findLastIndex(heading => heading.getBoundingClientRect().top <= 100);
  const active = toc.children[index];
  const old = toc.querySelector('[aria-current]');
  if (active === old) return;
  old?.removeAttribute('aria-current');
  if (active) {
    active.setAttribute('aria-current', 'location');
    const rect = active.getBoundingClientRect();
    if (rect.top < 70 || rect.bottom > innerHeight) $('#outline').scrollTop += rect.top - innerHeight / 2;
  }
}
window.addEventListener('scroll', highlightSection, {passive: true});
window.addEventListener('resize', highlightSection);
jump.onchange = () => {
  if (jump.value) location.hash = jump.value;
  jump.selectedIndex = 0;
};

function scrollToRoute() {
  const anchor = location.hash.split('#')[2];
  const target = anchor && document.getElementById(current.id + '-' + anchor);
  if (target) target.scrollIntoView();
  else window.scrollTo(0, 0);
  highlightSection();
}

async function navigate(refresh = false) {
  const id = location.hash.split('#')[1] || 'index';
  const page = pages.find(item => item.id === id);
  const sequence = ++loading;
  if (!refresh) menu(false);
  if (!refresh && current && current.id === id) {
    scrollToRoute();
    return;
  }
  const preserve = refresh && current?.id === id;
  try {
    if (!page) throw new Error(`No page named "${id}".`);
    const data = bundled ? page : await request('/api/documents/' + id);
    if (sequence !== loading) return;
    const y = window.scrollY;
    current = page;
    selectPage(page);
    content.innerHTML = data.html;
    if (website) {
      for (const a of content.querySelectorAll('a[href^="/"]')) {
        const href = a.getAttribute('href');
        if (href === '/' || href.startsWith('/#')) a.href = '/docs/' + href.slice(1);
        if (href.startsWith('/files/')) {
          a.href = 'https://github.com/NeanderThaler/MantOS/blob/master/' + href.slice(7);
        }
      }
    }
    $('#welcome').hidden = id !== 'index';
    if (id === 'index') content.querySelector('h1')?.remove();
    for (const table of content.querySelectorAll('table')) {
      const wrap = element('div');
      wrap.className = 'table-wrap';
      table.replaceWith(wrap);
      wrap.append(table);
    }
    buildOutline(page);
    await renderDiagrams();
    if (sequence !== loading) return;
    if (preserve) window.scrollTo(0, y);
    else scrollToRoute();
    highlightSection();
  } catch (error) {
    if (sequence !== loading) return;
    current = null;
    $('#welcome').hidden = $('#outline').hidden = jump.hidden = true;
    $('#pager').replaceChildren();
    $('#crumbs').replaceChildren();
    $('#source-link').removeAttribute('href');
    nav.querySelector('[aria-current]')?.removeAttribute('aria-current');
    content.replaceChildren(element('p', `Could not open this document. ${error.message}`), link('Go to overview', 'index'));
    window.scrollTo(0, 0);
  }
}

async function checkForChanges(force = false) {
  if (checking || (document.hidden && !force)) return;
  checking = true;
  const live = $('#live');
  try {
    const data = await request('/api/documents');
    live.textContent = bundled ? 'Bundled' : 'Live';
    live.className = 'online';
    if (!force && version === data.version) return;
    pages = data.documents;
    version = data.version;
    buildTree();
    const page = pages.find(item => item.id === current?.id);
    if (force || !page || page.version !== current.version) await navigate(true);
    else selectPage(page);
  } catch (error) {
    live.textContent = 'Offline';
    live.className = 'offline';
    if (!current) content.textContent = `Could not load documentation. ${error.message}`;
    console.error('Documentation refresh failed', error);
  } finally {
    checking = false;
  }
}
$('#refresh').onclick = () => checkForChanges(true);
window.addEventListener('hashchange', () => navigate());
if (!bundled) document.addEventListener('visibilitychange', () => checkForChanges());
document.addEventListener('click', event => {
  const a = event.target.closest('a');
  if (!a || event.ctrlKey || event.metaKey || event.shiftKey) return;
  if (a.classList.contains('skip')) {
    event.preventDefault();
    content.focus();
    return;
  }
  if (a.closest('dialog')) searchDialog.close();
  if (a.hash && a.href === location.href) {
    event.preventDefault();
    menu(false);
    scrollToRoute();
  }
});

function searchBundle(query) {
  const needle = query.toLowerCase();
  const results = [];
  for (const page of pages) {
    if (!page.searchText) {
      const template = document.createElement('template');
      template.innerHTML = page.html;
      page.searchText = template.content.textContent.replace(/\s+/g, ' ');
    }
    const titleMatch = `${page.title} ${page.file}`.toLowerCase().includes(needle);
    const index = titleMatch ? 0 : page.searchText.toLowerCase().indexOf(needle);
    if (index < 0) continue;
    const snippet = page.searchText.slice(Math.max(0, index - 70), index + needle.length + 150);
    results.push({id: page.id, title: page.title, snippet, titleMatch});
  }
  return {results: results.sort((a, b) => b.titleMatch - a.titleMatch)};
}

function showSearch() {
  searchDialog.showModal();
  search.select();
  search.oninput();
}
$('#find').onclick = showSearch;
let searchTimer;
search.oninput = () => {
  clearTimeout(searchTimer);
  const query = search.value.trim();
  results.textContent = query ? 'Searching…' : 'Search by page name, file path or text.';
  if (!query) return;
  searchTimer = setTimeout(async () => {
    try {
      const data = bundled ? searchBundle(query) : await request('/api/search?q=' + encodeURIComponent(query));
      if (query !== search.value.trim()) return;
      results.textContent = data.results.length ? '' : 'No matching documents.';
      for (const result of data.results) {
        const a = link('', result.id, result.anchor);
        const page = pages.find(item => item.id === result.id);
        a.append(element('strong', [...(page?.folders || []), result.title].join(' / ')),
                 element('small', result.snippet));
        results.append(a);
      }
    } catch (error) {
      if (query === search.value.trim()) results.textContent = `Search failed. ${error.message}`;
    }
  }, 160);
};
document.addEventListener('keydown', event => {
  if (searchDialog.open) {
    if (event.key === 'Escape') {
      event.preventDefault();
      searchDialog.close();
    }
    if (event.key === 'Enter' && event.target === search) results.firstElementChild?.click();
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const down = event.key === 'ArrowDown';
      const next = event.target === search ? results.firstElementChild :
        (down ? event.target.nextElementSibling : event.target.previousElementSibling);
      (next || search).focus();
    }
    return;
  }
  if (diagramModal.open) return;
  if (event.key === 'Escape') menu(false);
  if (event.key === '/' || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k')) {
    event.preventDefault();
    showSearch();
  }
});

async function renderDiagrams() {
  const blocks = content.querySelectorAll('.mermaid');
  if (!blocks.length) return;
  if (!window.mermaid) {
    for (const block of blocks) block.closest('figure').querySelector('figcaption').textContent = 'Mermaid unavailable. Showing source.';
    return;
  }
  mermaid.initialize({startOnLoad: false, securityLevel: 'strict',
    theme: document.documentElement.dataset.theme === 'dark' ? 'dark' : 'default'});
  for (const block of blocks) {
    if (!block.isConnected) return;
    block.dataset.source ??= block.textContent;
    block.textContent = block.dataset.source;
    block.removeAttribute('data-processed');
    try {
      await mermaid.run({nodes: [block]});
    } catch (error) {
      block.textContent = block.dataset.source;
      block.closest('figure').querySelector('figcaption').textContent = 'Diagram could not render. Showing source.';
      console.error(error);
    }
  }
}

function scaleCanvas(canvas, scale) {
  scale = Math.max(.5, Math.min(6, scale));
  canvas.dataset.scale = scale;
  canvas.style.width = `${scale * 100}%`;
  canvas.closest('figure, dialog').querySelector('.zoom-label').textContent = `${scale * 100}%`;
}
document.addEventListener('click', event => {
  const button = event.target.closest('button');
  if (!button) return;
  if (button.hasAttribute('data-close')) button.closest('dialog').close();
  if (!button.closest('.diagram-toolbar')) return;
  const canvas = button.closest('figure, dialog').querySelector('.diagram-canvas');
  const scale = Number(canvas.dataset.scale || 1);
  if (button.hasAttribute('data-enlarge')) {
    modalCanvas.innerHTML = canvas.innerHTML;
    scaleCanvas(modalCanvas, scale);
    diagramModal.showModal();
  } else if (button.dataset.zoom) {
    const action = button.dataset.zoom;
    scaleCanvas(canvas, action === 'reset' ? 1 : scale + (action === 'in' ? .25 : -.25));
  }
});
diagramModal.onclose = () => modalCanvas.replaceChildren();
for (const dialog of document.querySelectorAll('dialog')) {
  dialog.onclick = event => { if (event.target === dialog) dialog.close(); };
}

checkForChanges(true);
if (!bundled) setInterval(checkForChanges, 2000);
