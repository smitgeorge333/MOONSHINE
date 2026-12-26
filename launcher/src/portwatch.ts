import { invoke } from '@tauri-apps/api/core'
import { esc } from './ui'

export interface PortWatchWork {
  build?: string
  name?: string
  yes?: number
  n?: number
  dev?: boolean
}

export interface PortWatchMod {
  id: string
  name: string
  repo: string
  repoUrl?: string
  category?: string
  also?: string[]
  summary?: string | null
  body?: string | null
  likes?: number
  trending?: number
  endorsePoints?: number
  works?: PortWatchWork[]
  listedAt?: string | null
  createdAt?: string | null
  gh?: {
    fullName?: string
    description?: string | null
    lead?: string | null
    image?: string | null
    avatar?: string | null
    stars?: number
    forks?: number
    pushedAt?: string | null
    createdAt?: string | null
    licence?: string | null
    language?: string | null
    topics?: string[]
    homepage?: string | null
    archived?: boolean
    release?: { tag?: string; at?: string } | null
  }
}

type SubTab = 'installed' | 'catalog'
type SortKey = 'trending' | 'stars' | 'likes' | 'updated' | 'new'

const PREF_KEY = 'moonshine.openGitHubInLauncher'
const PAGE_STEP = 24

function readInLauncherPref(): boolean {
  try {
    const raw = localStorage.getItem(PREF_KEY)
    return raw === null ? true : raw === '1'
  } catch {
    return true
  }
}

function saveInLauncherPref(on: boolean): void {
  try {
    localStorage.setItem(PREF_KEY, on ? '1' : '0')
  } catch {
    // ignore storage quota errors
  }
}

export const catalogState = {
  subtab: 'installed' as SubTab,
  openInLauncher: readInLauncherPref(),
  mods: [] as PortWatchMod[],
  loaded: false,
  loading: false,
  error: '',
  query: '',
  category: 'all',
  sort: 'trending' as SortKey,
  limit: PAGE_STEP,
  selectedId: null as string | null,
}

function isRu(): boolean {
  const lang = document.documentElement.lang?.toLowerCase() ?? ''
  return lang.startsWith('ru')
}

function label(en: string, ru: string): string {
  return isRu() ? ru : en
}

export async function loadPortWatchCatalog(force = false, onUpdate?: () => void): Promise<void> {
  if (catalogState.loading) return
  if (catalogState.loaded && !force) return
  catalogState.loading = true
  catalogState.error = ''
  onUpdate?.()
  try {
    const raw = await invoke<string>('fetch_portwatch_mods', { force })
    const parsed = JSON.parse(raw) as { mods?: PortWatchMod[] }
    catalogState.mods = Array.isArray(parsed.mods) ? parsed.mods : []
    catalogState.loaded = true
  } catch (err) {
    catalogState.error = String(err)
  } finally {
    catalogState.loading = false
    onUpdate?.()
  }
}

export async function openCatalogLink(url: string, title?: string, forceBrowser = false): Promise<void> {
  await invoke('open_mod_link', {
    url,
    inLauncher: forceBrowser ? false : catalogState.openInLauncher,
    title: title ?? null,
  })
}

export function setOpenInLauncher(on: boolean): void {
  catalogState.openInLauncher = on
  saveInLauncherPref(on)
}

function repoUrlOf(m: PortWatchMod): string {
  if (m.repoUrl && m.repoUrl.startsWith('https://')) return m.repoUrl
  return `https://github.com/${m.repo}`
}

function releasesUrlOf(m: PortWatchMod): string {
  const base = repoUrlOf(m).replace(/\/+$/, '')
  return `${base}/releases`
}

function formatDate(iso?: string | null): string {
  if (!iso) return '—'
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return '—'
  return d.toLocaleDateString(isRu() ? 'ru-RU' : 'en-US', { day: '2-digit', month: 'short', year: 'numeric' })
}

function filteredMods(): PortWatchMod[] {
  const q = catalogState.query.trim().toLowerCase()
  const cat = catalogState.category
  const list = catalogState.mods.filter(m => {
    if (cat !== 'all' && (m.category || 'other').toLowerCase() !== cat) return false
    if (!q) return true
    const hay = [
      m.name,
      m.repo,
      m.category ?? '',
      m.summary ?? '',
      m.gh?.description ?? '',
      m.gh?.lead ?? '',
      m.gh?.language ?? '',
      ...(m.gh?.topics ?? []),
    ].join(' ').toLowerCase()
    return hay.includes(q)
  })
  const ts = (s?: string | null) => (s ? Date.parse(s) || 0 : 0)
  return list.sort((a, b) => {
    switch (catalogState.sort) {
      case 'stars':
        return (b.gh?.stars ?? 0) - (a.gh?.stars ?? 0) || (b.likes ?? 0) - (a.likes ?? 0)
      case 'likes':
        return (b.likes ?? 0) - (a.likes ?? 0) || (b.gh?.stars ?? 0) - (a.gh?.stars ?? 0)
      case 'updated':
        return ts(b.gh?.pushedAt) - ts(a.gh?.pushedAt)
      case 'new':
        return ts(b.listedAt ?? b.createdAt) - ts(a.listedAt ?? a.createdAt)
      case 'trending':
      default:
        return (b.trending ?? 0) - (a.trending ?? 0) || (b.likes ?? 0) - (a.likes ?? 0) || (b.gh?.stars ?? 0) - (a.gh?.stars ?? 0)
    }
  })
}

export function renderModsSubtabs(installedCount: number): string {
  const catalogCount = catalogState.loaded ? String(catalogState.mods.length) : 'Online'
  return `<div class="pw-subtabs-row">
    <div class="pw-subtabs" role="tablist" aria-label="${esc(label('Mods sections', 'Разделы модов'))}">
      <button type="button" role="tab" class="pw-subtab${catalogState.subtab === 'installed' ? ' is-active' : ''}"
        aria-selected="${catalogState.subtab === 'installed'}" data-action="pw-subtab" data-subtab="installed">
        ${esc(label('Installed', 'Установленные'))}<span class="pw-count">${installedCount}</span>
      </button>
      <button type="button" role="tab" class="pw-subtab${catalogState.subtab === 'catalog' ? ' is-active' : ''}"
        aria-selected="${catalogState.subtab === 'catalog'}" data-action="pw-subtab" data-subtab="catalog">
        <svg class="pw-ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
        ${esc(label('PortWatch Catalog', 'Каталог PortWatch'))}<span class="pw-count">${esc(catalogCount)}</span>
      </button>
    </div>
    <div class="pw-mode-switch" role="group" aria-label="${esc(label('Open links mode', 'Где открывать ссылки'))}">
      <span class="pw-mode-caption">${esc(label('Open links:', 'Ссылки:'))}</span>
      <button type="button" class="pw-mode-btn${catalogState.openInLauncher ? ' is-active' : ''}" data-action="pw-mode" data-mode="launcher" aria-pressed="${catalogState.openInLauncher}">
        ${esc(label('In launcher', 'В лаунчере'))}
      </button>
      <button type="button" class="pw-mode-btn${!catalogState.openInLauncher ? ' is-active' : ''}" data-action="pw-mode" data-mode="browser" aria-pressed="${!catalogState.openInLauncher}">
        ${esc(label('In browser', 'В браузере'))}
      </button>
    </div>
  </div>`
}

function renderCard(m: PortWatchMod): string {
  const desc = m.summary || m.gh?.lead || m.gh?.description || label('Click card for full details and download links.', 'Нажми на карточку для подробностей и скачивания.')
  const cat = (m.category || 'other').toLowerCase()
  const stars = m.gh?.stars ?? 0
  const likes = m.likes ?? 0
  const tag = m.gh?.release?.tag
  const relUrl = releasesUrlOf(m)
  const preview = m.gh?.image
    ? `<div class="pw-thumb"><img src="${esc(m.gh.image)}" alt="" loading="lazy" referrerpolicy="no-referrer"></div>`
    : `<div class="pw-thumb pw-thumb-fallback">${
      m.gh?.avatar
        ? `<img class="pw-avatar" src="${esc(m.gh.avatar)}" alt="" loading="lazy" referrerpolicy="no-referrer">`
        : `<span class="pw-monogram">${esc((m.name || 'M').slice(0, 2).toUpperCase())}</span>`
    }</div>`

  return `<article class="pw-card" data-action="pw-detail" data-id="${esc(m.id)}" tabindex="0" role="button" aria-label="${esc(m.name)}">
    ${preview}
    <div class="pw-card-body">
      <div class="pw-card-top">
        <span class="pw-cat">${esc(cat)}</span>
        ${tag ? `<span class="pw-tag">${esc(tag)}</span>` : ''}
      </div>
      <h3 class="pw-title" title="${esc(m.name)}">${esc(m.name)}</h3>
      <div class="pw-repo" dir="ltr">${esc(m.repo)}</div>
      <p class="pw-desc">${esc(desc)}</p>
      <div class="pw-meta">
        <span title="GitHub Stars">★ ${stars}</span>
        <span title="PortWatch Likes">♥ ${likes}</span>
        ${m.gh?.language ? `<span class="pw-lang">${esc(m.gh.language)}</span>` : ''}
      </div>
      <div class="pw-actions">
        <button type="button" class="btn sm primary" data-action="pw-detail" data-id="${esc(m.id)}">
          ${esc(label('Details', 'Подробнее'))}
        </button>
        <button type="button" class="btn sm" data-action="pw-open" data-url="${esc(relUrl)}" data-title="${esc(m.name + ' · Releases')}">
          ${esc(label('Releases', 'Релизы'))}
        </button>
      </div>
    </div>
  </article>`
}

function renderDetailModal(): string {
  if (!catalogState.selectedId) return ''
  const m = catalogState.mods.find(x => x.id === catalogState.selectedId)
  if (!m) return ''

  const g = m.gh ?? {}
  const repoUrl = repoUrlOf(m)
  const relUrl = releasesUrlOf(m)
  const pwUrl = `https://portwatch-vi.xyz/mods/#mod/${encodeURIComponent(m.id)}`
  const fullDesc = [m.summary, g.lead, g.description, m.body]
    .filter((s, i, arr): s is string => Boolean(s && s.trim()) && arr.indexOf(s) === i)
  const works = Array.isArray(m.works) ? m.works : []
  const topics = Array.isArray(g.topics) ? g.topics : []

  const hero = g.image
    ? `<div class="pw-modal-hero"><img src="${esc(g.image)}" alt="" referrerpolicy="no-referrer"></div>`
    : ''

  const worksHtml = works.length
    ? `<div class="pw-modal-section">
        <h4>${esc(label('Port compatibility', 'Совместимость с портами'))}</h4>
        <div class="pw-works">
          ${works.map(w => `<span class="pw-work-pill${(w.yes ?? 0) > 0 ? ' is-ok' : ''}">
            <b>${esc(w.name || w.build || 'port')}</b> · ${w.yes ?? 0}/${w.n ?? 0}
          </span>`).join('')}
        </div>
      </div>`
    : ''

  const topicsHtml = topics.length
    ? `<div class="pw-topics">${topics.map(tp => `<span>#${esc(tp)}</span>`).join('')}</div>`
    : ''

  return `<div class="pw-modal-backdrop" data-action="pw-close">
    <div class="pw-modal" role="dialog" aria-modal="true" aria-labelledby="pw-modal-title">
      <button type="button" class="pw-modal-close" data-action="pw-close" aria-label="${esc(label('Close', 'Закрыть'))}">✕</button>
      ${hero}
      <div class="pw-modal-body">
        <div class="pw-modal-head">
          ${g.avatar ? `<img class="pw-modal-avatar" src="${esc(g.avatar)}" alt="" referrerpolicy="no-referrer">` : ''}
          <div class="pw-modal-heading">
            <div class="pw-card-top">
              <span class="pw-cat">${esc((m.category || 'other').toLowerCase())}</span>
              ${g.release?.tag ? `<span class="pw-tag">${esc(g.release.tag)}</span>` : ''}
              ${g.archived ? `<span class="pw-tag pw-archived">${esc(label('Archived', 'Архив'))}</span>` : ''}
            </div>
            <h2 id="pw-modal-title">${esc(m.name)}</h2>
            <div class="pw-repo" dir="ltr">${esc(m.repo)}</div>
          </div>
        </div>

        <div class="pw-stats-row">
          <div><strong>★ ${g.stars ?? 0}</strong><span>${esc(label('Stars', 'Звёзды'))}</span></div>
          <div><strong>♥ ${m.likes ?? 0}</strong><span>${esc(label('Likes', 'Лайки'))}</span></div>
          <div><strong>⑂ ${g.forks ?? 0}</strong><span>${esc(label('Forks', 'Форки'))}</span></div>
          <div><strong>${esc(g.licence || '—')}</strong><span>${esc(label('License', 'Лицензия'))}</span></div>
          <div><strong>${esc(g.language || '—')}</strong><span>${esc(label('Language', 'Язык'))}</span></div>
          <div><strong>${esc(formatDate(g.pushedAt))}</strong><span>${esc(label('Updated', 'Обновлён'))}</span></div>
        </div>

        <div class="pw-modal-section">
          <h4>${esc(label('About this mod', 'Описание мода'))}</h4>
          ${fullDesc.length
            ? fullDesc.map(p => `<p class="pw-modal-desc">${esc(p)}</p>`).join('')
            : `<p class="pw-modal-desc">${esc(label('No description provided on PortWatch.', 'Описание на PortWatch отсутствует.'))}</p>`}
          ${topicsHtml}
        </div>

        ${worksHtml}

        <div class="pw-modal-actions">
          <button type="button" class="btn primary" data-action="pw-open-browser" data-url="${esc(relUrl)}" data-title="${esc(m.name + ' · Releases')}">
            ${esc(label('Download in browser', 'Скачать в браузере'))}
          </button>
          <button type="button" class="btn" data-action="pw-open" data-url="${esc(relUrl)}" data-title="${esc(m.name + ' · Releases')}">
            ${esc(catalogState.openInLauncher ? label('Releases (in launcher)', 'Релизы (в лаунчере)') : label('Releases (browser)', 'Релизы (в браузере)'))}
          </button>
          <button type="button" class="btn" data-action="pw-open" data-url="${esc(repoUrl)}" data-title="${esc(m.name + ' · GitHub')}">
            GitHub
          </button>
          <button type="button" class="btn ghost" data-action="pw-open" data-url="${esc(pwUrl)}" data-title="${esc(m.name + ' · PortWatch')}">
            PortWatch
          </button>
        </div>
      </div>
    </div>
  </div>`
}

export function renderPortWatchCatalog(): string {
  const counts = new Map<string, number>()
  for (const m of catalogState.mods) {
    const c = (m.category || 'other').toLowerCase()
    counts.set(c, (counts.get(c) ?? 0) + 1)
  }
  const categories = ['all', ...[...counts.entries()].sort((a, b) => b[1] - a[1]).map(([k]) => k)]
  const filtered = filteredMods()
  const shown = filtered.slice(0, catalogState.limit)
  const remaining = filtered.length - shown.length

  const pills = categories.map(c => {
    const n = c === 'all' ? catalogState.mods.length : (counts.get(c) ?? 0)
    const active = catalogState.category === c
    return `<button type="button" class="pw-pill${active ? ' is-active' : ''}" data-action="pw-cat" data-cat="${esc(c)}" aria-pressed="${active}">
      ${esc(c === 'all' ? label('All', 'Все') : c)} <span>${n}</span>
    </button>`
  }).join('')

  const body = catalogState.loading && !catalogState.loaded
    ? `<div class="pw-state"><div class="pw-spinner" aria-hidden="true"></div><p>${esc(label('Loading PortWatch mod catalog…', 'Загружаем каталог модов PortWatch…'))}</p></div>`
    : catalogState.error && !catalogState.loaded
      ? `<div class="pw-state pw-error"><p>${esc(label('Could not load PortWatch catalog:', 'Не удалось загрузить каталог PortWatch:'))} ${esc(catalogState.error)}</p>
          <button type="button" class="btn primary" data-action="pw-refresh">${esc(label('Retry', 'Повторить'))}</button></div>`
      : shown.length === 0
        ? `<div class="pw-state"><p>${esc(label('No mods match your search.', 'По вашему запросу моды не найдены.'))}</p></div>`
        : `<div class="pw-grid">${shown.map(renderCard).join('')}</div>
           ${remaining > 0 ? `<div class="pw-more"><button type="button" class="btn" data-action="pw-more">${esc(label(`Show more (${remaining} left)`, `Показать ещё (осталось ${remaining})`))}</button></div>` : ''}`

  return `<section class="pw-catalog">
    <div class="pw-toolbar">
      <label class="pw-search">
        <svg class="pw-ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
        <input id="pw-search-input" type="search" autocomplete="off" spellcheck="false"
          placeholder="${esc(label('Search PortWatch mods, authors, topics…', 'Поиск модов PortWatch, авторов, описаний…'))}"
          value="${esc(catalogState.query)}">
      </label>
      <div class="pw-toolbar-right">
        <select id="pw-sort-select" class="pw-select" aria-label="${esc(label('Sort mods', 'Сортировка модов'))}">
          <option value="trending"${catalogState.sort === 'trending' ? ' selected' : ''}>${esc(label('Trending', 'Популярные'))}</option>
          <option value="stars"${catalogState.sort === 'stars' ? ' selected' : ''}>${esc(label('Most stars', 'По звёздам ★'))}</option>
          <option value="likes"${catalogState.sort === 'likes' ? ' selected' : ''}>${esc(label('Most likes', 'По лайкам ♥'))}</option>
          <option value="updated"${catalogState.sort === 'updated' ? ' selected' : ''}>${esc(label('Recently updated', 'Недавно обновлённые'))}</option>
          <option value="new"${catalogState.sort === 'new' ? ' selected' : ''}>${esc(label('Newest', 'Новые'))}</option>
        </select>
        <button type="button" class="btn ghost" data-action="pw-refresh" ${catalogState.loading ? 'disabled' : ''}>
          ${esc(catalogState.loading ? label('Updating…', 'Обновление…') : label('Refresh', 'Обновить'))}
        </button>
      </div>
    </div>
    <div class="pw-pills" role="group" aria-label="${esc(label('Categories', 'Категории'))}">${pills}</div>
    ${body}
    <footer class="pw-foot">
      <span>${esc(label('Catalog powered by', 'Каталог загружается с'))} <button type="button" class="pw-inline-link" data-action="pw-open" data-url="https://portwatch-vi.xyz/mods/" data-title="PortWatch Mods">portwatch-vi.xyz/mods</button></span>
      <span>${esc(catalogState.openInLauncher ? label('Downloads save to Downloads folder', 'Скачивания сохраняются в «Загрузки»') : label('Links open in default browser', 'Ссылки открываются в браузере'))}</span>
    </footer>
    ${renderDetailModal()}
  </section>`
}
